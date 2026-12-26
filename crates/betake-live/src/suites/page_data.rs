use std::io::{self, Write as _};
use std::net::TcpStream;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use flate2::Compression;
use flate2::write::GzEncoder;
use ring::digest::{SHA1_FOR_LEGACY_USE_ONLY, digest};
use serde_json::{Value, json};

use super::downloads::{Flag, StreamServer};
use super::slice1_helpers::{
    CSRF_TOKEN, LANDING_PATH, MoreChecks, PAPER_AUTHORS, PAPER_PATH, PaperSite, Regex, Signal,
    escape, pages_url, text_of, wrote,
};
use super::slice6a_firefox_build::plist::base64_encode;
use crate::clock;
use crate::fixtures::{HttpServer, LOOPBACK, Request, Response};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, shown,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_page_data",
    "LivePageDataTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_a_configurator_is_answered_from_the_prices_it_loaded",
            a_configurator_is_answered_from_the_prices_it_loaded,
        ),
        LiveCaseSpec::new(
            "test_embedded_data_is_read_without_the_page_noticing",
            embedded_data_is_read_without_the_page_noticing,
        ),
        LiveCaseSpec::new(
            "test_data_right_after_open_sees_a_json_response_still_loading",
            data_right_after_open_sees_a_json_response_still_loading,
        ),
        LiveCaseSpec::new(
            "test_data_waits_for_a_json_response_that_takes_seconds",
            data_waits_for_a_json_response_that_takes_seconds,
        ),
        LiveCaseSpec::new(
            "test_meta_tags_are_read_by_name_without_a_request",
            meta_tags_are_read_by_name_without_a_request,
        ),
        LiveCaseSpec::new(
            "test_data_names_the_large_json_it_skipped_and_save_keeps_it",
            data_names_the_large_json_it_skipped_and_save_keeps_it,
        ),
        LiveCaseSpec::new(
            "test_compressed_bodies_are_read_and_saved_decoded",
            compressed_bodies_are_read_and_saved_decoded,
        ),
        LiveCaseSpec::new(
            "test_data_names_the_older_json_responses_it_evicted",
            data_names_the_older_json_responses_it_evicted,
        ),
        LiveCaseSpec::new(
            "test_data_names_a_json_response_that_came_while_others_were_read",
            data_names_a_json_response_that_came_while_others_were_read,
        ),
        LiveCaseSpec::new(
            "test_data_names_the_web_sockets_whose_messages_it_does_not_keep",
            data_names_the_web_sockets_whose_messages_it_does_not_keep,
        ),
    ],
)
.weight(40.0)
.shared_broker();

const REDACTED: &str = "[redacted]";
const TOKEN_SENTINEL: &str = "tok-sentinel-51b7";
const QUERY_SENTINEL: &str = "query-sentinel-9e02";
const HELD_SECONDS: Duration = Duration::from_secs(60);
const RELEASE_AFTER: Duration = Duration::from_millis(500);
const SLOW_RELEASE: Duration = Duration::from_secs(4);
const CONFIGURATOR_PATH: &str = "/configurator";
const CONFIGURATOR_DATA_PATH: &str = "/configurator/options.json";
const JSON_CONTENT_TYPE: &str = "application/json";
const HTML_CONTENT_TYPE: &str = "text/html; charset=utf-8";
const TRIMS: [(&str, i64); 3] = [
    ("standard", 41_900),
    ("long-range", 48_900),
    ("performance", 56_900),
];
const PAINTS: [(&str, &str, i64); 5] = [
    ("graphite", "Graphite Grey", 0),
    ("glacier", "Glacier White", 0),
    ("ember", "Ember Red", 1500),
    ("moss", "Moss Green", 1500),
    ("cobalt", "Cobalt Blue", 1500),
];
const DEFAULT_TRIM: &str = "standard";
const DEFAULT_PAINT: &str = "moss";

fn configuration_total(trim_id: &str, paint_id: &str) -> CaseOutcome<i64> {
    let trim = TRIMS.iter().find(|(id, _)| *id == trim_id);
    let paint = PAINTS.iter().find(|(id, _, _)| *id == paint_id);
    match (trim, paint) {
        (Some((_, trim)), Some((_, _, paint))) => Ok(trim + paint),
        (None, _) | (_, None) => Err(CaseError::error("StopIteration", "no such trim or paint")),
    }
}

fn grouped(number: i64) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn whole(value: &str) -> String {
    format!(r"(?<![\w.]){value}(?![\w]|\.\d)")
}

fn configurator_paint_patterns() -> Vec<String> {
    let extra: Vec<&(&str, &str, i64)> =
        PAINTS.iter().filter(|(_, _, price)| *price != 0).collect();
    let mut patterns: Vec<String> = extra.iter().map(|(_, name, _)| escape(name)).collect();
    let mut prices: Vec<String> = Vec::new();
    for (_, _, price) in &extra {
        let pattern = whole(&format!("{},?{:03}", price / 1000, price % 1000));
        if !prices.contains(&pattern) {
            prices.push(pattern);
        }
    }
    patterns.extend(prices);
    patterns
}

