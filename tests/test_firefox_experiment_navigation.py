from __future__ import annotations

import json
import unittest
from pathlib import Path
from typing import Final, cast

import nodejs_wheel

PARENT_JS: Final = (
    Path(__file__).resolve().parent.parent
    / "src"
    / "betake"
    / "firefox_experiment"
    / "parent.js"
)

HARNESS_JS: Final = r"""
const fs = require("node:fs");
const vm = require("node:vm");

const parentSource = fs.readFileSync(process.argv[1], "utf8");
const scenarios = JSON.parse(process.argv[2]);

function makeEvent() {
  const listeners = new Set();
  return {
    addListener(fn) { listeners.add(fn); },
    removeListener(fn) { listeners.delete(fn); },
    emit(details) {
      for (const fn of [...listeners]) {
        fn(details);
      }
    },
  };
}

function makeSandbox() {
  const navigation = {
    onBeforeNavigate: makeEvent(),
    onCommitted: makeEvent(),
    onDOMContentLoaded: makeEvent(),
    onCompleted: makeEvent(),
    onReferenceFragmentUpdated: makeEvent(),
    onHistoryStateUpdated: makeEvent(),
    onErrorOccurred: makeEvent(),
  };
  let downloadWatcher = null;
  const sandbox = {
    console,
    TextDecoder,
    TextEncoder,
    URLSearchParams,
    ExtensionAPI: class {},
    Components: {
      Exception: class {
        constructor(_msg, status) {
          this.name = status === 0x804b0014 ? "NS_BINDING_RETARGETED" : "NS_ERROR_UNKNOWN_HOST";
        }
      },
    },
    Ci: {
      nsIScriptSecurityManager: { DEFAULT_USER_CONTEXT_ID: 0 },
      nsIWebNavigation: { LOAD_FLAGS_USER_ACTIVATION: 0 },
      nsIAppStartup: { eForceQuit: 0 },
    },
    Cc: {},
    Cr: { NS_OK: 0 },
    Cu: { importGlobalProperties() {} },
    ChromeUtils: {
      defineESModuleGetters(target) {
        target.WebNavigation = navigation;
        target.setTimeout = setTimeout;
        target.clearTimeout = clearTimeout;
      },
    },
    betakeWatchDownloadStarts(cb) {
      downloadWatcher = cb;
      return () => {
        downloadWatcher = null;
      };
    },
  };
  vm.createContext(sandbox);
  vm.runInContext(parentSource, sandbox, { filename: "parent.js" });
  return {
    sandbox,
    navigation,
    triggerDownload(browserId) {
      if (downloadWatcher) downloadWatcher(browserId);
    },
  };
}

async function runScenario(scenario) {
  const { sandbox, navigation, triggerDownload } = makeSandbox();
  const browser = {
    browserId: 42,
    currentURI: { spec: scenario.initialUrl },
  };
  let resolvedAt = null;
  let rejected = null;
  let stepIndex = 0;

  const promise = sandbox
    .awaitDocument(
      browser,
      scenario.timeoutMs ?? 2000,
      () => {},
      scenario.expectedUrl === undefined ? null : scenario.expectedUrl
    )
    .then(
      () => { resolvedAt = stepIndex; },
      err => { rejected = { step: stepIndex, errorClass: err.errorClass, extra: err.extra }; }
    );

  for (const step of scenario.steps) {
    stepIndex += 1;
    if (step.currentUrl !== undefined) {
      browser.currentURI = { spec: step.currentUrl };
    }
    if (step.event === "download") {
      triggerDownload(browser.browserId);
    } else if (step.event) {
      navigation[step.event].emit({
        browser,
        frameId: step.frameId ?? 0,
        url: step.url,
        error: step.error,
      });
    }
    if (step.delayMs) {
      await new Promise(r => setTimeout(r, step.delayMs));
    } else {
      await new Promise(r => setImmediate(r));
    }
  }

  await promise;
  return {
    name: scenario.name,
    resolvedAt,
    rejected,
    finalUrl: browser.currentURI.spec,
  };
}

(async () => {
  const results = [];
  for (const scenario of scenarios) {
    results.push(await runScenario(scenario));
  }
  process.stdout.write(JSON.stringify(results));
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"""


