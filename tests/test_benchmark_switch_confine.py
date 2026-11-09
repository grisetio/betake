from __future__ import annotations

import socket
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from datetime import UTC, datetime, timedelta
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from benchmark.pi_stream import parse_events
from benchmark.switch.confine import (
    LOOPBACK,
    SANDBOX_EXEC,
    AllowlistProxy,
    JournalWatcher,
    StopReason,
    confined_command,
    proxy_environment,
    run_confined,
    sandbox_profile,
    stop_reason,
)
from benchmark.switch.targets import Marker, MarkerKind, Role, Target
from live_web.page_classifier import PageClass
from tests.switch_journal import JournalLoad, write_journal

NOW = datetime(2026, 11, 20, 9, 0, tzinfo=UTC)
SHOP = Target(
    "shop",
    "shop.example",
    "datadome",
    Role.PROTECTED,
    url="https://www.shop.example/item",
    marker=Marker(MarkerKind.ROLE_COUNT, "link", 3),
)
CURL = "/usr/bin/curl"


class _Answer(BaseHTTPRequestHandler):
    def do_GET(self) -> None:
        self.send_response(200)
        self.send_header("Content-Length", "2")
        self.end_headers()
        self.wfile.write(b"ok")

    def log_message(self, format: str, *args: object) -> None:
        pass


