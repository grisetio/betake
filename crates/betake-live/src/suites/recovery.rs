use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::net::TcpListener;
use std::time::Duration;

use rustix::process::Signal;
use serde_json::{Value, json};

use super::slice2_helpers::{content, items, text};
use crate::clock;
use crate::harness::{LiveHarness, snapshot_ref};
use crate::process_table::{ProcessRecord, kill, process_snapshot};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, Platform,
    Quarantine,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_recovery",
    "LiveRecoveryTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_navigation_failures_are_typed_and_leave_the_browser_in_place",
            navigation_failures_are_typed_and_leave_the_browser_in_place,
        ),
        LiveCaseSpec::new(
            "test_select_and_check_reject_wrong_targets_without_recovery",
            select_and_check_reject_wrong_targets_without_recovery,
        )
        .quarantined(&[Quarantine {
            issue: 573,
            platforms: &[Platform::Linux],
        }]),
        LiveCaseSpec::new(
            "test_a_killed_browser_comes_back_with_each_tab_at_its_last_url",
            a_killed_browser_comes_back_with_each_tab_at_its_last_url,
        ),
        LiveCaseSpec::new(
            "test_closing_the_broker_without_a_stop_removes_the_browser_and_frees_the_profile",
            closing_the_broker_without_a_stop_removes_the_browser_and_frees_the_profile,
        ),
    ],
)
.weight(66.0);

const RESTART_DEADLINE: Duration = Duration::from_secs(90);
const RESTART_POLL: Duration = Duration::from_millis(500);

fn refused_loopback_url() -> CaseOutcome<String> {
    let probe =
        TcpListener::bind(("127.0.0.1", 0)).map_err(|error| CaseError::error("OSError", error))?;
    let port = probe
        .local_addr()
        .map_err(|error| CaseError::error("OSError", error))?
        .port();
    drop(probe);
    Ok(format!("http://127.0.0.1:{port}/"))
}

fn tab_ids(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<Vec<String>> {
    let tabs = ctx.session_result(session, &["tab", "list"])?;
    Ok(items(&tabs["tabs"])
        .iter()
        .map(|tab| text(&tab["tab_id"]))
        .collect())
}

fn navigation_failures_are_typed_and_leave_the_browser_in_place(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let failing_urls = [
        ("connection_refused", refused_loopback_url()?),
        (
            "name_not_resolved",
            "http://betake-unresolvable.invalid/".to_owned(),
        ),
    ];
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new", &ctx.pages.index_url()])?;
        let tabs = tab_ids(ctx, &session)?;
        let generation = ctx.browser_generation()?;

        for (reason, url) in &failing_urls {
            ctx.subtest(&format!("reason={reason}"), |ctx| {
                let error = ctx.session_error(&session, &["open", url])?;

                ctx.assert_eq("navigation_failed", &error["code"])?;
                ctx.assert_contains(reason, &text(&error["detail"]))?;
                ctx.assert_eq(&tabs, tab_ids(ctx, &session)?)?;
                ctx.assert_eq(generation, ctx.browser_generation()?)?;
                ctx.assert_eq("running", ctx.browser_state()?)
            });
        }

        let next_url = ctx.pages.next_url();
        ctx.session_result(&session, &["open", &next_url])?;
        ctx.assert_eq(
            json!({"url": next_url}),
            ctx.session_result(&session, &["get", "url"])?,
        )?;
        ctx.assert_eq(&tabs, tab_ids(ctx, &session)?)?;
        ctx.assert_eq(generation, ctx.browser_generation()?)?;
        ctx.stop_broker()
    })
}

fn select_and_check_reject_wrong_targets_without_recovery(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new", &ctx.pages.recovery_url()])?;
        let snapshot = content(&ctx.session_result(&session, &["snapshot", "-i"])?);
        let custom = snapshot_ref(&snapshot, "Custom choice")?;
        let native = snapshot_ref(&snapshot, "Native choice")?;
        let plain = snapshot_ref(&snapshot, "Plain button")?;
        let tabs = tab_ids(ctx, &session)?;
        let generation = ctx.browser_generation()?;

        let custom_error =
            ctx.session_error(&session, &["select", &format!("@{custom}"), "two"])?;
        let check_error = ctx.session_error(&session, &["check", &format!("@{plain}")])?;

        ctx.assert_eq("invalid_target", &custom_error["code"])?;
        ctx.assert_eq("invalid_target", &check_error["code"])?;
        ctx.assert_eq(generation, ctx.browser_generation()?)?;
        ctx.assert_eq(&tabs, tab_ids(ctx, &session)?)?;
        ctx.assert_eq("running", ctx.browser_state()?)?;

        ctx.assert_eq(
            json!({"changed": false}),
            ctx.session_result(&session, &["select", &format!("@{native}"), "two"])?,
        )?;
        ctx.session_result(&session, &["wait", "--text", "selected-two"])?;
        ctx.assert_eq(generation, ctx.browser_generation()?)?;
        ctx.stop_broker()
    })
}

