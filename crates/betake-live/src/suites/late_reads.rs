use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use super::slice1_helpers::{MoreChecks, Signal, seconds, single, text_of};
use crate::clock;
use crate::fixtures::{HttpServer, LOOPBACK, Request, Response};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, Platform,
    Quarantine,
};

const ON_DARWIN: &[Quarantine] = &[Quarantine {
    issue: 528,
    platforms: &[Platform::Darwin],
}];
const ON_DARWIN_AND_LINUX: &[Quarantine] = &[Quarantine {
    issue: 528,
    platforms: &[Platform::Darwin, Platform::Linux],
}];

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_late_reads",
    "LiveLateReadTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_fetch_waits_for_a_section_a_late_request_renders",
            fetch_waits_for_a_section_a_late_request_renders,
        ),
        LiveCaseSpec::new(
            "test_read_after_open_shows_a_section_a_late_request_renders",
            read_after_open_shows_a_section_a_late_request_renders,
        ),
        LiveCaseSpec::new(
            "test_fetch_waits_for_a_request_that_outlasts_the_settle",
            fetch_waits_for_a_request_that_outlasts_the_settle,
        ),
        LiveCaseSpec::new(
            "test_read_waits_for_a_request_that_outlasts_the_settle",
            read_waits_for_a_request_that_outlasts_the_settle,
        ),
        LiveCaseSpec::new(
            "test_fetch_waits_for_a_frame_that_outlasts_the_settle",
            fetch_waits_for_a_frame_that_outlasts_the_settle,
        ),
        LiveCaseSpec::new(
            "test_read_waits_for_a_frame_that_outlasts_the_settle",
            read_waits_for_a_frame_that_outlasts_the_settle,
        ),
        LiveCaseSpec::new(
            "test_read_waits_for_a_late_frame_below_the_page_chrome",
            read_waits_for_a_late_frame_below_the_page_chrome,
        ),
        LiveCaseSpec::new(
            "test_read_and_fetch_capture_a_late_frame_that_keeps_a_long_poll_open",
            read_and_fetch_capture_a_late_frame_that_keeps_a_long_poll_open,
        ),
        LiveCaseSpec::new(
            "test_fetch_waits_while_the_page_keeps_changing",
            fetch_waits_while_the_page_keeps_changing,
        ),
        LiveCaseSpec::new(
            "test_read_waits_while_the_page_keeps_changing",
            read_waits_while_the_page_keeps_changing,
        ),
        LiveCaseSpec::new(
            "test_fetch_waits_through_a_page_that_replaces_itself",
            fetch_waits_through_a_page_that_replaces_itself,
        )
        .quarantined(ON_DARWIN),
        LiveCaseSpec::new(
            "test_read_waits_through_a_page_that_replaces_itself",
            read_waits_through_a_page_that_replaces_itself,
        ),
        LiveCaseSpec::new(
            "test_a_read_of_a_page_long_without_text_does_not_wait_for_it",
            a_read_of_a_page_long_without_text_does_not_wait_for_it,
        )
        .quarantined(ON_DARWIN),
        LiveCaseSpec::new(
            "test_a_fetch_of_a_quiet_page_without_text_does_not_wait_for_text",
            a_fetch_of_a_quiet_page_without_text_does_not_wait_for_text,
        )
        .quarantined(ON_DARWIN),
        LiveCaseSpec::new(
            "test_a_ticker_outside_the_main_text_does_not_hold_a_fetch",
            a_ticker_outside_the_main_text_does_not_hold_a_fetch,
        )
        .quarantined(ON_DARWIN_AND_LINUX),
        LiveCaseSpec::new(
            "test_fetch_and_read_say_when_the_page_shows_no_text",
            fetch_and_read_say_when_the_page_shows_no_text,
        ),
        LiveCaseSpec::new(
            "test_fetch_and_read_say_when_the_page_shows_only_its_chrome",
            fetch_and_read_say_when_the_page_shows_only_its_chrome,
        ),
    ],
)
.weight(45.0)
.shared_broker();

