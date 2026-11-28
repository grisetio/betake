use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use betake_adapter_protocol::TabId;
use betake_adapter_protocol::types::{ErrorCode, Tab};
use rustix::process::Signal;
use serde_json::{Value, json};

use crate::adapter::{LiveAdapter, LiveAdapterError};
use crate::clock;
use crate::firefox_case::Driver;
use crate::process_table::kill;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};
use crate::suites::slice5_helpers::{
    AddonCase, Browse as _, FIXTURE_PATH, error_code, is_adapter_error, os_error, private_browser,
    real_path,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_private",
    "FirefoxPrivateBrowserTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_the_private_browser_runs_the_same_build_prefs_and_addons",
            the_private_browser_runs_the_same_build_prefs_and_addons,
        ),
        LiveCaseSpec::new(
            "test_a_failed_private_browser_leaves_the_signed_in_browser_running",
            a_failed_private_browser_leaves_the_signed_in_browser_running,
        ),
    ],
)
.weight(64.0);

const CONSENT_TIMEOUT: Duration = Duration::from_secs(90);
const RECOVERY: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(200);
const VARYING_PREFS: [&str; 1] = ["termsofuse.acceptedDate"];
const PRIVATE_IDLE_STOP_SECONDS: f64 = 1.0;
const PRIVATE_JAR: &str = "session";
const EXTENSION_ID: &str = "driver@betake.invalid";
const BROWSER_UNAVAILABLE: &str = "browser_unavailable";
const BANNER_STATE_EXPRESSION: &str = "() => {
  const banner = document.querySelector(\"#onetrust-banner-sdk\");
  return banner !== null && banner.offsetHeight > 0;
}";

fn experiment_path(profile_dir: &Path) -> PathBuf {
    profile_dir
        .join("extensions")
        .join(format!("{EXTENSION_ID}.xpi"))
}

fn tab_dropped(adapter: &mut LiveAdapter, tab_id: &TabId) -> CaseOutcome<bool> {
    match adapter.get_title(tab_id) {
        Ok(_) => Ok(false),
        Err(error) if is_adapter_error(&error) => {
            Ok(error_code(&error) == Some(ErrorCode::NotFound))
        }
        Err(error) => Err(error.into()),
    }
}

fn stable_prefs(profile: &Path) -> CaseOutcome<Vec<String>> {
    Ok(fs::read_to_string(profile.join("user.js"))
        .map_err(os_error)?
        .lines()
        .filter(|line| !VARYING_PREFS.iter().any(|name| line.contains(name)))
        .map(str::to_owned)
        .collect())
}

fn extension_names(profile: &Path) -> CaseOutcome<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(profile.join("extensions")).map_err(os_error)? {
        names.push(
            entry
                .map_err(os_error)?
                .file_name()
                .to_string_lossy()
                .into_owned(),
        );
    }
    names.sort();
    Ok(names)
}

fn browsing(ctx: &mut CaseContext<'_>, case: &AddonCase) -> CaseOutcome<(Driver, i32, PathBuf)> {
    let before = case.addon_starts();
    let config = ctx.config_with(json!({
        "addon_paths": case.addon_path_texts(),
        "disable_addons": false,
        "private_idle_stop_seconds": PRIVATE_IDLE_STOP_SECONDS,
    }))?;
    let adapter = ctx.adapter(Some(config))?;
    let browsing = ctx.started(Some(adapter))?;
    case.assert_addons_started(ctx, before)?;
    let main_pid = browsing
        .browser_pid()
        .ok_or_else(|| CaseError::Failed("the main browser has no pid".into()))?;
    let profile = browsing.profile_dir();
    Ok((browsing, main_pid, profile))
}

fn running_private_browser(browsing: &LiveAdapter) -> CaseOutcome<(i32, PathBuf)> {
    private_browser(browsing).ok_or_else(|| CaseError::Failed("no private browser runs".into()))
}

fn retried(error: &LiveAdapterError) -> bool {
    is_adapter_error(error)
        && error_code(error).is_some_and(|code| {
            code == ErrorCode::BrowserCrashed || code.as_str() == BROWSER_UNAVAILABLE
        })
}

