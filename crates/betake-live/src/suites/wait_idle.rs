use std::fs;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use super::slice1_helpers::{MoreChecks, PAPER_PATH, PaperSite, Signal, text_of};
use super::slice5_helpers::{PATCHED_FIREFOX_ISSUE, offline_ublock, os_error, ublock_source};
use crate::clock;
use crate::fixtures::{HttpServer, LOOPBACK, Request, Response};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, Engine, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_wait_idle",
    "LiveWaitIdleTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_a_read_after_an_idle_wait_shows_what_a_slow_request_renders",
            a_read_after_an_idle_wait_shows_what_a_slow_request_renders,
        ),
        LiveCaseSpec::new(
            "test_an_idle_wait_outlasts_a_slow_script_chunk",
            an_idle_wait_outlasts_a_slow_script_chunk,
        ),
        LiveCaseSpec::new(
            "test_an_idle_wait_outlasts_a_slow_frame",
            an_idle_wait_outlasts_a_slow_frame,
        ),
        LiveCaseSpec::new(
            "test_an_idle_wait_outlasts_a_frame_that_draws_itself_bit_by_bit",
            an_idle_wait_outlasts_a_frame_that_draws_itself_bit_by_bit,
        ),
        LiveCaseSpec::new(
            "test_an_idle_wait_after_a_click_outlasts_the_slow_page_it_opens",
            an_idle_wait_after_a_click_outlasts_the_slow_page_it_opens,
        ),
        LiveCaseSpec::new(
            "test_requests_a_service_worker_answers_do_not_stay_open",
            requests_a_service_worker_answers_do_not_stay_open,
        ),
        LiveCaseSpec::new(
            "test_an_idle_wait_does_not_hold_for_pictures_or_event_streams",
            an_idle_wait_does_not_hold_for_pictures_or_event_streams,
        ),
        LiveCaseSpec::new(
            "test_an_idle_wait_lets_go_of_a_long_poll_and_counts_it",
            an_idle_wait_lets_go_of_a_long_poll_and_counts_it,
        ),
        LiveCaseSpec::new(
            "test_an_idle_wait_ends_on_a_page_that_keeps_changing",
            an_idle_wait_ends_on_a_page_that_keeps_changing,
        ),
        LiveCaseSpec::new(
            "test_an_idle_wait_on_a_page_that_never_stops_loading_times_out",
            an_idle_wait_on_a_page_that_never_stops_loading_times_out,
        ),
        LiveCaseSpec::new(
            "test_an_idle_wait_on_a_shown_file_returns",
            an_idle_wait_on_a_shown_file_returns,
        ),
    ],
)
.weight(45.0)
.shared_broker();

pub const BLOCKER_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_wait_idle",
    "LiveWaitIdleWithBlockerTests",
    EngineScope::Specific {
        engines: &[Engine::FirefoxPatched],
        covered_by: PATCHED_FIREFOX_ISSUE,
    },
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_requests_the_ad_blocker_stops_do_not_stay_open",
        requests_the_ad_blocker_stops_do_not_stay_open,
    )],
);

const SLOW: Duration = Duration::from_secs(4);
const HELD: Duration = Duration::from_secs(60);
const RENDERED: &str = "Rendered after the wait";
const HTML: &str = "text/html; charset=utf-8";
const JSON: &str = "application/json";
const SCRIPT: &str = "text/javascript";

fn page(body: &str) -> String {
    format!(
        "<!doctype html><html><head><title>Idle</title></head><body><main><h1>Orders</h1>\
         <p>Everything you ordered this year is listed on this page once it has loaded.</p>\
         <div id=\"app\"></div></main><script>\
         const show = text => {{ const line = document.createElement('p'); \
         line.textContent = text; document.getElementById('app').append(line); }};\
         </script>{body}</body></html>"
    )
}

