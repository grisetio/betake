from __future__ import annotations

import asyncio
import dataclasses
import json
import tempfile
import threading
import unittest
from collections.abc import Mapping
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Self

from live_web.firefox_driver import FirefoxDriver, FirefoxDriverConfig
from live_web.launch_failures import LaunchCheckError, LaunchFailureCause
from tests.live_engines import (
    FIREFOX_BUILDS,
    BrowsingSettings,
    Engine,
    LiveEngineCase,
    firefox_config,
    release_tree_acls,
)

FIREFOX_ENGINES = (Engine.FIREFOX_PATCHED, Engine.FIREFOX_SIGNED)
REPORT_TIMEOUT_SECONDS = 30.0
INDEX = b"<!doctype html><title>Firefox driver</title><p>ready</p>"
PROBE_PAGE = """<!doctype html><title>probe</title><script>
Promise.resolve((%s)()).then(
  (value) => value,
  (error) => ({ error: String(error) })
).then((value) => fetch("/report", { method: "POST", body: JSON.stringify(value) }));
</script>"""


class FixtureServer:
    def __init__(
        self,
        probe_script: str = "async () => ({})",
        *,
        pages: Mapping[str, str] | None = None,
    ) -> None:
        self.reports: list[object] = []
        self.reported = threading.Event()
        bodies = {
            "/probe": (PROBE_PAGE % probe_script).encode("utf-8"),
            **{path: page.encode("utf-8") for path, page in (pages or {}).items()},
        }
        server = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                body = bodies.get(self.path, INDEX)
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                server.reports.append(json.loads(self.rfile.read(length)))
                server.reported.set()
                self.send_response(204)
                self.end_headers()

            def log_message(self, format: str, *args: object) -> None:
                pass

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_address[1]}/"

    @property
    def probe_url(self) -> str:
        return f"{self.url}probe"

    async def report(self) -> object:
        reported = await asyncio.to_thread(self.reported.wait, REPORT_TIMEOUT_SECONDS)
        if not reported:
            raise AssertionError("the page sent no report")
        return self.reports[-1]

    def __enter__(self) -> Self:
        return self

    def __exit__(self, *exc: object) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)


class FirefoxCase(LiveEngineCase, unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.addCleanup(release_tree_acls, self.root)
        self.addCleanup(self.assert_no_browser_left, self.root)
        self.runs = 0

    def config(self, **changes: object) -> FirefoxDriverConfig:
        self.runs += 1
        root = self.root / f"run-{self.runs}"
        config = firefox_config(
            FIREFOX_BUILDS[self.engine.name],
            self.engine.browser_dir,
            BrowsingSettings(
                profile_dir=root / "profile",
                profile_authority_path=root / "profile-authority.json",
                ignore_https_errors=False,
                disable_addons=True,
                idle_stop_seconds=0,
            ),
        )
        return dataclasses.replace(config, **changes)

    async def started(self, driver: FirefoxDriver | None = None) -> FirefoxDriver:
        driver = FirefoxDriver(self.config()) if driver is None else driver
        await driver.start()
        self.addAsyncCleanup(driver.stop)
        return driver

    async def refused_cause(self, driver: FirefoxDriver) -> LaunchFailureCause:
        with self.assertRaises(LaunchCheckError) as caught:
            await driver.start()
        self.assertIsNone(driver.browser_pid)
        return caught.exception.cause