class _UnixHTTP(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    daemon_threads = True


class _UnixAnswer(_Answer):
    def address_string(self) -> str:
        return "unix"


@contextmanager
def loopback_site() -> Iterator[int]:
    server = ThreadingHTTPServer((LOOPBACK, 0), _Answer)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield int(server.server_address[1])
    finally:
        server.shutdown()
        server.server_close()


@contextmanager
def unix_site(path: Path) -> Iterator[Path]:
    server = _UnixHTTP(str(path), _UnixAnswer)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield path
    finally:
        server.shutdown()
        server.server_close()


def connect(proxy: int, host: str, port: int) -> bytes:
    with socket.create_connection((LOOPBACK, proxy), timeout=5) as client:
        client.sendall(
            f"CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}\r\n\r\n".encode()
        )
        reply = client.recv(1024)
        if not reply.startswith(b"HTTP/1.1 200"):
            return reply
        client.sendall(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        received = b""
        while chunk := client.recv(1024):
            received += chunk
        return received


class ProxyTests(unittest.TestCase):
    def test_tunnels_only_to_allowed_endpoints(self) -> None:
        with (
            loopback_site() as allowed,
            loopback_site() as other,
            AllowlistProxy({(LOOPBACK, allowed)}) as proxy,
        ):
            self.assertTrue(connect(proxy.port, LOOPBACK, allowed).endswith(b"ok"))
            self.assertTrue(
                connect(proxy.port, LOOPBACK, other).startswith(b"HTTP/1.1 403")
            )
            with socket.create_connection((LOOPBACK, proxy.port), timeout=5) as client:
                client.sendall(
                    f"GET http://{LOOPBACK}:{allowed}/ HTTP/1.1\r\n\r\n".encode()
                )
                self.assertTrue(client.recv(1024).startswith(b"HTTP/1.1 403"))

            self.assertEqual(1, proxy.tunnels)
            self.assertEqual(2, proxy.refused)

    def test_agents_are_pointed_at_the_proxy_and_lose_bypasses(self) -> None:
        environment = proxy_environment(
            {"NO_PROXY": "*", "no_proxy": "*", "PATH": "/bin"}, 4242
        )

        self.assertEqual("http://127.0.0.1:4242", environment["HTTPS_PROXY"])
        self.assertEqual("http://127.0.0.1:4242", environment["http_proxy"])
        self.assertEqual("1", environment["NODE_USE_ENV_PROXY"])
        self.assertNotIn("NO_PROXY", environment)
        self.assertNotIn("no_proxy", environment)
        self.assertEqual("/bin", environment["PATH"])


@unittest.skipUnless(
    sys.platform == "darwin" and SANDBOX_EXEC.is_file() and Path(CURL).is_file(),
    "sandbox-exec runs on macOS only",
)
class SandboxTests(unittest.TestCase):
    def curl(self, profile: str, *arguments: str) -> int:
        completed = subprocess.run(
            confined_command(
                [CURL, "-s", "-o", "/dev/null", "--max-time", "5", *arguments],
                profile,
            ),
            capture_output=True,
            check=False,
            timeout=30,
        )
        return completed.returncode

    def test_the_agent_reaches_only_the_broker_socket_and_the_api_proxy(self) -> None:
        with (
            tempfile.TemporaryDirectory() as directory,
            loopback_site() as api,
            loopback_site() as target_host,
            unix_site(Path(directory) / "broker.sock") as broker,
            unix_site(Path(directory) / "other.sock") as other,
            AllowlistProxy({(LOOPBACK, api)}) as proxy,
        ):
            profile = sandbox_profile(broker, proxy.port)
            via_proxy = ("-p", "-x", f"http://{LOOPBACK}:{proxy.port}")

            self.assertEqual(
                0, self.curl(profile, *via_proxy, f"http://{LOOPBACK}:{api}/")
            )
            self.assertEqual(
                0, self.curl(profile, "--unix-socket", str(broker), "http://broker/")
            )
            self.assertNotEqual(
                0, self.curl(profile, *via_proxy, f"http://{LOOPBACK}:{target_host}/")
            )
            self.assertNotEqual(
                0, self.curl(profile, f"http://{LOOPBACK}:{target_host}/")
            )
            self.assertNotEqual(0, self.curl(profile, f"http://{LOOPBACK}:{api}/"))
            self.assertNotEqual(
                0, self.curl(profile, "--unix-socket", str(other), "http://other/")
            )
            self.assertEqual(
                0,
                subprocess.run(
                    [
                        CURL,
                        "-s",
                        "-o",
                        "/dev/null",
                        f"http://{LOOPBACK}:{target_host}/",
                    ],
                    check=False,
                    timeout=30,
                ).returncode,
            )

    def test_profile_paths_are_quoted(self) -> None:
        profile = sandbox_profile(Path('/tmp/a"b\\c.sock'), 1)

        self.assertIn('(path-literal "/private/tmp/a\\"b\\\\c.sock")', profile)


def journal_load(
    seconds: int,
    site: str = "shop.example",
    page_class: PageClass = PageClass.OK,
    vendor: str | None = None,
) -> JournalLoad:
    return JournalLoad(NOW + timedelta(seconds=seconds), site, page_class, vendor)


class WatcherTests(unittest.TestCase):
    def test_stops_on_off_list_challenge_block_verification_or_too_many_loads(
        self,
    ) -> None:
        site = {"site": "shop.example", "page_class": "ok", "vendor": None}
        cases = [
            ([site], None),
            ([site, {**site, "site": "ads.example"}], StopReason.OFF_LIST),
            (
                [{**site, "vendor": "cloudflare", "page_class": "blocked"}],
                StopReason.OFF_LIST,
            ),
            (
                [{**site, "page_class": "challenge", "vendor": "datadome"}],
                StopReason.CHALLENGE,
            ),
            (
                [{**site, "page_class": "blocked", "vendor": "datadome"}],
                StopReason.CHALLENGE,
            ),
            (
                [{**site, "page_class": "verification", "vendor": "account"}],
                StopReason.CHALLENGE,
            ),
            ([site] * 6, StopReason.LOAD_CAP),
        ]
        for loads, expected in cases:
            with self.subTest(loads=loads):
                self.assertEqual(expected, stop_reason(loads, SHOP, 5))

    def test_reads_new_loads_from_the_isolated_journal_with_their_times(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            data_dir = Path(directory) / "data"
            write_journal(data_dir, [journal_load(0), journal_load(5)])
            watcher = JournalWatcher(data_dir, SHOP)

            self.assertIsNone(watcher.poll())
            write_journal(
                data_dir,
                [journal_load(9, page_class=PageClass.CHALLENGE, vendor="datadome")],
            )

            self.assertIs(StopReason.CHALLENGE, watcher.poll())
            self.assertEqual(
                [
                    (NOW + timedelta(seconds=seconds)).isoformat(
                        timespec="microseconds"
                    )
                    for seconds in (0, 5, 9)
                ],
                [load["at"] for load in watcher.loads],
            )

    def test_the_agent_is_killed_on_its_first_off_list_load(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            data_dir = Path(directory) / "data"
            write_journal(data_dir, [journal_load(0, site="elsewhere.example")])
            watcher = JournalWatcher(data_dir, SHOP, interval=0.05)
            started = time.monotonic()

            _run, _elapsed, code, timed_out = run_confined(
                ["/bin/sh", "-c", "/bin/sleep 30 & /bin/sleep 30"],
                {"PATH": "/bin"},
                Path(directory),
                60,
                parse_events,
                watcher,
            )

            self.assertLess(time.monotonic() - started, 10)
            self.assertFalse(timed_out)
            self.assertNotEqual(0, code)
            self.assertIs(StopReason.OFF_LIST, watcher.reason)


if __name__ == "__main__":
    unittest.main()
