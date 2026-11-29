use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::clock;
use crate::engine::BrowsingSettings;
use crate::fixtures::{HttpServer, Request, Response};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, Engine, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
    shown,
};
use crate::suites::slice5_helpers::{
    AddonCase, Browse as _, PATCHED_FIREFOX_ISSUE, PHISHING_LIST, is_adapter_error, offline_ublock,
    os_error, ublock_source,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_ublock_startup",
    "UBlockStartupTests",
    EngineScope::Specific {
        engines: &[Engine::FirefoxPatched],
        covered_by: PATCHED_FIREFOX_ISSUE,
    },
    Lane::Serial {
        reason: "asserts tab-open latency bounds immediately after startup",
    },
    &[
        LiveCaseSpec::new(
            "test_tabs_opened_right_after_start_load_while_the_list_source_stalls",
            tabs_opened_right_after_start_load_while_the_list_source_stalls,
        ),
        LiveCaseSpec::new(
            "test_uBO_holds_early_tabs_while_it_fetches_an_unshipped_list",
            ubo_holds_early_tabs_while_it_fetches_an_unshipped_list,
        ),
        LiveCaseSpec::new(
            "test_a_full_session_of_tabs_opened_right_after_start_finishes_within_its_deadlines",
            a_full_session_of_tabs_opened_right_after_start_finishes_within_its_deadlines,
        ),
    ],
);

const LAUNCHES: usize = 5;
const TABS_AFTER_START: usize = 4;
const HELD_LIST_PATH: &str = "/phishing-filter.txt";
const HOLD: Duration = Duration::from_secs(15);
const PAGE: &str = "<!doctype html><title>tab</title><p>tab</p>";
const TAB_NEW_TIMEOUT_DEFAULT_MS: f64 = 10_000.0;
const OPEN_TIMEOUT_DEFAULT_MS: f64 = 30_000.0;
const TABS_IN_A_SESSION: usize = 8;
const ADDON_SEPARATOR: &str = ":";

fn tab_new_budget_seconds() -> f64 {
    TAB_NEW_TIMEOUT_DEFAULT_MS / 1000.0
}

fn slow_list_source(request: &Request) -> Option<Response> {
    if request.method != "GET" {
        return None;
    }
    if request.target.split('?').next() == Some(HELD_LIST_PATH) {
        clock::pause(HOLD);
        return Some(Response::new(503, "text/plain", Vec::new()));
    }
    Some(Response::new(200, "text/html; charset=utf-8", PAGE))
}

struct Startup {
    lists: HttpServer,
    ublock: PathBuf,
    phishing_list: PathBuf,
    launches: usize,
}

impl Startup {
    fn new(ctx: &CaseContext<'_>) -> CaseOutcome<Self> {
        let source = ublock_source()?;
        let lists = HttpServer::start(slow_list_source, None).map_err(os_error)?;
        let ublock = offline_ublock(
            &source,
            &ctx.root.join("ublock"),
            &format!("{}{HELD_LIST_PATH}", lists.base_url()),
        )?;
        let phishing_list = ctx.root.join("phishing-filter.txt");
        fs::write(&phishing_list, PHISHING_LIST).map_err(os_error)?;
        Ok(Self {
            lists,
            ublock,
            phishing_list,
            launches: 0,
        })
    }

    fn opening_seconds(
        &mut self,
        ctx: &mut CaseContext<'_>,
        phishing_list: Option<PathBuf>,
    ) -> CaseOutcome<Vec<f64>> {
        self.launches += 1;
        let root = ctx.root.clone();
        let settings = BrowsingSettings {
            disable_addons: false,
            idle_stop_seconds: 0.0,
            addon_paths: vec![self.ublock.clone()],
            phishing_list,
            ..BrowsingSettings::new(
                root.join(format!("profile-{}", self.launches)),
                root.join(format!("authority-{}.json", self.launches)),
            )
        };
        let adapter = ctx.engine.browsing(&settings)?;
        let mut driver = ctx.started(Some(adapter))?;
        let mut seconds = Vec::new();
        let opened = (|| -> CaseOutcome {
            for index in 0..TABS_AFTER_START {
                let started = clock::now();
                match driver.create_tab(
                    Some(&format!("{}/tab-{index}", self.lists.base_url())),
                    None,
                ) {
                    Ok(_) => {}
                    Err(error) if is_adapter_error(&error) => {}
                    Err(error) => return Err(error.into()),
                }
                seconds.push(clock::now().duration_since(started).as_secs_f64());
            }
            Ok(())
        })();
        let stopped = driver.stop();
        opened?;
        stopped?;
        Ok(seconds)
    }
}

impl Drop for Startup {
    fn drop(&mut self) {
        self.lists.close();
    }
}

fn largest(seconds: &[f64]) -> f64 {
    seconds.iter().copied().fold(f64::NEG_INFINITY, f64::max)
}