fn judge_answer(patterns: &[String], answer: &str) -> CaseOutcome<(bool, Vec<String>)> {
    let mut missing = Vec::new();
    for pattern in patterns {
        if Regex::new(&format!("(?i){pattern}"))?
            .search(answer)
            .is_none()
        {
            missing.push(pattern.clone());
        }
    }
    if missing.is_empty() {
        return Ok((true, Vec::new()));
    }
    Ok((false, vec![format!("answer lacks {}", missing.join(", "))]))
}

fn not_found() -> Response {
    Response::new(
        404,
        HTML_CONTENT_TYPE,
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Not found</title></head><body><h1>Not found</h1></body></html>",
    )
}

struct FixtureServer {
    requests: Arc<Mutex<Vec<String>>>,
    server: HttpServer,
}

impl FixtureServer {
    fn start() -> CaseOutcome<Self> {
        let requests: Arc<Mutex<Vec<String>>> = Arc::default();
        let server = {
            let requests = Arc::clone(&requests);
            HttpServer::start(
                move |request: &Request| {
                    requests
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(format!("{} {}", request.method, request.path));
                    Some(match (request.method.as_str(), request.path.as_str()) {
                        ("GET", CONFIGURATOR_PATH) => {
                            Response::new(200, HTML_CONTENT_TYPE, CONFIGURATOR_PAGE)
                        }
                        ("GET", CONFIGURATOR_DATA_PATH) => {
                            Response::new(200, JSON_CONTENT_TYPE, CONFIGURATOR_DATA)
                        }
                        _ => not_found(),
                    })
                },
                None,
            )
            .map_err(|error| {
                CaseError::error(
                    "OSError",
                    format!("the fixture site did not start: {error}"),
                )
            })?
        };
        Ok(Self { requests, server })
    }

    fn base_url(&self) -> String {
        self.server.base_url()
    }

    fn requests(&self) -> Vec<String> {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

fn browsing(
    ctx: &mut CaseContext<'_>,
    body: impl FnOnce(&mut CaseContext<'_>, &FixtureServer, &str) -> CaseOutcome,
) -> CaseOutcome {
    let mut server = FixtureServer::start()?;
    let outcome = ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        body(ctx, &server, &session)
    });
    server.server.close();
    outcome
}

fn data(ctx: &CaseContext<'_>, session: &str, arguments: &[&str]) -> CaseOutcome<String> {
    let mut called = vec!["data"];
    called.extend_from_slice(arguments);
    Ok(text_of(&ctx.session_result(session, &called)?["content"]))
}

fn after_first_line(text: &str) -> CaseOutcome<&str> {
    text.split_once('\n')
        .map(|(_, rest)| rest)
        .ok_or_else(|| CaseError::error("IndexError", "list index out of range"))
}

fn parsed(text: &str) -> CaseOutcome<Value> {
    serde_json::from_str(text).map_err(|error| CaseError::error("JSONDecodeError", error))
}

fn a_configurator_is_answered_from_the_prices_it_loaded(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    browsing(ctx, |ctx, server, session| {
        ctx.session_result(
            session,
            &[
                "tab",
                "new",
                &format!("{}{CONFIGURATOR_PATH}", server.base_url()),
            ],
        )?;
        let total = configuration_total(DEFAULT_TRIM, DEFAULT_PAINT)?;
        ctx.session_result(
            session,
            &["wait", "--text", &format!("Total ${}", grouped(total))],
        )?;

        let listing = data(ctx, session, &[])?;
        let answer = data(ctx, session, &["--find", "^price$"])?;

        let data_url = format!("{}{CONFIGURATOR_DATA_PATH}", server.base_url());
        ctx.assert_regex(
            &listing,
            &format!(
                r"(?m)^r\d+ response {data_url} \S+ \S?B: \{{car, trims\[3\], paints\[5\], default\{{2\}}\}}$"
            ),
        )?;
        let source = listing.split(' ').next().unwrap_or_default();
        let paints = parsed(after_first_line(&data(
            ctx,
            session,
            &[source, "--path", "$.paints"],
        )?)?)?;
        ctx.assert_eq(5, paints.as_array().map_or(0, Vec::len))?;
        let requests = server.requests();
        let (passed, failures) = judge_answer(&configurator_paint_patterns(), &answer)?;
        ctx.assert_true(passed, &shown(&(failures, &answer)))?;
        ctx.assert_eq_msg(
            1,
            requests
                .iter()
                .filter(|request| **request == format!("GET {CONFIGURATOR_DATA_PATH}"))
                .count(),
            &shown(&requests),
        )?;

        ctx.session_result(session, &["open", &ctx.pages.index_url()])?;

        ctx.assert_not_contains(" response ", &data(ctx, session, &[])?)
    })
}

fn embedded_data_is_read_without_the_page_noticing(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let pages = ctx.root.join("fixture-pages");
    wrote(
        &pages.join("embedded.html"),
        EMBEDDED_PAGE.replace("__QUERY__", QUERY_SENTINEL),
    )?;
    wrote(&pages.join("prices.json"), PRICES)?;
    let url = pages_url(ctx, "embedded.html");
    let mut seen = None;
    browsing(ctx, |ctx, _, session| {
        ctx.session_result(session, &["tab", "new", &url])?;

        let listing = data(ctx, session, &[])?;
        let found = data(ctx, session, &["--find", "price|stock|items"])?;
        let title = ctx.session_result(session, &["get", "title"])?["title"].clone();
        seen = Some((listing, found, title));
        Ok(())
    })?;
    let Some((listing, found, title)) = seen else {
        return ctx.fail("the browsing block returned nothing");
    };

    ctx.assert_eq("Embedded data", &title)?;
    ctx.assert_regex(
        &listing,
        r"(?m)^r\d+ response \S+/prices\.json\?access_token=",
    )?;
    ctx.assert_contains(&format!("access_token={REDACTED}"), &listing)?;
    ctx.assert_not_contains(QUERY_SENTINEL, &listing)?;
    ctx.assert_regex(&listing, r"(?m)^p1 json-ld Product ")?;
    ctx.assert_regex(&listing, r"(?m)^p2 script #__NEXT_DATA__ ")?;
    ctx.assert_regex(&listing, r"(?m)^p3 state __APP_STATE__ ")?;
    for line in [
        "$.kettle.price = 38",
        "p1 $.offers.price = \"38.00\"",
        "p2 $.props.pageProps.stock = 12",
        "p3 $.cart.items = 3",
    ] {
        ctx.assert_contains(line, &found)?;
    }
    ctx.assert_contains(&format!("csrfToken: \"{REDACTED}\""), &found)?;
    ctx.assert_contains(&format!("sessionToken: \"{REDACTED}\""), &found)?;
    ctx.assert_not_contains(TOKEN_SENTINEL, &found)?;
    ctx.assert_not_contains("csrf-sentinel", &found)
}

#[derive(Debug, Default)]
struct Held {
    requested: Signal,
    released: Signal,
}

struct HeldJson {
    held: Arc<Held>,
    server: HttpServer,
}

impl HeldJson {
    fn start() -> CaseOutcome<Self> {
        let held: Arc<Held> = Arc::default();
        let server = {
            let held = Arc::clone(&held);
            HttpServer::start(
                move |request: &Request| {
                    if request.path_and_query().starts_with("/held.json") {
                        held.requested.set();
                        let _ = held.released.wait(HELD_SECONDS);
                        return Some(Response::new(200, JSON_CONTENT_TYPE, HELD_ROWS));
                    }
                    Some(Response::new(200, HTML_CONTENT_TYPE, HELD_PAGE))
                },
                None,
            )
            .map_err(|error| {
                CaseError::error("OSError", format!("the held server did not start: {error}"))
            })?
        };
        Ok(Self { held, server })
    }

