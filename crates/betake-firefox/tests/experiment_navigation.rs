#[cfg(test)]
mod experiment_navigation {
    use std::path::PathBuf;
    use std::process::Command;

    use serde_json::{Value, json};

    const HARNESS_JS: &str = r#"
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
    "#;

    const TARGET: &str = "http://127.0.0.1:52793/navigation/0";
    const NS_BINDING_RETARGETED: u32 = 0x804B_0014;

    fn parent_js() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../src/betake/firefox_experiment/parent.js")
    }

    fn run_scenarios(scenarios: &Value) -> Vec<Value> {
        let completed = Command::new("node")
            .arg("-e")
            .arg(HARNESS_JS)
            .arg(parent_js())
            .arg(scenarios.to_string())
            .output()
            .unwrap_or_else(|error| {
                panic!("node did not start: {error}; run devenv shell -- cargo nextest run --locked -p betake-firefox --test experiment_navigation")
            });
        assert!(
            completed.status.success(),
            "node failed ({}): {}",
            completed.status,
            String::from_utf8_lossy(&completed.stderr)
        );
        serde_json::from_slice(&completed.stdout).unwrap()
    }

    fn scenarios() -> Value {
        json!([
            {
                "name": "stale_newtab_completed_during_remoteness_flip",
                "initialUrl": "about:newtab",
                "expectedUrl": TARGET,
                "steps": [
                    {"event": "onBeforeNavigate", "url": TARGET, "currentUrl": "about:blank"},
                    {"event": "onCompleted", "url": "about:newtab", "currentUrl": "about:blank"},
                    {"event": "onCommitted", "url": "about:blank", "currentUrl": "about:blank"},
                    {"event": "onCommitted", "url": TARGET, "currentUrl": TARGET},
                    {"event": "onCompleted", "url": "about:newtab", "currentUrl": TARGET},
                    {"event": "onDOMContentLoaded", "url": TARGET, "currentUrl": TARGET},
                ],
            },
            {
                "name": "delayed_current_uri_waits_for_location",
                "initialUrl": "about:newtab",
                "expectedUrl": TARGET,
                "steps": [
                    {"event": "onBeforeNavigate", "url": TARGET, "currentUrl": "about:blank"},
                    {"event": "onCommitted", "url": TARGET, "currentUrl": "about:blank"},
                    {
                        "event": "onDOMContentLoaded",
                        "url": TARGET,
                        "currentUrl": "about:blank",
                        "delayMs": 25,
                    },
                    {"currentUrl": TARGET, "delayMs": 30},
                ],
            },
            {
                "name": "redirect_back_to_prior_url_resolves",
                "initialUrl": "http://127.0.0.1:52793/a",
                "expectedUrl": "http://127.0.0.1:52793/b",
                "steps": [
                    {"event": "onBeforeNavigate", "url": "http://127.0.0.1:52793/b"},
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
                "expectedUrl": null,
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
                    {"event": "onCommitted", "url": "about:blank", "currentUrl": "about:blank"},
                    {"event": "onDOMContentLoaded", "url": "about:blank", "currentUrl": "about:blank"},
                ],
            },
            {
                "name": "pre_commit_network_error_rejects",
                "initialUrl": "about:newtab",
                "expectedUrl": TARGET,
                "steps": [
                    {"event": "onBeforeNavigate", "url": TARGET},
                    {"event": "onErrorOccurred", "url": TARGET, "error": "Error code 2152398878"},
                ],
            },
            {
                "name": "pre_commit_download_retarget_resolves",
                "initialUrl": "about:newtab",
                "expectedUrl": TARGET,
                "steps": [
                    {"event": "onBeforeNavigate", "url": TARGET},
                    {
                        "event": "onErrorOccurred",
                        "url": TARGET,
                        "error": format!("Error code {NS_BINDING_RETARGETED}"),
                    },
                    {"event": "download"},
                ],
            },
            {
                "name": "pre_commit_neterror_document_rejects",
                "initialUrl": "about:newtab",
                "expectedUrl": TARGET,
                "timeoutMs": 3000,
                "steps": [
                    {"event": "onBeforeNavigate", "url": TARGET},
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
                    {"event": "onBeforeNavigate", "url": "http://127.0.0.1:52793/report.csv"},
                    {
                        "event": "onCompleted",
                        "url": "http://127.0.0.1:52793/report.csv",
                        "currentUrl": "about:newtab",
                    },
                ],
            },
        ])
    }

    #[test]
    fn await_document_ignores_stale_newtab_and_blank_events() {
        let results = run_scenarios(&scenarios());
        let by_name = |name: &str| -> &Value {
            results
                .iter()
                .find(|entry| entry["name"] == name)
                .unwrap_or_else(|| panic!("no result for {name}"))
        };
        let stale = by_name("stale_newtab_completed_during_remoteness_flip");
        assert_eq!(json!(6), stale["resolvedAt"]);
        assert_eq!(json!(TARGET), stale["finalUrl"]);
        let delayed = by_name("delayed_current_uri_waits_for_location");
        assert_eq!(json!(4), delayed["resolvedAt"]);
        assert_eq!(json!(TARGET), delayed["finalUrl"]);
        assert_eq!(
            json!(3),
            by_name("redirect_back_to_prior_url_resolves")["resolvedAt"]
        );
        assert_eq!(
            json!(2),
            by_name("bfcache_traverse_without_before_navigate")["resolvedAt"]
        );
        assert_eq!(
            json!(3),
            by_name("explicit_about_blank_navigation")["resolvedAt"]
        );
        assert_eq!(
            json!({
                "step": 2,
                "errorClass": "navigation_failed",
                "extra": {"status": "NS_ERROR_UNKNOWN_HOST"},
            }),
            by_name("pre_commit_network_error_rejects")["rejected"]
        );
        assert_eq!(
            json!(3),
            by_name("pre_commit_download_retarget_resolves")["resolvedAt"]
        );
        assert_eq!(
            json!({
                "step": 2,
                "errorClass": "navigation_failed",
                "extra": {"status": "NS_ERROR_CONNECTION_REFUSED"},
            }),
            by_name("pre_commit_neterror_document_rejects")["rejected"]
        );
        assert_eq!(
            json!(2),
            by_name("direct_download_completes_without_commit")["resolvedAt"]
        );
    }
}
