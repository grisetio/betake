use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};

use crate::clock;
use crate::fixtures::{HttpServer, Request, Response, quote};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, shown,
};
use crate::suites::slice3_helpers::search::{engine_fixture, local_engines, ordered_search_broker};
use crate::suites::slice3_helpers::{
    assert_above, assert_at_least, assert_at_most, count_f64, digits, items, locked,
    non_space_token, text, truthy,
};

const FETCH_CONCURRENCY: usize = 4;
const FETCH_CONTENT_BYTES: usize = 12000;
const FETCH_BATCH_CONTENT_BYTES: usize = 24000;
const SEARCH_RENDER_WAIT_MS: u32 = 4000;
const SLOW: Duration = Duration::from_secs(1);
const EMPTY_RESULTS: &[u8] = b"<html><body><p>Nothing matched.</p></body></html>";
const CONSENT_WALL_MS: u32 = SEARCH_RENDER_WAIT_MS + 1000;
const HIDDEN_NOTICES: [&str; 3] = [
    "Hidden by a stylesheet rule.",
    "Hidden by its visibility.",
    "Hidden by its attribute.",
];
type Rows = &'static [(&'static str, &'static str, &'static str)];

const EXPECTED: &[(&str, Rows)] = &[
    (
        "duckduckgo",
        &[
            (
                "DuckDuckGo Result One",
                "https://example.org/ddg/one?a=1&b=2",
                "The first organic snippet.",
            ),
            (
                "DuckDuckGo Result Two",
                "https://example.net/ddg/two",
                "The second organic snippet.",
            ),
            (
                "DuckDuckGo Direct Link",
                "https://example.com/ddg/three",
                "A result that is not wrapped.",
            ),
        ],
    ),
    (
        "bing",
        &[
            (
                "Bing Result One",
                "https://example.org/bing/guide?topic=a&page=2",
                "The first organic snippet.",
            ),
            (
                "Bing Result Two",
                "https://example.net/bing/reference",
                "The second organic snippet.",
            ),
            (
                "Bing Direct Link",
                "https://example.com/bing/three",
                "A result that is not wrapped.",
            ),
        ],
    ),
];

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_search_fetch",
    "LiveSearchFetchTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_each_engine_is_parsed_with_redirects_decoded",
            each_engine_is_parsed_with_redirects_decoded,
        ),
        LiveCaseSpec::new(
            "test_an_engine_without_results_falls_through_to_the_next",
            an_engine_without_results_falls_through_to_the_next,
        ),
        LiveCaseSpec::new(
            "test_results_behind_a_consent_wall_are_read_after_it_redirects",
            results_behind_a_consent_wall_are_read_after_it_redirects,
        ),
        LiveCaseSpec::new(
            "test_the_limit_bounds_the_results",
            the_limit_bounds_the_results,
        ),
        LiveCaseSpec::new(
            "test_fetch_returns_main_content_without_boilerplate",
            fetch_returns_main_content_without_boilerplate,
        ),
        LiveCaseSpec::new(
            "test_fetched_content_keeps_link_targets_but_not_in_page_anchors",
            fetched_content_keeps_link_targets_but_not_in_page_anchors,
        ),
        LiveCaseSpec::new(
            "test_pages_without_an_article_fall_back_to_rendered_text",
            pages_without_an_article_fall_back_to_rendered_text,
        ),
        LiveCaseSpec::new(
            "test_text_the_page_does_not_render_is_never_fetched",
            text_the_page_does_not_render_is_never_fetched,
        ),
        LiveCaseSpec::new(
            "test_a_page_whose_article_is_a_minor_section_is_fetched_as_rendered",
            a_page_whose_article_is_a_minor_section_is_fetched_as_rendered,
        ),
        LiveCaseSpec::new(
            "test_parallel_fetches_overlap_and_leave_no_tabs_behind",
            parallel_fetches_overlap_and_leave_no_tabs_behind,
        ),
        LiveCaseSpec::new(
            "test_one_unreachable_url_is_a_line_and_the_rest_still_return",
            one_unreachable_url_is_a_line_and_the_rest_still_return,
        ),
        LiveCaseSpec::new(
            "test_long_pages_truncate_and_the_continuation_resumes_them",
            long_pages_truncate_and_the_continuation_resumes_them,
        ),
        LiveCaseSpec::new(
            "test_long_pages_fetched_together_share_one_budget",
            long_pages_fetched_together_share_one_budget,
        ),
        LiveCaseSpec::new(
            "test_a_find_without_a_match_names_the_headings_and_the_page",
            a_find_without_a_match_names_the_headings_and_the_page,
        ),
    ],
)
.weight(44.0)
.shared_broker();