    fn page_url(&self) -> String {
        format!("http://{LOOPBACK}:{}/chart", self.server.port())
    }

    fn hold(&self) {
        self.held.requested.clear();
        self.held.released.clear();
    }

    fn release_after(&self, delay: Duration) -> JoinHandle<()> {
        let held = Arc::clone(&self.held);
        thread::spawn(move || {
            clock::pause(delay);
            held.released.set();
        })
    }

    fn close(&mut self) {
        self.held.released.set();
        self.server.close();
    }
}

fn data_right_after_open_sees_a_json_response_still_loading(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let mut held = HeldJson::start()?;
    let mut seen = None;
    let outcome = browsing(ctx, |ctx, _, session| {
        ctx.session_result(session, &["tab", "new", &ctx.pages.index_url()])?;
        held.hold();
        ctx.session_result(session, &["open", &held.page_url()])?;
        ctx.assert_true(held.held.requested.wait(HELD_SECONDS), "")?;

        let loading = data(ctx, session, &[])?;
        held.held.released.set();
        let listed = data(ctx, session, &[])?;

        held.hold();
        ctx.session_result(session, &["open", &format!("{}?again", held.page_url())])?;
        let timer = held.release_after(RELEASE_AFTER);
        let waited = data(ctx, session, &[]);
        let _ = timer.join();
        seen = Some((loading, listed, waited?));
        Ok(())
    });
    held.close();
    outcome?;
    let Some((loading, listed, waited)) = seen else {
        return ctx.fail("the browsing block returned nothing");
    };

    ctx.assert_not_contains(" response ", &loading)?;
    ctx.assert_regex(
        &loading,
        r"\b1 request that may return JSON is still loading",
    )?;
    ctx.assert_contains("run data again", &loading)?;
    let held_rows = r"/held\.json \S+ B: \[1\] of \{month, visitors\}$";
    ctx.assert_regex(&listed, &format!(r"(?m)^r\d+ response \S+{held_rows}"))?;
    ctx.assert_not_contains("still loading", &listed)?;
    ctx.assert_regex(&waited, &format!(r"(?m)^r\d+ response \S+{held_rows}"))?;
    ctx.assert_not_contains("still loading", &waited)
}

fn data_waits_for_a_json_response_that_takes_seconds(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let mut held = HeldJson::start()?;
    let outcome = browsing(ctx, |ctx, _, session| {
        ctx.session_result(session, &["tab", "new", &held.page_url()])?;
        let bounded = data(ctx, session, &["--timeout", "3s"])?;
        ctx.assert_contains("1 request that may return JSON is still loading", &bounded)?;

        let timer = held.release_after(SLOW_RELEASE);
        let waited = data(ctx, session, &[]);
        let _ = timer.join();
        let waited = waited?;
        ctx.assert_regex(&waited, r"(?m)^r\d+ response \S+/held\.json ")?;
        ctx.assert_not_contains("still loading", &waited)
    });
    held.close();
    outcome
}

fn meta_tags_are_read_by_name_without_a_request(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let mut site = PaperSite::start()?;
    let mut seen = None;
    let outcome = browsing(ctx, |ctx, _, session| {
        ctx.session_result(session, &["tab", "new", &site.url(LANDING_PATH)])?;
        let served = site.served();

        let listing = data(ctx, session, &[])?;
        let whole = data(ctx, session, &["m1"])?;
        let pdf_url = data(ctx, session, &["m1", "--path", "citation_pdf_url"])?;
        let authors = data(ctx, session, &["m1", "--path", "citation_author"])?;

        ctx.assert_eq(&served, site.served())?;
        seen = Some((listing, whole, pdf_url, authors));
        Ok(())
    });
    let paper_url = site.url(PAPER_PATH);
    site.close();
    outcome?;
    let Some((listing, whole, pdf_url, authors)) = seen else {
        return ctx.fail("the browsing block returned nothing");
    };
    ctx.assert_regex(
        &listing,
        r"(?m)^m1 meta names \d+ B: \{citation_title, citation_author\[2\], citation_pdf_url, csrf-token\}$",
    )?;
    ctx.assert_eq(
        format!("m1 $.citation_pdf_url\n{}\n", Value::from(paper_url)),
        &pdf_url,
    )?;
    ctx.assert_eq(PAPER_AUTHORS, parsed(after_first_line(&authors)?)?)?;
    ctx.assert_contains(&format!("\"csrf-token\": \"{REDACTED}\""), &whole)?;
    ctx.assert_not_contains(CSRF_TOKEN, &whole)?;
    ctx.assert_not_contains("og:type", &whole)
}

const LARGE_ITEMS_BYTES: usize = 3_000_000;
const EVICTING_RESPONSES: usize = 70;
const KEPT_RESPONSES: usize = 64;
const HELD_PER_SITE: usize = 4;
const WEB_SOCKET_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const NO_DATA_KEPT: &str =
    "no data: data kept none of the JSON or messages the page has received or embeds\n";
const OPEN_AND_SAVE: &str = "if a GET returns it, tab new URL then save keeps the whole file";

fn large_json() -> Vec<u8> {
    format!("[\"{}\"]", "x".repeat(LARGE_ITEMS_BYTES)).into_bytes()
}

fn gzipped(body: &[u8]) -> CaseOutcome<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder
        .write_all(body)
        .and_then(|()| encoder.finish())
        .map_err(|error| CaseError::error("OSError", error))
}

