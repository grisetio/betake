use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};

use crate::fixtures::{HttpServer, Request, Response};
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};
use crate::suites::slice5_helpers::{Browse as _, browsing_profiles, os_error};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_private_media",
    "FirefoxPrivateMediaTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_each_jar_reads_only_its_own_received_and_cached_copies",
        each_jar_reads_only_its_own_received_and_cached_copies,
    )],
);

const AVATAR: &[u8] = b"\x89PNG\r\n\x1a\nprivate-avatar";
const PICTURE_PAGE: &[u8] = concat!(
    "<!doctype html><title>Picture</title>",
    "<img src=\"/avatar.png\" alt=\"Avatar\" width=\"8\" height=\"8\">",
    "<script>fetch('/data.json')</script>"
)
.as_bytes();
const EMPTY_PAGE: &[u8] = b"<!doctype html><title>Empty</title><p>nothing here</p>";
const DATA: &[u8] = b"{\"name\": \"Mara\", \"session_token\": \"hidden\"}";
const REDACTED: &str = "[redacted]";

type Served = Arc<Mutex<BTreeMap<String, usize>>>;

fn answer(request: &Request, served: &Served) -> Option<Response> {
    if request.method != "GET" {
        return None;
    }
    *served
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(request.target.clone())
        .or_default() += 1;
    let (kind, body, caching): (&str, &[u8], &str) = match request.target.as_str() {
        "/picture" => ("text/html", PICTURE_PAGE, "no-store"),
        "/empty" => ("text/html", EMPTY_PAGE, "no-store"),
        "/avatar.png" => ("image/png", AVATAR, "max-age=600"),
        "/data.json" => ("application/json", DATA, "no-store"),
        _ => ("text/plain", b"", "no-store"),
    };
    let status = if body.is_empty() { 404 } else { 200 };
    Some(Response::new(status, kind, body.to_vec()).with_header("Cache-Control", caching))
}

fn each_jar_reads_only_its_own_received_and_cached_copies(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let mut browsing = ctx.started(None)?;
    let served: Served = Arc::default();
    let counted = Arc::clone(&served);
    let mut site =
        HttpServer::start(move |request| answer(request, &counted), None).map_err(os_error)?;
    let url = |path: &str| format!("{}{path}", site.base_url());
    let avatar = url("/avatar.png");
    let visited = (|| -> CaseOutcome<_> {
        let main = browsing.create_tab(Some(&url("/picture")), None)?.tab_id;
        let first = browsing
            .create_tab(Some(&url("/picture")), Some("first"))?
            .tab_id;
        let second = browsing
            .create_tab(Some(&url("/empty")), Some("second"))?
            .tab_id;
        let data = browsing.page_data(&first)?;
        let mut received = Vec::new();
        for tab in [&main, &first, &second] {
            received.push(browsing.received_media(tab, &avatar)?);
        }
        Ok((data, received))
    })();
    let avatars = served
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get("/avatar.png")
        .copied()
        .unwrap_or(0);
    site.close();
    let (data, received) = visited?;
    ctx.assert_eq(2, browsing_profiles(&browsing).len())?;
    let responses: Vec<Value> = data
        .responses
        .iter()
        .map(|response| serde_json::from_slice(&response.content).unwrap_or(Value::Null))
        .collect();
    ctx.assert_eq(
        json!([{"name": "Mara", "session_token": REDACTED}]),
        responses,
    )?;
    let expected = json!({"content": AVATAR, "declared_type": "image/png"});
    let received: Vec<Value> = received
        .into_iter()
        .map(|body| {
            body.map_or(Value::Null, |body| {
                json!({"content": body.content.to_vec(), "declared_type": body.declared_type})
            })
        })
        .collect();
    ctx.assert_eq(json!([expected, expected, null]), received)?;
    ctx.assert_eq(2, avatars)
}
