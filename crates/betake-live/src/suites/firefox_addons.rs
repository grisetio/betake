use std::time::Duration;

use betake_adapter_protocol::TabId;
use serde_json::{Map, Value};

use crate::clock;
use crate::fixtures::parse_qs;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};
use crate::suites::slice5_helpers::{
    AddonCase, Browse as _, FIXTURE_PATH, NON_ESSENTIAL_CATEGORIES,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_addons",
    "FirefoxConsentTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_banner_is_rejected_and_recorded_without_agent_action",
            banner_is_rejected_and_recorded_without_agent_action,
        ),
        LiveCaseSpec::new(
            "test_no_addon_tab_or_window_after_launch_and_fixture",
            no_addon_tab_or_window_after_launch_and_fixture,
        ),
        LiveCaseSpec::new(
            "test_disabled_addons_start_neither_addon_and_leave_the_banner",
            disabled_addons_start_neither_addon_and_leave_the_banner,
        ),
    ],
);

pub const LIFECYCLE_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_addons",
    "FirefoxAddonLifecycleTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_each_addon_starts_once_per_browser_process_across_page_lifecycle",
        each_addon_starts_once_per_browser_process_across_page_lifecycle,
    )],
);

const PAGES_PER_PROCESS: usize = 16;
const CONSENT_TIMEOUT: Duration = Duration::from_secs(90);
const ONBOARDING_TIMEOUT: Duration = Duration::from_secs(30);
const DISABLED_OBSERVATION: Duration = Duration::from_secs(10);
const CENSUS_SETTLE: Duration = Duration::from_secs(1);
const CENSUS_TIMEOUT: Duration = Duration::from_secs(30);
const BANNER_STATE_EXPRESSION: &str = "() => {
  const banner = document.querySelector(\"#onetrust-banner-sdk\");
  return banner !== null && banner.offsetHeight > 0;
}";

fn categories(non_essential: bool) -> Value {
    let mut fields = Map::new();
    fields.insert("necessary".into(), Value::Bool(true));
    for category in NON_ESSENTIAL_CATEGORIES {
        fields.insert(category.into(), Value::Bool(non_essential));
    }
    Value::Object(fields)
}

fn assert_is(expected: bool, found: &Value) -> CaseOutcome {
    if *found == Value::Bool(expected) {
        return Ok(());
    }
    let shown = if expected { "True" } else { "False" };
    Err(CaseError::Failed(format!("{found} is not {shown}")))
}

fn only<T: Clone>(items: &[T], what: &str) -> CaseOutcome<T> {
    match items {
        [item] => Ok(item.clone()),
        _ => Err(CaseError::error(
            "ValueError",
            format!("expected 1 {what}, got {}", items.len()),
        )),
    }
}

fn windows(ctx: &CaseContext<'_>, case: &AddonCase) -> CaseOutcome<i64> {
    ctx.assert_true(
        case.server
            .wait_for_count("/addon/census", 1, CENSUS_TIMEOUT),
        "the add-on reported no census",
    )?;
    clock::pause(CENSUS_SETTLE);
    let census = case.server.requests("/addon/census");
    let last = census.last().cloned().unwrap_or_default();
    let query = last
        .split_once('?')
        .map(|(_, query)| query)
        .unwrap_or_default();
    let counted: Vec<String> = parse_qs(query)
        .into_iter()
        .filter(|(name, _)| name == "windows")
        .map(|(_, value)| value)
        .collect();
    only(&counted, "windows count")?
        .parse()
        .map_err(|error| CaseError::error("ValueError", error))
}

fn answered(case: &AddonCase) -> bool {
    case.server.wait_for_consent("saved", CONSENT_TIMEOUT)
}

fn banner_is_rejected_and_recorded_without_agent_action(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let case = AddonCase::new(&ctx.root.clone())?;
    let config = case.addon_config(ctx, false)?;
    let mut driver = case.launched(ctx, config)?;
    let tab = driver
        .create_tab(Some(&case.server.url(FIXTURE_PATH)), None)?
        .tab_id;
    ctx.assert_true(answered(&case), "the banner was not answered")?;
    assert_is(
        false,
        &driver.run_page_script(&tab, BANNER_STATE_EXPRESSION)?,
    )?;
    let presented = only(&case.server.consents("presented"), "presented consent")?;
    ctx.assert_eq(categories(true), &presented["categories"])?;
    let saved = only(&case.server.consents("saved"), "saved consent")?;
    ctx.assert_eq(categories(false), &saved["categories"])
}

