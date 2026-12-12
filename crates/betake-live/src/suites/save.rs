use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use crate::clock;
use crate::fixtures::{HttpServer, LOOPBACK, Request, Response};
use crate::harness::{looked_refs, snapshot_ref};
use crate::image::RgbImage;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, shown,
};
use crate::suites::slice3_helpers::studio::{
    Evidence, PRESS_PATH, SWATCH_PATH, StudioSite, assert_task_passes, png_image, press_photos,
};
use crate::suites::slice3_helpers::{
    assert_almost, deadline_after, fixture_page, locked, read_file, text, truthy, without,
};

const MEDIA_PAGE: &str = r##"<!doctype html><html><head><title>Media</title></head><body>
<h1>Media</h1>
<svg role="img" aria-label="Logo mark" width="40" height="40" viewBox="0 0 40 40">
<circle cx="20" cy="20" r="18" fill="#123456"/></svg>
<div role="img" aria-label="Hero banner"
 style="width:120px;height:60px;background-image:url('hero.png')"></div>
<figure><video poster="poster.png" width="160" height="90"></video>
<figcaption>Launch film</figcaption></figure>
<canvas role="img" aria-label="Signature" width="120" height="40"></canvas>
<script>
const context = document.querySelector('canvas').getContext('2d');
context.fillStyle = '#7a1f9c';
context.fillRect(0, 0, 120, 40);
let touched = 0;
const watch = (owner, name) => {
  const original = owner[name];
  owner[name] = function (...args) {
    touched += 1;
    document.title = 'touched ' + touched;
    return original.apply(this, args);
  };
};
watch(HTMLCanvasElement.prototype, 'toDataURL');
watch(HTMLCanvasElement.prototype, 'toBlob');
watch(HTMLCanvasElement.prototype, 'captureStream');
watch(CanvasRenderingContext2D.prototype, 'getImageData');
watch(XMLSerializer.prototype, 'serializeToString');
watch(window, 'getComputedStyle');
</script></body></html>
"##;
const TRAILER_PAGE: &str = r#"<!doctype html><html><head><title>Trailer</title></head><body>
<h1>Harbor Atlas</h1>
<video controls width="320" height="180" poster="/trailer/poster.png" preload="none"
 aria-label="Harbor Atlas trailer"></video>
<video controls width="320" height="180" preload="none" aria-label="Harbor Atlas teaser"></video>
<div aria-label="Harbor Atlas notes">Filmed at dawn</div>
<span aria-label="Harbor Atlas credits">Crew</span>
</body></html>
"#;
const UNREFERENCED_NAMES: [&str; 3] = [
    "Harbor Atlas teaser",
    "Harbor Atlas notes",
    "Harbor Atlas credits",
];
const STORED_TAG: &str = "\"v1\"";
const COVER_DELAY: Duration = Duration::from_secs(1);
const FRESH_FOR_AN_HOUR: &str = "max-age=3600";
const REVALIDATED_EACH_TIME: &str = "no-cache";
const EARLIER_PAGE: &str = "<!doctype html><html><head><title>Earlier</title></head><body><img src=\"{storage}/avatar.png\" alt=\"Avatar\" width=\"64\" height=\"64\" onload=\"document.title = 'Earlier shown'\"><a href=\"/portfolio\" target=\"_blank\" rel=\"opener\">Portfolio</a></body></html>";
const PORTFOLIO_PAGE: &str = "<!doctype html><html><head><title>Portfolio</title></head><body><button type=\"button\">Meet Mara <img src=\"{storage}/avatar.png\" alt=\"Mara Lindqvist\" width=\"64\" height=\"64\"></button><div role=\"img\" aria-label=\"Tidewater cover\" style=\"width:160px;height:120px;background-image:url('{storage}/cover.png')\"></div></body></html>";
const WATCHED_PAGE: &str = r#"<!doctype html><html><head><title>Watched</title></head><body>
<img src="/harbor-40.png" srcset="/harbor-40.png 40w, /harbor-80.png 80w" sizes="20px"
 alt="Harbor" width="40" height="30">
<button type="button" onclick="navigator.sendBeacon('/report', 'timeline ' +
 performance.getEntriesByType('resource').map((entry) => entry.name).join(' '))">Report</button>
