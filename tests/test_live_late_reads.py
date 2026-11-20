from __future__ import annotations

import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Final, cast

from betake.registry import FETCH_LIMITS, MAIN_TEXT_IDLE_MS, MAIN_TEXT_WAIT_MS
from tests.broker_test_support import RunningBroker
from tests.in_process_broker import InProcessLiveHarness
from tests.live_engines import Platform, engine_neutral, quarantined

LATE_SECONDS: Final = 0.8
LATE_SECTION: Final = "Late Section"
LATE_LINE: Final = "Fees and reimbursement are listed here."
HEADER: Final = (
    "<header><nav><a href='/'>Home</a> <a href='/about'>About us</a></nav></header>"
)
FOOTER: Final = "<footer><p>Footer links and legal notice</p></footer>"
EMPTY_MAIN: Final = "<main id='main'></main>"
CHROME: Final = HEADER + EMPTY_MAIN + FOOTER
LATE_PAGE: Final = (
    "<!doctype html><html><head><meta charset='utf-8'><title>Late Listing</title>"
    f"</head><body>{CHROME}<script>"
    "fetch('/late-data').then((response) => response.json()).then((data) => {"
    "  const section = document.createElement('section');"
    "  section.innerHTML = '<h2>' + data.heading + '</h2><p>' + data.line + '</p>';"
    "  document.getElementById('main').append(section);"
    "});"
    "</script></body></html>"
).encode()
LATE_DATA: Final = (
    '{"heading": "' + LATE_SECTION + '", "line": "' + LATE_LINE + '"}'
).encode()
RENDER_LATER_MS: Final = 2_500
SLOW_SECONDS: Final = RENDER_LATER_MS / 1000
GATE_MS: Final = 400
LISTING_MS: Final = 600
TICK_MS: Final = 100
APPEND_SECTION: Final = (
    "const section = document.createElement('section');"
    f"section.innerHTML = '<h2>{LATE_SECTION}</h2><p>{LATE_LINE}</p>';"
    "document.getElementById('main').append(section);"
)


def late_listing(script: str, main: str = EMPTY_MAIN) -> bytes:
    return (
        "<!doctype html><html><head><meta charset='utf-8'><title>Late Listing</title>"
        f"</head><body>{HEADER}{main}{FOOTER}<script>{script}</script></body></html>"
    ).encode()


def rendering_after(delay_ms: int) -> bytes:
    return late_listing(f"setTimeout(() => {{ {APPEND_SECTION} }}, {delay_ms});")


SLOW_XHR_PAGE: Final = late_listing(
    "const request = new XMLHttpRequest();"
    "request.open('GET', '/slow-data');"
    f"request.onload = () => {{ {APPEND_SECTION} }};"
    "request.send();"
)
BUSY_PAGE: Final = late_listing(
    "const bar = document.getElementById('bar');"
    "const ticking = setInterval(() => {"
    "  bar.style.width = (parseInt(bar.style.width || '0', 10) + 1) + 'px';"
    f"}}, {TICK_MS});"
    f"setTimeout(() => {{ clearInterval(ticking); {APPEND_SECTION} }}, "
    f"{RENDER_LATER_MS});",
    "<main id='main'><div id='bar' style='height:4px;background:#888'></div></main>",
)
TICKER_PAGE: Final = (
    "<!doctype html><html><head><title>Ticker</title></head><body>"
    "<header><span id='clock'>0</span></header><main></main><script>"
    "let tick = 0;"
    "setInterval(() => { document.getElementById('clock').textContent = ++tick; },"
    f" {TICK_MS});"
    "</script></body></html>"
).encode()
CANVAS_PAGE: Final = (
    b"<!doctype html><html><head><title>Canvas</title></head><body>"
    b"<canvas id='board' width='300' height='150'></canvas><script>"
    b"const context = document.getElementById('board').getContext('2d');"
    b"context.fillStyle = '#c33'; context.fillRect(10, 10, 120, 80);"
    b"</script></body></html>"
)
PIXEL_PNG: Final = bytes.fromhex(
    "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c489"
    "0000000b49444154789c6360000200000500017a5eab3f0000000049454e44ae426082"
)