fn no_addon_tab_or_window_after_launch_and_fixture(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let case = AddonCase::new(&ctx.root.clone())?;
    let config = case.addon_config(ctx, false)?;
    let mut driver = case.launched(ctx, config)?;
    ctx.assert_true(
        case.server
            .wait_for_count("/addon/consent-onboarding", 1, ONBOARDING_TIMEOUT),
        "the add-on did not attempt its onboarding tab",
    )?;
    ctx.assert_eq(
        ["/addon/consent-onboarding?rejected=true"],
        case.server.requests("/addon/consent-onboarding"),
    )?;
    let before = windows(ctx, &case)?;
    ctx.assert_eq(
        Vec::<String>::new(),
        case.server.requests("/addon/tab-created"),
    )?;
    ctx.assert_eq(
        Vec::<String>::new(),
        case.server.requests("/addon/window-created"),
    )?;

    driver.create_tab(Some(&case.server.url(FIXTURE_PATH)), None)?;
    ctx.assert_true(answered(&case), "False is not true")?;
    clock::pause(CENSUS_SETTLE);

    ctx.assert_eq(before + 1, windows(ctx, &case)?)?;
    ctx.assert_eq(1, case.server.count("/addon/tab-created"))?;
    ctx.assert_eq(1, case.server.count("/addon/window-created"))?;
    ctx.assert_eq(
        format!("/addon/census?tabs={}&windows={}", before + 1, before + 1),
        case.server
            .requests("/addon/census")
            .last()
            .cloned()
            .unwrap_or_default(),
    )
}

fn disabled_addons_start_neither_addon_and_leave_the_banner(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let case = AddonCase::new(&ctx.root.clone())?;
    let config = case.addon_config(ctx, true)?;
    let adapter = ctx.adapter(Some(config))?;
    let mut driver = ctx.started(Some(adapter))?;
    let tab = driver
        .create_tab(Some(&case.server.url(FIXTURE_PATH)), None)?
        .tab_id;
    clock::pause(DISABLED_OBSERVATION);
    assert_is(
        true,
        &driver.run_page_script(&tab, BANNER_STATE_EXPRESSION)?,
    )?;
    ctx.assert_eq(Vec::<String>::new(), case.server.requests("/addon/"))?;
    ctx.assert_eq(Vec::<Value>::new(), case.server.consents("saved"))?;
    ctx.assert_eq(1, case.server.consents("presented").len())
}

fn navigate(
    ctx: &CaseContext<'_>,
    case: &AddonCase,
    driver: &mut crate::adapter::LiveAdapter,
    tab_id: &TabId,
    path: &str,
) -> CaseOutcome {
    let hits = case.server.count(path);
    let tab = driver.navigate(tab_id, &case.server.url(path))?;
    ctx.assert_eq(case.server.url(path), tab.url)?;
    ctx.assert_eq_msg(hits + 1, case.server.count(path), path)
}

fn each_addon_starts_once_per_browser_process_across_page_lifecycle(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let case = AddonCase::new(&ctx.root.clone())?;
    let config = case.addon_config(ctx, false)?;
    let mut driver = case.launched(ctx, config.clone())?;
    let mut opened: Vec<TabId> = Vec::new();
    for index in 0..PAGES_PER_PROCESS {
        let tab = driver.create_tab(None, None)?.tab_id;
        opened.push(tab.clone());
        if index % 2 == 1 {
            navigate(
                ctx,
                &case,
                &mut driver,
                &tab,
                &format!("/navigation/{}", index / 2),
            )?;
        }
    }
    let Some((last, earlier)) = opened.split_last() else {
        return Err(CaseError::error("IndexError", "no tab was opened"));
    };
    for tab_id in earlier {
        driver.close_tab(tab_id)?;
    }
    navigate(ctx, &case, &mut driver, last, "/navigation/after-close")?;
    ctx.assert_eq(1, case.server.count("/addon/start"))?;
    ctx.assert_eq(1, case.server.count("/addon/ready"))?;
    ctx.assert_eq(1, case.server.count("/addon/consent-start"))?;
    driver.stop()?;

    let mut relaunched = case.launched(ctx, config)?;
    let tab = relaunched.create_tab(None, None)?.tab_id;
    navigate(ctx, &case, &mut relaunched, &tab, "/navigation/relaunch")?;
    ctx.assert_eq(2, case.server.count("/addon/start"))?;
    ctx.assert_eq(2, case.server.count("/addon/ready"))?;
    ctx.assert_eq(2, case.server.count("/addon/consent-start"))
}