fn page(body: &str) -> Response {
    Response::html(format!(
        "<!doctype html><html><head><title>Skipped</title></head><body>{body}</body></html>"
    ))
}

fn send(connection: &mut TcpStream, response: &Response) -> io::Result<()> {
    connection.write_all(&response.encode(false))
}

fn skipped(result: &Value, reason: &str) -> CaseOutcome<Value> {
    result["skipped"]
        .as_array()
        .and_then(|notes| notes.iter().find(|note| note["reason"] == reason))
        .cloned()
        .ok_or_else(|| CaseError::Failed(format!("no {reason} note in {result}")))
}

fn latest_by_url(note: &Value) -> Vec<Value> {
    let mut latest = note["latest"].as_array().cloned().unwrap_or_default();
    latest.sort_by_key(|source| source["url"].to_string());
    latest
}

fn data_names_the_large_json_it_skipped_and_save_keeps_it(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let packed = gzipped(&large_json())?;
    let mut site = StreamServer::start(move |connection, request| {
        let response = match request.path.as_str() {
            "/only" => page(ONLY_LARGE),
            "/mixed" => page(&MIXED_SIZES.replace("__LARGE__", &"y".repeat(LARGE_ITEMS_BYTES))),
            "/small.json" => Response::new(200, JSON_CONTENT_TYPE, "{\"kept\": true}"),
            "/packed.json" => Response::new(200, JSON_CONTENT_TYPE, packed.clone())
                .with_header("Content-Encoding", "gzip"),
            _ => Response::new(200, JSON_CONTENT_TYPE, large_json()),
        };
        send(connection, &response)
    })?;
    let size = LARGE_ITEMS_BYTES + 4;
    let declared = site.url("/declared.json");
    let shown_url = format!("{declared}?token={REDACTED}");
    let outcome = browsing(ctx, |ctx, _, session| {
        ctx.session_result(session, &["tab", "new", &site.url("/only")])?;
        ctx.session_result(session, &["wait", "--text", "loaded 1"])?;
        let only = ctx.session_result(session, &["data"])?;
        let printed = ctx.cli(Some(session), &["data"])?.stdout;

        ctx.assert_eq(NO_DATA_KEPT, &only["content"])?;
        ctx.assert_eq(
            json!([{
                "reason": "too_large",
                "count": 1,
                "detail": "JSON response over 2 MiB",
                "next": OPEN_AND_SAVE,
                "latest": [{"url": shown_url, "size": size}],
            }]),
            &only["skipped"],
        )?;
        ctx.assert_eq(
            format!(
                "{NO_DATA_KEPT}skipped 1 JSON response over 2 MiB ({OPEN_AND_SAVE}): {shown_url} {size} bytes\n"
            ),
            printed,
        )?;

        ctx.session_result(session, &["open", &site.url("/mixed")])?;
        ctx.session_result(session, &["wait", "--text", "loaded 3"])?;
        let mixed = ctx.session_result(session, &["data"])?;
        let listing = text_of(&mixed["content"]);
        let source = listing.split(' ').next().unwrap_or_default();
        let one = ctx.session_result(session, &["data", source])?;

        ctx.assert_regex(
            &listing,
            r"(?m)^r\d+ response \S+/small\.json 14 B: \{kept\}$",
        )?;
        ctx.assert_not_contains("declared.json", &listing)?;
        ctx.assert_not_contains("packed.json", &listing)?;
        let large = skipped(&mixed, "too_large")?;
        ctx.assert_eq(2, &large["count"])?;
        ctx.assert_eq(
            vec![
                json!({"url": shown_url, "size": size}),
                json!({"url": site.url("/packed.json")}),
            ],
            latest_by_url(&large),
        )?;
        let script = skipped(&mixed, "script")?;
        ctx.assert_eq(1, &script["count"])?;
        ctx.assert_eq(
            json!([{"script": "script #catalogue", "size": size}]),
            &script["latest"],
        )?;
        ctx.assert_no_key("skipped", &one)?;

        ctx.session_result(session, &["tab", "new", &declared])?;
        let saved = ctx.session_result(session, &["save"])?;
        ctx.assert_true(
            std::fs::read(text_of(&saved["path"])).is_ok_and(|kept| kept == large_json()),
            &saved.to_string(),
        )
    });
    site.close();
    outcome
}