fn route(closed: &Signal, request: &Request) -> Option<Response> {
    let reply = |content_type: &str, body: String| {
        Some(Response::bytes(content_type, body).with_header("Cache-Control", "no-store"))
    };
    let path = request.path_and_query();
    let delay = if path.starts_with("/slow/") {
        Some(SLOW)
    } else if path.starts_with("/held/") {
        Some(HELD)
    } else {
        None
    };
    if delay.is_some_and(|delay| closed.wait(delay)) {
        return None;
    }
    match path.as_str() {
        "/slow/rows" => reply(JSON, format!("[\"{RENDERED}\"]")),
        "/slow/chunk.js" => reply(SCRIPT, format!("show('{RENDERED}');")),
        "/slow/frame" | "/slow/page" => reply(HTML, page(&format!("<p>{RENDERED}</p>"))),
        "/quick" => reply(JSON, format!("[\"{RENDERED}\"]")),
        "/quick.js" => reply(SCRIPT, "window.loaded = true;".to_owned()),
        "/worker.js" => reply(SCRIPT, WORKER.to_owned()),
        "/notes.txt" => reply("text/plain", RENDERED.to_owned()),
        "/fetches" => reply(HTML, page(FETCHES)),
        "/imports" => reply(HTML, page(IMPORTS)),
        "/frames" => reply(HTML, page("<iframe src=\"/slow/frame\"></iframe>")),
        "/embeds" => reply(HTML, page(EMBEDS)),
        "/widget" => reply(HTML, page(WIDGET)),
        "/links" => reply(HTML, page("<a href=\"/slow/page\">Older orders</a>")),
        "/worked" => reply(HTML, page(WORKED)),
        "/streams" => reply(HTML, page(STREAMS)),
        "/advertised" => reply(HTML, page(ADVERTISED)),
        "/ads/probe" | "/ads/bid" => reply(JSON, "[]".to_owned()),
        "/ads/tag.js" => reply(SCRIPT, String::new()),
        "/ads/banner.css" => reply("text/css", String::new()),
        "/ads/frame" => reply(
            HTML,
            format!("<script>parent.document.body.append('{FRAME_SHOWN}');</script>"),
        ),
        "/polls" => reply(HTML, page("<script>fetch('/held/poll');</script>")),
        "/changes" => reply(HTML, page(CHANGES)),
        "/chatters" => reply(HTML, page(CHATTERS)),
        _ => Some(Response::status(404)),
    }
}

struct Site {
    closed: Arc<Signal>,
    server: HttpServer,
}

impl Site {
    fn url(&self, path: &str) -> String {
        format!("http://{LOOPBACK}:{}{path}", self.server.port())
    }
}

fn opened(
    ctx: &mut CaseContext<'_>,
    path: &str,
    body: impl FnOnce(&mut CaseContext<'_>, &Site, &str) -> CaseOutcome,
) -> CaseOutcome {
    let closed = Arc::new(Signal::default());
    let server = {
        let closed = Arc::clone(&closed);
        HttpServer::start(move |request| route(&closed, request), None)
            .map_err(|error| CaseError::error("OSError", error))?
    };
    let mut site = Site { closed, server };
    let outcome = ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new"])?;
        ctx.session_result(&session, &["open", &site.url(path)])?;
        body(ctx, &site, &session)
    });
    site.closed.set();
    site.server.close();
    outcome
}

