use std::time::Duration;

use crate::clock;
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};
use crate::suites::slice3_helpers::{
    at_ref, deadline_after, fixture_page, interactive, tab_list, text,
};

const POLL: Duration = Duration::from_millis(50);
const POP_UP_TIMEOUT: Duration = Duration::from_secs(10);
const OPENER_PAGE: &str = "shop.html";
const POP_UP_PAGE: &str = "sign-in-window.html";
const SIZED_POP_UP: &str = "320x240";
const OPENER_UNCHANGED: &str = "visibility visible, 0 changes";

fn sized_pop_up_pages() -> [(&'static str, String); 3] {
    [
        (
            OPENER_PAGE,
            format!(
                "<!doctype html><title>Shop</title><p id=\"visibility\"></p><p id=\"pop-up\">no pop-up</p><button id=\"open\" type=\"button\">Sign in with a pop-up</button><script>const visibility = document.getElementById('visibility');const status = document.getElementById('pop-up');let changes = 0;const show = () => {{ visibility.textContent = `visibility ${{document.visibilityState}}, ${{changes}} changes`; }};document.addEventListener('visibilitychange', () => {{ changes += 1; show(); }});show();const open = () => {{ const opened = window.open('{POP_UP_PAGE}', 'sign-in', 'popup,width=320,height=240'); status.textContent = 'pop-up open'; const watch = setInterval(() => {{ if (opened.closed) {{ clearInterval(watch); status.textContent = 'pop-up closed'; }} }}, 50);}};document.getElementById('open').addEventListener('click', open);if (location.hash === '#now') {{ open(); }}</script>"
            ),
        ),
        (
            POP_UP_PAGE,
            "<!doctype html><title>Sign in</title><p id=\"size\"></p><script>const size = document.getElementById('size');const show = () => { size.textContent = `inner ${innerWidth}x${innerHeight} ${window.opener ? 'with' : 'without'} opener`; };show(); addEventListener('resize', show);</script>".to_owned(),
        ),
        (
            "elsewhere.html",
            "<!doctype html><title>Elsewhere</title><p>elsewhere</p>".to_owned(),
        ),
    ]
}

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_popup_windows",
    "ClickedSizedPopUpTests",
    EngineScope::Neutral,
    Lane::Serial {
        reason: "opens a sized windowed pop-up",
    },
    &[LiveCaseSpec::new(
        "test_a_sized_pop_up_opens_its_own_window_in_its_opener_session",
        a_sized_pop_up_opens_its_own_window_in_its_opener_session,
    )],
);

fn tab_ids(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<Vec<String>> {
    Ok(tab_list(ctx, session)?
        .iter()
        .map(|tab| text(&tab["tab_id"]))
        .collect())
}

fn open_sized_pop_up(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<String> {
    let opener =
        text(&ctx.session_result(session, &["tab", "new", &ctx.pages.url(OPENER_PAGE)])?["tab_id"]);
    let content = interactive(ctx, session, None)?;
    ctx.session_result(
        session,
        &[
            "click",
            &at_ref(&content, "button \"Sign in with a pop-up\"")?,
        ],
    )?;
    Ok(opener)
}

fn wait_for_pop_up(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<String> {
    let deadline = deadline_after(POP_UP_TIMEOUT);
    let wanted = ctx.pages.url(POP_UP_PAGE);
    while clock::now() < deadline {
        for tab in tab_list(ctx, session)? {
            if tab["url"] == wanted.as_str() {
                return Ok(text(&tab["tab_id"]));
            }
        }
        clock::pause(POLL);
    }
    ctx.fail("the pop-up never entered the session's tab list")
}

fn a_sized_pop_up_opens_its_own_window_in_its_opener_session(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    for (name, source) in sized_pop_up_pages() {
        fixture_page(ctx, name, source.as_bytes())?;
    }
    ctx.with_broker(true, |ctx| {
        let owner = ctx.session_name("owner");
        let other = ctx.session_name("other");
        let other_tab = text(
            &ctx.session_result(&other, &["tab", "new", &ctx.pages.url("elsewhere.html")])?
                ["tab_id"],
        );
        let opener = open_sized_pop_up(ctx, &owner)?;
        let popup = wait_for_pop_up(ctx, &owner)?;

        ctx.session_result(
            &owner,
            &[
                "wait",
                "--text",
                &format!("inner {SIZED_POP_UP} with opener"),
                "--tab",
                &popup,
            ],
        )?;
        ctx.session_result(&owner, &["wait", "--text", OPENER_UNCHANGED, "--tab", &opener])?;
        ctx.assert_eq(vec![other_tab], tab_ids(ctx, &other)?)?;
        ctx.assert_eq(
            "not_found",
            &ctx.session_error(&other, &["get", "url", "--tab", &popup])?["code"],
        )?;

        ctx.session_result(&owner, &["tab", "close", &popup])?;
        ctx.session_result(&owner, &["wait", "--text", "pop-up closed", "--tab", &opener])?;
        ctx.session_result(&owner, &["wait", "--text", OPENER_UNCHANGED, "--tab", &opener])?;
        ctx.assert_eq(vec![opener], tab_ids(ctx, &owner)?)?;
        ctx.stop_broker()
    })
}