<script>
navigator.serviceWorker.addEventListener('controllerchange', () => {
  document.title = 'Watched controlled';
});
navigator.serviceWorker.register('/watch.js');
</script></body></html>
"#;
const WATCHING_WORKER: &str = r"self.addEventListener('install', () => self.skipWaiting());
self.addEventListener('activate', (event) => event.waitUntil(self.clients.claim()));
self.addEventListener('fetch', (event) => {
  if (event.request.url.endsWith('/report')) return;
  event.waitUntil(fetch('/report', {method: 'POST', body: 'worker ' + event.request.url}));
});
";

fn hero() -> Vec<u8> {
    png_image(30, 20, (220, 40, 40))
}

fn poster() -> Vec<u8> {
    png_image(32, 18, (20, 40, 220))
}

fn avatar() -> Vec<u8> {
    png_image(64, 64, (180, 90, 30))
}

fn cover() -> Vec<u8> {
    png_image(160, 120, (30, 90, 180))
}

fn harbor_small() -> Vec<u8> {
    png_image(40, 30, (20, 120, 140))
}

fn harbor_large() -> Vec<u8> {
    png_image(80, 60, (20, 120, 140))
}

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_save",
    "LiveSaveTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_read_marks_the_press_photo_with_a_ref_that_saves_its_largest_source",
            read_marks_the_press_photo_with_a_ref_that_saves_its_largest_source,
        ),
        LiveCaseSpec::new(
            "test_read_marks_the_swatch_figure_with_a_ref_that_saves_its_canvas",
            read_marks_the_swatch_figure_with_a_ref_that_saves_its_canvas,
        ),
        LiveCaseSpec::new(
            "test_an_image_is_saved_at_its_largest_source",
            an_image_is_saved_at_its_largest_source,
        ),
        LiveCaseSpec::new("test_a_canvas_is_saved_as_drawn", a_canvas_is_saved_as_drawn),
        LiveCaseSpec::new(
            "test_each_kind_of_media_is_saved_without_the_page_noticing",
            each_kind_of_media_is_saved_without_the_page_noticing,
        ),
        LiveCaseSpec::new(
            "test_read_and_look_mark_each_kind_of_media_without_the_page_noticing",
            read_and_look_mark_each_kind_of_media_without_the_page_noticing,
        ),
        LiveCaseSpec::new(
            "test_a_named_video_with_a_poster_has_a_ref_that_saves_its_poster",
            a_named_video_with_a_poster_has_a_ref_that_saves_its_poster,
        ),
        LiveCaseSpec::new(
            "test_an_image_a_new_document_revalidated_is_saved_from_what_the_tab_received",
            an_image_a_new_document_revalidated_is_saved_from_what_the_tab_received,
        ),
        LiveCaseSpec::new(
            "test_an_image_the_browser_drew_from_its_memory_cache_is_saved_from_its_ref_and_its_button",
            an_image_the_browser_drew_from_its_memory_cache_is_saved_from_its_ref_and_its_button,
        ),
        LiveCaseSpec::new(
            "test_an_image_the_tab_only_saw_revalidated_is_refused_with_the_reason",
            an_image_the_tab_only_saw_revalidated_is_refused_with_the_reason,
        ),
        LiveCaseSpec::new(
            "test_a_cover_the_page_is_still_loading_as_a_background_is_saved_from_what_it_receives",
            a_cover_the_page_is_still_loading_as_a_background_is_saved_from_what_it_receives,
        ),
        LiveCaseSpec::new(
            "test_an_image_save_loads_shows_the_page_only_the_address_the_page_wrote",
            an_image_save_loads_shows_the_page_only_the_address_the_page_wrote,
        ),
    ],
)
.weight(33.0)
.shared_broker();