fn consent_wall(destination: &str) -> Vec<u8> {
    format!(
        "<html><head><title>Personalization settings &amp; cookies</title></head><body><button>Reject all</button><button>Accept all</button><script>setTimeout(() => location.replace({}), {CONSENT_WALL_MS});</script></body></html>",
        python_repr(destination)
    )
    .into_bytes()
}

fn paragraph(index: usize) -> String {
    let links = if index == 1 {
        " See <a href=\"/products/widget\">the widget page</a> or <a href=\"#top\">back to top</a>."
    } else {
        ""
    };
    format!(
        "<p>Paragraph {index} explains, in plain words, how the fixture article keeps its sentences long, its commas frequent, and its structure ordinary, so that main content extraction has enough text to score.{links}</p>"
    )
}

fn paragraphs(count: usize) -> String {
    (0..count).map(paragraph).collect()
}

fn article_page(title: &str, count: usize) -> Vec<u8> {
    format!(
        "<html><head><title>{title} | Fixture Site</title></head><body><nav><a href=\"/\">Home</a><a href=\"/about\">About us</a><a href=\"/pricing\">Pricing</a></nav><div class=\"cookie-banner\">We use cookies. Accept all cookies.</div><article><h1>{title}</h1>{}</article><aside class=\"sidebar\"><h3>Related</h3><ul><li>Sidebar link one</li><li>Sidebar link two</li></ul></aside><footer>Copyright footer boilerplate. All rights reserved.</footer></body></html>",
        paragraphs(count)
    )
    .into_bytes()
}

fn hidden_text_article() -> Vec<u8> {
    let [stylesheet, visibility, attribute] = HIDDEN_NOTICES;
    format!(
        "<html><head><title>Hidden Text | Fixture Site</title><style>.nojs {{ display: none; }} .ghost {{ visibility: hidden; }}</style></head><body><article><h1>Hidden Text</h1><div class=\"nojs\"><p>{stylesheet}</p></div>{}<p class=\"ghost\">{visibility}</p><p hidden>{attribute}</p></article></body></html>",
        paragraphs(8)
    )
    .into_bytes()
}

fn sectioned_article() -> Vec<u8> {
    let text = paragraphs(3);
    format!(
        "<html><head><title>Fixture Manual | Fixture Site</title><style>.nojs {{ display: none; }}</style></head><body><nav><h2>Site menu</h2><a href=\"/\">Home</a></nav><article>{text}<h2>Install <a href=\"/products/widget\">the widget</a></h2>{text}<pre># not a heading\nmake install</pre><h3>On Linux</h3>{text}<h2 class=\"nojs\">Hidden section</h2><h2>Upgrade</h2>{text}</article><aside class=\"sidebar\"><h3>Related</h3><ul><li>Sidebar link one</li></ul></aside></body></html>"
    )
    .into_bytes()
}

fn landing_page() -> Vec<u8> {
    let menu: String = (0..60)
        .map(|index| {
            format!("<li><a href=\"/section/{index}\">Section {index} overview and guides</a></li>")
        })
        .collect();
    format!(
        "<html><head><title>Downloads | Fixture Site</title><style>.nojs {{ display: none; }}</style></head><body><div class=\"nojs\"><p>{}</p></div><header><div class=\"banner\"><h1>Download the latest release</h1><a class=\"button\" href=\"/get\">Download Fixture 9.9.9</a></div></header><nav><ul>{menu}</ul></nav><section><h2>How to verify your download</h2>{}</section><footer><ul>{menu}</ul></footer></body></html>",
        HIDDEN_NOTICES[0],
        paragraphs(3)
    )
    .into_bytes()
}