const MAIN_TEXT_WAIT_MS: f64 = 4000.0;
const MAIN_TEXT_IDLE_MS: f64 = 1000.0;
const FETCH_SETTLE_MS: f64 = 2000.0;
const LATE_SECONDS: Duration = Duration::from_millis(800);
const SLOW_SECONDS: Duration = Duration::from_millis(2_500);
const LATE_SECTION: &str = "Late Section";
const LATE_LINE: &str = "Fees and reimbursement are listed here.";

fn late_route(closed: &Signal, request: &Request) -> Option<Response> {
    let reply = |content_type: &str, body: &[u8]| {
        Some(Response::bytes(content_type, body.to_vec()).with_header("Cache-Control", "no-store"))
    };
    let path = request.path_and_query();
    let delay = match path.as_str() {
        "/late-data" => Some(LATE_SECONDS),
        "/slow-data" | "/slow-frame" | "/slow-frame-polling" => Some(SLOW_SECONDS),
        "/long-poll" => Some(Duration::from_secs(30)),
        _ => None,
    };
    if delay.is_some_and(|delay| closed.wait(delay)) {
        return None;
    }
    if path == "/late-data" || path == "/slow-data" {
        return reply("application/json", LATE_DATA.as_bytes());
    }
    if path == "/long-poll" {
        return reply("application/json", b"{}");
    }
    if path == "/pixel.png" {
        return reply("image/png", PIXEL_PNG);
    }
    let body = match path.as_str() {
        "/late" => LATE_PAGE,
        "/slow" => SLOW_XHR_PAGE,
        "/framed" => FRAMED_PAGE,
        "/framed-below-chrome" => FRAMED_BELOW_CHROME_PAGE,
        "/framed-long-poll" => FRAMED_LONG_POLL_PAGE,
        "/slow-frame" => FRAME_PAGE,
        "/slow-frame-polling" => FRAME_LONG_POLL_PAGE,
        "/busy" => BUSY_PAGE,
        "/gate" => GATE_PAGE,
        "/listing" => LISTING_PAGE,
        "/blank" => BLANK_PAGE,
        "/chrome" => CHROME_PAGE,
        "/ticker" => TICKER_PAGE,
        "/canvas" => CANVAS_PAGE,
        _ => return Some(Response::status(404)),
    };
    reply("text/html; charset=utf-8", body.as_bytes())
}

struct LatePages {
    closed: Arc<Signal>,
    server: HttpServer,
}

impl LatePages {
    fn start() -> CaseOutcome<Self> {
        let closed = Arc::new(Signal::default());
        let server = {
            let closed = Arc::clone(&closed);
            HttpServer::start(move |request| late_route(&closed, request), None).map_err(
                |error| {
                    CaseError::error("OSError", format!("the late pages did not start: {error}"))
                },
            )?
        };
        Ok(Self { closed, server })
    }

    fn url(&self, path: &str) -> String {
        format!("http://{LOOPBACK}:{}{path}", self.server.port())
    }

    fn close(&mut self) {
        self.closed.set();
        self.server.close();
    }
}

