use serde_json::{Value, json};

use super::broker_clock::REOPENS;
use super::site_records::{cooldown_sites, loads_of_class, only};
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_challenges",
    "LiveChallengeTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_an_automatic_check_that_clears_returns_the_cleared_page",
            an_automatic_check_that_clears_returns_the_cleared_page,
        ),
        LiveCaseSpec::new(
            "test_a_check_that_reloads_its_own_address_is_journaled_as_cleared",
            a_check_that_reloads_its_own_address_is_journaled_as_cleared,
        ),
        LiveCaseSpec::new(
            "test_an_automatic_check_that_never_clears_needs_a_human",
            an_automatic_check_that_never_clears_needs_a_human,
        ),
        LiveCaseSpec::new(
            "test_a_checkbox_in_an_iframe_is_clicked_once_and_clears",
            a_checkbox_in_an_iframe_is_clicked_once_and_clears,
        ),
        LiveCaseSpec::new(
            "test_a_checkbox_that_reappears_is_not_clicked_again",
            a_checkbox_that_reappears_is_not_clicked_again,
        ),
        LiveCaseSpec::new(
            "test_a_blocked_page_fails_the_open_and_the_site_cools_down",
            a_blocked_page_fails_the_open_and_the_site_cools_down,
        ),
        LiveCaseSpec::new(
            "test_a_post_titled_with_block_wording_is_journaled_as_a_suspect",
            a_post_titled_with_block_wording_is_journaled_as_a_suspect,
        ),
        LiveCaseSpec::new(
            "test_a_puzzle_is_never_attempted_and_goes_to_the_human",
            a_puzzle_is_never_attempted_and_goes_to_the_human,
        ),
    ],
)
.weight(90.0);

pub const TURNSTILE_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_challenges",
    "LiveTurnstileTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_a_turnstile_checkbox_out_of_reach_is_clicked_on_its_widget",
            a_turnstile_checkbox_out_of_reach_is_clicked_on_its_widget,
        ),
        LiveCaseSpec::new(
            "test_a_turnstile_that_never_clears_still_needs_a_human",
            a_turnstile_that_never_clears_still_needs_a_human,
        ),
    ],
)
.weight(35.0);

