use std::sync::Arc;
use std::time::Duration;

use betake_adapter_protocol::types::{PageLoad, PageSignals};
use serde_json::json;

use crate::clock;
use crate::fixtures::{HttpServer, Request, Response};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};
use crate::suites::slice5_helpers::{Browse as _, os_error};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_signals",
    "FirefoxSignalLiveTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_only_protection_cookie_names_and_the_abck_state_leave_the_parent",
            only_protection_cookie_names_and_the_abck_state_leave_the_parent,
        ),
        LiveCaseSpec::new(
            "test_each_document_load_reports_its_final_status",
            each_document_load_reports_its_final_status,
        ),
        LiveCaseSpec::new(
            "test_a_challenge_style_frame_the_page_hides_is_not_shown",
            a_challenge_style_frame_the_page_hides_is_not_shown,
        ),
        LiveCaseSpec::new(
            "test_a_challenge_style_frame_the_page_shows_is_shown",
            a_challenge_style_frame_the_page_shows_is_shown,
        ),
    ],
);

const SECRET: &str = "secret-value";
const SET_COOKIES: [&str; 4] = [
    "_abck=secret-value~0~tail; Path=/",
    "datadome=secret-value; Path=/",
    "session=secret-value; Path=/",
    "__cf_bm=secret-value; Path=/elsewhere",
];

fn page(title: &str) -> String {
    format!("<!doctype html><title>{title}</title><p>{title}</p>")
}

fn answer(request: &Request) -> Option<Response> {
    if request.method != "GET" {
        return None;
    }
    if request.target == "/redirect" {
        return Some(
            Response::new(302, "text/plain", Vec::new()).with_header("Location", "/cookies"),
        );
    }
    let blocked = request.target == "/blocked";
    let body = page(if blocked { "Access denied" } else { "Cookies" });
    let mut response = Response::new(
        if blocked { 403 } else { 200 },
        "text/html; charset=utf-8",
        body,
    );
    if request.target == "/cookies" {
        for cookie in SET_COOKIES {
            response = response.with_header("Set-Cookie", cookie);
        }
    }
    Some(response)
}

struct SignalServer {
    server: HttpServer,
}