fn content_type(path: &str) -> &'static str {
    if path.ends_with(".png") {
        "image/png"
    } else if path.ends_with(".js") {
        "text/javascript"
    } else {
        "text/html"
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
struct StoredRequest {
    path: String,
    conditional: bool,
    destination: String,
}

#[derive(Debug, Default)]
struct CachingRecord {
    requests: Vec<StoredRequest>,
    reports: Vec<String>,
}

type Routes = BTreeMap<String, Vec<u8>>;

fn caching_answer(
    record: &Mutex<CachingRecord>,
    routes: &Routes,
    cache_control: &str,
    delays: &BTreeMap<String, Duration>,
    request: &Request,
) -> Response {
    match request.method.as_str() {
        "POST" => {
            locked(record)
                .reports
                .push(String::from_utf8_lossy(&request.body).into_owned());
            Response::status(204)
        }
        "GET" => {
            let tag = request.header("If-None-Match");
            if let Some(destination) = request.header("Sec-Fetch-Dest") {
                locked(record).requests.push(StoredRequest {
                    path: request.target.clone(),
                    conditional: tag.is_some(),
                    destination: destination.to_owned(),
                });
            }
            let body = routes.get(&request.target);
            clock::pause(delays.get(&request.target).copied().unwrap_or_default());
            let Some(body) = body else {
                return Response::status(404);
            };
            if tag == Some(STORED_TAG) {
                return Response {
                    status: 304,
                    headers: vec![
                        ("Cache-Control".into(), cache_control.into()),
                        ("ETag".into(), STORED_TAG.into()),
                    ],
                    body: Vec::new(),
                };
            }
            Response::new(200, content_type(&request.target), body.clone())
                .with_header("Cache-Control", cache_control)
                .with_header("ETag", STORED_TAG)
        }
        _ => Response::status(501),
    }
}

struct CachingSite {
    host: &'static str,
    server: HttpServer,
    record: Arc<Mutex<CachingRecord>>,
}

impl CachingSite {
    fn start(
        host: &'static str,
        routes: Routes,
        cache_control: &'static str,
        delays: BTreeMap<String, Duration>,
    ) -> CaseOutcome<Self> {
        let record: Arc<Mutex<CachingRecord>> = Arc::default();
        let server = {
            let record = Arc::clone(&record);
            HttpServer::start(
                move |request| {
                    Some(caching_answer(
                        &record,
                        &routes,
                        cache_control,
                        &delays,
                        request,
                    ))
                },
                None,
            )
            .map_err(|error| CaseError::error("OSError", error))?
        };
        Ok(Self {
            host,
            server,
            record,
        })
    }

    fn base_url(&self) -> String {
        format!("http://{}:{}", self.host, self.server.port())
    }

    fn requests(&self) -> Vec<StoredRequest> {
        locked(&self.record).requests.clone()
    }

    fn fetched(&self, path: &str) -> Vec<StoredRequest> {
        self.requests()
            .into_iter()
            .filter(|request| request.path == path)
            .collect()
    }

    fn destinations(&self) -> BTreeSet<String> {
        self.requests()
            .into_iter()
            .map(|request| request.destination)
            .collect()
    }

    fn await_request(&self, path: &str) -> CaseOutcome {
        let deadline = deadline_after(Duration::from_secs(5));
        while clock::now() < deadline {
            if !self.fetched(path).is_empty() {
                return Ok(());
            }
            clock::pause(Duration::from_millis(50));
        }
        Err(CaseError::Failed(format!(
            "the page never requested {path}: {}",
            shown(&self.requests())
        )))
    }

    fn reported(&self, kind: &str) -> CaseOutcome<Vec<String>> {
        let prefix = format!("{kind} ");
        let deadline = deadline_after(Duration::from_secs(5));
        while clock::now() < deadline {
            let found: Vec<String> = locked(&self.record)
                .reports
                .iter()
                .filter_map(|report| report.strip_prefix(&prefix).map(str::to_owned))
                .collect();
            if !found.is_empty() {
                return Ok(found);
            }
            clock::pause(Duration::from_millis(50));
        }
        Err(CaseError::Failed(format!(
            "the page reported no {kind}: {}",
            shown(&locked(&self.record).reports)
        )))
    }
}

fn portfolio_sites(
    storage_cache_control: &'static str,
    storage_delays: BTreeMap<String, Duration>,
) -> CaseOutcome<(CachingSite, CachingSite)> {
    let stored: Routes = [
        ("/avatar.png".to_owned(), avatar()),
        ("/cover.png".to_owned(), cover()),
    ]
    .into_iter()
    .collect();
    let storage = CachingSite::start("localhost", stored, storage_cache_control, storage_delays)?;
    let pages: Routes = [("/earlier", EARLIER_PAGE), ("/portfolio", PORTFOLIO_PAGE)]
        .into_iter()
        .map(|(path, page)| {
            (
                path.to_owned(),
                page.replace("{storage}", &storage.base_url()).into_bytes(),
            )
        })
        .collect();
    let site = CachingSite::start(LOOPBACK, pages, FRESH_FOR_AN_HOUR, BTreeMap::new())?;
    Ok((site, storage))
}

fn browsing<T>(
    ctx: &mut CaseContext<'_>,
    body: impl FnOnce(&mut CaseContext<'_>, &StudioSite, &str) -> CaseOutcome<T>,
) -> CaseOutcome<T> {
    let server = StudioSite::start()?;
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        body(ctx, &server, &session)
    })
}

