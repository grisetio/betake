from __future__ import annotations

import os
import shutil
import subprocess
import threading
import time
import unittest
from collections.abc import Callable
from dataclasses import replace
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Final, cast
from urllib.parse import parse_qs, urlparse

from betake.browser_processes import PsProcessTable
from betake.registry import SEARCH_ENGINES
from tests.broker_test_support import RunningBroker
from tests.live_engines import engine_neutral, serial_live
from tests.live_support import LiveHarness

ENGINE_FIXTURES: Final = (
    Path(__file__).resolve().parents[1] / "fixtures" / "search-engines"
)
IDLE_SECONDS: Final = 2.0
PROCESS_WAIT_SECONDS: Final = 60.0
JAR_PAGE: Final = """<html><head><title>loading</title></head><body><script>
const name = new URLSearchParams(location.search).get("set");
if (name) {
  document.cookie = `jar_${name}=1; Max-Age=86400; SameSite=Lax; path=/`;
  localStorage.setItem(`jar_${name}`, "1");
}
const cookies = document.cookie.split(";").map((part) => part.trim().split("=")[0])
  .filter(Boolean).sort().join(",");
const stored = Object.keys(localStorage).sort().join(",");
document.title = `cookies:${cookies} storage:${stored}`;
</script></body></html>"""


def article(title: str, line: str) -> bytes:
    sentences = "".join(
        f"<p>{line} Paragraph {index} keeps the fixture article long enough, with "
        "ordinary commas and plain words, for main content extraction to score.</p>"
        for index in range(8)
    )
    return (
        f"<html><head><title>{title}</title></head><body><article><h1>{title}</h1>"
        f"{sentences}</article></body></html>"
    ).encode()


class JarSite:
    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._engine_cookies: list[str] = []
        site = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                return

            def do_GET(self) -> None:
                parsed = urlparse(self.path)
                cookie = self.headers.get("Cookie", "")
                headers: list[tuple[str, str]] = []
                if parsed.path == "/jar":
                    body = JAR_PAGE.encode()
                elif parsed.path == "/seed":
                    headers.append(
                        ("Set-Cookie", "seen=main; Max-Age=86400; SameSite=Lax; path=/")
                    )
                    body = b"<html><head><title>seeded</title></head></html>"
                elif parsed.path == "/whoami":
                    body = article("Who Am I", f"Cookie header: [{cookie}].")
                elif parsed.path.startswith("/engine/"):
                    name = parsed.path.removeprefix("/engine/")
                    asked = " ".join(parse_qs(parsed.query).get("q", []))
                    with site._lock:
                        site._engine_cookies.append(cookie)
                    fixture = ENGINE_FIXTURES / f"{name}.html"
                    body = (
                        fixture.read_bytes()
                        if name in asked and fixture.is_file()
                        else b"<html><body><p>Nothing matched.</p></body></html>"
                    )
                else:
                    self.send_response(404)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(body)))
                for name, value in headers:
                    self.send_header(name, value)
                self.end_headers()
                self.wfile.write(body)

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    @property
    def origin(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}"

    def url(self, path: str) -> str:
        return f"{self.origin}{path}"

    def engine_cookies(self) -> list[str]:
        with self._lock:
            return list(self._engine_cookies)

    def close(self) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)


def browser_roots(launched: Callable[[str], bool]) -> dict[int, str]:
    own = os.getpid()
    records = PsProcessTable().snapshot()
    children: dict[int, list[int]] = {}
    for record in records:
        children.setdefault(record.parent_pid, []).append(record.pid)
    descendants: set[int] = set()
    pending = [own]
    while pending:
        for child in children.get(pending.pop(), ()):
            if child not in descendants:
                descendants.add(child)
                pending.append(child)
    roots: dict[int, str] = {}
    for record in records:
        tokens = record.command.split()
        if (
            record.pid in descendants
            and not record.defunct
            and "-contentproc" not in tokens
            and "-profile" in tokens
            and launched(record.command)
        ):
            roots[record.pid] = tokens[tokens.index("-profile") + 1]
    return roots


def process_start(pid: int) -> str | None:
    return next(
        (record.started for record in PsProcessTable().snapshot() if record.pid == pid),
        None,
    )


def browser_tree(root: int) -> set[int]:
    records = PsProcessTable().snapshot()
    tree = {root}
    grew = True
    while grew:
        grew = False
        for record in records:
            if record.parent_pid in tree and record.pid not in tree:
                tree.add(record.pid)
                grew = True
    return tree


def open_paths(pids: set[int]) -> list[str]:
    lsof = shutil.which("lsof")
    if lsof is None:
        return []
    completed = subprocess.run(
        [lsof, "-Fn", "-p", ",".join(map(str, sorted(pids)))],
        capture_output=True,
        text=True,
        check=False,
    )
    return [line[1:] for line in completed.stdout.splitlines() if line.startswith("n")]


