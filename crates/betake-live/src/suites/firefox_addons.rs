use std::fmt;
use std::fs;
use std::time::{Duration, Instant};

use betake_adapter_protocol::TabId;
use serde_json::{Map, Value};

use crate::clock;
use crate::fixtures::parse_qs;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, Engine, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};
use crate::run::Completed;
use crate::suites::slice5_helpers::{
    AddonCase, Browse as _, FIXTURE_PATH, NON_ESSENTIAL_CATEGORIES, PATCHED_FIREFOX_ISSUE,
    PHISHING_LIST, os_error,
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

pub const CLICK_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_addons",
    "FirefoxAddonClickTests",
    EngineScope::Specific {
        engines: &[Engine::FirefoxPatched],
        covered_by: PATCHED_FIREFOX_ISSUE,
    },
    Lane::Serial {
        reason: "asserts click-to-request latency bounds while both add-ons run",
    },
    &[LiveCaseSpec::new(
        "test_alternating_link_clicks_send_their_request_before_the_click_returns",
        alternating_link_clicks_send_their_request_before_the_click_returns,
    )],
);

const PAGES_PER_PROCESS: usize = 16;
const ALTERNATING_CLICKS: usize = 24;
const HOLD_BOUND: Duration = Duration::from_millis(2500);
const LATE_ARRIVAL_TIMEOUT: Duration = Duration::from_secs(10);
const ADDON_PATHS_ENV: &str = "BETAKE_ADDON_PATHS";
const PHISHING_LIST_ENV: &str = "BETAKE_UBLOCK_PHISHING_LIST";
const ADDON_PATH_SEPARATOR: &str = ":";
const ALTERNATING_PAGES: [AlternatingPage; 2] = [
    AlternatingPage {
        path: "/page-a",
        title: "page a",
        link: "to page b",
    },
    AlternatingPage {
        path: "/page-b",
        title: "page b",
        link: "to page a",
    },
];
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

struct AlternatingPage {
    path: &'static str,
    title: &'static str,
    link: &'static str,
}

impl AlternatingPage {
    fn other(index: usize) -> &'static Self {
        &ALTERNATING_PAGES[(index + 1) % ALTERNATING_PAGES.len()]
    }

    fn markup(&self, index: usize) -> String {
        format!(
            "<!doctype html><title>{}</title><h1>{}</h1><a href=\"{}\">{}</a>",
            self.title,
            self.title,
            Self::other(index).path,
            self.link
        )
    }
}

fn alternating_pages() -> Vec<(String, String)> {
    ALTERNATING_PAGES
        .iter()
        .enumerate()
        .map(|(index, page)| (page.path.to_owned(), page.markup(index)))
        .collect()
}

struct Click {
    index: usize,
    target: &'static str,
    began: f64,
    returned: f64,
    arrived: Option<f64>,
    landed: String,
    landed_on_target: bool,
    failure: Option<String>,
}

impl fmt::Display for Click {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let arrived = self
            .arrived
            .map_or_else(|| "never".to_owned(), |arrived| format!("{arrived:.3} s"));
        write!(
            formatter,
            "click {} to {} at {:.1} s: request {arrived}, returned {:.3} s, {}",
            self.index, self.target, self.began, self.returned, self.landed
        )?;
        match &self.failure {
            Some(failure) => write!(formatter, " <- {failure}"),
            None => Ok(()),
        }
    }
}

fn since(started: Instant, then: Instant) -> f64 {
    then.saturating_duration_since(started).as_secs_f64()
}

fn link_ref(ctx: &CaseContext<'_>, session: &str, name: &str) -> CaseOutcome<String> {
    let found = ctx.session_result(session, &["find", "role", "link", "--name", name])?;
    match found["matches"].as_array().map(Vec::as_slice) {
        Some([only]) => match only["ref"].as_str() {
            Some(reference) => Ok(reference.to_owned()),
            None => ctx.fail(format!("{only} has no ref")),
        },
        _ => ctx.fail(format!("expected 1 link named {name:?}, got {found}")),
    }
}

fn landing(completed: &Completed) -> String {
    let parsed = serde_json::from_str::<Value>(&completed.stdout);
    let suffix = if completed.stderr.trim().is_empty() {
        String::new()
    } else {
        format!(" (stderr: {})", completed.stderr.trim())
    };
    if completed.status != Some(0) {
        let detail = match parsed {
            Ok(payload) if !payload["error"].is_null() => format!("{}", payload["error"]),
            _ => completed.stdout.trim().to_owned(),
        };
        return format!("exit {:?}: {detail}{suffix}", completed.status);
    }
    let Ok(payload) = parsed else {
        return format!("unreadable: {}{}", completed.stdout, completed.stderr);
    };
    if payload["status"] != "succeeded" {
        return format!("failed: {}{suffix}", payload["error"]);
    }
    let result = &payload["result"];
    if let Some(url) = result["loading"]["url"].as_str() {
        return format!("loading: {url}");
    }
    if let Some(url) = result["navigated"]["url"].as_str() {
        return format!("navigated: {url}");
    }
    format!("no navigation: {result}")
}

