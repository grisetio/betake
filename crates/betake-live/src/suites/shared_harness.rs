use std::collections::BTreeSet;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::{Map, Value};

use super::site_records::cooldown_sites;
use super::slice1_helpers::{listed, rows, text_of, wrote};
use crate::broker::END_SESSION_OPERATION;
use crate::process_table::{kill_browsers_launched_under, process_snapshot};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};

pub const REUSE_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_shared_harness",
    "LiveSharedBrokerReuseTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_1_starts_and_tracks_session",
            starts_and_tracks_session,
        ),
        LiveCaseSpec::new(
            "test_2_reuses_broker_and_sees_clean_dirs",
            reuses_broker_and_sees_clean_dirs,
        ),
        LiveCaseSpec::new(
            "test_3_restarts_after_unhealthy_reset",
            restarts_after_unhealthy_reset,
        ),
    ],
)
.weight(10.0)
.shared_broker();

pub const SESSION_END_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_shared_harness",
    "LiveSharedBrokerSessionEndTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new("test_1_opens_tabs", opens_tabs),
        LiveCaseSpec::new(
            "test_2_opens_a_tab_after_the_reset",
            opens_a_tab_after_the_reset,
        ),
    ],
)
.weight(8.0)
.shared_broker();

pub const PROBE_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_shared_harness",
    "LiveSharedBrokerProbeTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_1_wedges_the_browser_without_a_session",
            wedges_the_browser_without_a_session,
        ),
        LiveCaseSpec::new("test_2_runs_on_a_fresh_broker", runs_on_a_fresh_broker),
    ],
)
.weight(14.0)
.shared_broker();

pub const COOLDOWN_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_shared_harness",
    "LiveSharedBrokerCooldownTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new("test_1_trips_loopback_cooldown", trips_loopback_cooldown),
        LiveCaseSpec::new(
            "test_2_restarts_with_clean_pacing_and_opens_tab",
            restarts_with_clean_pacing_and_opens_tab,
        ),
    ],
)
.weight(13.0)
.shared_broker();

struct Seen {
    brokers: Vec<u32>,
    pages: Vec<String>,
    sessions: Vec<String>,
    tabs: Vec<String>,
}

impl Seen {
    const fn new() -> Self {
        Self {
            brokers: Vec::new(),
            pages: Vec::new(),
            sessions: Vec::new(),
            tabs: Vec::new(),
        }
    }
}

static REUSED: Mutex<Seen> = Mutex::new(Seen::new());
static ENDED: Mutex<Seen> = Mutex::new(Seen::new());
static PROBED: Mutex<Seen> = Mutex::new(Seen::new());
static COOLED: Mutex<Seen> = Mutex::new(Seen::new());

fn seen(store: &Mutex<Seen>) -> MutexGuard<'_, Seen> {
    store.lock().unwrap_or_else(PoisonError::into_inner)
}

fn broker_pid(ctx: &mut CaseContext<'_>) -> CaseOutcome<u32> {
    ctx.running_broker()?
        .pid()
        .ok_or_else(|| CaseError::Failed("the shared broker is not running".into()))
}

fn track(ctx: &mut CaseContext<'_>, store: &Mutex<Seen>) -> CaseOutcome<String> {
    let pid = broker_pid(ctx)?;
    let session = ctx.session_name("agent");
    let mut seen = seen(store);
    if !seen.brokers.contains(&pid) {
        seen.brokers.push(pid);
    }
    seen.pages.push(ctx.pages.index_url());
    seen.sessions.push(session.clone());
    Ok(session)
}

fn earlier_broker(ctx: &CaseContext<'_>, store: &Mutex<Seen>) -> CaseOutcome<u32> {
    match seen(store).brokers.as_slice() {
        [earlier] => Ok(*earlier),
        brokers => ctx.fail(format!(
            "the class's earlier cases saw brokers {brokers:?}; run the whole class"
        )),
    }
}

fn running(pid: u32) -> CaseOutcome<bool> {
    let pid = i32::try_from(pid).map_err(|error| CaseError::error("ValueError", error))?;
    Ok(process_snapshot()?
        .iter()
        .any(|record| record.pid == pid && !record.defunct))
}

fn assert_fresh_broker(ctx: &mut CaseContext<'_>, store: &Mutex<Seen>) -> CaseOutcome {
    let earlier = earlier_broker(ctx, store)?;
    let pid = broker_pid(ctx)?;
    ctx.assert_true(
        pid != earlier,
        &format!("broker {pid} is the discarded one"),
    )?;
    ctx.assert_false(
        running(earlier)?,
        &format!("the discarded broker {earlier} still runs"),
    )
}

fn kill_the_browser(ctx: &CaseContext<'_>) -> CaseOutcome {
    let killed = kill_browsers_launched_under(&ctx.root)?;
    ctx.assert_true(!killed.is_empty(), "the shared broker ran no browser")
}

