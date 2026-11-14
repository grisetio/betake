from __future__ import annotations

import threading
import time
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Final, cast
from urllib.parse import parse_qs, urlparse

from betake.download_claims import LATE_DOWNLOADS_KEY
from betake.driver import LOADING_KEY
from tests.broker_test_support import RunningBroker
from tests.camoufox_live_support import CamoufoxLiveHarness
from tests.firefox_live_support import FIREFOX_ENGINES
from tests.handoff_viewer_support import wait_until
from tests.live_engines import engine_specific

CAMOUFOX_RETIREMENT: Final = "#308"
CONTENT: Final = b"when,amount\n2026-11-01,12\n"
WITHIN_WAIT_S: Final = 0.8
PAST_WAIT_S: Final = 5.0
ACTION_TIMEOUT: Final = "6s"
STORED_TIMEOUT_S: Final = 30.0
ARRIVED: Final = "Arrived"
TIMER_S: Final = 3.0


class SlowDownloads:
    def __init__(self) -> None:
        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                pass

            def do_GET(self) -> None:
                parsed = urlparse(self.path)
                if parsed.path == "/slow-page":
                    delay = float(parse_qs(parsed.query)["delay"][0])
                    time.sleep(delay)
                    arrived = (
                        f"<html><head><title>{ARRIVED}</title></head>"
                        f"<body><p>{ARRIVED}</p></body></html>"
                    ).encode()
                    self.send_response(200)
                    self.send_header("Content-Type", "text/html; charset=utf-8")
                    self.send_header("Content-Length", str(len(arrived)))
                    self.end_headers()
                    self.wfile.write(arrived)
                    return
                if parsed.path == "/slow.csv":
                    time.sleep(float(parse_qs(parsed.query)["delay"][0]))
                    self.send_response(200)
                    self.send_header("Content-Type", "text/csv")
                    self.send_header(
                        "Content-Disposition", 'attachment; filename="slow.csv"'
                    )
                    self.send_header("Content-Length", str(len(CONTENT)))
                    self.end_headers()
                    self.wfile.write(CONTENT)
                    return
                page = (
                    "<html><head><title>Exports</title></head><body>"
                    f'<a href="/slow.csv?delay={WITHIN_WAIT_S}">Soon</a> '
                    f'<a href="/slow.csv?delay={PAST_WAIT_S}">Later</a> '
                    f'<a href="/slow-page?delay={WITHIN_WAIT_S}">Page soon</a> '
                    f'<a href="/slow-page?delay={PAST_WAIT_S}">Page later</a> '
                    '<button type="button">Nothing</button>'
                    '<button type="button" id="prepare">Prepare</button>'
                    "<script>document.getElementById('prepare').addEventListener("
                    "'click',()=>setTimeout(()=>location.assign("
                    f"'/slow.csv?delay=0'),{int(TIMER_S * 1000)}));</script>"
                    "</body></html>"
                ).encode()
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(page)))
                self.end_headers()
                self.wfile.write(page)

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_address[1]}/exports"

    def close(self) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)


