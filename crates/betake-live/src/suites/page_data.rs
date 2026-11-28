use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::Value;

use super::slice1_helpers::{
    CSRF_TOKEN, LANDING_PATH, MoreChecks, PAPER_AUTHORS, PAPER_PATH, PaperSite, Regex, Signal,
    escape, pages_url, text_of, wrote,
};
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
            "test_meta_tags_are_read_by_name_without_a_request",
            meta_tags_are_read_by_name_without_a_request,
        ),
    ],
)
.weight(21.0)
.shared_broker();

const REDACTED: &str = "[redacted]";
const TOKEN_SENTINEL: &str = "tok-sentinel-51b7";
const QUERY_SENTINEL: &str = "query-sentinel-9e02";
const HELD_SECONDS: Duration = Duration::from_secs(60);
const RELEASE_AFTER: Duration = Duration::from_millis(500);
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