#[derive(Debug, Default)]
struct Flight {
    in_flight: usize,
    peak_in_flight: usize,
}

fn engine_answer(name: &str, path: &str, request: &Request) -> (u16, Vec<u8>) {
    let asked = request.query_values("q").join(" ").to_lowercase();
    let walled = asked.contains(name)
        && asked.contains("walled")
        && request.query_values("passed").is_empty();
    if walled {
        let destination = format!("{path}?q={}&passed=1", quote(name, "/"));
        return (
            302,
            format!("/consent?continue={}", quote(&destination, "/")).into_bytes(),
        );
    }
    match engine_fixture(name) {
        Some(fixture) if asked.contains(name) => (200, fixture.to_vec()),
        Some(_) | None => (200, EMPTY_RESULTS.to_vec()),
    }
}

fn respond(flight: &Mutex<Flight>, request: &Request) -> (u16, Vec<u8>) {
    let path = request.path.as_str();
    if let Some(name) = path.strip_prefix("/engine/") {
        return engine_answer(name, path, request);
    }
    if let Some(index) = path.strip_prefix("/slow/") {
        {
            let mut flight = locked(flight);
            flight.in_flight += 1;
            flight.peak_in_flight = flight.peak_in_flight.max(flight.in_flight);
        }
        clock::pause(SLOW);
        locked(flight).in_flight -= 1;
        return (200, article_page(&format!("Slow Article {index}"), 8));
    }
    match path {
        "/consent" => (
            200,
            consent_wall(
                request
                    .query_values("continue")
                    .first()
                    .map_or("", String::as_str),
            ),
        ),
        "/article" => (200, article_page("Fixture Article", 8)),
        "/long" => (200, article_page("Long Fixture Article", 160)),
        "/hidden-text" => (200, hidden_text_article()),
        "/landing" => (200, landing_page()),
        "/manual" => (200, sectioned_article()),
        "/plain" => (200, b"<html><body><p>Tiny page.</p></body></html>".to_vec()),
        _ => (404, b"not found".to_vec()),
    }
}

struct SearchFetchPages {
    server: HttpServer,
    flight: Arc<Mutex<Flight>>,
}

impl SearchFetchPages {
    fn start() -> Result<Self, String> {
        let flight: Arc<Mutex<Flight>> = Arc::default();
        let server = {
            let flight = Arc::clone(&flight);
            HttpServer::start(
                move |request| {
                    if request.method != "GET" {
                        return Some(Response::status(501));
                    }
                    let (status, body) = respond(&flight, request);
                    if status == 302 {
                        return Some(Response {
                            status,
                            headers: vec![
                                (
                                    "Location".into(),
                                    String::from_utf8_lossy(&body).into_owned(),
                                ),
                                ("Content-Length".into(), "0".into()),
                            ],
                            body: Vec::new(),
                        });
                    }
                    Some(Response::new(status, "text/html; charset=utf-8", body))
                },
                None,
            )
            .map_err(|error| error.to_string())?
        };
        Ok(Self { server, flight })
    }

    fn origin(&self) -> String {
        self.server.base_url()
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.origin())
    }

    fn reset(&self) {
        locked(&self.flight).peak_in_flight = 0;
    }

    fn peak_in_flight(&self) -> usize {
        locked(&self.flight).peak_in_flight
    }
}

static SHARED_WEB: OnceLock<Result<SearchFetchPages, String>> = OnceLock::new();

fn shared_web() -> CaseOutcome<&'static SearchFetchPages> {
    SHARED_WEB
        .get_or_init(SearchFetchPages::start)
        .as_ref()
        .map_err(|error| CaseError::error("OSError", error))
}