fn late_case(
    ctx: &mut CaseContext<'_>,
    body: impl FnOnce(&mut CaseContext<'_>, &LatePages) -> CaseOutcome,
) -> CaseOutcome {
    let mut web = LatePages::start()?;
    let outcome = ctx.with_broker(true, |ctx| body(ctx, &web));
    web.close();
    outcome
}

fn fetched(ctx: &mut CaseContext<'_>, web: &LatePages, path: &str) -> CaseOutcome<Value> {
    let session = ctx.session_name("agent");
    let result = ctx.session_result(&session, &["fetch", &web.url(path)])?;
    Ok(single(&result["pages"])?.clone())
}

fn opened_and_read(ctx: &mut CaseContext<'_>, web: &LatePages, path: &str) -> CaseOutcome<Value> {
    let session = ctx.session_name("agent");
    ctx.session_result(&session, &["tab", "new"])?;
    ctx.session_result(&session, &["open", &web.url(path)])?;
    ctx.session_result(&session, &["read"])
}

fn timed_fetch(
    ctx: &mut CaseContext<'_>,
    web: &LatePages,
    path: &str,
) -> CaseOutcome<(Value, f64)> {
    let started = clock::now();
    let page = fetched(ctx, web, path)?;
    Ok((page, seconds(started)))
}

fn shows_the_late_line(ctx: &CaseContext<'_>, page: &Value) -> CaseOutcome {
    ctx.assert_contains(LATE_LINE, &text_of(&page["content"]))?;
    ctx.assert_no_key("page_text", page)
}

fn fetch_waits_for_a_section_a_late_request_renders(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    late_case(ctx, |ctx, web| {
        let page = fetched(ctx, web, "/late")?;

        ctx.assert_contains(LATE_SECTION, &text_of(&page["content"]))?;
        shows_the_late_line(ctx, &page)
    })
}

fn read_after_open_shows_a_section_a_late_request_renders(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    late_case(ctx, |ctx, web| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new"])?;
        let started = clock::now();
        ctx.session_result(&session, &["open", &web.url("/late")])?;
        let opened = seconds(started);

        let read = ctx.session_result(&session, &["read"])?;

        ctx.assert_in_message(
            LATE_SECTION,
            &text_of(&read["content"]),
            &format!("open took {opened:.2} s"),
        )?;
        shows_the_late_line(ctx, &read)
    })
}

fn fetch_waits_for_a_request_that_outlasts_the_settle(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    late_case(ctx, |ctx, web| {
        let page = fetched(ctx, web, "/slow")?;

        shows_the_late_line(ctx, &page)
    })
}

fn read_waits_for_a_request_that_outlasts_the_settle(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    late_case(ctx, |ctx, web| {
        let read = opened_and_read(ctx, web, "/slow")?;

        shows_the_late_line(ctx, &read)
    })
}

fn fetch_waits_for_a_frame_that_outlasts_the_settle(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    late_case(ctx, |ctx, web| {
        let page = fetched(ctx, web, "/framed")?;

        shows_the_late_line(ctx, &page)
    })
}

fn read_waits_for_a_frame_that_outlasts_the_settle(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    late_case(ctx, |ctx, web| {
        let read = opened_and_read(ctx, web, "/framed")?;

        shows_the_late_line(ctx, &read)
    })
}

fn read_waits_for_a_late_frame_below_the_page_chrome(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    late_case(ctx, |ctx, web| {
        let read = opened_and_read(ctx, web, "/framed-below-chrome")?;

        ctx.assert_contains("About us", &text_of(&read["content"]))?;
        shows_the_late_line(ctx, &read)
    })
}

fn read_and_fetch_capture_a_late_frame_that_keeps_a_long_poll_open(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    late_case(ctx, |ctx, web| {
        let read = opened_and_read(ctx, web, "/framed-long-poll")?;
        shows_the_late_line(ctx, &read)?;

        let page = fetched(ctx, web, "/framed-long-poll")?;
        shows_the_late_line(ctx, &page)
    })
}

fn fetch_waits_while_the_page_keeps_changing(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    late_case(ctx, |ctx, web| {
        let page = fetched(ctx, web, "/busy")?;

        shows_the_late_line(ctx, &page)
    })
}

fn read_waits_while_the_page_keeps_changing(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    late_case(ctx, |ctx, web| {
        let read = opened_and_read(ctx, web, "/busy")?;

        shows_the_late_line(ctx, &read)
    })
}

fn fetch_waits_through_a_page_that_replaces_itself(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    late_case(ctx, |ctx, web| {
        let page = fetched(ctx, web, "/gate")?;

        ctx.assert_eq(web.url("/listing"), &page["final_url"])?;
        shows_the_late_line(ctx, &page)
    })
}

fn read_waits_through_a_page_that_replaces_itself(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    late_case(ctx, |ctx, web| {
        let read = opened_and_read(ctx, web, "/gate")?;

        shows_the_late_line(ctx, &read)
    })
}

