from __future__ import annotations

import json
import os
import tempfile
import unittest
from pathlib import Path
from typing import cast

from live_web.camoufox_driver import (
    AsyncCamoufoxTransport,
    CamoufoxLaunch,
    create_or_load_identity,
    executable_path,
    read_browser_build,
)
from tests.camoufox_live_support import BROWSER_DIR_ENV, SMOKE_ENV
from tests.device_probe_script import RUN_PROBE_IN_PAGE
from tests.test_camoufox_device_identity import LoopbackServer

UNREGISTERED_PACKAGE = "live-web-unregistered"
JUGGLER_WORKER_URLS = {
    "chrome": (
        "chrome://juggler/content/content/WorkerMain.js",
        "chrome://juggler/content/WorkerMain.js",
    ),
    "resource": ("resource://gre/modules/juggler/content/WorkerMain.js",),
}
UNREGISTERED_WORKER_URLS = {
    "chrome": f"chrome://{UNREGISTERED_PACKAGE}/content/content/WorkerMain.js",
    "resource": f"resource://gre/modules/{UNREGISTERED_PACKAGE}/content/WorkerMain.js",
}
WORKER_PROBE_SCRIPT = """
async () => {
  const urls = %s;
  const outcome = (url) => new Promise((resolve) => {
    let worker;
    try {
      worker = new Worker(url);
    } catch (error) {
      resolve({ constructed: false, error: error.name });
      return;
    }
    const finish = (event) => {
      worker.terminate();
      resolve({ constructed: true, event });
    };
    worker.addEventListener("error", (event) => {
      event.preventDefault();
      finish("error");
    });
    worker.addEventListener("message", () => finish("message"));
    setTimeout(() => finish("none"), 1000);
  });
  const outcomes = {};
  for (const url of urls) outcomes[url] = await outcome(url);
  return outcomes;
}
"""


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox Juggler probe tests",
)
class CamoufoxJugglerProbeTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        browser_value = os.environ.get(BROWSER_DIR_ENV)
        if browser_value is None:
            raise RuntimeError(f"set {BROWSER_DIR_ENV} to `uv run camoufox path`")
        self.browser_dir = Path(browser_value)
        self._temporary = tempfile.TemporaryDirectory()
        self.root = Path(self._temporary.name)
        self.server = LoopbackServer()

    def tearDown(self) -> None:
        self.server.close()
        self._temporary.cleanup()

    async def worker_outcomes(self, urls: list[str]) -> dict[str, object]:
        profile = self.root / "profile"
        build = read_browser_build(self.browser_dir)
        transport = AsyncCamoufoxTransport()
        context = await transport.launch(
            CamoufoxLaunch(
                executable_path=executable_path(self.browser_dir),
                user_data_dir=profile,
                identity=create_or_load_identity(profile / "identity.json"),
                firefox_version=int(build.partition(".")[0]),
                disable_addons=True,
            )
        )
        try:
            page = await context.new_page()
            await page.goto(self.server.url, wait_until="load")
            script = WORKER_PROBE_SCRIPT % json.dumps(urls)
            return cast(
                "dict[str, object]", await page.evaluate(RUN_PROBE_IN_PAGE, script)
            )
        finally:
            await transport.shutdown(context)

    async def test_juggler_worker_urls_behave_like_unregistered_ones(self) -> None:
        outcomes = await self.worker_outcomes(
            [
                url
                for scheme, juggler_urls in JUGGLER_WORKER_URLS.items()
                for url in (*juggler_urls, UNREGISTERED_WORKER_URLS[scheme])
            ]
        )

        self.assertEqual(
            {"constructed": False, "error": "SecurityError"},
            outcomes[UNREGISTERED_WORKER_URLS["chrome"]],
        )
        for scheme, juggler_urls in JUGGLER_WORKER_URLS.items():
            for url in juggler_urls:
                with self.subTest(url=url):
                    self.assertEqual(
                        outcomes[UNREGISTERED_WORKER_URLS[scheme]], outcomes[url]
                    )


if __name__ == "__main__":
    unittest.main()