fn full_ref(ctx: &CaseContext<'_>, session: &str, name: &str) -> CaseOutcome<String> {
    let content = text(&ctx.session_result(session, &["snapshot"])?["content"]);
    Ok(format!("@{}", snapshot_ref(&content, name)?))
}

fn await_title(ctx: &CaseContext<'_>, session: &str, title: &str) -> CaseOutcome {
    let deadline = deadline_after(Duration::from_secs(10));
    while clock::now() < deadline {
        if ctx.session_result(session, &["get", "title"])?["title"] == title {
            return Ok(());
        }
        clock::pause(Duration::from_millis(100));
    }
    ctx.fail(format!("the page never showed the title {}", shown(&title)))
}

fn opened_tab(ctx: &CaseContext<'_>, session: &str, url: &str) -> CaseOutcome<String> {
    let deadline = deadline_after(Duration::from_secs(5));
    while clock::now() < deadline {
        let tabs = ctx.session_result(session, &["tab", "list"])?["tabs"].clone();
        let Value::Array(tabs) = tabs else {
            return Err(CaseError::Failed("the tab list is not a list".into()));
        };
        for tab in tabs {
            if tab["url"] == url {
                return Ok(text(&tab["tab_id"]));
            }
        }
        clock::pause(Duration::from_millis(50));
    }
    ctx.fail(format!("{url} did not open in the session"))
}

fn marked(ctx: &CaseContext<'_>, session: &str, name: &str) -> CaseOutcome<String> {
    let content = text(&ctx.session_result(session, &["read"])?["content"]);
    let found = content.split('\n').find_map(|line| {
        let reference = line
            .strip_prefix(name)?
            .strip_prefix(" [")?
            .strip_suffix(']')?;
        let digits = reference.strip_prefix("@e")?;
        (!digits.is_empty() && digits.chars().all(|each| each.is_ascii_digit()))
            .then(|| reference.to_owned())
    });
    found.ok_or(CaseError::Failed(content))
}

type Listed = BTreeMap<String, (String, String, Vec<i64>)>;

fn listed(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<Listed> {
    let looked = ctx.session_result(session, &["look"])?;
    Ok(looked_refs(&looked)?
        .into_iter()
        .map(|entry| {
            (
                entry.name.unwrap_or_else(|| "None".to_owned()),
                (entry.r#ref, entry.role, entry.r#box),
            )
        })
        .collect())
}

fn listed_entry<'l>(listed: &'l Listed, name: &str) -> CaseOutcome<&'l (String, String, Vec<i64>)> {
    listed
        .get(name)
        .ok_or_else(|| CaseError::error("KeyError", shown(&name)))
}

fn saved_bytes(saved: &Value) -> CaseOutcome<Vec<u8>> {
    read_file(Path::new(&text(&saved["path"])))
}

fn saved_image(saved: &Value) -> CaseOutcome<RgbImage> {
    RgbImage::open(Path::new(&text(&saved["path"])))
}

fn ratio(width: u32, height: u32) -> f64 {
    f64::from(width) / f64::from(height)
}

fn read_marks_the_press_photo_with_a_ref_that_saves_its_largest_source(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let (base, photo, saved, listed) = browsing(ctx, |ctx, server, session| {
        ctx.session_result(
            session,
            &["tab", "new", &format!("{}{PRESS_PATH}", server.base_url())],
        )?;
        let photo = marked(ctx, session, "Harbor at dawn")?;
        let saved = ctx.session_result(session, &["save", &photo])?;
        let listed = listed(ctx, session)?;
        Ok((server.base_url(), photo, saved, listed))
    })?;

    let photos = press_photos();
    let largest = photos
        .last()
        .cloned()
        .ok_or_else(|| CaseError::error("IndexError", "no photos"))?;
    ctx.assert_eq(&largest.content, saved_bytes(&saved)?)?;
    ctx.assert_eq(format!("{base}{}", largest.path), &saved["source"])?;
    let (reference, role, boxed) = listed_entry(&listed, "Harbor at dawn")?;
    ctx.assert_eq([&photo, "img"], [reference.as_str(), role.as_str()])?;
    let [_, _, width, height] = boxed.as_slice() else {
        return Err(CaseError::error("ValueError", shown(boxed)));
    };
    let shape = i32::try_from(*width).map_or(f64::NAN, f64::from)
        / i32::try_from(*height).map_or(f64::NAN, f64::from);
    assert_almost(ctx, 320.0 / 200.0, shape, 0.02, "")
}

