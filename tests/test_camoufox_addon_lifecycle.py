from __future__ import annotations

import asyncio
import os
import shutil
import tempfile
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from live_web.camoufox_driver import (
    AsyncCamoufoxTransport,
    CamoufoxLaunch,
    CamoufoxPage,
    create_or_load_identity,
    executable_path,
    read_browser_build,
)
from tests.camoufox_live_support import BROWSER_DIR_ENV, SMOKE_ENV

ADDON_PATH_ENV = "LIVE_WEB_CAMOUFOX_ADDON_PATH"
PAGES_PER_PROCESS = 16
NAVIGATION_TIMEOUT_MS = 20_000
STARTUP_TIMEOUT = 240.0
PROBE_SCRIPT = "live-web-probe.js"
PROBE_SCRIPT_TEMPLATE = """\
const origin = "http://127.0.0.1:%d";
const report = (phase, query) =>
  fetch(`${origin}/addon/${phase}${query}`, { cache: "no-store" }).catch(() => {});
report("start", "");
while (!self.µBlock || !self.µBlock.isReadyPromise) {
  await new Promise((resolve) => setTimeout(resolve, 50));
}
await self.µBlock.isReadyPromise;
await report("ready", `?filtering=${self.µBlock.readyToFilter === true}`);
"""
PROBE_REFERENCE = f'<script src="{PROBE_SCRIPT}" type="module"></script>\n'


class RecordingServer:
    def __init__(self) -> None:
        self._condition = threading.Condition()
        self._requests: list[str] = []
        recorder = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                with recorder._condition:
                    recorder._requests.append(self.path)
                    recorder._condition.notify_all()
                body = b"<html><body>ok</body></html>"
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, format: str, *args: object) -> None:
                pass

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    @property
    def port(self) -> int:
        return int(self._server.server_address[1])

    def url(self, path: str) -> str:
        return f"http://127.0.0.1:{self.port}{path}"

    def count(self, prefix: str) -> int:
        with self._condition:
            return sum(1 for path in self._requests if path.startswith(prefix))

    def wait_for_count(self, prefix: str, expected: int, timeout: float) -> bool:
        deadline = time.monotonic() + timeout
        with self._condition:
            while sum(1 for p in self._requests if p.startswith(prefix)) < expected:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    return False
                self._condition.wait(remaining)
            return True

    def close(self) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)


def instrumented_addon(source: Path, destination: Path, port: int) -> Path:
    shutil.copytree(source, destination, copy_function=shutil.copyfile)
    destination.chmod(0o700)
    for directory in destination.rglob("*"):
        if directory.is_dir():
            directory.chmod(0o700)
    (destination / PROBE_SCRIPT).write_text(
        PROBE_SCRIPT_TEMPLATE % port, encoding="utf-8"
    )
    background = destination / "background.html"
    markup = background.read_text(encoding="utf-8")
    background.write_text(
        markup.replace("</body>", PROBE_REFERENCE + "</body>"), encoding="utf-8"
    )
    return destination


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox add-on lifecycle test",
)
class CamoufoxAddonLifecycleTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        browser_value = os.environ.get(BROWSER_DIR_ENV)
        addon_value = os.environ.get(ADDON_PATH_ENV)
        if browser_value is None:
            raise RuntimeError(f"set {BROWSER_DIR_ENV} to `uv run camoufox path`")
        if addon_value is None:
            raise RuntimeError(f"set {ADDON_PATH_ENV} to an unpacked uBlock Origin")
        self.browser_dir = Path(browser_value)
        self._temporary = tempfile.TemporaryDirectory()
        self.root = Path(self._temporary.name)
        self.server = RecordingServer()
        self.addon_path = instrumented_addon(
            Path(addon_value), self.root / "addon", self.server.port
        )
        self.profile_dir = self.root / "profile"
        self.identity = create_or_load_identity(self.profile_dir / "identity.json")

    def tearDown(self) -> None:
        self.server.close()
        self._temporary.cleanup()

    def launch(self) -> CamoufoxLaunch:
        build = read_browser_build(self.browser_dir)
        return CamoufoxLaunch(
            executable_path=executable_path(self.browser_dir),
            user_data_dir=self.profile_dir,
            identity=self.identity,
            firefox_version=int(build.partition(".")[0]),
            addon_paths=(self.addon_path,),
        )

    async def navigate(self, page: CamoufoxPage, path: str) -> None:
        hits = self.server.count(path)
        response = await page.goto(self.server.url(path), timeout=NAVIGATION_TIMEOUT_MS)
        assert response is not None
        self.assertEqual(200, response.status, path)
        self.assertEqual(hits + 1, self.server.count(path), path)

    async def start_browser_process(self) -> tuple[AsyncCamoufoxTransport, object]:
        starts = self.server.count("/addon/start")
        ready = self.server.count("/addon/ready")
        transport = AsyncCamoufoxTransport()
        context = await transport.launch(self.launch())
        self.assertTrue(
            await asyncio.to_thread(
                self.server.wait_for_count,
                "/addon/ready",
                ready + 1,
                STARTUP_TIMEOUT,
            ),
            "uBlock Origin did not finish starting",
        )
        self.assertEqual(starts + 1, self.server.count("/addon/start"))
        self.assertEqual(
            ready + 1, self.server.count("/addon/ready?filtering=true"), "inactive"
        )
        return transport, context

    async def test_ublock_starts_once_per_browser_process_across_page_lifecycle(
        self,
    ) -> None:
        transport, context = await self.start_browser_process()
        try:
            opened: list[CamoufoxPage] = []
            for index in range(PAGES_PER_PROCESS):
                opened.append(await context.new_page())
                if index % 2 == 1:
                    await self.navigate(opened[-1], f"/navigation/{index // 2}")
            for page in opened[:-1]:
                await page.close()
            await self.navigate(opened[-1], "/navigation/after-close")
            self.assertEqual(1, self.server.count("/addon/start"))
            self.assertEqual(1, self.server.count("/addon/ready"))
        finally:
            await transport.shutdown(context)

        transport, context = await self.start_browser_process()
        try:
            page = await context.new_page()
            await self.navigate(page, "/navigation/relaunch")
            self.assertEqual(2, self.server.count("/addon/start"))
            self.assertEqual(2, self.server.count("/addon/ready"))
        finally:
            await transport.shutdown(context)


if __name__ == "__main__":
    unittest.main()