fn a_read_of_a_page_long_without_text_does_not_wait_for_it(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    late_case(ctx, |ctx, web| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new"])?;
        ctx.session_result(&session, &["open", &web.url("/blank")])?;
        clock::pause(Duration::from_secs_f64(MAIN_TEXT_IDLE_MS / 1000.0));

        let started = clock::now();
        let read = ctx.session_result(&session, &["read"])?;
        let elapsed = seconds(started);

        ctx.assert_eq("empty", &read["page_text"])?;
        ctx.assert_less(elapsed, MAIN_TEXT_IDLE_MS / 1000.0, "")
    })
}

fn a_fetch_of_a_quiet_page_without_text_does_not_wait_for_text(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    late_case(ctx, |ctx, web| {
        for path in ["/blank", "/canvas", "/pixel.png"] {
            ctx.subtest(&format!("path={path}"), |ctx| {
                let (page, elapsed) = timed_fetch(ctx, web, path)?;

                ctx.assert_eq("empty", &page["page_text"])?;
                ctx.assert_less(elapsed, MAIN_TEXT_WAIT_MS / 1000.0 - 1.0, "")
            });
        }
        Ok(())
    })
}

fn a_ticker_outside_the_main_text_does_not_hold_a_fetch(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    late_case(ctx, |ctx, web| {
        let (page, elapsed) = timed_fetch(ctx, web, "/ticker")?;

        ctx.assert_eq("chrome_only", &page["page_text"])?;
        ctx.assert_less(
            elapsed,
            (FETCH_SETTLE_MS + MAIN_TEXT_IDLE_MS) / 1000.0 + 0.5,
            "",
        )
    })
}

fn fetch_and_read_say_when_the_page_shows_no_text(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    late_case(ctx, |ctx, web| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new"])?;
        ctx.session_result(&session, &["open", &web.url("/blank")])?;

        let page = fetched(ctx, web, "/blank")?;
        ctx.assert_eq("empty", &page["page_text"])?;
        ctx.assert_eq(
            "empty",
            &ctx.session_result(&session, &["read"])?["page_text"],
        )
    })
}

fn fetch_and_read_say_when_the_page_shows_only_its_chrome(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    late_case(ctx, |ctx, web| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new"])?;
        ctx.session_result(&session, &["open", &web.url("/chrome")])?;

        let page = fetched(ctx, web, "/chrome")?;
        ctx.assert_eq("chrome_only", &page["page_text"])?;
        ctx.assert_eq(
            "chrome_only",
            &ctx.session_result(&session, &["read"])?["page_text"],
        )
    })
}

const LATE_PAGE: &str = r#"<!doctype html><html><head><meta charset='utf-8'><title>Late Listing</title></head><body><header><nav><a href='/'>Home</a> <a href='/about'>About us</a></nav></header><main id='main'></main><footer><p>Footer links and legal notice</p></footer><script>fetch('/late-data').then((response) => response.json()).then((data) => {  const section = document.createElement('section');  section.innerHTML = '<h2>' + data.heading + '</h2><p>' + data.line + '</p>';  document.getElementById('main').append(section);});</script></body></html>"#;
const LATE_DATA: &str =
    r#"{"heading": "Late Section", "line": "Fees and reimbursement are listed here."}"#;
