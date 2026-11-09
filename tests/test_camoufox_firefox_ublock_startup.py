from __future__ import annotations

import contextlib
import json
import os
import tempfile
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Final
from urllib.parse import urlsplit

from live_web.deadlines import DeadlineExpired
from live_web.protocol import ProtocolError
from live_web.registry import command_for_operation
from live_web.ublock_policy import ASSETS_IN_ADDON, PHISHING_FILTER_LIST
from tests.addon_support import PHISHING_LIST, UBLOCK_PATH_ENV, copy_addon
from tests.live_engines import (
    BrowsingSettings,
    Engine,
    LiveEngineCase,
    engine_specific,
    release_tree_acls,
)

CAMOUFOX_REPLACEMENT: Final = "#289"
LAUNCHES: Final = 5
TABS_AFTER_START: Final = 4
HELD_LIST_PATH: Final = "/phishing-filter.txt"
HOLD_SECONDS: Final = 15.0
PAGE: Final = b"<!doctype html><title>tab</title><p>tab</p>"


def tab_new_budget_seconds() -> float:
    command = command_for_operation("tab.new")
    assert command is not None and command.timeout_default_ms is not None
    return command.timeout_default_ms / 1000


class SlowListSource:
    def __init__(self) -> None:
        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                if urlsplit(self.path).path == HELD_LIST_PATH:
                    time.sleep(HOLD_SECONDS)
                    self.send_response(503)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(PAGE)))
                self.end_headers()
                self.wfile.write(PAGE)

            def log_message(self, format: str, *args: object) -> None:
                pass

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._server.daemon_threads = True
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    def url(self, path: str) -> str:
        return f"http://127.0.0.1:{self._server.server_address[1]}{path}"

    def close(self) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)


def ublock_with_slow_phishing_source(source: Path, destination: Path, url: str) -> Path:
    copy_addon(source, destination)
    path = destination / ASSETS_IN_ADDON
    assets = json.loads(path.read_text("utf-8"))
    phishing = assets[PHISHING_FILTER_LIST]
    phishing.pop("cdnURLs", None)
    phishing["contentURL"] = url
    path.write_text(json.dumps(assets), "utf-8")
    return destination


@engine_specific(Engine.FIREFOX_PATCHED, covered_by=CAMOUFOX_REPLACEMENT)
class UBlockStartupTests(LiveEngineCase, unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        source = os.environ.get(UBLOCK_PATH_ENV)
        if not source:
            raise RuntimeError(f"set {UBLOCK_PATH_ENV} to an unpacked uBlock Origin")
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.addCleanup(release_tree_acls, self.root)
        self.addCleanup(self.assert_no_browser_left, self.root)
        self.lists = SlowListSource()
        self.addCleanup(self.lists.close)
        self.ublock = ublock_with_slow_phishing_source(
            Path(source), self.root / "ublock", self.lists.url(HELD_LIST_PATH)
        )
        self.phishing_list = self.root / "phishing-filter.txt"
        self.phishing_list.write_bytes(PHISHING_LIST)
        self.launches = 0

    async def opening_seconds(self, phishing_list: Path | None) -> list[float]:
        self.launches += 1
        profile_dir = self.root / f"profile-{self.launches}"
        self.engine.prepare_profile(profile_dir)
        driver = self.engine.browsing(
            BrowsingSettings(
                profile_dir=profile_dir,
                profile_authority_path=self.root / f"authority-{self.launches}.json",
                ignore_https_errors=False,
                disable_addons=False,
                idle_stop_seconds=0,
                addon_paths=(self.ublock,),
                phishing_list=phishing_list,
            )
        )
        await driver.start()
        seconds = []
        try:
            for index in range(TABS_AFTER_START):
                started = time.monotonic()
                with contextlib.suppress(DeadlineExpired, ProtocolError):
                    await driver.create_tab(self.lists.url(f"/tab-{index}"))
                seconds.append(time.monotonic() - started)
        finally:
            await driver.stop()
        return seconds

    async def test_tabs_opened_right_after_start_load_while_the_list_source_stalls(
        self,
    ) -> None:
        budget = tab_new_budget_seconds()
        for _ in range(LAUNCHES):
            seconds = await self.opening_seconds(self.phishing_list)
            self.assertLess(max(seconds), budget, seconds)

    async def test_uBO_holds_early_tabs_while_it_fetches_an_unshipped_list(
        self,
    ) -> None:
        seconds = await self.opening_seconds(None)

        self.assertGreater(max(seconds[1:]), tab_new_budget_seconds(), seconds)


if __name__ == "__main__":
    unittest.main()
