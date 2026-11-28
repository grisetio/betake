use serde_json::{Value, json};

use crate::firefox_case::FixtureServer;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};
use crate::suites::slice5_helpers::{Browse as _, python_dumps};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_juggler_probe",
    "FirefoxJugglerProbeTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_juggler_and_marionette_urls_behave_like_unregistered_ones",
        juggler_and_marionette_urls_behave_like_unregistered_ones,
    )],
);

const UNREGISTERED_PACKAGE: &str = "betake-unregistered";
const JUGGLER_WORKER_URLS: &[(&str, &[&str])] = &[
    (
        "chrome",
        &[
            "chrome://juggler/content/content/WorkerMain.js",
            "chrome://juggler/content/WorkerMain.js",
        ],
    ),
    (
        "resource",
        &["resource://gre/modules/juggler/content/WorkerMain.js"],
    ),
];
const MARIONETTE_WORKER_URLS: &[(&str, &[&str])] =
    &[("chrome", &["chrome://marionette/content/driver.sys.mjs"])];
const WORKER_PROBE_SCRIPT: &str = r#"
async () => {
  const urls = URLS;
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
"#;

fn unregistered_worker_url(scheme: &str) -> String {
    match scheme {
        "chrome" => format!("chrome://{UNREGISTERED_PACKAGE}/content/content/WorkerMain.js"),
        _ => format!("resource://gre/modules/{UNREGISTERED_PACKAGE}/content/WorkerMain.js"),
    }
}

fn probe_urls(groups: &[&[(&str, &[&str])]]) -> Vec<String> {
    groups
        .iter()
        .flat_map(|group| group.iter())
        .flat_map(|(scheme, urls)| {
            urls.iter()
                .map(|url| (*url).to_owned())
                .chain([unregistered_worker_url(scheme)])
        })
        .collect()
}

fn juggler_and_marionette_urls_behave_like_unregistered_ones(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let urls = probe_urls(&[JUGGLER_WORKER_URLS, MARIONETTE_WORKER_URLS]);
    let script = WORKER_PROBE_SCRIPT.replace("URLS", &python_dumps(&json!(urls)));
    let mut server = FixtureServer::new(&script, &[])?;
    let outcomes = probe(ctx, &server);
    server.close();
    let outcomes = outcomes?;
    if !outcomes.is_object() {
        return Err(CaseError::Failed(format!("{outcomes} is not a dict")));
    }
    for (scheme, probed) in JUGGLER_WORKER_URLS.iter().chain(MARIONETTE_WORKER_URLS) {
        let unregistered = outcomes
            .get(unregistered_worker_url(scheme))
            .cloned()
            .ok_or_else(|| CaseError::error("KeyError", unregistered_worker_url(scheme)))?;
        for url in *probed {
            ctx.subtest(&format!("url={url}"), |ctx| {
                let found = outcomes
                    .get(*url)
                    .ok_or_else(|| CaseError::error("KeyError", url))?;
                ctx.assert_eq(&unregistered, found)
            });
        }
    }
    ctx.assert_eq(
        json!({"constructed": false, "error": "SecurityError"}),
        outcomes
            .get(unregistered_worker_url("chrome"))
            .unwrap_or(&Value::Null),
    )
}

fn probe(ctx: &mut CaseContext<'_>, server: &FixtureServer) -> CaseOutcome<Value> {
    let mut driver = ctx.started(None)?;
    driver.create_tab(Some(&server.probe_url()), None)?;
    server.report()
}