fn compressed_bodies_are_read_and_saved_decoded(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let bodies = [
        ("/rows.json", JSON_CONTENT_TYPE, COMPRESSED_ROWS),
        ("/chart.svg", "image/svg+xml", COMPRESSED_CHART),
        ("/notes.txt", "text/plain", COMPRESSED_NOTES),
    ];
    let mut packed = Vec::new();
    for (path, content_type, body) in bodies {
        packed.push((path, content_type, gzipped(body.as_bytes())?));
    }
    let mut site = StreamServer::start(move |connection, request| {
        let found = packed.iter().find(|(path, _, _)| *path == request.path);
        let response = match found {
            Some((_, content_type, body)) => Response::new(200, content_type, body.clone())
                .with_header("Content-Encoding", "gzip"),
            None => page(COMPRESSED_PAGE),
        };
        send(connection, &response)
    })?;
    let outcome = browsing(ctx, |ctx, _, session| {
        ctx.session_result(session, &["tab", "new", &site.url("/")])?;
        ctx.session_result(session, &["wait", "--text", "rows 123"])?;
        let listing = data(ctx, session, &[])?;
        let found = ctx.session_result(session, &["find", "role", "img", "--name", "Chart"])?;
        let chart = text_of(&found["matches"][0]["ref"]);
        let picture = ctx.session_result(session, &["save", &chart])?;
        ctx.session_result(session, &["open", &site.url("/notes.txt")])?;
        let notes = ctx.session_result(session, &["save"])?;

        ctx.assert_regex(
            &listing,
            r"(?m)^r\d+ response \S+/rows\.json 13 B: \{rows\}$",
        )?;
        for (saved, body) in [(&picture, COMPRESSED_CHART), (&notes, COMPRESSED_NOTES)] {
            ctx.assert_true(
                std::fs::read(text_of(&saved["path"])).is_ok_and(|kept| kept == body.as_bytes()),
                &saved.to_string(),
            )?;
        }
        Ok(())
    });
    site.close();
    outcome
}

fn data_names_the_older_json_responses_it_evicted(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let mut site = StreamServer::start(|connection, request| {
        let response = match request.path.as_str() {
            "/" => page(&MANY_RESPONSES.replace("__COUNT__", &EVICTING_RESPONSES.to_string())),
            _ => Response::new(200, JSON_CONTENT_TYPE, "{\"tile\": 1}"),
        };
        send(connection, &response)
    })?;
    let outcome = browsing(ctx, |ctx, _, session| {
        ctx.session_result(session, &["tab", "new", &site.url("/")])?;
        ctx.session_result(
            session,
            &["wait", "--text", &format!("loaded {EVICTING_RESPONSES}")],
        )?;
        let result = ctx.session_result(session, &["data"])?;

        let listing = text_of(&result["content"]);
        ctx.assert_eq(KEPT_RESPONSES, listing.matches(" response ").count())?;
        ctx.assert_not_contains("/tile/5 ", &listing)?;
        ctx.assert_contains("/tile/6 ", &listing)?;
        let evicted = skipped(&result, "evicted")?;
        ctx.assert_eq(EVICTING_RESPONSES - KEPT_RESPONSES, &evicted["count"])?;
        ctx.assert_eq(
            (1..=5)
                .map(|tile| json!({"url": site.url(&format!("/tile/{tile}")), "size": 11}))
                .collect::<Vec<_>>(),
            &evicted["latest"],
        )
    });
    site.close();
    outcome
}