@serial_live("launches a second private Firefox browser within request timeout")
@engine_neutral
class LivePrivateTabTests(LiveHarness, unittest.TestCase):
    private_idle_seconds = IDLE_SECONDS

    def setUp(self) -> None:
        super().setUp()
        self.site = JarSite()
        self.addCleanup(self.site.close)
        self.search_engines = tuple(
            replace(
                engine,
                host="127.0.0.1",
                url_template=f"{self.site.origin}/engine/{engine.name}?q={{query}}",
            )
            for engine in SEARCH_ENGINES
        )
        self.running = RunningBroker(self.broker(), start_browser=False)
        self.running.__enter__()
        self.start_browser()

    def tearDown(self) -> None:
        self.running.__exit__(None, None, None)
        super().tearDown()

    def title(self, session: str, *tab: str) -> str:
        return str(self.session_result(session, "get", "title", *tab)["title"])

    def open_jar(self, session: str, setting: str | None = None) -> str:
        path = "/jar" if setting is None else f"/jar?set={setting}"
        self.session_result(session, "open", self.site.url(path))
        return self.title(session)

    def new_private_jar(self, session: str, setting: str | None = None) -> str:
        path = "/jar" if setting is None else f"/jar?set={setting}"
        return str(
            self.session_result(
                session, "tab", "new", "--private", self.site.url(path)
            )["tab_id"]
        )

    def main_and_private_roots(self) -> tuple[dict[int, str], dict[int, str]]:
        roots = browser_roots(self.engine.launched)
        profile = {str(self.profile_dir), str(self.profile_dir.resolve())}
        main = {pid: path for pid, path in roots.items() if path in profile}
        private = {pid: path for pid, path in roots.items() if path not in profile}
        return main, private

    def wait_until(self, condition: Callable[[], bool], label: str) -> None:
        deadline = time.monotonic() + PROCESS_WAIT_SECONDS
        while time.monotonic() < deadline:
            if condition():
                return
            time.sleep(0.2)
        self.fail(label)

    def test_private_jars_share_nothing_with_the_profile_or_other_sessions(
        self,
    ) -> None:
        first = self.session_name("first")
        second = self.session_name("second")

        self.assertEqual(
            "cookies:jar_main storage:jar_main", self.open_jar(first, "main")
        )

        private = self.new_private_jar(first)
        self.assertEqual("cookies: storage:", self.title(first))
        listed = cast(
            "list[dict[str, object]]",
            self.session_result(first, "tab", "list")["tabs"],
        )
        self.assertEqual(
            {private: True},
            {tab["tab_id"]: tab["private"] for tab in listed if tab.get("private")},
        )
        self.assertEqual(
            "cookies:jar_alpha storage:jar_alpha", self.open_jar(first, "alpha")
        )

        main_tab = next(
            str(tab["tab_id"]) for tab in listed if not tab.get("private", False)
        )
        self.session_result(first, "tab", "select", main_tab)
        self.assertEqual("cookies:jar_main storage:jar_main", self.open_jar(first))

        self.new_private_jar(second)
        self.assertEqual("cookies: storage:", self.title(second))

        sibling = self.new_private_jar(first)
        self.assertEqual(
            "cookies:jar_alpha storage:jar_alpha", self.title(first, "--tab", sibling)
        )

    def test_a_private_tab_after_the_last_one_closed_starts_empty(self) -> None:
        session = self.session_name()

        first = self.new_private_jar(session, "beta")
        second = self.new_private_jar(session)
        self.assertEqual("cookies:jar_beta storage:jar_beta", self.title(session))

        self.session_result(session, "tab", "close", first)
        self.assertEqual(
            "cookies:jar_beta storage:jar_beta",
            self.title(session, "--tab", second),
        )
        self.session_result(session, "tab", "close", second)

        self.new_private_jar(session)
        self.assertEqual("cookies: storage:", self.title(session))

    def test_the_private_browser_runs_only_while_private_tabs_exist(self) -> None:
        session = self.session_name()
        self.assertEqual(
            "cookies:jar_main storage:jar_main", self.open_jar(session, "main")
        )
        main_before, private_before = self.main_and_private_roots()
        self.assertEqual(1, len(main_before))
        self.assertEqual({}, private_before)

        started = time.monotonic()
        private = self.new_private_jar(session)
        startup_seconds = time.monotonic() - started
        main_during, private_during = self.main_and_private_roots()
        self.assertEqual(main_before, main_during)
        self.assertEqual(1, len(private_during))
        ((private_pid, private_profile),) = private_during.items()
        private_started = process_start(private_pid)
        self.assertIsNotNone(private_started)
        profile = self.profile_dir.resolve()
        self.assertFalse(Path(private_profile).resolve().is_relative_to(profile))
        self.assertFalse(Path(private_profile).resolve().is_relative_to(self.root))
        for path in open_paths(browser_tree(private_pid)):
            self.assertFalse(
                path.startswith((str(self.profile_dir), str(profile))), path
            )
        self.assertEqual("cookies: storage:", self.title(session))

        self.session_result(session, "tab", "close", private)
        self.wait_until(
            lambda: not self.main_and_private_roots()[1],
            "the private browser did not stop after its idle period",
        )
        self.wait_until(
            lambda: process_start(private_pid) != private_started,
            "the broker did not collect the exited private browser",
        )
        self.assertFalse(Path(private_profile).exists())
        main_after, _ = self.main_and_private_roots()
        self.assertEqual(main_before, main_after)
        self.assertEqual("cookies:jar_main storage:jar_main", self.open_jar(session))
        self.assertLess(startup_seconds, 60.0)

    def test_fetch_and_search_read_through_private_tabs(self) -> None:
        session = self.session_name()
        self.session_result(session, "open", self.site.url("/seed"))

        [signed_in] = cast(
            "list[dict[str, str]]",
            self.session_result(session, "fetch", self.site.url("/whoami"))["pages"],
        )
        [private] = cast(
            "list[dict[str, str]]",
            self.session_result(
                session, "fetch", "--private", self.site.url("/whoami")
            )["pages"],
        )
        self.assertIn("Cookie header: [seen=main].", signed_in["content"])
        self.assertIn("Cookie header: [].", private["content"])

        self.session_result(session, "search", "duckduckgo")
        result = self.session_result(session, "search", "--private", "duckduckgo")
        self.assertEqual("duckduckgo", result["engine"])
        self.assertTrue(result["results"])
        self.assertEqual(["seen=main", ""], self.site.engine_cookies())


if __name__ == "__main__":
    unittest.main()