GATE_PAGE: Final = (
    "<!doctype html><html><head></head><body><script>"
    f"setTimeout(() => location.replace('/listing'), {GATE_MS});"
    "</script></body></html>"
).encode()
BLANK_PAGE: Final = b"<!doctype html><html><head></head><body></body></html>"
CHROME_PAGE: Final = (
    "<!doctype html><html><head><title>Chrome Only</title></head>"
    f"<body>{CHROME}<div role='dialog'><p>We use cookies.</p>"
    "<button>Accept all</button></div></body></html>"
).encode()


class LatePages:
    def __init__(self) -> None:
        self._closed = threading.Event()
        pages = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                return

            def do_GET(self) -> None:
                delays = {"/late-data": LATE_SECONDS, "/slow-data": SLOW_SECONDS}
                if self.path in delays:
                    if pages._closed.wait(delays[self.path]):
                        return
                    self.reply("application/json", LATE_DATA)
                    return
                if self.path == "/pixel.png":
                    self.reply("image/png", PIXEL_PNG)
                    return
                body = {
                    "/late": LATE_PAGE,
                    "/slow": SLOW_XHR_PAGE,
                    "/busy": BUSY_PAGE,
                    "/gate": GATE_PAGE,
                    "/listing": rendering_after(LISTING_MS),
                    "/blank": BLANK_PAGE,
                    "/chrome": CHROME_PAGE,
                    "/ticker": TICKER_PAGE,
                    "/canvas": CANVAS_PAGE,
                }.get(self.path)
                if body is None:
                    self.send_error(404)
                    return
                self.reply("text/html; charset=utf-8", body)

            def reply(self, content_type: str, body: bytes) -> None:
                self.send_response(200)
                self.send_header("Content-Type", content_type)
                self.send_header("Cache-Control", "no-store")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    def url(self, path: str) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}{path}"

    def close(self) -> None:
        self._closed.set()
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)