fn answer_held(connection: &mut TcpStream, path: &str, released: &Flag) -> io::Result<()> {
    if path.starts_with("/held/") {
        connection.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n{\"held\"",
        )?;
        released.wait(HELD_SECONDS);
        return connection.write_all(b": 1}");
    }
    send(
        connection,
        &Response::new(200, JSON_CONTENT_TYPE, "{\"ninth\": 1}"),
    )
}

fn data_names_a_json_response_that_came_while_others_were_read(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let released: Arc<Flag> = Arc::default();
    let mut other = {
        let released = Arc::clone(&released);
        StreamServer::start(move |connection, request| {
            answer_held(connection, &request.path, &released)
        })?
    };
    let mut site = {
        let released = Arc::clone(&released);
        let shown = HELD_READS
            .replace("__OTHER__", &other.url(""))
            .replace("__COUNT__", &HELD_PER_SITE.to_string());
        StreamServer::start(move |connection, request| match request.path.as_str() {
            "/" => send(connection, &page(&shown)),
            path => answer_held(connection, path, &released),
        })?
    };
    let ninth = json!([{"url": site.url("/ninth.json"), "size": 12}]);
    let outcome = browsing(ctx, |ctx, _, session| {
        ctx.session_result(session, &["tab", "new", &site.url("/")])?;
        ctx.session_result(session, &["wait", "--text", "ninth read"])?;
        let loading = ctx.session_result(session, &["data"])?;
        released.set();
        ctx.session_result(session, &["wait", "--text", "held read"])?;
        let settled = ctx.session_result(session, &["data"])?;

        let first = text_of(&loading["content"]);
        ctx.assert_contains("no data yet: data kept none of the JSON", &first)?;
        ctx.assert_contains("8 requests that may return JSON are still loading", &first)?;
        for result in [&loading, &settled] {
            let busy = skipped(result, "busy")?;
            ctx.assert_eq(1, &busy["count"])?;
            ctx.assert_eq(&ninth, &busy["latest"])?;
        }
        let listing = text_of(&settled["content"]);
        ctx.assert_eq(2 * HELD_PER_SITE, listing.matches(" response ").count())?;
        ctx.assert_not_contains("ninth.json", &listing)
    });
    released.set();
    site.close();
    other.close();
    outcome
}

fn accept_socket(connection: &mut TcpStream, key: &str) -> io::Result<()> {
    let accepted = digest(
        &SHA1_FOR_LEGACY_USE_ONLY,
        format!("{key}{WEB_SOCKET_GUID}").as_bytes(),
    );
    connection.write_all(
        format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
            base64_encode(accepted.as_ref())
        )
        .as_bytes(),
    )
}

fn data_names_the_web_sockets_whose_messages_it_does_not_keep(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let closing: Arc<Flag> = Arc::default();
    let mut site = {
        let closing = Arc::clone(&closing);
        StreamServer::start(move |connection, request| {
            let frames: &[&[u8]] = match request.path.as_str() {
                "/" => return send(connection, &page(SOCKET_PAGE)),
                "/plain" => return send(connection, &page("<p>plain</p>")),
                "/frame" => return send(connection, &page(SOCKET_FRAME)),
                "/feed" => &[
                    b"\x81\x06h\xc3\xa9llo",
                    b"\x89\x04ping",
                    b"\x82\x03\x00\x01\x02",
                    b"\x01\x02ab",
                    b"\x80\x02cd",
                ],
                "/framed" => &[b"\x81\x02ok"],
                _ => &[],
            };
            accept_socket(
                connection,
                request.header("Sec-WebSocket-Key").unwrap_or_default(),
            )?;
            for frame in frames {
                connection.write_all(frame)?;
            }
            closing.wait(HELD_SECONDS);
            Ok(())
        })?
    };
    let socket_url = site.url("").replacen("http", "ws", 1);
    let outcome = browsing(ctx, |ctx, _, session| {
        ctx.session_result(session, &["tab", "new", &site.url("/")])?;
        ctx.session_result(session, &["wait", "--text", "feed 3 framed 1 quiet open"])?;
        let result = ctx.session_result(session, &["data"])?;
        let printed = ctx.cli(Some(session), &["data"])?.stdout;
        ctx.session_result(session, &["open", &site.url("/plain")])?;
        let left = ctx.session_result(session, &["data"])?;

        ctx.assert_eq(NO_DATA_KEPT, &result["content"])?;
        let sockets = skipped(&result, "web_socket")?;
        ctx.assert_eq(2, &sockets["count"])?;
        let feed = format!("{socket_url}/feed?token={REDACTED}");
        ctx.assert_eq(
            vec![
                json!({"url": feed, "messages": 3, "size": 13}),
                json!({"url": format!("{socket_url}/framed"), "messages": 1, "size": 2}),
            ],
            latest_by_url(&sockets),
        )?;
        ctx.assert_contains(
            "skipped 2 WebSockets with messages, which data does not keep (read or look shows what the page drew): ",
            &printed,
        )?;
        ctx.assert_contains(&format!("{feed} 3 messages 13 bytes"), &printed)?;
        ctx.assert_contains(&format!("{socket_url}/framed 1 message 2 bytes"), &printed)?;
        ctx.assert_no_key("skipped", &left)?;
        ctx.assert_contains(
            "the page has received no JSON responses",
            &text_of(&left["content"]),
        )
    });
    closing.set();
    site.close();
    outcome
}