fn private_tab(browsing: &mut LiveAdapter, url: &str) -> CaseOutcome<Tab> {
    let deadline = clock::now() + RECOVERY;
    loop {
        match browsing.create_tab(Some(url), Some(PRIVATE_JAR)) {
            Ok(tab) => return Ok(tab),
            Err(error) if retried(&error) && clock::now() <= deadline => {}
            Err(error) => return Err(error.into()),
        }
        clock::pause(POLL);
    }
}

fn the_private_browser_runs_the_same_build_prefs_and_addons(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let case = AddonCase::new(&ctx.root.clone())?;
    let (mut browsing, _, main_profile) = browsing(ctx, &case)?;
    let before = case.addon_starts();
    let tab = browsing
        .create_tab(Some(&case.server.url(FIXTURE_PATH)), Some(PRIVATE_JAR))?
        .tab_id;
    case.assert_addons_started(ctx, before)?;
    ctx.assert_true(
        case.server.wait_for_consent("saved", CONSENT_TIMEOUT),
        "the private tab's banner was not answered",
    )?;
    let banner = browsing.run_page_script(&tab, BANNER_STATE_EXPRESSION)?;
    if banner != Value::Bool(false) {
        return Err(CaseError::Failed(format!("False is not {banner}")));
    }
    let (_, profile) = running_private_browser(&browsing)?;
    let scratch = profile.parent().map(Path::to_path_buf).unwrap_or_default();
    ctx.assert_false(
        real_path(&scratch).starts_with(real_path(&ctx.root)),
        "the private profile lies under the case root",
    )?;
    ctx.assert_eq(extension_names(&main_profile)?, extension_names(&profile)?)?;
    ctx.assert_true(experiment_path(&profile).is_file(), "False is not true")?;
    ctx.assert_eq(stable_prefs(&main_profile)?, stable_prefs(&profile)?)?;
    ctx.assert_eq(
        vec!["/addon/consent-onboarding?rejected=true"; 2],
        case.server.requests("/addon/consent-onboarding"),
    )
}

fn a_failed_private_browser_leaves_the_signed_in_browser_running(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let case = AddonCase::new(&ctx.root.clone())?;
    let (mut browsing, main_pid, _) = browsing(ctx, &case)?;
    let signed_in = browsing
        .create_tab(Some(&case.server.url("/signed-in")), None)?
        .tab_id;
    let first = private_tab(&mut browsing, &case.server.url("/private"))?.tab_id;
    let (private_pid, profile) = running_private_browser(&browsing)?;
    let scratch = profile.parent().map(Path::to_path_buf).unwrap_or_default();

    kill(private_pid, Signal::KILL);
    match browsing.get_title(&first) {
        Ok(_) => return Err(CaseError::Failed("AdapterError not raised".into())),
        Err(error) if is_adapter_error(&error) => ctx.assert_eq(
            ErrorCode::BrowserCrashed.as_str(),
            error_code(&error).map(ErrorCode::as_str),
        )?,
        Err(error) => return Err(error.into()),
    }

    let deadline = clock::now() + RECOVERY;
    while !tab_dropped(&mut browsing, &first)? || scratch.exists() {
        ctx.assert_true(clock::now() < deadline, "the private tab was kept")?;
        clock::pause(POLL);
    }
    ctx.assert_eq(Some(main_pid), browsing.browser_pid())?;
    ctx.assert_eq(case.server.url("/signed-in"), browsing.get_url(&signed_in)?)?;

    let second = private_tab(&mut browsing, &case.server.url("/private"))?.tab_id;
    let (replacement, _) = running_private_browser(&browsing)?;
    ctx.assert_true(
        private_pid != replacement,
        &format!("{private_pid} == {replacement}"),
    )?;
    ctx.assert_eq(Some(main_pid), browsing.browser_pid())?;
    ctx.assert_eq(case.server.url("/private"), browsing.get_url(&second)?)
}
