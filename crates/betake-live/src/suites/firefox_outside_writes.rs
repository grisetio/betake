use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use betake_adapter_protocol::ops;
use betake_adapter_protocol::types::LoadState;
use serde_json::Value;

use crate::adapter::LiveAdapter;
use crate::clock;
use crate::engine::find_app;
use crate::firefox_case::{DEFAULT_PROBE, FixtureServer};
use crate::process_table::process_snapshot;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, Platform,
    Quarantine,
};
use crate::suites::slice5_helpers::{
    Browse as _, changes, content_processes, exported_defaults, is_adapter_error, outside_state,
    update_directories, user_home,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_outside_writes",
    "FirefoxOutsideWritesTests",
    EngineScope::Neutral,
    Lane::Serial {
        reason: "snapshots host user home for outside writes",
    },
    &[LiveCaseSpec::new(
        "test_a_content_crash_changes_nothing_outside_betakes_state",
        a_content_crash_changes_nothing_outside_betakes_state,
    )
    .quarantined(&[Quarantine {
        issue: 579,
        platforms: &[Platform::Linux],
    }])],
);

const CRASH_URL: &str = "about:crashcontent";
const CRASH_TIMEOUT: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(200);
const HOME_SUFFIX: &str = "-home";
const LAUNCH_INSTALL_DIRECTORY: &str = "install";

fn browser_home(profile_dir: &Path) -> PathBuf {
    let name = profile_dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    profile_dir.with_file_name(format!("{name}{HOME_SUFFIX}"))
}

fn running_content(browser_pid: i32) -> CaseOutcome<BTreeSet<i32>> {
    Ok(content_processes(browser_pid, &process_snapshot()?))
}

fn crash_a_content_process(
    ctx: &CaseContext<'_>,
    driver: &mut LiveAdapter,
    url: &str,
) -> CaseOutcome {
    let browser_pid = driver
        .browser_pid()
        .ok_or_else(|| CaseError::Failed("the browser has no pid".into()))?;
    let tab = driver.create_tab(Some(url), None)?.tab_id;
    let mut seen = running_content(browser_pid)?;
    ctx.assert_true(!seen.is_empty(), "the page runs in a content process")?;
    let navigation = driver.send(
        ops::Navigate {
            tab_id: tab,
            url: CRASH_URL.to_owned(),
            wait_until: LoadState::Domcontentloaded,
        },
        None,
    )?;
    let deadline = clock::now() + CRASH_TIMEOUT;
    loop {
        let running = running_content(browser_pid)?;
        if !seen.is_subset(&running) {
            break;
        }
        ctx.assert_true(clock::now() < deadline, "no content process crashed")?;
        seen.extend(running);
        clock::pause(POLL);
        driver.pump_once(Duration::ZERO)?;
    }
    driver.cancel(&navigation)?;
    match driver.await_ticket(navigation, CRASH_TIMEOUT) {
        Ok(_) => {}
        Err(error) if is_adapter_error(&error) => {}
        Err(error) => return Err(error.into()),
    }
    let reloaded = driver.create_tab(Some(url), None)?;
    ctx.assert_eq(url, reloaded.url)
}

fn config_path(config: &Value, field: &str) -> PathBuf {
    config
        .get(field)
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_default()
}

fn a_content_crash_changes_nothing_outside_betakes_state(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let config = ctx.config()?;
    let home = browser_home(&config_path(&config, "profile_dir"));
    let app = find_app(&config_path(&config, "browser_dir"))?;
    let installs = [home.join(LAUNCH_INSTALL_DIRECTORY)];
    let before = outside_state(&user_home()?, &app, &exported_defaults, &installs)?;
    let mut server = FixtureServer::new(DEFAULT_PROBE, &[])?;
    let crashed = (|| -> CaseOutcome {
        let adapter = ctx.adapter(Some(config))?;
        let mut driver = ctx.started(Some(adapter))?;
        crash_a_content_process(ctx, &mut driver, &server.url())?;
        driver.stop()?;
        Ok(())
    })();
    server.close();
    crashed?;

    let after = outside_state(&user_home()?, &app, &exported_defaults, &installs)?;
    ctx.assert_eq(Vec::<String>::new(), changes(&before, &after))?;
    let redirected = update_directories(
        &home.join("Library").join("Caches"),
        &[installs[0].as_path()],
    );
    ctx.assert_true(
        redirected.iter().any(|directory| directory.is_dir()),
        "Firefox kept its update directory in betake's state",
    )
}