fn with_web(
    ctx: &mut CaseContext<'_>,
    body: impl FnOnce(&mut CaseContext<'_>, &SearchFetchPages, &str) -> CaseOutcome,
) -> CaseOutcome {
    let web = shared_web()?;
    web.reset();
    let engines = local_engines(&web.origin());
    ordered_search_broker(ctx, &engines, |ctx| {
        let session = ctx.session_name("agent");
        body(ctx, web, &session)
    })
}

fn search_rows(result: &Value) -> Value {
    Value::Array(
        items(&result["results"])
            .iter()
            .map(|item| json!([item["title"], item["url"], item["snippet"]]))
            .collect(),
    )
}

fn expected_rows(name: &str) -> Value {
    let rows = EXPECTED
        .iter()
        .find(|(known, _)| *known == name)
        .map_or(&[][..], |(_, rows)| *rows);
    Value::Array(
        rows.iter()
            .map(|(title, url, snippet)| json!([title, url, snippet]))
            .collect(),
    )
}

fn fetched_pages(result: &Value) -> Vec<Value> {
    items(&result["pages"]).to_vec()
}

fn only_page(result: &Value) -> CaseOutcome<Value> {
    match items(&result["pages"]) {
        [page] => Ok(page.clone()),
        other => Err(CaseError::error(
            "ValueError",
            format!("expected one page, found {}", other.len()),
        )),
    }
}

fn each_engine_is_parsed_with_redirects_decoded(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    with_web(ctx, |ctx, _web, session| {
        for (name, _) in EXPECTED {
            ctx.subtest(&format!("engine={}", python_repr(name)), |ctx| {
                let result = ctx.session_result(session, &["search", name])?;
                ctx.assert_eq(*name, &result["engine"])?;
                ctx.assert_eq(expected_rows(name), search_rows(&result))
            });
        }
        Ok(())
    })
}

fn an_engine_without_results_falls_through_to_the_next(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    with_web(ctx, |ctx, _web, session| {
        let result = ctx.session_result(session, &["search", "bing"])?;
        let plain = ctx.cli(Some(session), &["search", "bing"])?;

        ctx.assert_eq("bing", &result["engine"])?;
        ctx.assert_eq(
            json!([{"engine": "duckduckgo", "reason": "no_results"}]),
            &result["skipped"],
        )?;
        ctx.assert_eq_msg(0, plain.status, &plain.stderr)?;
        let end = plain
            .stdout
            .find("2. ")
            .ok_or_else(|| CaseError::error("ValueError", "substring not found"))?;
        ctx.assert_eq(
            "engine: bing (skipped: duckduckgo no_results)\n1. Bing Result One\n   https://example.org/bing/guide?topic=a&page=2\n   The first organic snippet.\n",
            plain.stdout.get(..end).unwrap_or_default(),
        )
    })
}

fn results_behind_a_consent_wall_are_read_after_it_redirects(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    with_web(ctx, |ctx, _web, session| {
        let result = ctx.session_result(session, &["search", "bing walled"])?;

        ctx.assert_eq("bing", &result["engine"])?;
        ctx.assert_eq(expected_rows("bing"), search_rows(&result))
    })
}

fn the_limit_bounds_the_results(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    with_web(ctx, |ctx, _web, session| {
        let result = ctx.session_result(session, &["search", "duckduckgo", "--limit", "2"])?;

        ctx.assert_eq(2, items(&result["results"]).len())
    })
}

fn fetch_returns_main_content_without_boilerplate(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    with_web(ctx, |ctx, web, session| {
        let page = only_page(&ctx.session_result(session, &["fetch", &web.url("/article")])?)?;

        let content = text(&page["content"]);
        ctx.assert_eq("article", &page["extraction"])?;
        ctx.assert_contains("Paragraph 0 explains", &content)?;
        ctx.assert_contains("Paragraph 7 explains", &content)?;
        for boilerplate in [
            "Accept all cookies",
            "Sidebar link",
            "Copyright footer boilerplate",
            "About us",
        ] {
            ctx.assert_not_contains(boilerplate, &content)?;
        }
        ctx.assert_no_key("truncated", &page)
    })
}

fn fetched_content_keeps_link_targets_but_not_in_page_anchors(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    with_web(ctx, |ctx, web, session| {
        let page = only_page(&ctx.session_result(session, &["fetch", &web.url("/article")])?)?;

        let content = text(&page["content"]);
        ctx.assert_contains(
            &format!("[the widget page]({})", web.url("/products/widget")),
            &content,
        )?;
        ctx.assert_contains("or back to top.", &content)
    })
}

fn pages_without_an_article_fall_back_to_rendered_text(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    with_web(ctx, |ctx, web, session| {
        let page = only_page(&ctx.session_result(session, &["fetch", &web.url("/plain")])?)?;

        ctx.assert_eq("page", &page["extraction"])?;
        ctx.assert_eq("Tiny page.", &page["content"])
    })
}

fn text_the_page_does_not_render_is_never_fetched(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    with_web(ctx, |ctx, web, session| {
        let page = only_page(&ctx.session_result(session, &["fetch", &web.url("/hidden-text")])?)?;

        let content = text(&page["content"]);
        ctx.assert_eq("article", &page["extraction"])?;
        ctx.assert_contains("Paragraph 7 explains", &content)?;
        for notice in HIDDEN_NOTICES {
            ctx.assert_not_contains(notice, &content)?;
        }
        Ok(())
    })
}

fn a_page_whose_article_is_a_minor_section_is_fetched_as_rendered(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    with_web(ctx, |ctx, web, session| {
        let page = only_page(&ctx.session_result(session, &["fetch", &web.url("/landing")])?)?;

        let content = text(&page["content"]);
        ctx.assert_eq("page", &page["extraction"])?;
        ctx.assert_contains("Download Fixture 9.9.9", &content)?;
        ctx.assert_contains("How to verify your download", &content)?;
        ctx.assert_not_contains(HIDDEN_NOTICES[0], &content)
    })
}

fn parallel_fetches_overlap_and_leave_no_tabs_behind(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    with_web(ctx, |ctx, web, session| {
        let before = ctx.session_result(session, &["tab", "list"])?;
        let urls: Vec<String> = (0..4)
            .map(|index| web.url(&format!("/slow/{index}")))
            .collect();
        let mut arguments = vec!["fetch"];
        arguments.extend(urls.iter().map(String::as_str));

        let pages = fetched_pages(&ctx.session_result(session, &arguments)?);
        let after = ctx.session_result(session, &["tab", "list"])?;

        ctx.assert_eq(
            &urls,
            pages
                .iter()
                .map(|page| text(&page["url"]))
                .collect::<Vec<_>>(),
        )?;
        ctx.assert_eq(
            (0..4)
                .map(|index| format!("Slow Article {index}"))
                .collect::<Vec<_>>(),
            pages
                .iter()
                .map(|page| {
                    text(&page["title"])
                        .split(" |")
                        .next()
                        .unwrap_or_default()
                        .to_owned()
                })
                .collect::<Vec<_>>(),
        )?;
        let peak = count_f64(web.peak_in_flight());
        assert_at_least(ctx, peak, 2.0, "")?;
        assert_at_most(ctx, peak, count_f64(FETCH_CONCURRENCY), "")?;
        ctx.assert_eq(&before["tabs"], &after["tabs"])
    })
}

fn one_unreachable_url_is_a_line_and_the_rest_still_return(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    with_web(ctx, |ctx, web, session| {
        let pages = fetched_pages(&ctx.session_result(
            session,
            &[
                "fetch",
                "http://127.0.0.1:9/unreachable",
                &web.url("/article"),
            ],
        )?);

        let first = pages.first().cloned().unwrap_or_default();
        let second = pages.get(1).cloned().unwrap_or_default();
        ctx.assert_eq("navigation_failed", &first["error"]["code"])?;
        ctx.assert_eq("article", &second["extraction"])?;
        let plain = ctx.cli(
            Some(session),
            &[
                "fetch",
                "http://127.0.0.1:9/unreachable",
                &web.url("/plain"),
            ],
        )?;
        ctx.assert_eq_msg(0, plain.status, &plain.stderr)?;
        ctx.assert_eq(1, plain.stdout.matches("failed: navigation_failed").count())?;
        ctx.assert_contains("Tiny page.", &plain.stdout)
    })
}

fn truncation_line(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("truncated at byte ") else {
        return false;
    };
    let Some((at, rest)) = rest.split_once(" of ") else {
        return false;
    };
    let Some((total, rest)) = rest.split_once("; continue: betake fetch ") else {
        return false;
    };
    let Some((url, from)) = rest.rsplit_once(" --from ") else {
        return false;
    };
    digits(at) && digits(total) && non_space_token(url) && digits(from)
}

fn long_pages_truncate_and_the_continuation_resumes_them(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    with_web(ctx, |ctx, web, session| {
        let url = web.url("/long");

        let first = only_page(&ctx.session_result(session, &["fetch", &url])?)?;
        let mut pieces = vec![text(&first["content"])];
        let mut page = first.clone();
        while truthy(&page["truncated"]) {
            let tokens = shell_words(&text(&page["continue"]))?;
            ctx.assert_eq(
                json!(["betake", "fetch", url]),
                tokens.iter().take(3).collect::<Vec<_>>(),
            )?;
            let arguments: Vec<&str> = tokens.iter().skip(1).map(String::as_str).collect();
            page = only_page(&ctx.session_result(session, &arguments)?)?;
            pieces.push(text(&page["content"]));
        }
        let full = only_page(&ctx.session_result(session, &["fetch", &url, "--full"])?)?;

        ctx.assert_true(truthy(&first["truncated"]), "")?;
        assert_at_most(
            ctx,
            count_f64(text(&first["content"]).len()),
            count_f64(FETCH_CONTENT_BYTES),
            "",
        )?;
        assert_above(ctx, count_f64(pieces.len()), 1.0, "")?;
        ctx.assert_no_key("truncated", &full)?;
        ctx.assert_eq(&full["content"], pieces.concat())?;
        let plain = ctx.cli(Some(session), &["fetch", &url])?;
        let last = plain
            .stdout
            .lines()
            .last()
            .ok_or_else(|| CaseError::error("IndexError", "list index out of range"))?;
        if truncation_line(last) {
            return Ok(());
        }
        ctx.fail(format!(
            "Regex didn't match: truncation line not found in {}",
            shown(&last)
        ))
    })
}

fn long_pages_fetched_together_share_one_budget(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    with_web(ctx, |ctx, web, session| {
        let urls: Vec<String> = (0..3)
            .map(|index| web.url(&format!("/long?copy={index}")))
            .collect();
        let mut arguments = vec!["fetch"];
        arguments.extend(urls.iter().map(String::as_str));

        let pages = fetched_pages(&ctx.session_result(session, &arguments)?);
        let full = only_page(&ctx.session_result(session, &["fetch", &urls[0], "--full"])?)?;

        let contents: Vec<String> = pages.iter().map(|page| text(&page["content"])).collect();
        assert_at_most(
            ctx,
            count_f64(contents.iter().map(String::len).sum()),
            count_f64(FETCH_BATCH_CONTENT_BYTES),
            "",
        )?;
        ctx.assert_eq(urls.len(), pages.len())?;
        for ((page, content), url) in pages.iter().zip(&contents).zip(&urls) {
            assert_above(ctx, count_f64(content.len()), 0.0, url)?;
            ctx.assert_eq(
                format!("betake fetch '{url}' --from {}", content.len()),
                &page["continue"],
            )?;
        }
        let rest = shell_words(&text(&pages[0]["continue"]))?;
        let arguments: Vec<&str> = rest.iter().skip(1).map(String::as_str).collect();
        let next = only_page(&ctx.session_result(session, &arguments)?)?;
        ctx.assert_true(
            text(&full["content"]).starts_with(&format!(
                "{}{}",
                contents[0],
                text(&next["content"])
            )),
            "the continuation does not resume the page",
        )
    })
}

fn a_find_without_a_match_names_the_headings_and_the_page(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    with_web(ctx, |ctx, web, session| {
        for (path, extraction, headings) in [
            (
                "/manual",
                "article",
                json!(["## Install the widget", "### On Linux", "## Upgrade"]),
            ),
            (
                "/landing",
                "page",
                json!([
                    "# Download the latest release",
                    "## How to verify your download"
                ]),
            ),
        ] {
            ctx.subtest(&format!("path={}", python_repr(path)), |ctx| {
                let url = web.url(path);
                let page = only_page(
                    &ctx.session_result(session, &["fetch", &url, "--find", "zebra crossing"])?,
                )?;
                ctx.assert_eq(0, &page["matches"])?;
                ctx.assert_eq(extraction, &page["extraction"])?;
                ctx.assert_no_key("content", &page)?;
                ctx.assert_eq(&headings, &page["headings"])?;
                ctx.assert_eq(format!("betake fetch {url}"), &page["continue"])?;

                let whole = only_page(&ctx.session_result(session, &["fetch", &url])?)?;
                ctx.assert_eq(&whole["total_bytes"], &page["total_bytes"])
            });
        }
        Ok(())
    })
}

fn python_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::from(quote);
    for character in text.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            each if each == quote => {
                out.push('\\');
                out.push(each);
            }
            each => out.push(each),
        }
    }
    out.push(quote);
    out
}