@engine_neutral
class LiveLateReadTests(InProcessLiveHarness, unittest.TestCase):
    def setUp(self) -> None:
        super().setUp()
        self.web = LatePages()
        self.addCleanup(self.web.close)
        self.running = RunningBroker(self.in_process_broker(), start_browser=False)
        self.running.__enter__()
        self.start_browser()

    def tearDown(self) -> None:
        self.running.__exit__(None, None, None)
        super().tearDown()

    def fetched(self, path: str) -> dict[str, object]:
        result = self.session_result(self.session_name(), "fetch", self.web.url(path))
        [page] = cast("list[dict[str, object]]", result["pages"])
        return page

    def test_fetch_waits_for_a_section_a_late_request_renders(self) -> None:
        page = self.fetched("/late")

        self.assertIn(LATE_SECTION, str(page["content"]))
        self.assertIn(LATE_LINE, str(page["content"]))
        self.assertNotIn("page_text", page)

    def test_read_after_open_shows_a_section_a_late_request_renders(self) -> None:
        session = self.session_name()
        self.session_result(session, "tab", "new")
        started = time.monotonic()
        self.session_result(session, "open", self.web.url("/late"))
        opened = time.monotonic() - started

        read = self.session_result(session, "read")

        self.assertIn(LATE_SECTION, str(read["content"]), f"open took {opened:.2f} s")
        self.assertIn(LATE_LINE, str(read["content"]))
        self.assertNotIn("page_text", read)

    def opened_and_read(self, path: str) -> dict[str, object]:
        session = self.session_name()
        self.session_result(session, "tab", "new")
        self.session_result(session, "open", self.web.url(path))
        return self.session_result(session, "read")

    def test_fetch_waits_for_a_request_that_outlasts_the_settle(self) -> None:
        page = self.fetched("/slow")

        self.assertIn(LATE_LINE, str(page["content"]))
        self.assertNotIn("page_text", page)

    def test_read_waits_for_a_request_that_outlasts_the_settle(self) -> None:
        read = self.opened_and_read("/slow")

        self.assertIn(LATE_LINE, str(read["content"]))
        self.assertNotIn("page_text", read)

    def test_fetch_waits_while_the_page_keeps_changing(self) -> None:
        page = self.fetched("/busy")

        self.assertIn(LATE_LINE, str(page["content"]))
        self.assertNotIn("page_text", page)

    def test_read_waits_while_the_page_keeps_changing(self) -> None:
        read = self.opened_and_read("/busy")

        self.assertIn(LATE_LINE, str(read["content"]))
        self.assertNotIn("page_text", read)

    @quarantined(528, Platform.DARWIN)
    def test_fetch_waits_through_a_page_that_replaces_itself(self) -> None:
        page = self.fetched("/gate")

        self.assertEqual(self.web.url("/listing"), page["final_url"])
        self.assertIn(LATE_LINE, str(page["content"]))
        self.assertNotIn("page_text", page)

    def test_read_waits_through_a_page_that_replaces_itself(self) -> None:
        read = self.opened_and_read("/gate")

        self.assertIn(LATE_LINE, str(read["content"]))
        self.assertNotIn("page_text", read)

    @quarantined(528, Platform.DARWIN)
    def test_a_read_of_a_page_long_without_text_does_not_wait_for_it(self) -> None:
        session = self.session_name()
        self.session_result(session, "tab", "new")
        self.session_result(session, "open", self.web.url("/blank"))
        time.sleep(MAIN_TEXT_IDLE_MS / 1000)

        started = time.monotonic()
        read = self.session_result(session, "read")
        elapsed = time.monotonic() - started

        self.assertEqual("empty", read["page_text"])
        self.assertLess(elapsed, MAIN_TEXT_IDLE_MS / 1000)

    def timed_fetch(self, path: str) -> tuple[dict[str, object], float]:
        started = time.monotonic()
        page = self.fetched(path)
        return page, time.monotonic() - started

    @quarantined(528, Platform.DARWIN)
    def test_a_fetch_of_a_quiet_page_without_text_does_not_wait_for_text(
        self,
    ) -> None:
        for path in ("/blank", "/canvas", "/pixel.png"):
            with self.subTest(path=path):
                page, elapsed = self.timed_fetch(path)

                self.assertEqual("empty", page["page_text"])
                self.assertLess(elapsed, MAIN_TEXT_WAIT_MS / 1000 - 1)

    @quarantined(528, Platform.DARWIN, Platform.LINUX)
    def test_a_ticker_outside_the_main_text_does_not_hold_a_fetch(self) -> None:
        page, elapsed = self.timed_fetch("/ticker")

        self.assertEqual("chrome_only", page["page_text"])
        self.assertLess(
            elapsed, (FETCH_LIMITS.settle_ms + MAIN_TEXT_IDLE_MS) / 1000 + 0.5
        )

    def test_fetch_and_read_say_when_the_page_shows_no_text(self) -> None:
        session = self.session_name()
        self.session_result(session, "tab", "new")
        self.session_result(session, "open", self.web.url("/blank"))

        self.assertEqual("empty", self.fetched("/blank")["page_text"])
        self.assertEqual("empty", self.session_result(session, "read")["page_text"])

    def test_fetch_and_read_say_when_the_page_shows_only_its_chrome(self) -> None:
        session = self.session_name()
        self.session_result(session, "tab", "new")
        self.session_result(session, "open", self.web.url("/chrome"))

        self.assertEqual("chrome_only", self.fetched("/chrome")["page_text"])
        self.assertEqual(
            "chrome_only", self.session_result(session, "read")["page_text"]
        )


if __name__ == "__main__":
    unittest.main()
