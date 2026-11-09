from __future__ import annotations

import os
import select
import signal
import socket
import socketserver
import sqlite3
import subprocess
import threading
import time
from collections.abc import Callable, Collection, Iterable, Mapping, Sequence
from dataclasses import dataclass, field
from enum import StrEnum
from pathlib import Path
from types import TracebackType
from typing import Final, Self, cast

from benchmark.pi_stream import PiRun
from benchmark.switch.public import Load, load_verdict
from benchmark.switch.safety import Outcome
from benchmark.switch.targets import Target
from benchmark.switch.trace import JOURNAL_FILE, load_moment, read_only_uri
from live_web.page_classifier import PageClass

SANDBOX_EXEC: Final = Path("/usr/bin/sandbox-exec")
LOOPBACK: Final = "127.0.0.1"
TLS_PORT: Final = 443
API_ENDPOINTS: Final[Mapping[str, frozenset[tuple[str, int]]]] = {
    "pi": frozenset(
        {
            ("chatgpt.com", TLS_PORT),
            ("api.openai.com", TLS_PORT),
            ("auth.openai.com", TLS_PORT),
        }
    ),
    "claude": frozenset({("api.anthropic.com", TLS_PORT)}),
}
PROXY_VARIABLES: Final = (
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "https_proxy",
    "http_proxy",
    "ALL_PROXY",
    "all_proxy",
)
CLEARED_VARIABLES: Final = ("NO_PROXY", "no_proxy")
QUIET_VARIABLES: Final = {
    "NODE_USE_ENV_PROXY": "1",
    "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
    "DISABLE_AUTOUPDATER": "1",
}
HEADER_LIMIT: Final = 8192
RELAY_CHUNK: Final = 65536
CONNECT_TIMEOUT_SECONDS: Final = 15.0
WATCH_SECONDS: Final = 0.25
TASK_LOAD_CAP: Final = 5
STOPPING_CLASSES: Final = frozenset(
    {
        PageClass.CHALLENGE.value,
        PageClass.BLOCKED.value,
        PageClass.VERIFICATION.value,
    }
)


def sbpl_string(text: str) -> str:
    return '"' + text.replace("\\", "\\\\").replace('"', '\\"') + '"'


def sandbox_profile(socket_path: Path, proxy_port: int) -> str:
    return "\n".join(
        (
            "(version 1)",
            "(allow default)",
            "(deny network-outbound)",
            (
                "(allow network-outbound (remote unix-socket (path-literal "
                f"{sbpl_string(os.path.realpath(socket_path))})))"
            ),
            f'(allow network-outbound (remote ip "localhost:{int(proxy_port)}"))',
        )
    )


def confined_command(command: Sequence[str], profile: str) -> list[str]:
    return [str(SANDBOX_EXEC), "-p", profile, *command]


def proxy_environment(environment: Mapping[str, str], port: int) -> dict[str, str]:
    address = f"http://{LOOPBACK}:{port}"
    kept = {
        name: value
        for name, value in environment.items()
        if name not in CLEARED_VARIABLES
    }
    return kept | dict.fromkeys(PROXY_VARIABLES, address) | QUIET_VARIABLES


def _connect_target(request: bytes) -> tuple[str, int] | None:
    line = request.split(b"\r\n", 1)[0].decode("latin-1")
    parts = line.split()
    if len(parts) != 3 or parts[0] != "CONNECT":
        return None
    host, _, port = parts[1].rpartition(":")
    if not host or not port.isdigit():
        return None
    return host.lower().strip("[]"), int(port)


class _Server(socketserver.ThreadingTCPServer):
    daemon_threads = True
    allow_reuse_address = True
    allowed: frozenset[tuple[str, int]]
    refused: int
    tunnels: int
    counts_lock: threading.Lock