fn shell_words(line: &str) -> CaseOutcome<Vec<String>> {
    let mut words = Vec::new();
    let mut current: Option<String> = None;
    let mut characters = line.chars();
    while let Some(character) = characters.next() {
        match character {
            '\'' => {
                let word = current.get_or_insert_with(String::new);
                loop {
                    match characters.next() {
                        Some('\'') => break,
                        Some(each) => word.push(each),
                        None => return Err(CaseError::error("ValueError", "No closing quotation")),
                    }
                }
            }
            '"' => {
                let word = current.get_or_insert_with(String::new);
                loop {
                    match characters.next() {
                        Some('"') => break,
                        Some('\\') => match characters.next() {
                            Some(escaped @ ('\\' | '"' | '$' | '`')) => word.push(escaped),
                            Some('\n') => {}
                            Some(other) => {
                                word.push('\\');
                                word.push(other);
                            }
                            None => {
                                return Err(CaseError::error("ValueError", "No closing quotation"));
                            }
                        },
                        Some(each) => word.push(each),
                        None => return Err(CaseError::error("ValueError", "No closing quotation")),
                    }
                }
            }
            '\\' => match characters.next() {
                Some('\n') => {}
                Some(escaped) => current.get_or_insert_with(String::new).push(escaped),
                None => return Err(CaseError::error("ValueError", "No escaped character")),
            },
            each if each.is_whitespace() => {
                if let Some(word) = current.take() {
                    words.push(word);
                }
            }
            each => current.get_or_insert_with(String::new).push(each),
        }
    }
    if let Some(word) = current {
        words.push(word);
    }
    Ok(words)
}

#[cfg(test)]
mod tests {
    use super::truncation_line;

    #[test]
    fn a_truncation_line_names_where_to_continue() {
        assert!(truncation_line(
            "truncated at byte 11980 of 52000; continue: betake fetch http://127.0.0.1:1/long --from 11980"
        ));
        assert!(!truncation_line(
            "truncated at byte 11980 of 52000; continue: betake fetch http://127.0.0.1:1/long"
        ));
        assert!(!truncation_line(
            "truncated at byte x of 52000; continue: betake fetch http://127.0.0.1:1/long --from 1"
        ));
    }
}
