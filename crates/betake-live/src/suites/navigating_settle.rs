use serde_json::{Value, json};

use super::slice1_helpers::{MoreChecks, pages_url, seconds, text_of, wrote};
use crate::clock;
use crate::harness::snapshot_ref;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};

const SETTLE_REASON: &str = "asserts settle replies finish within the change report settle time";

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_navigating_settle",
    "LiveNavigatingSettleTests",
    EngineScope::Neutral,
    Lane::Serial {
        reason: SETTLE_REASON,
    },
    &[
        LiveCaseSpec::new(
            "test_a_link_to_the_same_url_reports_the_reload_before_the_settle_budget",
            a_link_to_the_same_url_reports_the_reload_before_the_settle_budget,
        ),
        LiveCaseSpec::new(
            "test_a_link_to_another_document_reports_it_before_the_settle_budget",
            a_link_to_another_document_reports_it_before_the_settle_budget,
        ),
        LiveCaseSpec::new(
            "test_settling_after_clicks_adds_no_page_globals",
            settling_after_clicks_adds_no_page_globals,
        ),
    ],
)
.shared_broker();

pub const CACHED_HISTORY_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_navigating_settle",
    "FirefoxCachedHistoryTests",
    EngineScope::Neutral,
    Lane::Serial {
        reason: SETTLE_REASON,
    },
    &[LiveCaseSpec::new(
        "test_history_moves_into_cached_pages_keep_them_cacheable_and_reply_promptly",
        history_moves_into_cached_pages_keep_them_cacheable_and_reply_promptly,
    )],
);

const CHANGE_REPORT_SETTLE_MS: f64 = 2000.0;
const REPLY_SECONDS: f64 = CHANGE_REPORT_SETTLE_MS / 1000.0;

struct Docs {
    docs_url: String,
    other_url: String,
}

fn set_up(ctx: &CaseContext<'_>) -> CaseOutcome<Docs> {
    let docs = ctx.root.join("fixture-pages").join("docs");
    std::fs::create_dir(&docs).map_err(|error| {
        CaseError::error("FileExistsError", format!("{}: {error}", docs.display()))
    })?;
    wrote(&docs.join("index.html"), DOCS)?;
    wrote(&docs.join("other.html"), OTHER)?;
    let docs_url = pages_url(ctx, "docs/");
    let other_url = format!("{docs_url}other.html");
    Ok(Docs {
        docs_url,
        other_url,
    })
}

fn open_docs(ctx: &mut CaseContext<'_>, docs: &Docs) -> CaseOutcome<String> {
    ctx.start_broker()?;
    let session = ctx.session_name("agent");
    ctx.session_result(&session, &["tab", "new", &docs.docs_url])?;
    ctx.session_result(&session, &["wait", "--text", "shown fresh"])?;
    Ok(session)
}

fn link(ctx: &CaseContext<'_>, session: &str, name: &str) -> CaseOutcome<String> {
    let content = text_of(&ctx.session_result(session, &["snapshot", "-i"])?["content"]);
    Ok(format!(
        "@{}",
        snapshot_ref(&content, &format!("link \"{name}\""))?
    ))
}

fn timed(ctx: &CaseContext<'_>, session: &str, arguments: &[&str]) -> CaseOutcome<(Value, f64)> {
    let started = clock::now();
    let result = ctx.session_result(session, arguments)?;
    Ok((result, seconds(started)))
}

fn a_link_to_the_same_url_reports_the_reload_before_the_settle_budget(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let docs = set_up(ctx)?;
    ctx.with_broker(true, |ctx| {
        let session = open_docs(ctx, &docs)?;

        for attempt in 0..3 {
            ctx.subtest(&format!("attempt={attempt}"), |ctx| {
                let home = link(ctx, &session, "Home")?;
                let (result, elapsed) = timed(ctx, &session, &["click", &home])?;

                ctx.assert_eq(
                    json!({
                        "changed": true,
                        "navigated": {"url": docs.docs_url, "title": "Docs"},
                    }),
                    &result,
                )?;
                ctx.assert_less(elapsed, REPLY_SECONDS, "")
            });
        }
        ctx.stop_broker()
    })
}

