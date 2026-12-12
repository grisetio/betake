use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::broker_clock::{CHALLENGED_AT, COOLDOWN_SECONDS, REOPENS};
use super::site_records::{detection_report, page_loads};
use super::slice1_helpers::{first_where, rows, text_of};
use crate::harness::snapshot_ref;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_detection",
    "LiveDetectionTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_loopback_fixtures_are_classified_once_per_committed_document",
            |ctx| loopback_fixtures_are_classified_once_per_committed_document(ctx, false),
        ),
        LiveCaseSpec::new(
            "test_a_challenge_fixture_opens_the_breaker_and_the_next_navigation_fails_fast",
            |ctx| {
                a_challenge_fixture_opens_the_breaker_and_the_next_navigation_fails_fast(ctx, false)
            },
        ),
    ],
)
.weight(55.0);

pub const PRIVATE_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_detection",
    "LivePrivateDetectionTests",
    EngineScope::Neutral,
    Lane::Serial {
        reason: "launches a second private Firefox browser within request timeout",
    },
    &[
        LiveCaseSpec::new(
            "test_loopback_fixtures_are_classified_once_per_committed_document",
            |ctx| loopback_fixtures_are_classified_once_per_committed_document(ctx, true),
        ),
        LiveCaseSpec::new(
            "test_a_challenge_fixture_opens_the_breaker_and_the_next_navigation_fails_fast",
            |ctx| {
                a_challenge_fixture_opens_the_breaker_and_the_next_navigation_fails_fast(ctx, true)
            },
        ),
    ],
)
.weight(60.0);

fn report_row(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<Value> {
    let report = detection_report(ctx, session)?;
    let found = rows(&report["rows"]);
    ctx.assert_eq(1, found.len())?;
    Ok(found.first().cloned().unwrap_or(Value::Null))
}

fn classes(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<Value> {
    Ok(report_row(ctx, session)?["classes"].clone())
}

fn open_tab(ctx: &CaseContext<'_>, session: &str, private: bool, url: Option<&str>) -> CaseOutcome {
    let mut arguments = vec!["tab", "new"];
    if private {
        arguments.push("--private");
    }
    arguments.extend(url);
    ctx.session_result(session, &arguments)?;
    let tabs = ctx.session_result(session, &["tab", "list"])?;
    let current = first_where(rows(&tabs["tabs"]), |tab| tab["current"] == true)?;
    ctx.assert_eq(
        private,
        current
            .get("private")
            .cloned()
            .unwrap_or(Value::Bool(false)),
    )
}

fn loopback_fixtures_are_classified_once_per_committed_document(
    ctx: &mut CaseContext<'_>,
    private: bool,
) -> CaseOutcome {
    ctx.with_clocked_broker(|ctx, ticker| {
        let session = ctx.session_name("agent");

        open_tab(ctx, &session, private, Some(&ctx.pages.index_url()))?;
        ctx.assert_eq(json!({"ok": 1}), classes(ctx, &session)?)?;
        let row = report_row(ctx, &session)?;
        ctx.assert_eq("<loopback>", &row["site"])?;
        ctx.assert_eq(1, &row["loads"])?;

        let unresolved = ctx.session_error(&session, &["open", &ctx.pages.challenge_url()])?;
        ctx.assert_eq("challenge_needs_human", &unresolved["code"])?;
        ctx.assert_eq(json!({"ok": 1, "challenge": 1}), classes(ctx, &session)?)?;
        ctx.assert_eq(
            json!({"cloudflare": 1}),
            &report_row(ctx, &session)?["vendors"],
        )?;
        ticker.set_wall(CHALLENGED_AT + COOLDOWN_SECONDS)?;
        let loads = page_loads(ctx, &session)?;
        let Some(challenge) = loads.last() else {
            return ctx.fail("no page load was journaled");
        };
        ctx.assert_eq(
            json!(["challenge", "cloudflare", "cloudflare_challenge_title", 403]),
            json!([
                challenge["page_class"],
                challenge["vendor"],
                challenge["rule"],
                challenge["http_status"]
            ]),
        )?;

        ctx.session_result(&session, &["open", &ctx.pages.linker_url()])?;
        ctx.assert_eq(json!({"ok": 2, "challenge": 1}), classes(ctx, &session)?)?;
        let snapshot = ctx.session_result(&session, &["snapshot", "-i"])?;
        let link_ref = snapshot_ref(&text_of(&snapshot["content"]), "link \"Go next\"")?;
        ctx.session_result(&session, &["click", &format!("@{link_ref}")])?;
        ctx.session_result(&session, &["wait", "--text", "next"])?;
        ctx.assert_eq(
            json!({"url": ctx.pages.next_url()}),
            ctx.session_result(&session, &["get", "url"])?,
        )?;
        ctx.assert_eq(json!({"ok": 3, "challenge": 1}), classes(ctx, &session)?)?;

        ctx.session_result(&session, &["open", &ctx.pages.redirect_url()])?;
        ctx.assert_eq(
            json!({"url": ctx.pages.next_url()}),
            ctx.session_result(&session, &["get", "url"])?,
        )?;
        ctx.assert_eq(json!({"ok": 4, "challenge": 1}), classes(ctx, &session)?)?;
        ctx.assert_eq(5, &report_row(ctx, &session)?["loads"])?;
        let statuses: BTreeSet<i64> = page_loads(ctx, &session)?
            .iter()
            .map(|load| {
                load["http_status"]
                    .as_i64()
                    .ok_or_else(|| CaseError::Failed(format!("a load without a status: {load}")))
            })
            .collect::<CaseOutcome<_>>()?;
        ctx.assert_true(statuses.contains(&403), &format!("{statuses:?}"))?;
        ctx.assert_true(
            statuses.is_subset(&BTreeSet::from([200, 304, 403])),
            &format!("{statuses:?}"),
        )
    })
}

fn a_challenge_fixture_opens_the_breaker_and_the_next_navigation_fails_fast(
    ctx: &mut CaseContext<'_>,
    private: bool,
) -> CaseOutcome {
    ctx.with_clocked_broker(|ctx, ticker| {
        let session = ctx.session_name("agent");
        if private {
            open_tab(ctx, &session, private, None)?;
        }

        let unresolved = ctx.session_error(&session, &["open", &ctx.pages.challenge_url()])?;
        ctx.assert_eq("challenge_needs_human", &unresolved["code"])?;
        let refused = ctx.session_error(&session, &["open", &ctx.pages.index_url()])?;
        ctx.assert_eq("site_cooling_down", &refused["code"])?;
        ctx.assert_eq(
            format!(
                "<loopback> is cooling down after a block or challenge; automated navigation reopens at {REOPENS}"
            ),
            &refused["detail"],
        )?;
        ctx.assert_eq(
            "site_cooling_down",
            &ctx.session_error(&session, &["reload"])?["code"],
        )?;
        ctx.assert_eq(
            json!([{"site": "<loopback>", "level": 1, "reopens_at": REOPENS}]),
            &detection_report(ctx, &session)?["cooldowns"],
        )?;

        ticker.set_wall(CHALLENGED_AT + COOLDOWN_SECONDS)?;
        ctx.session_result(&session, &["open", &ctx.pages.index_url()])
            .map(drop)
    })
}