fn read_marks_the_swatch_figure_with_a_ref_that_saves_its_canvas(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let (figure, saved, listed) = browsing(ctx, |ctx, server, session| {
        ctx.session_result(
            session,
            &["tab", "new", &format!("{}{SWATCH_PATH}", server.base_url())],
        )?;
        let figure = marked(ctx, session, "Harbor green")?;
        let saved = ctx.session_result(session, &["save", &figure])?;
        let listed = listed(ctx, session)?;
        Ok((figure, saved, listed))
    })?;

    ctx.assert_eq(
        json!(["canvas", "image/png"]),
        json!([saved["kind"], saved["type"]]),
    )?;
    let (reference, role, _) = listed_entry(&listed, "Harbor green")?;
    ctx.assert_eq(
        [figure.as_str(), "figure"],
        [reference.as_str(), role.as_str()],
    )
}

fn an_image_is_saved_at_its_largest_source(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let (base, first, again, requests) = browsing(ctx, |ctx, server, session| {
        ctx.session_result(
            session,
            &["tab", "new", &format!("{}{PRESS_PATH}", server.base_url())],
        )?;
        let photo = full_ref(ctx, session, "Harbor at dawn")?;

        let first = ctx.session_result(session, &["save", &photo])?;
        let again = ctx.session_result(session, &["save", &photo])?;
        let (_, requests) = server.snapshot();
        Ok((server.base_url(), first, again, requests))
    })?;

    let photos = press_photos();
    let (Some(smallest), Some(largest)) = (photos.first(), photos.last()) else {
        return Err(CaseError::error("IndexError", "no photos"));
    };
    ctx.assert_eq(&largest.content, saved_bytes(&first)?)?;
    ctx.assert_eq(
        json!({
            "name": "harbor-1600.png",
            "type": "image/png",
            "size": largest.content.len(),
            "kind": "image",
            "source": format!("{base}{}", largest.path),
            "loaded": true,
        }),
        without(&first, "path"),
    )?;
    ctx.assert_false(truthy(&again["loaded"]), "")?;
    let count = |path: &str| {
        let wanted = format!("GET {path}");
        requests.iter().filter(|each| **each == wanted).count()
    };
    ctx.assert_eq_msg(1, count(&largest.path), &shown(&requests))?;
    ctx.assert_eq_msg(0, count(&smallest.path), &shown(&requests))
}

fn a_canvas_is_saved_as_drawn(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let saved = browsing(ctx, |ctx, server, session| {
        ctx.session_result(
            session,
            &["tab", "new", &format!("{}{SWATCH_PATH}", server.base_url())],
        )?;
        let reference = full_ref(ctx, session, "Harbor green")?;
        ctx.session_result(session, &["save", &reference])
    })?;

    let image = saved_image(&saved)?;
    let (width, height) = image.size();
    let (red, green, blue) = image.pixel(width / 2, height / 2)?;
    let answer = format!("#{red:02x}{green:02x}{blue:02x}");

    ctx.assert_eq(
        json!(["canvas", "image/png"]),
        json!([saved["kind"], saved["type"]]),
    )?;
    ctx.assert_no_key("source", &saved)?;
    ctx.assert_eq(0, width % 240)?;
    assert_almost(ctx, 1.5, ratio(width, height), 0.02, "")?;
    assert_task_passes(
        ctx,
        "swatch-hex",
        &Evidence {
            answer,
            submissions: Vec::new(),
            requests: Vec::new(),
        },
    )
}

const MEDIA_NAMES: [&str; 4] = ["Logo mark", "Hero banner", "Launch film", "Signature"];

fn media_url(ctx: &CaseContext<'_>) -> CaseOutcome<String> {
    fixture_page(ctx, "hero.png", &hero())?;
    fixture_page(ctx, "poster.png", &poster())?;
    fixture_page(ctx, "media.html", MEDIA_PAGE.as_bytes())
}