fn tabs_opened_right_after_start_load_while_the_list_source_stalls(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let mut startup = Startup::new(ctx)?;
    let budget = tab_new_budget_seconds();
    for _ in 0..LAUNCHES {
        let phishing_list = Some(startup.phishing_list.clone());
        let seconds = startup.opening_seconds(ctx, phishing_list)?;
        if largest(&seconds) >= budget {
            return Err(CaseError::Failed(format!(
                "{} not less than {budget:.1} : {}",
                largest(&seconds),
                shown(&seconds)
            )));
        }
    }
    Ok(())
}

fn ubo_holds_early_tabs_while_it_fetches_an_unshipped_list(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let mut startup = Startup::new(ctx)?;
    let seconds = startup.opening_seconds(ctx, None)?;
    let later = largest(seconds.get(1..).unwrap_or_default());
    if later <= tab_new_budget_seconds() {
        return Err(CaseError::Failed(format!(
            "{later} not greater than {:.1} : {}",
            tab_new_budget_seconds(),
            shown(&seconds)
        )));
    }
    Ok(())
}

struct Call {
    command: String,
    seconds: f64,
    budget: f64,
    status: Option<i32>,
    stderr: String,
    payload: Value,
}

impl Call {
    fn timed(
        ctx: &CaseContext<'_>,
        session: &str,
        command: &[&str],
        url: &str,
        path: &str,
        budget_ms: f64,
    ) -> CaseOutcome<Self> {
        let mut arguments = command.to_vec();
        arguments.extend([url, "--json"]);
        let started = clock::now();
        let completed = ctx.cli(Some(session), &arguments)?;
        let seconds = clock::now().duration_since(started).as_secs_f64();
        Ok(Self {
            command: format!("{} {path}", command.join(" ")),
            seconds,
            budget: budget_ms / 1000.0,
            status: completed.status,
            stderr: completed.stderr.trim().to_owned(),
            payload: serde_json::from_str(&completed.stdout).unwrap_or(Value::Null),
        })
    }

    fn succeeded(&self) -> bool {
        self.status == Some(0) && self.payload["status"] == "succeeded"
    }

    fn in_time(&self) -> bool {
        self.succeeded() && self.seconds < self.budget
    }

    fn shown(&self) -> String {
        let outcome = if self.succeeded() {
            "succeeded".to_owned()
        } else if let Some(code) = self.payload["error"]["code"].as_str() {
            code.to_owned()
        } else if !self.stderr.is_empty() {
            format!("exit {:?}: {}", self.status, self.stderr)
        } else {
            format!("exit {:?}, no result", self.status)
        };
        format!(
            "{}: {:.2}s of {:.1}s, {outcome}",
            self.command, self.seconds, self.budget
        )
    }
}

fn opened_right_after_start(
    ctx: &mut CaseContext<'_>,
    case: &AddonCase,
    phishing_list: &Path,
) -> CaseOutcome {
    let before = case.addon_starts();
    ctx.broker(true)?;
    let environ = &mut ctx.running_broker()?.environ;
    environ.insert(
        "BETAKE_ADDON_PATHS".into(),
        case.addon_path_texts().join(ADDON_SEPARATOR),
    );
    environ.insert(
        "BETAKE_UBLOCK_PHISHING_LIST".into(),
        phishing_list.display().to_string(),
    );
    ctx.start_broker()?;
    let result = (|| -> CaseOutcome {
        let session = ctx.session_name("agent");
        let mut calls = Vec::new();
        for index in 0..TABS_IN_A_SESSION {
            let path = format!("/tab-{index}");
            calls.push(Call::timed(
                ctx,
                &session,
                &["tab", "new"],
                &case.server.url(&path),
                &path,
                TAB_NEW_TIMEOUT_DEFAULT_MS,
            )?);
        }
        let tabs: Vec<(usize, String)> = calls
            .iter()
            .enumerate()
            .filter_map(|(index, call)| {
                call.payload["result"]["tab_id"]
                    .as_str()
                    .map(|tab| (index, tab.to_owned()))
            })
            .collect();
        for (index, tab) in &tabs {
            let path = format!("/open-{index}");
            calls.push(Call::timed(
                ctx,
                &session,
                &["open", "--tab", tab],
                &case.server.url(&path),
                &path,
                OPEN_TIMEOUT_DEFAULT_MS,
            )?);
        }
        let opened = calls.len() == 2 * TABS_IN_A_SESSION;
        if !opened || !calls.iter().all(Call::in_time) {
            let listed: Vec<String> = calls.iter().map(Call::shown).collect();
            return Err(CaseError::Failed(format!(
                "not every tab opened within its deadline: {}",
                listed.join("; ")
            )));
        }
        case.assert_addons_started(ctx, before)
    })();
    let stopped = ctx.stop_broker();
    result?;
    stopped
}

fn a_full_session_of_tabs_opened_right_after_start_finishes_within_its_deadlines(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let case = AddonCase::new(&ctx.root.clone())?;
    let phishing_list = ctx.root.join("phishing-filter.txt");
    fs::write(&phishing_list, PHISHING_LIST).map_err(os_error)?;
    opened_right_after_start(ctx, &case, &phishing_list)
}