fn a_link_to_another_document_reports_it_before_the_settle_budget(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let docs = set_up(ctx)?;
    ctx.with_broker(true, |ctx| {
        let session = open_docs(ctx, &docs)?;

        for attempt in 0..3 {
            ctx.subtest(&format!("attempt={attempt}"), |ctx| {
                ctx.session_result(&session, &["open", &docs.docs_url])?;
                let other = link(ctx, &session, "Other")?;
                let (result, elapsed) = timed(ctx, &session, &["click", &other])?;

                ctx.assert_eq(
                    json!({
                        "changed": true,
                        "navigated": {"url": docs.other_url, "title": "Other"},
                    }),
                    &result,
                )?;
                ctx.assert_less(elapsed, REPLY_SECONDS, "")
            });
        }
        ctx.stop_broker()
    })
}

fn settling_after_clicks_adds_no_page_globals(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let docs = set_up(ctx)?;
    ctx.with_broker(true, |ctx| {
        let session = open_docs(ctx, &docs)?;
        let home = link(ctx, &session, "Home")?;
        ctx.session_result(&session, &["click", &home])?;
        let content = text_of(&ctx.session_result(&session, &["snapshot", "-i"])?["content"]);
        let check = snapshot_ref(&content, "button \"Check globals\"")?;

        ctx.session_result(&session, &["click", &format!("@{check}")])?;

        ctx.session_result(&session, &["wait", "--text", "no globals added"])?;
        ctx.stop_broker()
    })
}

fn history_moves_into_cached_pages_keep_them_cacheable_and_reply_promptly(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let docs = set_up(ctx)?;
    ctx.with_broker(true, |ctx| {
        let session = open_docs(ctx, &docs)?;
        let other = link(ctx, &session, "Other")?;
        ctx.session_result(&session, &["click", &other])?;
        ctx.session_result(&session, &["wait", "--text", "shown fresh"])?;

        for (step, url) in [("back", &docs.docs_url), ("forward", &docs.other_url)] {
            ctx.subtest(&format!("step={step}"), |ctx| {
                let (_, elapsed) = timed(ctx, &session, &[step])?;

                ctx.assert_less(elapsed, REPLY_SECONDS, "")?;
                ctx.assert_eq(url, &ctx.session_result(&session, &["get", "url"])?["url"])?;
                ctx.session_result(&session, &["wait", "--text", "shown from cache"])?;
                Ok(())
            });
        }
        ctx.stop_broker()
    })
}

const DOCS: &str = r#"<html><head><title>Docs</title></head><body><h1>Docs</h1><a href="./">Home</a> <a href="other.html">Other</a><p id="shown">loading</p><p id="globals">globals unchecked</p><button type="button" id="check">Check globals</button><script>const known=new Set(Object.getOwnPropertyNames(window));addEventListener('pageshow',(event)=>{document.getElementById('shown').textContent=event.persisted?'shown from cache':'shown fresh';});document.getElementById('check').addEventListener('click',()=>{const added=Object.getOwnPropertyNames(window).filter((name)=>!known.has(name));document.getElementById('globals').textContent=added.length?'globals added '+added.join(' '):'no globals added';});</script></body></html>"#;
const OTHER: &str = r#"<html><head><title>Other</title></head><body><h1>Other</h1><a href="./">Docs</a><p id="shown">loading</p><p id="globals">globals unchecked</p><button type="button" id="check">Check globals</button><script>const known=new Set(Object.getOwnPropertyNames(window));addEventListener('pageshow',(event)=>{document.getElementById('shown').textContent=event.persisted?'shown from cache':'shown fresh';});document.getElementById('check').addEventListener('click',()=>{const added=Object.getOwnPropertyNames(window).filter((name)=>!known.has(name));document.getElementById('globals').textContent=added.length?'globals added '+added.join(' '):'no globals added';});</script></body></html>"#;