const SLOW_XHR_PAGE: &str = r#"<!doctype html><html><head><meta charset='utf-8'><title>Late Listing</title></head><body><header><nav><a href='/'>Home</a> <a href='/about'>About us</a></nav></header><main id='main'></main><footer><p>Footer links and legal notice</p></footer><script>const request = new XMLHttpRequest();request.open('GET', '/slow-data');request.onload = () => { const section = document.createElement('section');section.innerHTML = '<h2>Late Section</h2><p>Fees and reimbursement are listed here.</p>';document.getElementById('main').append(section); };request.send();</script></body></html>"#;
const FRAMED_PAGE: &str = r#"<!doctype html><html><head><title>Framed</title></head><body><iframe src='/slow-frame'></iframe></body></html>"#;
const FRAMED_BELOW_CHROME_PAGE: &str = r#"<!doctype html><html><head><title>Framed</title></head><body><header><nav><a href='/'>Home</a> <a href='/about'>About us</a></nav></header><main><iframe src='/slow-frame'></iframe></main></body></html>"#;
const FRAMED_LONG_POLL_PAGE: &str = r#"<!doctype html><html><head><title>Framed Long Poll</title></head><body><iframe src='/slow-frame-polling'></iframe></body></html>"#;
const FRAME_PAGE: &str = r#"<!doctype html><html><head><title>Frame</title></head><body><div id='bar'></div><main id='main'></main><script>const ends = performance.now() + 500;const drawing = setInterval(() => { document.getElementById('bar').style.width = performance.now() + 'px';if (performance.now() < ends) return;clearInterval(drawing);document.getElementById('main').innerHTML = '<h2>Late Section</h2><p>Fees and reimbursement are listed here.</p>'; }, 50);</script></body></html>"#;
const FRAME_LONG_POLL_PAGE: &str = r#"<!doctype html><html><head><title>Frame Long Poll</title></head><body><main id='main'><h2>Late Section</h2><p>Fees and reimbursement are listed here.</p></main><script>fetch('/long-poll');</script></body></html>"#;
const BUSY_PAGE: &str = r#"<!doctype html><html><head><meta charset='utf-8'><title>Late Listing</title></head><body><header><nav><a href='/'>Home</a> <a href='/about'>About us</a></nav></header><main id='main'><div id='bar' style='height:4px;background:#888'></div></main><footer><p>Footer links and legal notice</p></footer><script>const bar = document.getElementById('bar');const ticking = setInterval(() => {  bar.style.width = (parseInt(bar.style.width || '0', 10) + 1) + 'px';}, 100);setTimeout(() => { clearInterval(ticking); const section = document.createElement('section');section.innerHTML = '<h2>Late Section</h2><p>Fees and reimbursement are listed here.</p>';document.getElementById('main').append(section); }, 2500);</script></body></html>"#;
const TICKER_PAGE: &str = r#"<!doctype html><html><head><title>Ticker</title></head><body><header><span id='clock'>0</span></header><main></main><script>let tick = 0;setInterval(() => { document.getElementById('clock').textContent = ++tick; }, 100);</script></body></html>"#;
const CANVAS_PAGE: &str = r#"<!doctype html><html><head><title>Canvas</title></head><body><canvas id='board' width='300' height='150'></canvas><script>const context = document.getElementById('board').getContext('2d');context.fillStyle = '#c33'; context.fillRect(10, 10, 120, 80);</script></body></html>"#;
const GATE_PAGE: &str = r#"<!doctype html><html><head></head><body><script>setTimeout(() => location.replace('/listing'), 400);</script></body></html>"#;
const BLANK_PAGE: &str = r#"<!doctype html><html><head></head><body></body></html>"#;
const CHROME_PAGE: &str = r#"<!doctype html><html><head><title>Chrome Only</title></head><body><header><nav><a href='/'>Home</a> <a href='/about'>About us</a></nav></header><main id='main'></main><footer><p>Footer links and legal notice</p></footer><div role='dialog'><p>We use cookies.</p><button>Accept all</button></div></body></html>"#;
const PIXEL_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0b, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x60, 0x00, 0x02, 0x00,
    0x00, 0x05, 0x00, 0x01, 0x7a, 0x5e, 0xab, 0x3f, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44,
    0xae, 0x42, 0x60, 0x82,
];
const LISTING_PAGE: &str = r#"<!doctype html><html><head><meta charset='utf-8'><title>Late Listing</title></head><body><header><nav><a href='/'>Home</a> <a href='/about'>About us</a></nav></header><main id='main'></main><footer><p>Footer links and legal notice</p></footer><script>setTimeout(() => { const section = document.createElement('section');section.innerHTML = '<h2>Late Section</h2><p>Fees and reimbursement are listed here.</p>';document.getElementById('main').append(section); }, 600);</script></body></html>"#;