pub(crate) fn profile_browser_tree(harness: &LiveHarness) -> CaseOutcome<BTreeMap<i32, String>> {
    let records: Vec<ProcessRecord> = process_snapshot()?
        .into_iter()
        .filter(|record| !record.defunct)
        .collect();
    let mut arguments = BTreeSet::new();
    arguments.insert(format!(" -profile {}", harness.profile_dir.display()));
    let resolved = std::fs::canonicalize(&harness.profile_dir)
        .unwrap_or_else(|_| std::path::absolute(&harness.profile_dir).unwrap_or_default());
    arguments.insert(format!(" -profile {}", resolved.display()));
    let mut children: BTreeMap<i32, Vec<&ProcessRecord>> = BTreeMap::new();
    for record in &records {
        children.entry(record.parent_pid).or_default().push(record);
    }
    let mut pending: Vec<&ProcessRecord> = records
        .iter()
        .filter(|record| {
            arguments.iter().any(|argument| {
                record.command.ends_with(argument.as_str())
                    || record.command.contains(&format!("{argument} "))
            })
        })
        .collect();
    let mut tree = BTreeMap::new();
    while let Some(record) = pending.pop() {
        if let Entry::Vacant(slot) = tree.entry(record.pid) {
            slot.insert(record.started.clone());
            pending.extend(children.get(&record.pid).into_iter().flatten().copied());
        }
    }
    Ok(tree)
}

fn alive(tree: &BTreeMap<i32, String>) -> CaseOutcome<BTreeSet<i32>> {
    Ok(process_snapshot()?
        .into_iter()
        .filter(|record| !record.defunct && tree.get(&record.pid) == Some(&record.started))
        .map(|record| record.pid)
        .collect())
}

fn a_killed_browser_comes_back_with_each_tab_at_its_last_url(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let index_url = ctx.pages.index_url();
        let next_url = ctx.pages.next_url();
        ctx.session_result(&session, &["open", &index_url])?;
        ctx.session_result(&session, &["tab", "new", &next_url])?;
        let listed_ids = tab_ids(ctx, &session)?;
        let generation = ctx.browser_generation()?;

        for pid in profile_browser_tree(ctx)?.into_keys() {
            kill(pid, Signal::KILL);
        }
        let deadline = clock::now() + RESTART_DEADLINE;
        while ctx.browser_generation()? == generation || ctx.browser_state()? != "running" {
            ctx.assert_true(clock::now() < deadline, "browser did not restart")?;
            clock::pause(RESTART_POLL);
        }

        let completed = ctx.cli(Some(&session), &["tab", "list", "--json"])?;
        let first: Value = serde_json::from_str(&completed.stdout)
            .map_err(|error| CaseError::error("JSONDecodeError", error))?;
        let listed = items(&first["result"]["tabs"]);
        ctx.assert_eq(
            listed_ids
                .iter()
                .map(|tab_id| json!([tab_id, false]))
                .collect::<Vec<_>>(),
            listed
                .iter()
                .map(|tab| {
                    json!([
                        tab["tab_id"],
                        tab.get("loaded").cloned().unwrap_or(Value::Bool(true))
                    ])
                })
                .collect::<Vec<_>>(),
        )?;
        let [warning] = items(&first["warnings"]) else {
            return Err(CaseError::error(
                "ValueError",
                format!("expected one warning in {}", first["warnings"]),
            ));
        };
        ctx.assert_eq("browser_restarted", &warning["code"])?;
        ctx.assert_eq(&listed_ids, &warning["tab_ids"])?;
        let read = ctx.session_result(&session, &["read"])?;
        ctx.assert_contains("next", &content(&read))?;
        ctx.assert_eq(
            json!({"url": next_url}),
            ctx.session_result(&session, &["get", "url"])?,
        )?;
        let first_tab = listed_ids.first().cloned().unwrap_or_default();
        ctx.assert_eq(
            json!({"url": index_url}),
            ctx.session_result(&session, &["get", "url", "--tab", &first_tab])?,
        )?;
        ctx.assert_eq(&listed_ids, tab_ids(ctx, &session)?)?;
        ctx.stop_broker()
    })
}

fn closing_the_broker_without_a_stop_removes_the_browser_and_frees_the_profile(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let tree = ctx.with_broker(true, |ctx| {
        let tree = profile_browser_tree(ctx)?;
        ctx.assert_true(!tree.is_empty(), "")?;
        ctx.assert_true(!alive(&tree)?.is_empty(), "")?;
        Ok(tree)
    })?;

    ctx.assert_eq(BTreeSet::<i32>::new(), alive(&tree)?)?;
    ctx.assert_eq(json!({}), profile_browser_tree(ctx)?)?;
    ctx.assert_false(
        ctx.runtime_dir
            .join("firefox-profile-authority.json")
            .exists(),
        "",
    )?;

    let second = ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let index_url = ctx.pages.index_url();
        ctx.session_result(&session, &["open", &index_url])?;
        ctx.assert_eq(
            json!({"url": index_url}),
            ctx.session_result(&session, &["get", "url"])?,
        )?;
        profile_browser_tree(ctx)
    })?;

    ctx.assert_true(!second.is_empty(), "")?;
    ctx.assert_eq(BTreeSet::<i32>::new(), alive(&second)?)?;
    let shared: BTreeSet<&i32> = second.keys().filter(|pid| tree.contains_key(pid)).collect();
    ctx.assert_eq(BTreeSet::<&i32>::new(), shared)
}