fn challenge_loads(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<Vec<Value>> {
    loads_of_class(ctx, session, "challenge")
}

fn needs_a_human(kind: &str) -> String {
    format!("{kind} did not clear, needs a human; <loopback> reopens at {REOPENS}")
}

fn requested(ctx: &CaseContext<'_>, path: &str) -> usize {
    ctx.pages
        .challenge_requests()
        .iter()
        .filter(|request| *request == path)
        .count()
}

fn an_automatic_check_that_clears_returns_the_cleared_page(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_clocked_broker(|ctx, _| {
        let session = ctx.session_name("agent");

        let opened =
            ctx.session_result(&session, &["open", &ctx.pages.challenge_auto_clears_url()])?;
        ctx.assert_eq("Welcome", &opened["title"])?;
        ctx.assert_contains(
            "Welcome",
            &ctx.session_result(&session, &["read"])?.to_string(),
        )?;
        ctx.session_result(&session, &["open", &ctx.pages.index_url()])?;
        ctx.assert_eq(Vec::<String>::new(), cooldown_sites(ctx, &session)?)?;
        let load = only(ctx, &challenge_loads(ctx, &session)?)?;
        ctx.assert_eq("cleared_automatically", &load["challenge_outcome"])?;
        ctx.assert_eq("cloudflare_challenge_title", &load["rule"])
    })
}

fn a_check_that_reloads_its_own_address_is_journaled_as_cleared(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_clocked_broker(|ctx, _| {
        let session = ctx.session_name("agent");
        let cookie_clears = ctx.pages.challenge_cookie_clears_url();

        let opened = ctx.session_result(&session, &["open", &cookie_clears])?;
        ctx.assert_eq("Welcome", &opened["title"])?;
        ctx.assert_eq(&cookie_clears, &opened["final_url"])?;
        ctx.session_result(&session, &["open", &ctx.pages.index_url()])?;
        ctx.assert_eq(Vec::<String>::new(), cooldown_sites(ctx, &session)?)?;
        let load = only(ctx, &challenge_loads(ctx, &session)?)?;
        ctx.assert_eq(
            json!(["cloudflare_challenge_title", 403, "cleared_automatically"]),
            json!([load["rule"], load["http_status"], load["challenge_outcome"]]),
        )?;
        ctx.assert_eq(
            Vec::<Value>::new(),
            loads_of_class(ctx, &session, "blocked")?,
        )
    })
}

fn an_automatic_check_that_never_clears_needs_a_human(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_clocked_broker(|ctx, _| {
        let session = ctx.session_name("agent");

        let error = ctx.session_error(&session, &["open", &ctx.pages.challenge_url()])?;
        ctx.assert_eq("challenge_needs_human", &error["code"])?;
        ctx.assert_eq(needs_a_human("cloudflare automatic"), &error["detail"])?;
        let refused = ctx.session_error(&session, &["open", &ctx.pages.index_url()])?;
        ctx.assert_eq("site_cooling_down", &refused["code"])?;
        ctx.assert_eq(["<loopback>"], cooldown_sites(ctx, &session)?)?;
        let load = only(ctx, &challenge_loads(ctx, &session)?)?;
        ctx.assert_eq("unresolved", &load["challenge_outcome"])
    })
}

fn a_checkbox_in_an_iframe_is_clicked_once_and_clears(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_clocked_broker(|ctx, _| {
        let session = ctx.session_name("agent");

        let opened = ctx.session_result(
            &session,
            &["open", &ctx.pages.challenge_checkbox_clears_url()],
        )?;
        ctx.assert_eq(
            format!("{}?from=checkbox", ctx.pages.challenge_cleared_url()),
            &opened["final_url"],
        )?;
        ctx.assert_eq("Welcome", &opened["title"])?;
        ctx.assert_eq(1, requested(ctx, "/challenge/cleared?from=checkbox"))?;
        ctx.session_result(&session, &["open", &ctx.pages.index_url()])?;
        ctx.assert_eq(Vec::<String>::new(), cooldown_sites(ctx, &session)?)?;
        let load = only(ctx, &challenge_loads(ctx, &session)?)?;
        ctx.assert_eq("cleared_by_click", &load["challenge_outcome"])?;
        ctx.assert_eq("cloudflare_challenge_title", &load["rule"])
    })
}

fn a_checkbox_that_reappears_is_not_clicked_again(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_clocked_broker(|ctx, _| {
        let session = ctx.session_name("agent");

        let error = ctx.session_error(
            &session,
            &["open", &ctx.pages.challenge_checkbox_loop_url()],
        )?;
        ctx.assert_eq("challenge_needs_human", &error["code"])?;
        ctx.assert_eq(needs_a_human("cloudflare checkbox"), &error["detail"])?;
        ctx.assert_eq(1, requested(ctx, "/challenge/checkbox-loop?round=2"))?;
        ctx.assert_eq(0, requested(ctx, "/challenge/checkbox-loop?round=3"))?;
        ctx.assert_eq(["<loopback>"], cooldown_sites(ctx, &session)?)?;
        let loads = challenge_loads(ctx, &session)?;
        let Some(first) = loads.first() else {
            return ctx.fail("no challenge load was journaled");
        };
        ctx.assert_eq("unresolved", &first["challenge_outcome"])
    })
}

fn a_blocked_page_fails_the_open_and_the_site_cools_down(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_clocked_broker(|ctx, _| {
        let session = ctx.session_name("agent");

        let error = ctx.session_error(
            &session,
            &["open", &ctx.pages.challenge_ip_restricted_url()],
        )?;
        ctx.assert_eq("site_blocked", &error["code"])?;
        ctx.assert_eq(
            format!(
                "<loopback> blocked this load and offers nothing to solve; automated navigation reopens at {REOPENS}"
            ),
            &error["detail"],
        )?;
        let refused = ctx.session_error(&session, &["open", &ctx.pages.index_url()])?;
        ctx.assert_eq("site_cooling_down", &refused["code"])?;
        ctx.assert_eq(["<loopback>"], cooldown_sites(ctx, &session)?)?;
        let load = only(ctx, &loads_of_class(ctx, &session, "blocked")?)?;
        ctx.assert_eq(
            json!(["datadome_cookie_forbidden", 403]),
            json!([load["rule"], load["http_status"]]),
        )
    })
}

fn a_post_titled_with_block_wording_is_journaled_as_a_suspect(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_clocked_broker(|ctx, _| {
        let session = ctx.session_name("agent");

        let opened = ctx.session_result(
            &session,
            &["open", &ctx.pages.challenge_block_mention_url()],
        )?;
        ctx.assert_eq("Sorry, you have been blocked - Community", &opened["title"])?;
        ctx.session_result(&session, &["open", &ctx.pages.index_url()])?;
        ctx.assert_eq(Vec::<String>::new(), cooldown_sites(ctx, &session)?)?;
        ctx.assert_eq(
            Vec::<Value>::new(),
            loads_of_class(ctx, &session, "blocked")?,
        )?;
        let flagged: Vec<Value> = loads_of_class(ctx, &session, "ok")?
            .iter()
            .filter(|load| load.get("page_flags").is_some())
            .map(|load| json!([load["page_flags"], load["http_status"]]))
            .collect();
        ctx.assert_eq(json!([["cloudflare_blocked_text", 200]]), flagged)
    })
}

fn a_puzzle_is_never_attempted_and_goes_to_the_human(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_clocked_broker(|ctx, _| {
        let session = ctx.session_name("agent");

        let error = ctx.session_error(&session, &["open", &ctx.pages.challenge_puzzle_url()])?;
        ctx.assert_eq("challenge_needs_human", &error["code"])?;
        ctx.assert_eq(needs_a_human("hcaptcha puzzle"), &error["detail"])?;
        ctx.assert_eq(0, requested(ctx, "/challenge/cleared?from=puzzle"))?;
        ctx.assert_eq(["<loopback>"], cooldown_sites(ctx, &session)?)?;
        let load = only(ctx, &challenge_loads(ctx, &session)?)?;
        ctx.assert_eq(
            json!(["hcaptcha", "unresolved"]),
            json!([load["vendor"], load["challenge_outcome"]]),
        )
    })
}

fn a_turnstile_checkbox_out_of_reach_is_clicked_on_its_widget(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_clocked_broker(|ctx, _| {
        let session = ctx.session_name("agent");

        let opened = ctx.session_result(
            &session,
            &["open", &ctx.pages.challenge_turnstile_clears_url()],
        )?;
        ctx.assert_eq(
            format!("{}?from=turnstile", ctx.pages.challenge_cleared_url()),
            &opened["final_url"],
        )?;
        ctx.assert_eq("Welcome", &opened["title"])?;
        ctx.assert_eq(1, requested(ctx, "/challenge/turnstile-clicked"))?;
        ctx.session_result(&session, &["open", &ctx.pages.index_url()])?;
        ctx.assert_eq(Vec::<String>::new(), cooldown_sites(ctx, &session)?)?;
        let load = only(ctx, &challenge_loads(ctx, &session)?)?;
        ctx.assert_eq(
            json!(["cloudflare", "cleared_by_click"]),
            json!([load["vendor"], load["challenge_outcome"]]),
        )
    })
}

fn a_turnstile_that_never_clears_still_needs_a_human(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_clocked_broker(|ctx, _| {
        let session = ctx.session_name("agent");

        let error = ctx.session_error(
            &session,
            &["open", &ctx.pages.challenge_turnstile_stuck_url()],
        )?;
        ctx.assert_eq("challenge_needs_human", &error["code"])?;
        ctx.assert_eq(needs_a_human("cloudflare checkbox"), &error["detail"])?;
        ctx.assert_eq(1, requested(ctx, "/challenge/turnstile-clicked"))?;
        ctx.assert_eq(["<loopback>"], cooldown_sites(ctx, &session)?)?;
        let load = only(ctx, &challenge_loads(ctx, &session)?)?;
        ctx.assert_eq("unresolved", &load["challenge_outcome"])
    })
}