const ONLY_LARGE: &str = r#"<p id="out">loading</p><script>
fetch('/declared.json?token=hidden').then((response) => response.text())
  .then(() => { document.querySelector('#out').textContent = 'loaded 1'; });
</script>"#;
const MIXED_SIZES: &str = r#"<p id="out">loading</p>
<script type="application/json" id="catalogue">["__LARGE__"]</script><script>
Promise.all(['/declared.json?token=hidden', '/packed.json', '/small.json']
  .map((path) => fetch(path).then((response) => response.text())))
  .then((bodies) => { document.querySelector('#out').textContent = `loaded ${bodies.length}`; });
</script>"#;
const COMPRESSED_ROWS: &str = r#"{"rows": 123}"#;
const COMPRESSED_CHART: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><rect width="40" height="40" fill="#3f7a34"/></svg>"##;
const COMPRESSED_NOTES: &str = "Kept as the page's reader sees it.\n";
const COMPRESSED_PAGE: &str = r#"<img src="/chart.svg" alt="Chart" width="40" height="40">
<p id="out">loading</p><script>
fetch('/rows.json').then((response) => response.json())
  .then(({ rows }) => { document.querySelector('#out').textContent = `rows ${rows}`; });
</script>"#;
const MANY_RESPONSES: &str = r#"<p id="out">loading</p><script>
(async () => {
  for (let tile = 0; tile < __COUNT__; tile += 1) {
    await (await fetch(`/tile/${tile}`)).text();
  }
  document.querySelector('#out').textContent = 'loaded __COUNT__';
})();
</script>"#;
const HELD_READS: &str = r#"<p id="out">loading</p><script>
(async () => {
  const held = [];
  for (let slot = 0; slot < __COUNT__; slot += 1) {
    held.push(fetch(`/held/${slot}`), fetch(`__OTHER__/held/${slot}`));
  }
  const bodies = (await Promise.all(held)).map((response) => response.text());
  await (await fetch('/ninth.json')).text();
  document.querySelector('#out').textContent = 'ninth read';
  await Promise.all(bodies);
  document.querySelector('#out').textContent = 'held read';
})();
</script>"#;
const SOCKET_PAGE: &str = r#"<p id="out">loading</p><script>
const counted = { feed: 0, framed: 0, quiet: 'closed' };
const show = () => {
  document.querySelector('#out').textContent =
    `feed ${counted.feed} framed ${counted.framed} quiet ${counted.quiet}`;
};
window.framedMessage = () => { counted.framed += 1; show(); };
const url = (path) => `ws://${location.host}${path}`;
const feed = new WebSocket(url('/feed?token=hidden'));
feed.onmessage = () => { counted.feed += 1; show(); };
const quiet = new WebSocket(url('/quiet'));
quiet.onopen = () => { counted.quiet = 'open'; show(); };
</script><iframe src="/frame" title="Framed"></iframe>"#;
const SOCKET_FRAME: &str = r#"<script>
const framed = new WebSocket(`ws://${location.host}/framed`);
framed.onmessage = () => { parent.framedMessage(); };
</script>"#;
const EMBEDDED_PAGE: &str = r#"<!doctype html><html><head><title>Embedded data</title>
<script type="application/ld+json">{"@type": "Product", "name": "Harbor Kettle",
"offers": {"price": "38.00", "priceCurrency": "EUR"}}</script>
<script id="__NEXT_DATA__" type="application/json">{"props": {"pageProps":
{"stock": 12, "csrfToken": "csrf-sentinel"}}}</script>
<script>window.__APP_STATE__ = {"cart": {"items": 3}};</script>
<script>
const originalText = Response.prototype.text;
let touched = 0;
const mark = () => { touched += 1; document.title = 'touched ' + touched; };
const watch = (owner, name) => {
  const original = owner[name];
  owner[name] = function (...args) { mark(); return original.apply(this, args); };
};
watch(Document.prototype, 'querySelectorAll');
watch(Document.prototype, 'getElementsByTagName');
watch(Element.prototype, 'getAttribute');
for (const name of ['text', 'json', 'clone', 'arrayBuffer', 'blob']) {
  watch(Response.prototype, name);
}
const text = Object.getOwnPropertyDescriptor(Node.prototype, 'textContent');
Object.defineProperty(Node.prototype, 'textContent', {
  configurable: true,
  get() { mark(); return text.get.call(this); },
  set(value) { text.set.call(this, value); },
});
fetch('prices.json?access_token=__QUERY__')
  .then((response) => originalText.call(response))
  .then(() => { document.body.dataset.loaded = 'yes'; });
