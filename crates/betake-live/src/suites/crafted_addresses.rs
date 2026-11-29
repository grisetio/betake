use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

use super::broker_clock::{CHALLENGED_AT, COOLDOWN_SECONDS};
use super::slice1_helpers::text_of;
use crate::broker::{HANG_GUARD, error_of, open_command_request, receive_message};
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_crafted_addresses",
    "LiveCraftedAddressTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_an_open_loopback_breaker_refuses_every_crafted_spelling_of_it",
        an_open_loopback_breaker_refuses_every_crafted_spelling_of_it,
    )],
)
.weight(30.0);

static REQUESTS: AtomicU64 = AtomicU64::new(0);

fn wire_rejection(ctx: &CaseContext<'_>, session: &str, url: &str) -> CaseOutcome<Value> {
    let request_id = format!("crafted-{}", REQUESTS.fetch_add(1, Ordering::SeqCst));
    let mut connection = open_command_request(
        &ctx.socket_path(),
        Some(session),
        &request_id,
        "page.open",
        json!({"url": url}),
        HANG_GUARD,
        false,
    )?;
    let rejected = receive_message(&mut connection)?;
    ctx.assert_eq_msg("error", &rejected["type"], &rejected.to_string())?;
    Ok(error_of(&rejected))
}

fn an_open_loopback_breaker_refuses_every_crafted_spelling_of_it(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let port = ctx.pages.port();
    let crafted = [
        format!("http://127.0.0.1:{port}\\@other.example/index.html"),
        format!("http://other.example@127.0.0.1:{port}/index.html"),
        format!("http://0x7f.1:{port}/index.html"),
        format!("http://2130706433:{port}/index.html"),
        format!("http://127.0.0.1:{port}\t/index.html"),
    ];
    let spellings = [
        format!("HTTP://LOCALHOST:{port}/index.html"),
        format!("http://localhost.:{port}/index.html"),
        format!("http://[::1]:{port}/index.html"),
        format!("http://127.0.0.1:{port}/index.html#again"),
    ];
    ctx.with_clocked_broker(|ctx, ticker| {
        let session = ctx.session_name("agent");

        let unresolved = ctx.session_error(&session, &["open", &ctx.pages.challenge_url()])?;
        ctx.assert_eq("challenge_needs_human", &unresolved["code"])?;
        let before = ctx.session_result(&session, &["get", "url"])?;

        for url in &crafted {
            ctx.subtest(&format!("url={url:?}"), |ctx| {
                let error = wire_rejection(ctx, &session, url)?;
                ctx.assert_eq("protocol_violation", &error["code"])?;
                ctx.assert_contains("URL refused: write", &text_of(&error["detail"]))?;
                ctx.assert_eq(Some(2), ctx.cli(Some(&session), &["open", url])?.status)
            });
        }
        for url in &spellings {
            ctx.subtest(&format!("url={url:?}"), |ctx| {
                let refused = ctx.session_error(&session, &["open", url])?;
                ctx.assert_eq("site_cooling_down", &refused["code"])
            });
        }
        ctx.assert_eq(&before, ctx.session_result(&session, &["get", "url"])?)?;

        ticker.set_wall(CHALLENGED_AT + COOLDOWN_SECONDS)?;
        ctx.session_result(
            &session,
            &["open", &format!("HTTP://127.0.0.1:{port}/index.html")],
        )?;
        ctx.assert_eq(
            json!({"url": ctx.pages.index_url()}),
            ctx.session_result(&session, &["get", "url"])?,
        )
    })
}
