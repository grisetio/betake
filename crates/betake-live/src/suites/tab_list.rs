use std::time::Duration;

use serde_json::{Value, json};

use crate::clock;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};
use crate::suites::slice3_helpers::{
    at_ref, deadline_after, fixture_page, interactive, tab_list, text, truthy,
};

const PAGES: &[(&str, &str)] = &[
    (
        "home.html",
        "<html><head><title>Home</title></head><body><p>home ready</p><a href=\"landing.html\">Next page</a> <button type=\"button\" id=\"sign-in\">Sign in</button><script>document.getElementById('sign-in').addEventListener('click',()=>{window.open('signin.html','_blank');});</script></body></html>",
    ),
    (
        "landing.html",
        "<html><head><title>Landing</title></head><body><p>landing ready</p></body></html>",
    ),
    (
        "signin.html",
        "<html><head><title>Sign in</title></head><body><p>signing in</p><script>setTimeout(()=>{location.href='signed-in.html';},500);</script></body></html>",
    ),
    (
        "signed-in.html",
        "<html><head><title>Signed in</title></head><body><p>signed in</p></body></html>",
    ),
];

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_tab_list",
    "LiveTabListTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_tab_list_follows_a_click_and_a_pop_up_that_navigates_itself",
        tab_list_follows_a_click_and_a_pop_up_that_navigates_itself,
    )],
);

fn listed_current(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<Value> {
    let current = tab_list(ctx, session)?
        .into_iter()
        .find(|tab| truthy(&tab["current"]))
        .ok_or_else(|| CaseError::error("StopIteration", "no current tab"))?;
    Ok(json!([current["url"], current["title"]]))
}

fn tab_list_follows_a_click_and_a_pop_up_that_navigates_itself(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    for (name, source) in PAGES {
        fixture_page(ctx, name, source.as_bytes())?;
    }
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let opener = ctx.session_result(&session, &["tab", "new", &ctx.pages.url("home.html")])?;
        ctx.session_result(&session, &["wait", "--text", "home ready"])?;
        let content = interactive(ctx, &session, None)?;

        ctx.session_result(
            &session,
            &["click", &at_ref(&content, "button \"Sign in\"")?],
        )?;
        let deadline = deadline_after(Duration::from_secs(10));
        let mut popup = None;
        while popup.is_none() && clock::now() < deadline {
            popup = tab_list(ctx, &session)?
                .into_iter()
                .map(|tab| tab["tab_id"].clone())
                .find(|tab_id| *tab_id != opener["tab_id"]);
            clock::pause(Duration::from_millis(50));
        }
        let Some(popup) = popup else {
            return ctx.fail("unexpectedly None");
        };
        ctx.session_result(&session, &["tab", "select", &text(&popup)])?;
        ctx.session_result(&session, &["wait", "--url", "*/signed-in.html"])?;
        ctx.session_result(&session, &["wait", "--text", "signed in"])?;

        ctx.assert_eq(
            json!([
                ctx.session_result(&session, &["get", "url"])?["url"],
                "Signed in"
            ]),
            listed_current(ctx, &session)?,
        )?;
        ctx.assert_eq(
            ctx.pages.url("signed-in.html"),
            &ctx.session_result(&session, &["get", "url"])?["url"],
        )?;

        ctx.session_result(&session, &["tab", "select", &text(&opener["tab_id"])])?;
        let content = interactive(ctx, &session, None)?;
        ctx.session_result(
            &session,
            &["click", &at_ref(&content, "link \"Next page\"")?],
        )?;
        ctx.session_result(&session, &["wait", "--text", "landing ready"])?;

        ctx.assert_eq(
            json!([ctx.pages.url("landing.html"), "Landing"]),
            listed_current(ctx, &session)?,
        )?;
        ctx.assert_eq(
            ctx.pages.url("landing.html"),
            &ctx.session_result(&session, &["get", "url"])?["url"],
        )?;
        ctx.stop_broker()
    })
}