fn opens_a_tab(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome {
    let index_url = ctx.pages.index_url();
    ctx.session_result(session, &["tab", "new", &index_url])?;
    let tabs = ctx.session_result(session, &["tab", "list"])?;
    ctx.assert_eq(
        [index_url],
        rows(&tabs["tabs"])
            .iter()
            .map(|tab| tab["url"].clone())
            .collect::<Vec<_>>(),
    )
}

fn starts_and_tracks_session(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    *seen(&REUSED) = Seen::new();
    ctx.with_broker(true, |ctx| {
        track(ctx, &REUSED)?;
        let downloads = ctx.data_dir.join("downloads");
        std::fs::create_dir_all(&downloads).map_err(|error| CaseError::error("OSError", error))?;
        wrote(&downloads.join("leftover.txt"), "x")?;
        let uploads = ctx.root.join("uploads");
        std::fs::create_dir_all(&uploads).map_err(|error| CaseError::error("OSError", error))?;
        wrote(&uploads.join("upload.txt"), "u")?;
        ctx.stop_broker()
    })
}

fn reuses_broker_and_sees_clean_dirs(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let earlier = earlier_broker(ctx, &REUSED)?;
        let pid = broker_pid(ctx)?;
        ctx.assert_eq(earlier, pid)?;
        let alive = ctx.running_broker()?.alive();
        ctx.assert_true(alive, "the shared broker exited")?;
        ctx.assert_eq(
            Vec::<String>::new(),
            listed(&ctx.data_dir.join("downloads"))?
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>(),
        )?;
        ctx.assert_false(ctx.root.join("uploads").exists(), "uploads survived")?;
        track(ctx, &REUSED)?;
        kill_the_browser(ctx)
    })
}

fn restarts_after_unhealthy_reset(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        assert_fresh_broker(ctx, &REUSED)?;
        track(ctx, &REUSED)?;
        let seen = seen(&REUSED);
        ctx.assert_eq(3, seen.pages.iter().collect::<BTreeSet<_>>().len())?;
        ctx.assert_eq(3, seen.sessions.iter().collect::<BTreeSet<_>>().len())
    })
}

fn tab_ids(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<Vec<String>> {
    let tabs = ctx.session_result(session, &["tab", "list"])?;
    Ok(rows(&tabs["tabs"])
        .iter()
        .map(|tab| text_of(&tab["tab_id"]))
        .collect())
}

fn opens_tabs(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    *seen(&ENDED) = Seen::new();
    ctx.with_broker(true, |ctx| {
        let session = track(ctx, &ENDED)?;
        ctx.session_result(&session, &["tab", "new", &ctx.pages.index_url()])?;
        ctx.session_result(&session, &["tab", "new", &ctx.pages.next_url()])?;
        ctx.session_result(&session, &["look"])?;
        let opened = tab_ids(ctx, &session)?;
        ctx.assert_eq(2, opened.len())?;
        seen(&ENDED).tabs = opened;
        Ok(())
    })
}

fn opens_a_tab_after_the_reset(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let earlier = earlier_broker(ctx, &ENDED)?;
        let pid = broker_pid(ctx)?;
        ctx.assert_eq(earlier, pid)?;
        let (ended, opened) = {
            let seen = seen(&ENDED);
            (
                seen.sessions.first().cloned().unwrap_or_default(),
                seen.tabs.clone(),
            )
        };
        let listed = ctx.session_result(&ended, &["tab", "list"])?;
        ctx.tell_harness(END_SESSION_OPERATION, Some(&ended), Map::new())?;
        let kept: Vec<&Value> = rows(&listed["tabs"])
            .iter()
            .filter(|tab| opened.contains(&text_of(&tab["tab_id"])) || tab["url"] != "about:blank")
            .collect();
        ctx.assert_eq(Vec::<&Value>::new(), kept)?;
        ctx.assert_true(
            rows(&listed["tabs"]).len() <= 1,
            &format!("extra blank tabs survived reset: {listed}"),
        )?;
        let session = track(ctx, &ENDED)?;
        opens_a_tab(ctx, &session)
    })
}

fn wedges_the_browser_without_a_session(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    *seen(&PROBED) = Seen::new();
    ctx.with_broker(true, |ctx| {
        let pid = broker_pid(ctx)?;
        seen(&PROBED).brokers.push(pid);
        kill_the_browser(ctx)
    })
}

fn runs_on_a_fresh_broker(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        assert_fresh_broker(ctx, &PROBED)?;
        let session = ctx.session_name("agent");
        opens_a_tab(ctx, &session)
    })
}

fn trips_loopback_cooldown(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    *seen(&COOLED) = Seen::new();
    ctx.with_broker(true, |ctx| {
        let session = track(ctx, &COOLED)?;
        let blocked = ctx.session_error(
            &session,
            &["open", &ctx.pages.challenge_ip_restricted_url()],
        )?;
        ctx.assert_eq("site_blocked", &blocked["code"])?;
        ctx.assert_eq(["<loopback>"], cooldown_sites(ctx, &session)?)
    })
}

fn restarts_with_clean_pacing_and_opens_tab(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        assert_fresh_broker(ctx, &COOLED)?;
        let session = ctx.session_name("agent");
        ctx.assert_eq(Vec::<String>::new(), cooldown_sites(ctx, &session)?)?;
        opens_a_tab(ctx, &session)
    })
}