class _Tunnel(socketserver.BaseRequestHandler):
    def handle(self) -> None:
        server = cast("_Server", self.server)
        client: socket.socket = self.request
        request = b""
        while b"\r\n\r\n" not in request and len(request) < HEADER_LIMIT:
            chunk = client.recv(1024)
            if not chunk:
                return
            request += chunk
        target = _connect_target(request)
        if target is None or target not in server.allowed:
            with server.counts_lock:
                server.refused += 1
            client.sendall(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
            return
        try:
            upstream = socket.create_connection(target, CONNECT_TIMEOUT_SECONDS)
        except OSError:
            client.sendall(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
            return
        with server.counts_lock:
            server.tunnels += 1
        with upstream:
            client.sendall(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            _relay(client, upstream)


def _relay(first: socket.socket, second: socket.socket) -> None:
    peers = {first: second, second: first}
    while True:
        ready, _, failed = select.select(list(peers), [], list(peers))
        if failed:
            return
        for source in ready:
            try:
                data = source.recv(RELAY_CHUNK)
            except OSError:
                return
            if not data:
                return
            peers[source].sendall(data)


class AllowlistProxy:
    def __init__(self, allowed: Collection[tuple[str, int]]) -> None:
        self.server = _Server((LOOPBACK, 0), _Tunnel)
        self.server.allowed = frozenset(allowed)
        self.server.refused = 0
        self.server.tunnels = 0
        self.server.counts_lock = threading.Lock()
        self._thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    @property
    def port(self) -> int:
        return int(self.server.server_address[1])

    @property
    def refused(self) -> int:
        return self.server.refused

    @property
    def tunnels(self) -> int:
        return self.server.tunnels

    def __enter__(self) -> Self:
        self._thread.start()
        return self

    def __exit__(
        self,
        _type: type[BaseException] | None,
        _error: BaseException | None,
        _traceback: TracebackType | None,
    ) -> None:
        self.server.shutdown()
        self.server.server_close()
        self._thread.join()


def journal_loads(path: Path, after: int = 0) -> list[tuple[int, Load]]:
    if not path.is_file():
        return []
    try:
        connection = sqlite3.connect(read_only_uri(path), uri=True)
        try:
            found = connection.execute(
                "SELECT sequence, site, page_class, vendor, challenge_outcome,"
                " timestamp_us FROM journal_events"
                " WHERE event_type = 'page.load' AND sequence > ? ORDER BY sequence",
                (after,),
            ).fetchall()
        finally:
            connection.close()
    except sqlite3.Error:
        return []
    return [
        (
            int(sequence),
            {
                "site": site,
                "page_class": page_class,
                "vendor": vendor,
                "challenge_outcome": challenge_outcome,
                "at": load_moment(timestamp),
            },
        )
        for sequence, site, page_class, vendor, challenge_outcome, timestamp in found
    ]


class StopReason(StrEnum):
    OFF_LIST = "off_list"
    CHALLENGE = "challenge"
    LOAD_CAP = "load_cap"


def stop_reason(loads: Sequence[Load], target: Target, cap: int) -> StopReason | None:
    for load in loads:
        if load_verdict(load, target) is Outcome.OFF_LIST:
            return StopReason.OFF_LIST
        if load.get("page_class") in STOPPING_CLASSES:
            return StopReason.CHALLENGE
    if len(loads) > cap:
        return StopReason.LOAD_CAP
    return None


@dataclass
class JournalWatcher:
    data_dir: Path
    target: Target
    cap: int = TASK_LOAD_CAP
    interval: float = WATCH_SECONDS
    loads: list[Load] = field(default_factory=list)
    reason: StopReason | None = None
    _sequence: int = 0
    _done: threading.Event = field(default_factory=threading.Event)
    _thread: threading.Thread | None = None

    def poll(self) -> StopReason | None:
        for sequence, load in journal_loads(
            self.data_dir / JOURNAL_FILE, self._sequence
        ):
            self._sequence = sequence
            self.loads.append(load)
        if self.reason is None:
            self.reason = stop_reason(self.loads, self.target, self.cap)
        return self.reason

    def start(self, stop: Callable[[], None]) -> None:
        def watch() -> None:
            while not self._done.is_set():
                if self.poll() is not None:
                    stop()
                    return
                self._done.wait(self.interval)

        self._thread = threading.Thread(target=watch, daemon=True)
        self._thread.start()

    def finish(self) -> StopReason | None:
        self._done.set()
        if self._thread is not None:
            self._thread.join()
        return self.poll()


def kill_group(process: subprocess.Popen[str]) -> None:
    try:
        os.killpg(process.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass


def run_confined(
    command: Sequence[str],
    environment: Mapping[str, str],
    cwd: Path,
    timeout: float,
    parse: Callable[[Iterable[str]], PiRun],
    watcher: JournalWatcher,
) -> tuple[PiRun, float, int | None, bool]:
    started = time.monotonic()
    process = subprocess.Popen(
        list(command),
        env=dict(environment),
        cwd=cwd,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
        start_new_session=True,
    )
    watcher.start(lambda: kill_group(process))
    timed_out = False
    try:
        stdout, _ = process.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        timed_out = True
        kill_group(process)
        stdout, _ = process.communicate()
    finally:
        watcher.finish()
    return (
        parse(stdout.splitlines()),
        time.monotonic() - started,
        process.returncode,
        timed_out,
    )