fn each_kind_of_media_is_saved_without_the_page_noticing(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let url = media_url(ctx)?;
    let (saved, title) = browsing(ctx, |ctx, _server, session| {
        ctx.session_result(session, &["tab", "new", &url])?;
        let mut saved = BTreeMap::new();
        for name in MEDIA_NAMES {
            let reference = full_ref(ctx, session, name)?;
            saved.insert(name, ctx.session_result(session, &["save", &reference])?);
        }
        let title = ctx.session_result(session, &["get", "title"])?["title"].clone();
        Ok((saved, title))
    })?;

    let stored = |name: &str| -> CaseOutcome<Vec<u8>> {
        saved
            .get(name)
            .ok_or_else(|| CaseError::error("KeyError", shown(&name)))
            .and_then(saved_bytes)
    };
    ctx.assert_eq("Media", &title)?;
    ctx.assert_eq(
        json!({
            "Logo mark": ["svg", "image/svg+xml"],
            "Hero banner": ["background", "image/png"],
            "Launch film": ["poster", "image/png"],
            "Signature": ["canvas", "image/png"],
        }),
        saved
            .iter()
            .map(|(name, result)| ((*name).to_owned(), json!([result["kind"], result["type"]])))
            .collect::<serde_json::Map<_, _>>(),
    )?;
    let logo = stored("Logo mark")?;
    ctx.assert_true(logo.windows(7).any(|window| window == b"<circle"), "")?;
    ctx.assert_eq(hero(), stored("Hero banner")?)?;
    ctx.assert_eq(poster(), stored("Launch film")?)?;
    let signature = saved
        .get("Signature")
        .ok_or_else(|| CaseError::error("KeyError", "'Signature'"))?;
    let image = saved_image(signature)?;
    let pixel = image.pixel(image.width() / 2, 2)?;
    ctx.assert_eq([0x7A, 0x1F, 0x9C], [pixel.0, pixel.1, pixel.2])
}

fn read_and_look_mark_each_kind_of_media_without_the_page_noticing(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let url = media_url(ctx)?;
    let (content, listed, saved, title) = browsing(ctx, |ctx, _server, session| {
        ctx.session_result(session, &["tab", "new", &url])?;
        let content = text(&ctx.session_result(session, &["read"])?["content"]);
        let listed = listed(ctx, session)?;
        let mut saved = BTreeMap::new();
        for name in MEDIA_NAMES {
            let (reference, _, _) = listed_entry(&listed, name)?;
            saved.insert(
                name.to_owned(),
                ctx.session_result(session, &["save", reference])?["kind"].clone(),
            );
        }
        let title = ctx.session_result(session, &["get", "title"])?["title"].clone();
        Ok((content, listed, saved, title))
    })?;

    let expected = "Media\nLogo mark [@e1]\nHero banner [@e2]\nLaunch film [@e3]\nSignature [@e4]";
    if content != expected && content != format!("{expected}\n") {
        return ctx.fail(format!(
            "Regex didn't match: the media marks not found in {}",
            shown(&content)
        ));
    }
    let mut expected_refs = BTreeMap::new();
    let mut listed_refs = BTreeMap::new();
    for (index, name) in MEDIA_NAMES.iter().enumerate() {
        expected_refs.insert(*name, format!("@e{}", index + 1));
        listed_refs.insert(*name, listed_entry(&listed, name)?.0.clone());
    }
    ctx.assert_eq(expected_refs, listed_refs)?;
    ctx.assert_eq(
        json!({
            "Logo mark": "svg",
            "Hero banner": "background",
            "Launch film": "poster",
            "Signature": "canvas",
        }),
        saved,
    )?;
    ctx.assert_eq("Media", &title)
}

fn a_named_video_with_a_poster_has_a_ref_that_saves_its_poster(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    fixture_page(ctx, "trailer/poster.png", &poster())?;
    let url = fixture_page(ctx, "trailer.html", TRAILER_PAGE.as_bytes())?;
    let (snapshot, videos, named, saved, found_saved) = browsing(ctx, |ctx, _server, session| {
        ctx.session_result(session, &["tab", "new", &url])?;
        let snapshot = text(&ctx.session_result(session, &["snapshot"])?["content"]);
        let reference = format!(
            "@{}",
            snapshot_ref(&snapshot, "video \"Harbor Atlas trailer\"")?
        );
        let saved = ctx.session_result(session, &["save", &reference])?;
        let videos = ctx.session_result(session, &["find", "role", "video"])?;
        let named = ctx.session_result(
            session,
            &["find", "role", "video", "--name", "Harbor Atlas trailer"],
        )?;
        let found_saved =
            ctx.session_result(session, &["save", &text(&named["matches"][0]["ref"])])?;
        Ok((snapshot, videos, named, saved, found_saved))
    })?;

    for name in UNREFERENCED_NAMES {
        let quoted = format!("\"{name}\"");
        for line in snapshot.lines().filter(|line| line.contains(&quoted)) {
            ctx.assert_false(line.contains("[ref="), line)?;
        }
    }
    for found in [&videos, &named] {
        ctx.assert_eq(
            json!([["video", "Harbor Atlas trailer"]]),
            json!(
                found["matches"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|row| json!([row["role"], row["name"]]))
                    .collect::<Vec<_>>()
            ),
        )?;
    }
    for result in [&saved, &found_saved] {
        ctx.assert_eq(poster(), saved_bytes(result)?)?;
        ctx.assert_eq(
            json!(["poster", "image/png"]),
            json!([result["kind"], result["type"]]),
        )?;
    }
    Ok(())
}