fn alternate_once(
    ctx: &CaseContext<'_>,
    case: &AddonCase,
    session: &str,
    first: Instant,
    index: usize,
) -> CaseOutcome<Click> {
    let from = &ALTERNATING_PAGES[index % ALTERNATING_PAGES.len()];
    let target = AlternatingPage::other(index).path;
    let reference = link_ref(ctx, session, from.link)?;
    let seen = case.server.count(target);
    let began = clock::now();
    let completed = ctx.cli(Some(session), &["click", &reference, "--json"])?;
    let returned = clock::now();
    if completed.status == Some(0) {
        case.server
            .wait_for_count(target, seen + 1, LATE_ARRIVAL_TIMEOUT);
    }
    let arrival = case.server.arrivals(target).get(seen).copied();
    let landed = landing(&completed);
    let expected = format!("navigated: {}", case.server.url(target));
    let landed_on_target = completed.status == Some(0) && landed == expected;
    let failure = if completed.status != Some(0) {
        Some(format!("click exited {:?}", completed.status))
    } else {
        match arrival {
            None => Some("the request never reached the server".to_owned()),
            Some(arrived) if arrived > returned => {
                Some("the request arrived after the click returned".to_owned())
            }
            Some(_) if !landed_on_target => Some("did not land on its target".to_owned()),
            Some(arrived) if arrived.saturating_duration_since(began) >= HOLD_BOUND => {
                Some(format!("held at least {:.1} s", HOLD_BOUND.as_secs_f64()))
            }
            Some(_) => None,
        }
    };
    Ok(Click {
        index,
        target,
        began: since(first, began),
        returned: since(began, returned),
        arrived: arrival.map(|arrived| since(began, arrived)),
        landed,
        landed_on_target,
        failure,
    })
}

fn alternate(ctx: &mut CaseContext<'_>, case: &AddonCase) -> CaseOutcome {
    let session = ctx.session_name("agent");
    let start = &ALTERNATING_PAGES[0];
    ctx.session_result(&session, &["tab", "new", &case.server.url(start.path)])?;
    let first = clock::now();
    let mut clicks: Vec<Click> = Vec::with_capacity(ALTERNATING_CLICKS);
    for index in 0..ALTERNATING_CLICKS {
        let click = alternate_once(ctx, case, &session, first, index);
        let landed = match click {
            Ok(click) => {
                let landed = click.landed_on_target;
                clicks.push(click);
                landed
            }
            Err(error) => {
                let shown: Vec<String> = clicks.iter().map(Click::to_string).collect();
                return Err(CaseError::Failed(format!(
                    "{error}\nafter {} clicks:\n{}",
                    clicks.len(),
                    shown.join("\n")
                )));
            }
        };
        if !landed {
            break;
        }
    }
    let failed = clicks
        .iter()
        .filter(|click| click.failure.is_some())
        .count();
    if failed == 0 && clicks.len() == ALTERNATING_CLICKS {
        return Ok(());
    }
    let shown: Vec<String> = clicks.iter().map(Click::to_string).collect();
    Err(CaseError::Failed(format!(
        "{failed} of {} alternating clicks with uBlock Origin and Consent-O-Matic failed:\n{}",
        clicks.len(),
        shown.join("\n")
    )))
}

fn alternating_link_clicks_send_their_request_before_the_click_returns(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let root = ctx.root.clone();
    let case = AddonCase::serving(&root, alternating_pages())?;
    let phishing_list = root.join("phishing-filter.txt");
    fs::write(&phishing_list, PHISHING_LIST).map_err(os_error)?;
    ctx.broker(true)?;
    let environ = &mut ctx.running_broker()?.environ;
    environ.insert(
        ADDON_PATHS_ENV.into(),
        case.addon_path_texts().join(ADDON_PATH_SEPARATOR),
    );
    environ.insert(
        PHISHING_LIST_ENV.into(),
        phishing_list.display().to_string(),
    );
    let before = case.addon_starts();
    ctx.start_broker()?;
    let clicked = case
        .assert_addons_started(ctx, before)
        .and_then(|()| alternate(ctx, &case));
    let stopped = ctx.stop_broker();
    clicked?;
    stopped
}
