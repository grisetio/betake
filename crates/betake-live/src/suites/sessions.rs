use std::collections::BTreeSet;

use crate::harness::snapshot_ref;
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};
use crate::suites::slice3_helpers::{tab_list, text};

const BROWSER_TIMEOUT: &str = "120s";

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_sessions",
    "LiveSessionTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_two_sessions_open_and_read_their_own_pages_and_cannot_see_each_other",
            two_sessions_open_and_read_their_own_pages_and_cannot_see_each_other,
        ),
        LiveCaseSpec::new(
            "test_a_broker_started_without_a_browser_serves_an_agent_open",
            a_broker_started_without_a_browser_serves_an_agent_open,
        ),
    ],
);

fn tab_ids(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<BTreeSet<String>> {
    Ok(tab_list(ctx, session)?
        .iter()
        .map(|tab| text(&tab["tab_id"]))
        .collect())
}

fn two_sessions_open_and_read_their_own_pages_and_cannot_see_each_other(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let first = ctx.session_name("first");
        let second = ctx.session_name("second");

        ctx.session_result(&first, &["open", &ctx.pages.index_url()])?;
        ctx.session_result(&second, &["open", &ctx.pages.linker_url()])?;

        ctx.assert_eq(
            "Fixture Index",
            &ctx.session_result(&first, &["get", "title"])?["title"],
        )?;
        ctx.assert_eq(
            "Fixture Linker",
            &ctx.session_result(&second, &["get", "title"])?["title"],
        )?;
        let first_ids = tab_ids(ctx, &first)?;
        let second_ids = tab_ids(ctx, &second)?;
        ctx.assert_eq(1, first_ids.len())?;
        ctx.assert_eq(1, second_ids.len())?;
        ctx.assert_false(first_ids.intersection(&second_ids).next().is_some(), "")?;

        let first_tab_id = first_ids.iter().next().cloned().unwrap_or_default();
        let foreign_tab = ctx.session_error(&second, &["get", "url", "--tab", &first_tab_id])?;
        let missing_tab = ctx.session_error(&second, &["get", "url", "--tab", "tab-999"])?;
        ctx.assert_eq("not_found", &foreign_tab["code"])?;
        ctx.assert_eq(&missing_tab, &foreign_tab)?;

        let snapshot = ctx.session_result(&first, &["snapshot", "-i"])?;
        let first_ref = snapshot_ref(&text(&snapshot["content"]), "link")?;
        let foreign_ref = ctx.session_error(&second, &["click", &format!("@{first_ref}")])?;
        let missing_ref = ctx.session_error(&second, &["click", "@e999999"])?;
        ctx.assert_eq("not_found", &foreign_ref["code"])?;
        ctx.assert_eq(&missing_ref, &foreign_ref)?;

        ctx.assert_eq(
            "Fixture Index",
            &ctx.session_result(&first, &["get", "title"])?["title"],
        )?;
        ctx.assert_eq(
            "Fixture Linker",
            &ctx.session_result(&second, &["get", "title"])?["title"],
        )?;

        ctx.stop_broker()
    })
}

fn a_broker_started_without_a_browser_serves_an_agent_open(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(false, |ctx| {
        ctx.assert_eq("stopped", ctx.browser_state()?)?;

        let session = ctx.session_name("on-demand");
        ctx.session_result(
            &session,
            &["open", &ctx.pages.index_url(), "--timeout", BROWSER_TIMEOUT],
        )?;
        ctx.assert_eq(
            "Fixture Index",
            &ctx.session_result(&session, &["get", "title"])?["title"],
        )?;

        ctx.assert_eq("running", ctx.browser_state()?)?;

        ctx.stop_broker()
    })
}