@engine_specific(*FIREFOX_ENGINES, covered_by=CAMOUFOX_RETIREMENT)
class DelayedDownloadTests(CamoufoxLiveHarness, unittest.TestCase):
    @contextmanager
    def exports(self) -> Iterator[str]:
        server = SlowDownloads()
        try:
            with RunningBroker(self.broker(), start_browser=False):
                self.start_browser()
                session = self.session_name()
                self.session_result(session, "tab", "new", server.url)
                yield session
                self.stop_browser()
        finally:
            server.close()

    def ref_of(self, session: str, role: str, name: str) -> str:
        found = self.session_result(session, "find", "role", role, "--name", name)
        (match,) = cast("list[dict[str, object]]", found["matches"])
        return str(match["ref"])

    def click(self, session: str, ref: str) -> dict[str, object]:
        return self.session_result(session, "click", ref, "--timeout", ACTION_TIMEOUT)

    def url(self, session: str) -> str:
        return str(self.session_result(session, "get", "url")["url"])

    def stored(self) -> list[Path]:
        return sorted((self.root / "downloads").glob("*-slow.csv"))

    def assert_slow_csv(self, download: dict[str, object]) -> None:
        self.assertEqual(
            {"name": "slow.csv", "type": "text/csv", "size": len(CONTENT)},
            {key: download[key] for key in ("name", "type", "size")},
        )
        self.assertEqual(CONTENT, Path(cast("str", download["path"])).read_bytes())

    def test_a_download_starting_within_the_wait_is_reported_on_its_click(
        self,
    ) -> None:
        with self.exports() as session:
            soon, nothing = (
                self.ref_of(session, "link", "Soon"),
                self.ref_of(session, "button", "Nothing"),
            )

            clicked = self.click(session, soon)
            following = self.click(session, nothing)

            (download,) = cast("list[dict[str, object]]", clicked["downloads"])
            self.assert_slow_csv(download)
            self.assertNotIn(LATE_DOWNLOADS_KEY, clicked)
            self.assertNotIn("downloads", following)
            self.assertNotIn(LATE_DOWNLOADS_KEY, following)

    def test_a_download_starting_after_the_wait_arrives_late_once(self) -> None:
        with self.exports() as session:
            later, nothing = (
                self.ref_of(session, "link", "Later"),
                self.ref_of(session, "button", "Nothing"),
            )

            clicked = self.click(session, later)
            self.assertNotIn("downloads", clicked)
            self.assertNotIn(LATE_DOWNLOADS_KEY, clicked)
            wait_until(lambda: bool(self.stored()), STORED_TIMEOUT_S)
            following = self.click(session, nothing)
            after = self.click(session, nothing)

            self.assertNotIn("downloads", following)
            self.assertFalse(following["changed"])
            (late,) = cast("list[dict[str, object]]", following[LATE_DOWNLOADS_KEY])
            self.assert_slow_csv(late)
            self.assertEqual("click", late["after"])
            self.assertEqual(self.stored(), [Path(cast("str", late["path"]))])
            self.assertNotIn(LATE_DOWNLOADS_KEY, after)

    def test_a_click_reports_the_page_it_waited_for_or_that_it_is_still_loading(
        self,
    ) -> None:
        with self.exports() as session:
            exports = self.url(session)
            soon = self.ref_of(session, "link", "Page soon")

            clicked = self.click(session, soon)

            navigated = cast("dict[str, object]", clicked["navigated"])
            self.assertEqual(ARRIVED, navigated["title"])
            self.assertIn("/slow-page", str(navigated["url"]))
            self.assertNotIn(LOADING_KEY, clicked)

            self.session_result(session, "open", exports)
            later = self.ref_of(session, "link", "Page later")
            clicked = self.click(session, later)

            self.assertIs(True, clicked["changed"])
            self.assertNotIn("navigated", clicked)
            loading = cast("dict[str, object]", clicked[LOADING_KEY])
            self.assertIn(f"/slow-page?delay={PAST_WAIT_S}", str(loading["url"]))
            wait_until(lambda: "/slow-page" in self.url(session), STORED_TIMEOUT_S)

    def test_wait_download_reports_a_download_a_timer_starts_after_the_click_once(
        self,
    ) -> None:
        with self.exports() as session:
            prepare = self.ref_of(session, "button", "Prepare")

            clicked = self.click(session, prepare)
            began = time.monotonic()
            waited = self.cli(session, "wait", "--download")
            elapsed = time.monotonic() - began
            following = self.session_result(session, "get", "title")

        self.assertNotIn("downloads", clicked)
        self.assertNotIn(LATE_DOWNLOADS_KEY, clicked)
        self.assertEqual(0, waited.returncode, waited.stderr)
        self.assertEqual("", waited.stderr)
        (line,) = waited.stdout.splitlines()
        self.assertRegex(
            line,
            r"\Alate download on \S+, started after an earlier click: "
            rf'(\S+-slow\.csv) "slow\.csv" text/csv {len(CONTENT)} bytes\Z',
        )
        (path,) = self.stored()
        self.assertIn(str(path), line)
        self.assertEqual(CONTENT, path.read_bytes())
        self.assertLess(elapsed, TIMER_S + 5)
        self.assertNotIn(LATE_DOWNLOADS_KEY, following)


if __name__ == "__main__":
    unittest.main()