def run_scenarios(scenarios: list[dict[str, object]]) -> list[dict[str, object]]:
    completed = nodejs_wheel.node(
        ["-e", HARNESS_JS, str(PARENT_JS), json.dumps(scenarios)],
        return_completed_process=True,
        capture_output=True,
        text=True,
    )
    if completed.returncode != 0:
        raise AssertionError(
            f"node failed ({completed.returncode}): {completed.stderr}"
        )
    return cast("list[dict[str, object]]", json.loads(completed.stdout))


class FirefoxExperimentNavigationTests(unittest.TestCase):
    def test_await_document_ignores_stale_newtab_and_blank_events(
        self,
    ) -> None:
        target = "http://127.0.0.1:52793/navigation/0"
        results = run_scenarios(
            [
                {
                    "name": "stale_newtab_completed_during_remoteness_flip",
                    "initialUrl": "about:newtab",
                    "expectedUrl": target,
                    "steps": [
                        {
                            "event": "onBeforeNavigate",
                            "url": target,
                            "currentUrl": "about:blank",
                        },
                        {
                            "event": "onCompleted",
                            "url": "about:newtab",
                            "currentUrl": "about:blank",
                        },
                        {
                            "event": "onCommitted",
                            "url": "about:blank",
                            "currentUrl": "about:blank",
                        },
                        {
                            "event": "onCommitted",
                            "url": target,
                            "currentUrl": target,
                        },
                        {
                            "event": "onCompleted",
                            "url": "about:newtab",
                            "currentUrl": target,
                        },
                        {
                            "event": "onDOMContentLoaded",
                            "url": target,
                            "currentUrl": target,
                        },
                    ],
                },
                {
                    "name": "delayed_current_uri_waits_for_location",
                    "initialUrl": "about:newtab",
                    "expectedUrl": target,
                    "steps": [
                        {
                            "event": "onBeforeNavigate",
                            "url": target,
                            "currentUrl": "about:blank",
                        },
                        {
                            "event": "onCommitted",
                            "url": target,
                            "currentUrl": "about:blank",
                        },
                        {
                            "event": "onDOMContentLoaded",
                            "url": target,
                            "currentUrl": "about:blank",
                            "delayMs": 25,
                        },
                        {
                            "currentUrl": target,
                            "delayMs": 30,
                        },
                    ],
                },
                {
                    "name": "redirect_back_to_prior_url_resolves",
                    "initialUrl": "http://127.0.0.1:52793/a",
                    "expectedUrl": "http://127.0.0.1:52793/b",
                    "steps": [
                        {
                            "event": "onBeforeNavigate",
                            "url": "http://127.0.0.1:52793/b",
                        },
                        {
                            "event": "onCommitted",
                            "url": "http://127.0.0.1:52793/a",
                            "currentUrl": "http://127.0.0.1:52793/a",
                        },
                        {
                            "event": "onDOMContentLoaded",
                            "url": "http://127.0.0.1:52793/a",
                            "currentUrl": "http://127.0.0.1:52793/a",
                        },
                    ],
                },
                {
                    "name": "bfcache_traverse_without_before_navigate",
                    "initialUrl": "http://127.0.0.1:52793/b",
                    "expectedUrl": None,
                    "steps": [
                        {
                            "event": "onCommitted",
                            "url": "http://127.0.0.1:52793/a",
                            "currentUrl": "http://127.0.0.1:52793/a",
                        },
                        {
                            "event": "onCompleted",
                            "url": "http://127.0.0.1:52793/a",
                            "currentUrl": "http://127.0.0.1:52793/a",
                        },
                    ],
                },
                {
                    "name": "explicit_about_blank_navigation",
                    "initialUrl": "http://127.0.0.1:52793/a",
                    "expectedUrl": "about:blank",
                    "steps": [
                        {"event": "onBeforeNavigate", "url": "about:blank"},
                        {
                            "event": "onCommitted",
                            "url": "about:blank",
                            "currentUrl": "about:blank",
                        },
                        {
                            "event": "onDOMContentLoaded",
                            "url": "about:blank",
                            "currentUrl": "about:blank",
                        },
                    ],
                },
                {
                    "name": "pre_commit_network_error_rejects",
                    "initialUrl": "about:newtab",
                    "expectedUrl": target,
                    "steps": [
                        {"event": "onBeforeNavigate", "url": target},
                        {
                            "event": "onErrorOccurred",
                            "url": target,
                            "error": "Error code 2152398878",
                        },
                    ],
                },
                {
                    "name": "pre_commit_download_retarget_resolves",
                    "initialUrl": "about:newtab",
                    "expectedUrl": target,
                    "steps": [
                        {"event": "onBeforeNavigate", "url": target},
                        {
                            "event": "onErrorOccurred",
                            "url": target,
                            "error": f"Error code {0x804B0014}",
                        },
                        {"event": "download"},
                    ],
                },
                {
                    "name": "pre_commit_neterror_document_rejects",
                    "initialUrl": "about:newtab",
                    "expectedUrl": target,
                    "timeoutMs": 3000,
                    "steps": [
                        {"event": "onBeforeNavigate", "url": target},
                        {
                            "event": "onDOMContentLoaded",
                            "url": "about:neterror?e=connectionFailure&u=http%3A//127.0.0.1/",
                            "currentUrl": "about:neterror?e=connectionFailure&u=http%3A//127.0.0.1/",
                        },
                    ],
                },
                {
                    "name": "direct_download_completes_without_commit",
                    "initialUrl": "about:newtab",
                    "expectedUrl": "http://127.0.0.1:52793/report.csv",
                    "timeoutMs": 300,
                    "steps": [
                        {
                            "event": "onBeforeNavigate",
                            "url": "http://127.0.0.1:52793/report.csv",
                        },
                        {
                            "event": "onCompleted",
                            "url": "http://127.0.0.1:52793/report.csv",
                            "currentUrl": "about:newtab",
                        },
                    ],
                },
            ]
        )

        by_name = {entry["name"]: entry for entry in results}
        self.assertEqual(
            by_name["stale_newtab_completed_during_remoteness_flip"]["resolvedAt"], 6
        )
        self.assertEqual(
            by_name["stale_newtab_completed_during_remoteness_flip"]["finalUrl"], target
        )
        self.assertEqual(
            by_name["delayed_current_uri_waits_for_location"]["resolvedAt"], 4
        )
        self.assertEqual(
            by_name["delayed_current_uri_waits_for_location"]["finalUrl"], target
        )
        self.assertEqual(
            by_name["redirect_back_to_prior_url_resolves"]["resolvedAt"], 3
        )
        self.assertEqual(
            by_name["bfcache_traverse_without_before_navigate"]["resolvedAt"], 2
        )
        self.assertEqual(by_name["explicit_about_blank_navigation"]["resolvedAt"], 3)
        self.assertEqual(
            by_name["pre_commit_network_error_rejects"]["rejected"],
            {
                "step": 2,
                "errorClass": "navigation_failed",
                "extra": {"status": "NS_ERROR_UNKNOWN_HOST"},
            },
        )
        self.assertEqual(
            by_name["pre_commit_download_retarget_resolves"]["resolvedAt"], 3
        )
        self.assertEqual(
            by_name["pre_commit_neterror_document_rejects"]["rejected"],
            {
                "step": 2,
                "errorClass": "navigation_failed",
                "extra": {"status": "NS_ERROR_CONNECTION_REFUSED"},
            },
        )
        self.assertEqual(
            by_name["direct_download_completes_without_commit"]["resolvedAt"], 2
        )


if __name__ == "__main__":
    unittest.main()
