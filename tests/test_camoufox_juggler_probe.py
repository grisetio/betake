from __future__ import annotations

import json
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
from tests.device_probe_script import RUN_PROBE_IN_PAGE
from tests.live_engines import Engine, LiveEngineCase, engine_specific
from tests.test_camoufox_device_identity import LoopbackServer
from tests.test_camoufox_firefox_driver import (
    FIREFOX_ENGINES,
    FirefoxCase,
    FixtureServer,
)

UNREGISTERED_PACKAGE = "live-web-unregistered"
JUGGLER_WORKER_URLS = {
    "chrome": (
        "chrome://juggler/content/content/WorkerMain.js",
        "chrome://juggler/content/WorkerMain.js",
    ),
    "resource": ("resource://gre/modules/juggler/content/WorkerMain.js",),
}
MARIONETTE_WORKER_URLS = {
    "chrome": ("chrome://marionette/content/driver.sys.mjs",),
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


def probe_urls(*groups: dict[str, tuple[str, ...]]) -> list[str]:
    return [
        url
        for group in groups
        for scheme, urls in group.items()
        for url in (*urls, UNREGISTERED_WORKER_URLS[scheme])
    ]


@engine_specific(
    Engine.CAMOUFOX,
    covered_by="tests.test_camoufox_juggler_probe.FirefoxJugglerProbeTests",
)
class CamoufoxJugglerProbeTests(LiveEngineCase, unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        self.browser_dir = self.engine.browser_dir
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
        outcomes = await self.worker_outcomes(probe_urls(JUGGLER_WORKER_URLS))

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


@engine_specific(
    *FIREFOX_ENGINES,
    covered_by="tests.test_camoufox_juggler_probe.CamoufoxJugglerProbeTests",
)
class FirefoxJugglerProbeTests(FirefoxCase):
    async def test_juggler_and_marionette_urls_behave_like_unregistered_ones(
        self,
    ) -> None:
        urls = probe_urls(JUGGLER_WORKER_URLS, MARIONETTE_WORKER_URLS)
        with FixtureServer(WORKER_PROBE_SCRIPT % json.dumps(urls)) as server:
            driver = await self.started()
            await driver.create_tab(server.probe_url)
            outcomes = await server.report()

        assert isinstance(outcomes, dict)
        for scheme, probed in (
            *JUGGLER_WORKER_URLS.items(),
            *MARIONETTE_WORKER_URLS.items(),
        ):
            unregistered = outcomes[UNREGISTERED_WORKER_URLS[scheme]]
            for url in probed:
                with self.subTest(url=url):
                    self.assertEqual(unregistered, outcomes[url])
        self.assertEqual(
            {"constructed": False, "error": "SecurityError"},
            outcomes[UNREGISTERED_WORKER_URLS["chrome"]],
        )


if __name__ == "__main__":
    unittest.main()