impl SignalServer {
    fn start() -> CaseOutcome<Self> {
        let route = Arc::new(answer);
        Ok(Self {
            server: HttpServer::start(move |request| route(request), None).map_err(os_error)?,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.server.base_url())
    }
}

impl Drop for SignalServer {
    fn drop(&mut self) {
        self.server.close();
    }
}

fn only_protection_cookie_names_and_the_abck_state_leave_the_parent(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let mut driver = ctx.started(None)?;
    let server = SignalServer::start()?;
    let tab = driver
        .create_tab(Some(&server.url("/cookies")), None)?
        .tab_id;
    let signals = driver.read_current_page_signals(&tab)?;
    ctx.assert_eq(
        json!([["_abck", "datadome"], "valid"]),
        json!([signals.cookie_names, signals.abck_state.as_str()]),
    )?;
    ctx.assert_not_contains(SECRET, &format!("{signals:?}"))
}

fn each_document_load_reports_its_final_status(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let mut driver = ctx.started(None)?;
    let server = SignalServer::start()?;
    let tab = driver
        .create_tab(Some(&server.url("/blocked")), None)?
        .tab_id;
    let loads = driver.take_page_loads(&tab);
    let [blocked] = loads.as_slice() else {
        return Err(CaseError::error(
            "ValueError",
            format!("expected 1 page load, got {}", loads.len()),
        ));
    };
    let blocked = blocked.clone();
    ctx.assert_eq(
        json!({"url": server.url("/blocked"), "status": 403}),
        json!({"url": blocked.url, "status": blocked.status}),
    )?;
    let signals = driver.read_page_signals(&tab, blocked.clone())?;
    ctx.assert_eq(
        json!(["Access denied", 403, []]),
        json!([signals.title, signals.status, signals.cookie_names]),
    )?;
    driver.navigate(&tab, &server.url("/redirect"))?;
    let loads: Vec<_> = driver
        .take_page_loads(&tab)
        .into_iter()
        .map(|PageLoad { url, status }| json!({"url": url, "status": status}))
        .collect();
    ctx.assert_eq(
        json!([{"url": server.url("/cookies"), "status": 200}]),
        loads,
    )?;
    let stale = driver.read_page_signals(&tab, blocked)?;
    ctx.assert_eq(json!(["", 403]), json!([stale.title, stale.status]))
}

const FRAMES_LOAD_WAIT: Duration = Duration::from_secs(5);
const FRAMES_LOAD_POLL: Duration = Duration::from_millis(100);
const CHALLENGE_HOST: &str = "geo.captcha-delivery.com.localhost";
const HIDDEN_FRAMES: [(&str, &str); 6] = [
    (
        "none",
        "<iframe style=\"display:none\" src=\"{src}\"></iframe>",
    ),
    (
        "invisible",
        "<iframe style=\"visibility:hidden\" width=\"320\" height=\"80\" src=\"{src}\"></iframe>",
    ),
    (
        "transparent",
        "<div style=\"opacity:0\"><iframe width=\"320\" height=\"80\" src=\"{src}\"></iframe></div>",
    ),
    (
        "empty",
        "<iframe width=\"0\" height=\"0\" style=\"border:0\" src=\"{src}\"></iframe>",
    ),
    (
        "pixel",
        "<iframe width=\"1\" height=\"1\" style=\"border:0\" src=\"{src}\"></iframe>",
    ),
    (
        "offscreen",
        "<iframe style=\"position:absolute;left:-9999px;top:0\" width=\"320\" height=\"300\" src=\"{src}\"></iframe>",
    ),
];

fn challenge_src(port: u16, name: &str) -> String {
    format!("http://{CHALLENGE_HOST}:{port}/captcha/{name}")
}

fn framed_page(title: &str, frames: &str) -> String {
    format!("<!doctype html><title>{title}</title><p>{title}</p>{frames}")
}

fn frame_answer(port: u16, request: &Request) -> Option<Response> {
    if request.method != "GET" {
        return None;
    }
    let html = |body: String| Some(Response::new(200, "text/html; charset=utf-8", body));
    match request.path.as_str() {
        "/hidden" => html(framed_page(
            "Sign in",
            &HIDDEN_FRAMES
                .iter()
                .map(|(name, frame)| frame.replace("{src}", &challenge_src(port, name)))
                .collect::<String>(),
        )),
        "/shown" => html(framed_page(
            "Sign in",
            &format!(
                "<iframe width=\"320\" height=\"80\" src=\"{}\"></iframe><iframe width=\"360\" height=\"160\" src=\"http://localhost:{port}/wrapper\"></iframe>",
                challenge_src(port, "direct")
            ),
        )),
        "/wrapper" => html(framed_page(
            "Wrapper",
            &format!(
                "<iframe width=\"320\" height=\"100\" src=\"{}\"></iframe>",
                challenge_src(port, "nested")
            ),
        )),
        path if path.starts_with("/captcha/") => html(framed_page("Check", "")),
        _ => None,
    }
}

fn frame_signals(
    ctx: &mut CaseContext<'_>,
    path: &str,
    framed: impl Fn(u16) -> Vec<String>,
) -> CaseOutcome<(u16, PageSignals)> {
    let mut driver = ctx.started(None)?;
    let mut server = HttpServer::start_with(
        |port| move |request: &Request| frame_answer(port, request),
        None,
    )
    .map_err(os_error)?;
    let port = server.port();
    let expected = framed(port);
    let read = (|| -> CaseOutcome<PageSignals> {
        let tab = driver.create_tab(Some(&server.url(path)), None)?.tab_id;
        let deadline = clock::now() + FRAMES_LOAD_WAIT;
        loop {
            let signals = driver.read_current_page_signals(&tab)?;
            let loaded = expected.iter().all(|url| signals.frame_urls.contains(url));
            if loaded || clock::now() >= deadline {
                return Ok(signals);
            }
            clock::pause(FRAMES_LOAD_POLL);
        }
    })();
    server.close();
    Ok((port, read?))
}

fn sorted(mut urls: Vec<String>) -> Vec<String> {
    urls.sort();
    urls
}

fn a_challenge_style_frame_the_page_hides_is_not_shown(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let hidden_frames = |port| -> Vec<String> {
        HIDDEN_FRAMES
            .iter()
            .map(|(name, _)| challenge_src(port, name))
            .collect()
    };
    let (port, signals) = frame_signals(ctx, "/hidden", hidden_frames)?;
    let hidden = hidden_frames(port);
    let listed: Vec<String> = signals
        .frame_urls
        .iter()
        .filter(|url| hidden.contains(url))
        .cloned()
        .collect();
    ctx.assert_eq(
        json!([sorted(hidden), Vec::<String>::new()]),
        json!([sorted(listed), signals.shown_frame_urls]),
    )
}

fn a_challenge_style_frame_the_page_shows_is_shown(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let shown_frames = |port| {
        sorted(vec![
            challenge_src(port, "direct"),
            format!("http://localhost:{port}/wrapper"),
            challenge_src(port, "nested"),
        ])
    };
    let (port, signals) = frame_signals(ctx, "/shown", shown_frames)?;
    ctx.assert_eq(
        json!(shown_frames(port)),
        json!(sorted(signals.shown_frame_urls)),
    )
}
