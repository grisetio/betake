use super::slice1_helpers::{single, text_of};
use crate::fixtures::{HttpServer, Response};
use crate::harness::snapshot_ref;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};

const CLOUDFLARE: &str =
    include_str!("../../../../fixtures/classifier/interstitials/cloudflare.html");
const FORBIDDEN: &str =
    include_str!("../../../../fixtures/classifier/interstitials/forbidden.html");
const INTERRUPTION: &str =
    include_str!("../../../../fixtures/classifier/interstitials/interruption.html");
const ROBOT: &str = include_str!("../../../../fixtures/classifier/interstitials/robot.html");
const LOGIN: &str = include_str!("../../../../fixtures/classifier/interstitials/login.html");
const VERIFICATION: &str =
    include_str!("../../../../fixtures/classifier/interstitials/verification.html");
const ARTICLE: &str = include_str!("../../../../fixtures/classifier/interstitials/article.html");
const CHALLENGE: &str = "challenge_needs_human";
const BLOCKED: &str = "site_blocked";

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_interstitials",
    "LiveInterstitialTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new("test_fetch_cloudflare", |ctx| {
            fetch(ctx, Response::html(CLOUDFLARE), CHALLENGE)
        }),
        LiveCaseSpec::new("test_fetch_forbidden", |ctx| {
            fetch(ctx, Response::html(FORBIDDEN).with_status(403), BLOCKED)
        }),
        LiveCaseSpec::new("test_fetch_interruption", |ctx| {
            fetch(ctx, Response::html(INTERRUPTION), BLOCKED)
        }),
        LiveCaseSpec::new("test_fetch_robot", |ctx| {
            fetch(ctx, Response::html(ROBOT), CHALLENGE)
        }),
        LiveCaseSpec::new("test_fetch_login", |ctx| {
            fetch(ctx, Response::html(LOGIN), BLOCKED)
        }),
        LiveCaseSpec::new("test_fetch_verification", |ctx| {
            fetch(ctx, Response::html(VERIFICATION), CHALLENGE)
        }),
        LiveCaseSpec::new("test_read_forbidden", read_forbidden),
        LiveCaseSpec::new("test_read_cloudflare", |ctx| {
            read(ctx, CLOUDFLARE, CHALLENGE)
        }),
        LiveCaseSpec::new("test_read_interruption", |ctx| {
            read(ctx, INTERRUPTION, BLOCKED)
        }),
        LiveCaseSpec::new("test_read_robot", |ctx| read(ctx, ROBOT, CHALLENGE)),
        LiveCaseSpec::new("test_read_login", |ctx| read(ctx, LOGIN, BLOCKED)),
        LiveCaseSpec::new("test_read_verification", |ctx| {
            read(ctx, VERIFICATION, CHALLENGE)
        }),
        LiveCaseSpec::new(
            "test_fetch_and_read_an_article_quoting_the_prompts",
            article,
        ),
        LiveCaseSpec::new("test_a_late_gate_replaces_the_empty_page", late_gate),
        LiveCaseSpec::new(
            "test_a_login_wall_does_not_block_the_public_story",
            mixed_fetch,
        ),
    ],
);

fn serve(response: Response) -> CaseOutcome<HttpServer> {
    HttpServer::start(move |_| Some(response.clone()), None)
        .map_err(|error| CaseError::error("OSError", error))
}

fn fetch(ctx: &mut CaseContext<'_>, response: Response, code: &str) -> CaseOutcome {
    let web = serve(response)?;
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let error = ctx.session_error(&session, &["fetch", &web.url("/story")])?;
        ctx.assert_eq(code, &error["code"])
    })
}

fn read_forbidden(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let web = serve(Response::html(FORBIDDEN).with_status(403))?;
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new"])?;
        let error = ctx.session_error(&session, &["open", &web.url("/story")])?;
        ctx.assert_eq(BLOCKED, &error["code"])?;
        let error = ctx.session_error(&session, &["read"])?;
        ctx.assert_eq(BLOCKED, &error["code"])
    })
}

fn replace_body(html: &str, trigger: &str) -> String {
    format!(
        r#"<!doctype html><meta charset="utf-8">
        <body>{trigger}
        <script>function show() {{
            const page = new DOMParser().parseFromString({html:?}, "text/html");
            document.title = page.title;
            document.body.replaceWith(page.body);
        }}</script>"#
    )
}

fn late_gate(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let html = replace_body(
        VERIFICATION,
        "<script>setTimeout(() => show(), 400)</script>",
    );
    fetch(ctx, Response::html(html), CHALLENGE)
}

fn read(ctx: &mut CaseContext<'_>, html: &str, code: &str) -> CaseOutcome {
    let web = serve(Response::html(replace_body(
        html,
        r#"<button onclick="show()">Show story</button>"#,
    )))?;
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new"])?;
        ctx.session_result(&session, &["open", &web.url("/story")])?;
        let snapshot = ctx.session_result(&session, &["snapshot"])?;
        let button = snapshot_ref(&text_of(&snapshot["content"]), "Show story")?;
        ctx.session_result(&session, &["click", &format!("@{button}")])?;
        let error = ctx.session_error(&session, &["read"])?;
        ctx.assert_eq(code, &error["code"])
    })
}

fn mixed_fetch(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let web = HttpServer::start(
        |request| {
            Some(Response::html(if request.path == "/subscriber" {
                LOGIN
            } else {
                ARTICLE
            }))
        },
        None,
    )
    .map_err(|error| CaseError::error("OSError", error))?;
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let private = web.url("/subscriber");
        let public = web.url("/public");
        let result = ctx.session_result(&session, &["fetch", &private, &public])?;
        let pages = &result["pages"];
        ctx.assert_eq(BLOCKED, &pages[0]["error"]["code"])?;
        ctx.assert_no_key("content", &pages[0])?;
        ctx.assert_contains("What the notices mean", &text_of(&pages[1]["content"]))?;
        ctx.session_result(&session, &["tab", "new", &public])?;
        Ok(())
    })
}

fn article(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let web = serve(Response::html(ARTICLE))?;
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let url = web.url("/article");
        let fetched = ctx.session_result(&session, &["fetch", &url])?;
        ctx.assert_contains(
            "What the notices mean",
            &text_of(&single(&fetched["pages"])?["content"]),
        )?;
        ctx.session_result(&session, &["tab", "new"])?;
        ctx.session_result(&session, &["open", &url])?;
        let read = ctx.session_result(&session, &["read"])?;
        ctx.assert_contains("What the notices mean", &text_of(&read["content"]))
    })
}
