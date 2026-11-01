from __future__ import annotations

import json
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Final, Self

from live_web.driver import DriverPageLoad, LoadState
from live_web.firefox_signals import cookie_request
from live_web.page_classifier import AbckState
from tests.firefox_live_support import FIREFOX_ENGINES, FirefoxCase
from tests.live_engines import engine_specific

CAMOUFOX_SIGNAL_TESTS: Final = "tests.test_camoufox_challenges.CamoufoxChallengeTests"
SECRET: Final = "secret-value"
SET_COOKIES: Final = (
    f"_abck={SECRET}~0~tail; Path=/",
    f"datadome={SECRET}; Path=/",
    f"session={SECRET}; Path=/",
    f"__cf_bm={SECRET}; Path=/elsewhere",
)


def page(title: str) -> bytes:
    return f"<!doctype html><title>{title}</title><p>{title}</p>".encode()


class SignalServer:
    def __init__(self) -> None:
        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                if self.path == "/redirect":
                    self.send_response(302)
                    self.send_header("Location", "/cookies")
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                blocked = self.path == "/blocked"
                body = page("Access denied" if blocked else "Cookies")
                self.send_response(403 if blocked else 200)
                if self.path == "/cookies":
                    for cookie in SET_COOKIES:
                        self.send_header("Set-Cookie", cookie)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, format: str, *args: object) -> None:
                pass

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    def url(self, path: str) -> str:
        return f"http://127.0.0.1:{self._server.server_address[1]}{path}"

    def __enter__(self) -> Self:
        return self

    def __exit__(self, *exc: object) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)


@engine_specific(*FIREFOX_ENGINES, covered_by=CAMOUFOX_SIGNAL_TESTS)
class FirefoxSignalLiveTests(FirefoxCase):
    async def test_only_protection_cookie_names_and_the_abck_state_leave_the_parent(
        self,
    ) -> None:
        driver = await self.started()
        with SignalServer() as server:
            tab = await driver.create_tab(server.url("/cookies"))
            reply = await driver._call(
                "page_cookies", cookie_request(driver._handle(tab.tab_id))
            )
            self.assertEqual({"names": ["_abck", "datadome"], "abck": "valid"}, reply)
            self.assertNotIn(SECRET, json.dumps(reply))
            signals = await driver.read_current_page_signals(tab.tab_id)
            self.assertEqual(
                (("_abck", "datadome"), AbckState.VALID),
                (signals.cookie_names, signals.abck_state),
            )

    async def test_each_document_load_reports_its_final_status(self) -> None:
        driver = await self.started()
        with SignalServer() as server:
            tab = await driver.create_tab(server.url("/blocked"))
            [blocked] = driver.take_page_loads(tab.tab_id)
            self.assertEqual(DriverPageLoad(server.url("/blocked"), 403), blocked)
            signals = await driver.read_page_signals(tab.tab_id, blocked)
            self.assertEqual(
                ("Access denied", 403, ()),
                (signals.title, signals.status, signals.cookie_names),
            )
            await driver.navigate(
                tab.tab_id,
                server.url("/redirect"),
                wait_until=LoadState.DOM_CONTENT_LOADED,
            )
            self.assertEqual(
                (DriverPageLoad(server.url("/cookies"), 200),),
                driver.take_page_loads(tab.tab_id),
            )
            stale = await driver.read_page_signals(tab.tab_id, blocked)
            self.assertEqual(("", 403), (stale.title, stale.status))


if __name__ == "__main__":
    unittest.main()