fn open_portfolio_from_earlier(
    ctx: &CaseContext<'_>,
    session: &str,
    site: &CachingSite,
) -> CaseOutcome {
    ctx.session_result(
        session,
        &["tab", "new", &format!("{}/earlier", site.base_url())],
    )?;
    await_title(ctx, session, "Earlier shown")?;
    ctx.session_result(
        session,
        &["click", &full_ref(ctx, session, "link \"Portfolio\"")?],
    )?;
    let portfolio = opened_tab(ctx, session, &format!("{}/portfolio", site.base_url()))?;
    ctx.session_result(session, &["tab", "select", &portfolio])?;
    ctx.session_result(session, &["wait", "--text", "Meet Mara"])?;
    Ok(())
}

fn save_avatar(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<Vec<Value>> {
    let snapshot = text(&ctx.session_result(session, &["snapshot"])?["content"]);
    let mut saved = Vec::new();
    for needle in ["img \"Mara Lindqvist\"", "button \"Meet Mara"] {
        let reference = format!("@{}", snapshot_ref(&snapshot, needle)?);
        saved.push(ctx.session_result(session, &["save", &reference])?);
    }
    Ok(saved)
}

fn assert_saved_avatar(
    ctx: &CaseContext<'_>,
    saved: &[Value],
    storage: &CachingSite,
) -> CaseOutcome {
    for result in saved {
        ctx.assert_eq(avatar(), saved_bytes(result)?)?;
        ctx.assert_eq(
            json!([
                "image",
                "image/png",
                format!("{}/avatar.png", storage.base_url())
            ]),
            json!([result["kind"], result["type"], result["source"]]),
        )?;
    }
    ctx.assert_eq(BTreeSet::from(["image".to_owned()]), storage.destinations())
}

fn an_image_a_new_document_revalidated_is_saved_from_what_the_tab_received(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let (site, storage) = portfolio_sites(REVALIDATED_EACH_TIME, BTreeMap::new())?;
    let (saved, title) = browsing(ctx, |ctx, _server, session| {
        ctx.session_result(
            session,
            &["tab", "new", &format!("{}/earlier", site.base_url())],
        )?;
        await_title(ctx, session, "Earlier shown")?;
        ctx.session_result(
            session,
            &["open", &format!("{}/portfolio", site.base_url())],
        )?;
        let saved = save_avatar(ctx, session)?;
        let title = ctx.session_result(session, &["get", "title"])?["title"].clone();
        Ok((saved, title))
    })?;

    ctx.assert_eq("Portfolio", &title)?;
    assert_saved_avatar(ctx, &saved, &storage)?;
    ctx.assert_eq(
        json!([false, false]),
        saved
            .iter()
            .map(|result| result["loaded"].clone())
            .collect::<Vec<_>>(),
    )?;
    ctx.assert_eq(
        vec![false, true],
        storage
            .fetched("/avatar.png")
            .iter()
            .map(|request| request.conditional)
            .collect::<Vec<_>>(),
    )
}

fn an_image_the_browser_drew_from_its_memory_cache_is_saved_from_its_ref_and_its_button(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let (site, storage) = portfolio_sites(FRESH_FOR_AN_HOUR, BTreeMap::new())?;
    let (saved, title) = browsing(ctx, |ctx, _server, session| {
        open_portfolio_from_earlier(ctx, session, &site)?;
        let saved = save_avatar(ctx, session)?;
        let title = ctx.session_result(session, &["get", "title"])?["title"].clone();
        Ok((saved, title))
    })?;

    ctx.assert_eq("Portfolio", &title)?;
    assert_saved_avatar(ctx, &saved, &storage)?;
    ctx.assert_eq_msg(
        1,
        storage.fetched("/avatar.png").len(),
        &shown(&storage.requests()),
    )
}

fn an_image_the_tab_only_saw_revalidated_is_refused_with_the_reason(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let (site, storage) = portfolio_sites(REVALIDATED_EACH_TIME, BTreeMap::new())?;
    let refused = browsing(ctx, |ctx, _server, session| {
        open_portfolio_from_earlier(ctx, session, &site)?;
        let snapshot = text(&ctx.session_result(session, &["snapshot"])?["content"]);
        ctx.session_error(
            session,
            &[
                "save",
                &format!("@{}", snapshot_ref(&snapshot, "img \"Mara Lindqvist\"")?),
            ],
        )
    })?;

    ctx.assert_eq("not_found", &refused["code"])?;
    ctx.assert_contains("confirmed it unchanged", &text(&refused["detail"]))?;
    ctx.assert_eq(BTreeSet::from(["image".to_owned()]), storage.destinations())?;
    let fetched = storage.fetched("/avatar.png");
    let Some((first, rest)) = fetched.split_first() else {
        return Err(CaseError::error("IndexError", "list index out of range"));
    };
    ctx.assert_false(first.conditional, "")?;
    ctx.assert_true(rest.iter().all(|request| request.conditional), "")
}

fn a_cover_the_page_is_still_loading_as_a_background_is_saved_from_what_it_receives(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let (site, storage) = portfolio_sites(
        FRESH_FOR_AN_HOUR,
        BTreeMap::from([("/cover.png".to_owned(), COVER_DELAY)]),
    )?;
    let saved = browsing(ctx, |ctx, _server, session| {
        ctx.session_result(
            session,
            &["tab", "new", &format!("{}/portfolio", site.base_url())],
        )?;
        storage.await_request("/cover.png")?;
        let reference = marked(ctx, session, "Tidewater cover")?;
        let mut saved = Vec::new();
        for _ in 0..2 {
            saved.push(ctx.session_result(session, &["save", &reference])?);
        }
        Ok(saved)
    })?;

    for result in &saved {
        ctx.assert_eq(cover(), saved_bytes(result)?)?;
        ctx.assert_eq(
            json!(["background", "image/png", false]),
            json!([result["kind"], result["type"], result["loaded"]]),
        )?;
    }
    ctx.assert_eq_msg(
        1,
        storage.fetched("/cover.png").len(),
        &shown(&storage.requests()),
    )
}

fn an_image_save_loads_shows_the_page_only_the_address_the_page_wrote(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let routes: Routes = [
        ("/watched".to_owned(), WATCHED_PAGE.as_bytes().to_vec()),
        ("/watch.js".to_owned(), WATCHING_WORKER.as_bytes().to_vec()),
        ("/harbor-40.png".to_owned(), harbor_small()),
        ("/harbor-80.png".to_owned(), harbor_large()),
    ]
    .into_iter()
    .collect();
    let site = CachingSite::start(LOOPBACK, routes, FRESH_FOR_AN_HOUR, BTreeMap::new())?;
    let (saved, worker, timeline) = browsing(ctx, |ctx, _server, session| {
        ctx.session_result(
            session,
            &["tab", "new", &format!("{}/watched", site.base_url())],
        )?;
        await_title(ctx, session, "Watched controlled")?;
        let saved = ctx.session_result(
            session,
            &["save", &full_ref(ctx, session, "img \"Harbor\"")?],
        )?;
        let worker = site.reported("worker")?;
        ctx.session_result(
            session,
            &["click", &full_ref(ctx, session, "button \"Report\"")?],
        )?;
        let timeline: Vec<String> = site
            .reported("timeline")?
            .first()
            .map(|report| report.split_whitespace().map(str::to_owned).collect())
            .unwrap_or_default();
        Ok((saved, worker, timeline))
    })?;

    let large = format!("{}/harbor-80.png", site.base_url());
    ctx.assert_eq(harbor_large(), saved_bytes(&saved)?)?;
    ctx.assert_eq(
        json!([large, true]),
        json!([saved["source"], saved["loaded"]]),
    )?;
    ctx.assert_eq(vec![large.clone()], worker)?;
    let small = format!("{}/harbor-40.png", site.base_url());
    ctx.assert_true(
        timeline.contains(&small),
        &format!("{} not found in {}", shown(&small), shown(&timeline)),
    )?;
    ctx.assert_eq(
        Vec::<String>::new(),
        timeline
            .iter()
            .filter(|name| name.contains("harbor-80"))
            .cloned()
            .collect::<Vec<_>>(),
    )?;
    ctx.assert_eq(
        vec![StoredRequest {
            path: "/harbor-80.png".into(),
            conditional: false,
            destination: "image".into(),
        }],
        site.fetched("/harbor-80.png"),
    )
}
