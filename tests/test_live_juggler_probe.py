from __future__ import annotations

import json
import unittest

from tests.live_engines import engine_neutral, parallel_live
from tests.test_live_firefox_driver import (
    FirefoxCase,
    FixtureServer,
)

UNREGISTERED_PACKAGE = "betake-unregistered"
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


@parallel_live
@engine_neutral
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