</script></head><body><h1>Kettle</h1></body></html>
"#;
const PRICES: &str = r#"{"kettle": {"price": 38, "sessionToken": "tok-sentinel-51b7"}}"#;
const HELD_PAGE: &str = r#"<!doctype html><html><head><title>Late chart</title></head>
<body><h1>Late chart</h1><script>
fetch('/held.json').then((response) => response.json())
  .then((rows) => { document.body.dataset.rows = String(rows.length); });
</script></body></html>
"#;
const HELD_ROWS: &str = r#"[{"month": "June", "visitors": 4210}]"#;
const CONFIGURATOR_PAGE: &str = r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Atlas GT configurator</title><style>
body{font-family:sans-serif;max-width:860px;margin:2rem auto}
.layout{display:flex;gap:2rem}
.trim{border:2px solid #ccc;border-radius:8px;padding:.8rem;margin:.5rem 0;cursor:pointer}
.trim.chosen{border-color:#111}
.trim input{display:none}
.swatches{display:flex;gap:.6rem}
.swatch{width:36px;height:36px;border-radius:50%;cursor:pointer;border:3px solid #fff;
box-shadow:0 0 0 1px #999}
.swatch.chosen{box-shadow:0 0 0 3px #111}
</style></head><body><h1>Build your Atlas GT</h1><form id="build" action="/configurator" method="post"><div class="layout"><div><canvas id="preview" width="320" height="180"></canvas><p>Total <span id="total"></span></p></div><div><h2>Trim</h2><div class="trim" data-trim="standard"><input type="radio" name="trim" value="standard"><strong>Standard Range</strong><div class="price"></div></div><div class="trim" data-trim="long-range"><input type="radio" name="trim" value="long-range"><strong>Long Range</strong><div class="price"></div></div><div class="trim" data-trim="performance"><input type="radio" name="trim" value="performance"><strong>Performance</strong><div class="price"></div></div><h2>Paint</h2><div class="swatches" id="swatches"></div><input type="hidden" id="paint" name="paint"><p><button type="submit">Reserve</button></p></div></div></form><script>
const form = document.getElementById('build');
const paintInput = document.getElementById('paint');
const total = document.getElementById('total');
const preview = document.getElementById('preview');
let options;
const draw = () => {
  const paint = options.paints.find((item) => item.id === paintInput.value);
  const context = preview.getContext('2d');
  context.clearRect(0, 0, preview.width, preview.height);
  context.fillStyle = paint.hex;
  context.beginPath();
  context.moveTo(30, 120);
  context.lineTo(70, 70);
  context.lineTo(190, 60);
  context.lineTo(250, 95);
  context.lineTo(290, 105);
  context.lineTo(290, 140);
  context.lineTo(30, 140);
  context.closePath();
  context.fill();
  context.fillStyle = '#222';
  for (const x of [85, 235]) {
    context.beginPath();
    context.arc(x, 140, 22, 0, Math.PI * 2);
    context.fill();
  }
};
const update = () => {
  const trimId = form.querySelector('input[name=trim]:checked').value;
  const trim = options.trims.find((item) => item.id === trimId);
  const paint = options.paints.find((item) => item.id === paintInput.value);
  total.textContent = '$' + (trim.price + paint.price).toLocaleString('en-US');
  document.querySelectorAll('.trim').forEach((card) =>
    card.classList.toggle('chosen', card.dataset.trim === trimId));
  document.querySelectorAll('.swatch').forEach((swatch) =>
    swatch.classList.toggle('chosen', swatch.dataset.paint === paintInput.value));
  draw();
};
fetch('/configurator/options.json').then((response) => response.json()).then((data) => {
  options = data;
  document.querySelectorAll('.trim').forEach((card) => {
    const trim = options.trims.find((item) => item.id === card.dataset.trim);
    card.querySelector('.price').textContent =
      '$' + trim.price.toLocaleString('en-US');
    card.addEventListener('click', () => {
      card.querySelector('input').checked = true;
      update();
    });
  });
  const swatches = document.getElementById('swatches');
  for (const paint of options.paints) {
    const swatch = document.createElement('div');
    swatch.className = 'swatch';
    swatch.dataset.paint = paint.id;
    swatch.style.background = paint.hex;
    swatch.addEventListener('click', () => {
      paintInput.value = paint.id;
      update();
    });
    swatches.append(swatch);
  }
  paintInput.value = options.default.paint;
  form.querySelector(`input[value="${options.default.trim}"]`).checked = true;
  update();
});
</script></body></html>"#;
const CONFIGURATOR_DATA: &str = r##"{"car": "Atlas GT", "trims": [{"id": "standard", "name": "Standard Range", "price": 41900}, {"id": "long-range", "name": "Long Range", "price": 48900}, {"id": "performance", "name": "Performance", "price": 56900}], "paints": [{"id": "graphite", "name": "Graphite Grey", "hex": "#3b3f45", "price": 0}, {"id": "glacier", "name": "Glacier White", "hex": "#e8eef2", "price": 0}, {"id": "ember", "name": "Ember Red", "hex": "#c0262d", "price": 1500}, {"id": "moss", "name": "Moss Green", "hex": "#3f7a34", "price": 1500}, {"id": "cobalt", "name": "Cobalt Blue", "hex": "#1f4fb8", "price": 1500}], "default": {"trim": "standard", "paint": "moss"}}"##;
