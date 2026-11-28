use std::sync::Arc;

use betake_adapter_protocol::types::PageLoad;
use serde_json::json;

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
