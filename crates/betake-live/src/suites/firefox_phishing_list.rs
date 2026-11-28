use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::Value;

use crate::engine::BrowsingSettings;
use crate::fixtures::parse_qs;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, Engine, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};
use crate::suites::slice5_helpers::{
    Browse as _, PATCHED_FIREFOX_ISSUE, PHISHING_LIST_KEY, PHISHING_LIST_PATH, RecordingServer,
    instrumented_ublock, json_error, ublock_source,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_phishing_list",
    "PhishingListTests",
    EngineScope::Specific {
        engines: &[Engine::FirefoxPatched],
        covered_by: PATCHED_FIREFOX_ISSUE,
    },
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_uBO_selects_the_phishing_list_on_top_of_its_shipped_defaults",
        ubo_selects_the_phishing_list_on_top_of_its_shipped_defaults,
    )],
);

const STARTUP_TIMEOUT: Duration = Duration::from_secs(240);
const LISTS_REPORT: &str = "/addon/lists";
const LOOPBACK_PAGE: &str = "/page";

fn lists_report(path: &str) -> CaseOutcome<BTreeMap<String, Value>> {
    let query = path
        .split_once('?')
        .map(|(_, query)| query)
        .unwrap_or_default();
    let mut report = BTreeMap::new();
    for (name, value) in parse_qs(query) {
        if report.contains_key(&name) {
            continue;
        }
        let parsed: Value = serde_json::from_str(&value).map_err(json_error)?;
        report.insert(name, parsed);
    }
    Ok(report)
}

fn listed(report: &BTreeMap<String, Value>, name: &str) -> CaseOutcome<Vec<Value>> {
    report
        .get(name)
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(|| CaseError::error("KeyError", format!("'{name}'")))
}

fn sorted(mut values: Vec<Value>) -> Vec<Value> {
    values.sort_by_key(Value::to_string);
    values
}

fn ubo_selects_the_phishing_list_on_top_of_its_shipped_defaults(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let source = ublock_source()?;
    let root = ctx.root.clone();
    let mut server = RecordingServer::start()?;
    let ublock = instrumented_ublock(&source, &root.join("ublock"), &server.origin())?;
    let settings = BrowsingSettings {
        disable_addons: false,
        idle_stop_seconds: 0.0,
        addon_paths: vec![ublock],
        ..BrowsingSettings::new(root.join("profile"), root.join("profile-authority.json"))
    };
    let adapter = ctx.engine.browsing(&settings)?;
    let checked = (|| -> CaseOutcome {
        let mut driver = ctx.started(Some(adapter))?;
        driver.create_tab(Some(&server.url(LOOPBACK_PAGE)), None)?;
        ctx.assert_true(
            server.wait_for_count(LISTS_REPORT, 1, STARTUP_TIMEOUT),
            "uBO reported no lists",
        )?;
        let reports = server.requests(LISTS_REPORT);
        let [path] = reports.as_slice() else {
            return Err(CaseError::error(
                "ValueError",
                format!("expected 1 lists report, got {}", reports.len()),
            ));
        };
        let report = lists_report(path)?;
        let defaults = listed(&report, "defaults")?;
        let phishing = Value::from(PHISHING_LIST_KEY);
        ctx.assert_false(
            defaults.contains(&phishing),
            &format!("'{PHISHING_LIST_KEY}' unexpectedly found in the defaults"),
        )?;
        let mut expected = defaults;
        expected.push(phishing);
        ctx.assert_eq(sorted(expected), sorted(listed(&report, "selected")?))?;
        ctx.assert_eq(Vec::<Value>::new(), listed(&report, "changed")?)?;
        ctx.assert_true(
            server.wait_for_count(PHISHING_LIST_PATH, 1, STARTUP_TIMEOUT),
            "uBO did not load the phishing list from loopback",
        )?;
        ctx.assert_eq(1, server.count(LOOPBACK_PAGE))
    })();
    server.close();
    checked
}