fn idle(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<(Value, f64)> {
    let started = clock::now();
    let result = ctx.session_result(session, &["wait", "--idle"])?;
    Ok((result, clock::seconds_since(started)))
}

fn shows_rendered(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome {
    let read = text_of(&ctx.session_result(session, &["read"])?["content"]);
    ctx.assert_contains(RENDERED, &read)
}

fn a_read_after_an_idle_wait_shows_what_a_slow_request_renders(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    opened(ctx, "/fetches", |ctx, _, session| {
        ctx.assert_eq(json!({}), idle(ctx, session)?.0)?;
        shows_rendered(ctx, session)
    })
}

fn an_idle_wait_outlasts_a_slow_script_chunk(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    opened(ctx, "/imports", |ctx, _, session| {
        ctx.assert_eq(json!({}), idle(ctx, session)?.0)?;
        shows_rendered(ctx, session)
    })
}

fn an_idle_wait_outlasts_a_slow_frame(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    opened(ctx, "/frames", |ctx, _, session| {
        ctx.assert_eq(json!({}), idle(ctx, session)?.0)?;
        shows_rendered(ctx, session)
    })
}

fn an_idle_wait_outlasts_a_frame_that_draws_itself_bit_by_bit(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    opened(ctx, "/embeds", |ctx, _, session| {
        ctx.assert_eq(json!({}), idle(ctx, session)?.0)?;
        shows_rendered(ctx, session)
    })
}

fn an_idle_wait_after_a_click_outlasts_the_slow_page_it_opens(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    opened(ctx, "/links", |ctx, site, session| {
        let found = ctx.session_result(session, &["find", "text", "Older orders"])?;
        let link = text_of(&found["matches"][0]["ref"]);
        ctx.session_result(session, &["click", &link])?;
        ctx.assert_eq(json!({}), idle(ctx, session)?.0)?;
        let shown = ctx.session_result(session, &["get", "url"])?;
        ctx.assert_eq(site.url("/slow/page"), &shown["url"])?;
        shows_rendered(ctx, session)
    })
}

fn requests_a_service_worker_answers_do_not_stay_open(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    opened(ctx, "/worked", |ctx, _, session| {
        ctx.session_result(session, &["wait", "--text", RENDERED])?;
        clock::pause(Duration::from_secs(10));
        ctx.assert_eq(json!({}), idle(ctx, session)?.0)
    })
}

fn an_idle_wait_does_not_hold_for_pictures_or_event_streams(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    opened(ctx, "/streams", |ctx, _, session| {
        let (result, took) = idle(ctx, session)?;
        ctx.assert_eq(json!({}), result)?;
        ctx.assert_less(took, 5.0, "the wait held for a picture or a stream")?;
        let listed = text_of(&ctx.session_result(session, &["data"])?["content"]);
        ctx.assert_not_contains("still loading", &listed)
    })
}

fn an_idle_wait_lets_go_of_a_long_poll_and_counts_it(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    opened(ctx, "/polls", |ctx, _, session| {
        ctx.assert_eq(json!({"open_requests": 1}), idle(ctx, session)?.0)?;
        let (again, took) = idle(ctx, session)?;
        ctx.assert_eq(json!({"open_requests": 1}), again)?;
        ctx.assert_less(took, 5.0, "the second wait held for the same long poll")?;
        let started = clock::now();
        let listed = text_of(&ctx.session_result(session, &["data"])?["content"]);
        ctx.assert_contains("1 request that may return JSON is still loading", &listed)?;
        ctx.assert_less(
            clock::seconds_since(started),
            5.0,
            "data waited for a long poll that was already old",
        )
    })
}

fn an_idle_wait_ends_on_a_page_that_keeps_changing(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    opened(ctx, "/changes", |ctx, _, session| {
        let (result, took) = idle(ctx, session)?;
        ctx.assert_eq(json!({"changing": true}), result)?;
        ctx.assert_less(took, 8.0, "the wait held for a page that keeps changing")
    })
}

fn an_idle_wait_on_a_page_that_never_stops_loading_times_out(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    opened(ctx, "/chatters", |ctx, _, session| {
        let error = ctx.session_error(session, &["wait", "--idle", "--timeout", "5s"])?;
        ctx.assert_eq("wait_timeout", &error["code"])?;
        ctx.assert_contains("the page kept loading", &text_of(&error["detail"]))?;
        ctx.session_result(session, &["read"]).map(drop)
    })
}

fn an_idle_wait_on_a_shown_file_returns(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    opened(ctx, "/notes.txt", |ctx, _, session| {
        ctx.assert_eq(json!({}), idle(ctx, session)?.0)?;
        let mut papers = PaperSite::start()?;
        let shown = ctx
            .session_result(session, &["open", &papers.url(PAPER_PATH)])
            .and_then(|_| idle(ctx, session));
        papers.close();
        ctx.assert_eq(json!({}), shown?.0)
    })
}

fn requests_the_ad_blocker_stops_do_not_stay_open(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let list = ctx.root.join("blocked.txt");
    fs::write(&list, BLOCKED_LIST).map_err(os_error)?;
    let blocker = offline_ublock(
        &ublock_source()?,
        &ctx.root.join("ublock"),
        "https://lists.invalid/blocked.txt",
    )?;
    ctx.addon_paths = vec![blocker];
    ctx.phishing_list = Some(list);
    opened(ctx, "/advertised", |ctx, _, session| {
        ctx.session_result(session, &["wait", "--text", "Blocked 3"])?;
        let (result, took) = idle(ctx, session)?;
        ctx.assert_eq(json!({}), result)?;
        ctx.assert_less(took, 5.0, "the wait held for a request the blocker stopped")?;
        let read = text_of(&ctx.session_result(session, &["read"])?["content"]);
        ctx.assert_not_contains(FRAME_SHOWN, &read)
    })
}

const FETCHES: &str = "<script>fetch('/slow/rows').then(reply => reply.json()).then(rows => rows.forEach(show));</script>";
const IMPORTS: &str = "<script type=\"module\">import('/slow/chunk.js');</script>";
const EMBEDS: &str = "<script>const frame = document.createElement('iframe'); \
frame.src = `http://localhost:${location.port}/widget`; document.body.append(frame);</script>";
const WIDGET: &str = "<script>\
const draw = rows => { const ends = performance.now() + 2000; \
const drawing = setInterval(() => { show('Loading'); if (performance.now() < ends) return; \
clearInterval(drawing); rows.forEach(show); }, 50); };\
fetch('/quick').then(reply => reply.json()).then(draw);\
</script>";
const BLOCKED_LIST: &str = "! Title: Loopback advertisements\n*/ads/*\n";
const FRAME_SHOWN: &str = "The advertisement was not blocked";
const ADVERTISED: &str = "<script>\
let blocked = 0; const count = () => { blocked += 1; show(`Blocked ${blocked}`); };\
const filtering = () => fetch('/ads/probe').then(() => false, () => true);\
const advertise = async () => { \
while (!await filtering()) { await new Promise(done => setTimeout(done, 100)); } \
const script = document.createElement('script'); script.onerror = count; \
script.src = '/ads/tag.js'; document.body.append(script); \
const style = document.createElement('link'); style.rel = 'stylesheet'; style.onerror = count; \
style.href = '/ads/banner.css'; document.head.append(style); \
const frame = document.createElement('iframe'); frame.src = '/ads/frame'; \
document.body.append(frame); fetch('/ads/bid').catch(count); };\
advertise();\
</script>";
const STREAMS: &str =
    "<img src=\"/held/picture.png\"><script>new EventSource('/held/stream');</script>";
const CHANGES: &str = "<script>setInterval(() => { document.getElementById('app').textContent = performance.now(); }, 50);</script>";
const CHATTERS: &str = "<script>setInterval(() => fetch('/quick'), 100);</script>";
const WORKER: &str = "self.addEventListener('install', () => self.skipWaiting());\
self.addEventListener('activate', event => event.waitUntil(self.clients.claim()));\
self.addEventListener('fetch', event => event.respondWith(fetch(event.request)));";
const WORKED: &str = "<script>\
const load = async () => { const script = document.createElement('script'); \
script.src = '/quick.js'; document.body.append(script); \
(await (await fetch('/quick')).json()).forEach(show); };\
navigator.serviceWorker.addEventListener('controllerchange', load);\
navigator.serviceWorker.register('/worker.js');\
</script>";
