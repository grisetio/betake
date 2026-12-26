#![cfg(test)]

mod support;

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use betake_adapter_protocol::types::{
    AdapterError, Bounds, Cover, ElementInspection, ElementInspectionKind, ErrorCode, FieldOrigins,
    FormMethod, LookupKind, PlainFailure, Point, ScrollDirection, SecretFillKind, SecretFillResult,
    SecretFillStatus,
};
use betake_adapter_protocol::{ElementTarget, Event, FiniteF64, Json, TabId, ops};
use betake_cdp::{DIRECTORY_VARIABLE, EXECUTABLE_IN_DIRECTORY, Executable};
use betake_chrome_adapter::pinned_version;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::time::Instant;

use crate::support::{AdapterProcess, assert_no_browser_running};

static FAKES: AtomicU64 = AtomicU64::new(0);

struct FakeChromeDir {
    root: PathBuf,
}

impl FakeChromeDir {
    fn new(name: &str, body: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "betake-chrome-adapter-view-input-{}-{}-{name}",
            std::process::id(),
            FAKES.fetch_add(1, Ordering::Relaxed)
        ));
        let executable = root.join(EXECUTABLE_IN_DIRECTORY);
        if let Some(parent) = executable.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(
            &executable,
            format!(
                "#!/bin/sh\nPATH='{}'\nFAKE='{}'\n{body}",
                std::env::var("PATH").unwrap(),
                root.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self { root }
    }
}

impl Drop for FakeChromeDir {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.root));
    }
}

struct Scripted {
    fake: FakeChromeDir,
}

impl Scripted {
    fn new(scenario: &str) -> Self {
        let fake = FakeChromeDir::new(
            scenario,
            &format!(
                "exec '{}' '{}' '{scenario}' \"$FAKE/log\" <&3 >&4 3<&- 4>&-\n",
                env!("CARGO_BIN_EXE_betake-scripted-chrome"),
                pinned_version()
            ),
        );
        Self { fake }
    }

    fn sent(&self, method: &str) -> Vec<serde_json::Value> {
        let log = std::fs::read_to_string(self.fake.root.join("log")).unwrap_or_default();
        let written = log.rsplit_once('\n').map_or("", |(written, _)| written);
        written
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|logged| logged["method"] == method)
            .map(|logged| logged["params"].clone())
            .collect()
    }

    async fn started(&self) -> (AdapterProcess, TabId) {
        let mut adapter = AdapterProcess::spawn(Some(&self.fake.root));
        adapter.connect().await;
        adapter.next().await;
        assert_eq!(adapter.call(ops::Start {}).await.1, Ok(()));
        let tab = TabId::new("tab-1");
        let (_, created) = adapter
            .call(ops::CreateTab {
                url: None,
                tab_id: Some(tab.clone()),
                jar: None,
            })
            .await;
        assert_eq!(created.unwrap().tab_id, tab);
        (adapter, tab)
    }
}

fn pt(x: f64, y: f64) -> Point {
    Point {
        x: FiniteF64::new(x).unwrap(),
        y: FiniteF64::new(y).unwrap(),
    }
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> Bounds {
    Bounds {
        x: FiniteF64::new(x).unwrap(),
        y: FiniteF64::new(y).unwrap(),
        width: FiniteF64::new(width).unwrap(),
        height: FiniteF64::new(height).unwrap(),
    }
}

fn png_dimensions(bytes: &[u8]) -> (u32, u32) {
    assert!(bytes.len() >= 24, "PNG too short: {} bytes", bytes.len());
    assert_eq!(&bytes[0..8], b"\x89PNG\r\n\x1a\n", "invalid PNG signature");
    assert_eq!(&bytes[12..16], b"IHDR", "missing IHDR chunk");
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    (width, height)
}

#[tokio::test(flavor = "current_thread")]
async fn scripted_capture_view_and_pixels_offset_clip_by_layout_viewport_and_zoom_regions() {
    let scripted = Scripted::new("view-and-input");
    let (mut adapter, tab) = scripted.started().await;

    let (_, view) = adapter
        .call(ops::CaptureView {
            tab_id: tab.clone(),
            target: None,
            marks: vec![ElementTarget::new("0:doc-1:e1").unwrap()],
            media: Vec::new(),
            region: None,
            redact_targets: Vec::new(),
        })
        .await;
    let view = view.unwrap();
    assert_eq!(view.width, 1280);
    assert_eq!(view.height, 800);
    assert_eq!(view.scroll, pt(12.0, 340.0));
    assert_eq!(view.marks.len(), 1);
    assert!(view.marks[0].is_some());
    assert_eq!(view.clickables.len(), 1);
    assert_eq!(view.clickables[0].name.as_deref(), Some("Action"));
    assert_eq!(png_dimensions(view.png.as_ref()), (1, 1));

    let (_, zoomed) = adapter
        .call(ops::CaptureView {
            tab_id: tab.clone(),
            target: None,
            marks: Vec::new(),
            media: Vec::new(),
            region: Some(rect(20.0, 30.0, 100.0, 80.0)),
            redact_targets: Vec::new(),
        })
        .await;
    let zoomed = zoomed.unwrap();
    assert_eq!(zoomed.width, 100);
    assert_eq!(zoomed.height, 80);
    assert_eq!(zoomed.origin, pt(20.0, 30.0));

    let (_, pixels) = adapter
        .call(ops::CapturePixels {
            tab_id: tab,
            r#box: rect(5.0, 10.0, 50.0, 40.0),
        })
        .await;
    assert_eq!(png_dimensions(pixels.unwrap().unwrap().as_ref()), (1, 1));

    let shots = scripted.sent("Page.captureScreenshot");
    assert_eq!(shots.len(), 3, "{shots:?}");
    assert_eq!(
        shots[0]["clip"],
        serde_json::json!({"x": 12.0, "y": 340.0, "width": 1280.0, "height": 800.0, "scale": 1.0})
    );
    assert_eq!(
        shots[1]["clip"],
        serde_json::json!({"x": 32.0, "y": 370.0, "width": 100.0, "height": 80.0, "scale": 4.0})
    );
    assert_eq!(
        shots[2]["clip"],
        serde_json::json!({"x": 17.0, "y": 350.0, "width": 50.0, "height": 40.0, "scale": 1.0})
    );
    assert!(adapter.wait_exit().await.success());
}

#[tokio::test(flavor = "current_thread")]
async fn scripted_capture_view_divides_clip_scale_by_layout_device_scale_and_uses_layout_offsets() {
    let scripted = Scripted::new("view-scale-2");
    let (mut adapter, tab) = scripted.started().await;

    let (_, view) = adapter
        .call(ops::CaptureView {
            tab_id: tab.clone(),
            target: None,
            marks: Vec::new(),
            media: Vec::new(),
            region: None,
            redact_targets: Vec::new(),
        })
        .await;
    assert!(view.is_ok());

    let (_, zoomed) = adapter
        .call(ops::CaptureView {
            tab_id: tab,
            target: None,
            marks: Vec::new(),
            media: Vec::new(),
            region: Some(rect(20.0, 30.0, 100.0, 80.0)),
            redact_targets: Vec::new(),
        })
        .await;
    assert!(zoomed.is_ok());

    let shots = scripted.sent("Page.captureScreenshot");
    assert_eq!(shots.len(), 2, "{shots:?}");
    assert_eq!(
        shots[0]["clip"],
        serde_json::json!({"x": 12.0, "y": 340.0, "width": 1280.0, "height": 800.0, "scale": 1.0})
    );
    assert_eq!(
        shots[1]["clip"],
        serde_json::json!({"x": 32.0, "y": 370.0, "width": 100.0, "height": 80.0, "scale": 2.0})
    );
    assert!(adapter.wait_exit().await.success());
}

#[tokio::test(flavor = "current_thread")]
async fn scripted_input_actions_emit_input_visible_before_result_and_send_expected_cdp_events() {
    let scripted = Scripted::new("view-and-input");
    let (mut adapter, tab) = scripted.started().await;

    let click_ticket = adapter.send(
        ops::Click {
            tab_id: tab.clone(),
            target: ElementTarget::new("0:doc-1:e1").unwrap(),
            point: None,
        },
        30_000,
    );
    let click_id = click_ticket.id();
    let (events, outcome) = adapter.finish(&click_ticket).await;
    assert_eq!(outcome, Ok(()));
    assert_eq!(
        events,
        vec![Event::InputVisible {
            request_id: click_id
        }]
    );

    let fill_ticket = adapter.send(
        ops::Fill {
            tab_id: tab.clone(),
            text: "Ada".to_owned(),
            target: ElementTarget::new("0:doc-1:e1").unwrap(),
        },
        30_000,
    );
    let fill_id = fill_ticket.id();
    let (events, outcome) = adapter.finish(&fill_ticket).await;
    assert_eq!(outcome, Ok(None));
    assert_eq!(
        events,
        vec![Event::InputVisible {
            request_id: fill_id
        }]
    );

    let end = pt(220.0, 140.0);
    let drag_ticket = adapter.send(
        ops::DragAt {
            tab_id: tab.clone(),
            start: pt(60.0, 80.0),
            end: end.clone(),
            scroll: pt(12.0, 340.0),
            hold: true,
        },
        30_000,
    );
    let drag_id = drag_ticket.id();
    let (events, outcome) = adapter.finish(&drag_ticket).await;
    assert_eq!(outcome, Ok(()));
    assert_eq!(
        events,
        vec![
            Event::InputVisible {
                request_id: drag_id
            },
            Event::PointerHeld {
                tab_id: tab.clone(),
                point: Some(end),
            },
        ]
    );

    let release_ticket = adapter.send(
        ops::ReleaseDrag {
            tab_id: tab.clone(),
            watch: None,
        },
        30_000,
    );
    let release_id = release_ticket.id();
    let (events, outcome) = adapter.finish(&release_ticket).await;
    assert_eq!(outcome, Ok(None));
    assert_eq!(
        events,
        vec![
            Event::InputVisible {
                request_id: release_id
            },
            Event::PointerHeld {
                tab_id: tab.clone(),
                point: None,
            },
        ]
    );

    let bad_press = adapter.send(
        ops::Press {
            tab_id: tab,
            key: "Meta+l".to_owned(),
            target: None,
        },
        30_000,
    );
    let (events, outcome) = adapter.finish(&bad_press).await;
    assert!(events.is_empty());
    assert!(matches!(
        outcome,
        Err(AdapterError::Failed(PlainFailure {
            code: ErrorCode::InvalidTarget,
            ..
        }))
    ));

    let mouse = scripted.sent("Input.dispatchMouseEvent");
    assert!(
        mouse.iter().any(|event| {
            event["type"] == "mousePressed" && event["buttons"] == 1 && event["force"] == 0.5
        }),
        "{mouse:?}"
    );
    assert!(
        mouse.iter().any(|event| {
            event["type"] == "mouseMoved" && event["buttons"] == 1 && event["force"] == 0.5
        }),
        "{mouse:?}"
    );
    let keys = scripted.sent("Input.dispatchKeyEvent");
    assert!(!keys.is_empty(), "expected key events during fill");
    if cfg!(target_os = "macos") {
        assert!(
            keys.iter()
                .any(|event| event["commands"] == serde_json::json!(["selectAll"])),
            "expected macOS selectAll command in {keys:?}"
        );
    }
    let inserted = scripted.sent("Input.insertText");
    assert_eq!(inserted, vec![serde_json::json!({"text": "Ada"})]);
    assert!(adapter.wait_exit().await.success());
}

const FORM_HTML: &str = r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<title>Form Fixture</title>
<style>
  body { font-family: sans-serif; margin: 24px; }
  label, input, textarea, select, button, #hover-box { display: block; margin: 10px 0; }
  #hover-box { width: 160px; height: 36px; line-height: 36px; background: #eee; border: 1px solid #333; text-align: center; }
</style>
</head>
<body>
  <form id="demo">
    <label for="name">Name</label>
    <input id="name" type="text" value="stale value">

    <label for="notes">Notes</label>
    <textarea id="notes" rows="2" cols="30"></textarea>

    <label><input id="agree" type="checkbox"> Agree to terms</label>

    <fieldset>
      <legend>Plan</legend>
      <label><input id="plan-a" type="radio" name="plan" value="basic" checked> Basic</label>
      <label><input id="plan-b" type="radio" name="plan" value="pro"> Pro</label>
    </fieldset>

    <label for="country">Country</label>
    <select id="country">
      <option value="us">United States</option>
      <option value="fr">France</option>
      <option value="de" disabled>Germany</option>
    </select>

    <div id="hover-box" role="button" tabindex="0">Hover target</div>

    <label for="enter-field">Quick Submit</label>
    <input id="enter-field" type="text">

    <button id="submit" type="submit">Submit form</button>
  </form>
  <pre id="result"></pre>
  <script>
    window.__state = { hovered: false, entered: false, submitted: false, countryEvents: [] };
    document.getElementById('hover-box').addEventListener('mouseenter', () => {
      window.__state.hovered = true;
    });
    document.getElementById('country').addEventListener('change', () => {
      window.__state.countryEvents.push('change');
    });
    document.getElementById('enter-field').addEventListener('keydown', (event) => {
      if (event.key === 'Enter') {
        event.preventDefault();
        window.__state.entered = true;
      }
    });
    document.getElementById('demo').addEventListener('submit', (event) => {
      event.preventDefault();
      window.__state.submitted = true;
      const plan = document.querySelector('input[name="plan"]:checked')?.value || '';
      const payload = {
        name: document.getElementById('name').value,
        notes: document.getElementById('notes').value,
        agree: document.getElementById('agree').checked,
        plan,
        country: document.getElementById('country').value,
        hovered: window.__state.hovered,
        entered: window.__state.entered,
        submitted: window.__state.submitted,
        countryChanges: window.__state.countryEvents.length,
      };
      document.getElementById('result').textContent = JSON.stringify(payload);
    });
  </script>
</body>
</html>"#;

const DRAG_HTML: &str = r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<title>Drag Fixture</title>
<style>
  body { margin: 0; height: 800px; position: relative; font-family: sans-serif; user-select: none; }
  #card {
    position: absolute; left: 40px; top: 40px; width: 80px; height: 50px;
    background: #2266cc; color: white; display: flex; align-items: center; justify-content: center;
  }
  #dropzone {
    position: absolute; left: 360px; top: 120px; width: 140px; height: 100px;
    border: 2px dashed #228833; display: flex; align-items: center; justify-content: center;
  }
  #slider {
    position: absolute; left: 40px; top: 280px; width: 48px; height: 48px;
    background: #cc4422; color: white; display: flex; align-items: center; justify-content: center;
  }
</style>
</head>
<body>
  <div id="card" role="button" tabindex="0">Card</div>
  <div id="dropzone" role="region" aria-label="Drop zone">Drop here</div>
  <div id="slider" role="slider" aria-label="Handle" tabindex="0">Move</div>
  <div id="status">idle</div>
  <script>
    function makeDraggable(el, onDrop) {
      let dragging = false;
      let startX = 0, startY = 0, origLeft = 0, origTop = 0;
      el.addEventListener('mousedown', (e) => {
        dragging = true;
        startX = e.clientX;
        startY = e.clientY;
        origLeft = el.offsetLeft;
        origTop = el.offsetTop;
      });
      window.addEventListener('mousemove', (e) => {
        if (!dragging) return;
        el.style.left = (origLeft + e.clientX - startX) + 'px';
        el.style.top = (origTop + e.clientY - startY) + 'px';
      });
      window.addEventListener('mouseup', () => {
        if (!dragging) return;
        dragging = false;
        if (onDrop) onDrop(el);
      });
    }
    makeDraggable(document.getElementById('card'), (card) => {
      const c = card.getBoundingClientRect();
      const d = document.getElementById('dropzone').getBoundingClientRect();
      const cx = c.left + c.width / 2;
      const cy = c.top + c.height / 2;
      if (cx >= d.left && cx <= d.right && cy >= d.top && cy <= d.bottom) {
        document.getElementById('status').textContent = 'dropped';
      }
    });
    makeDraggable(document.getElementById('slider'), (slider) => {
      slider.dataset.released = 'true';
    });
  </script>
</body>
</html>"#;

const PICTURES_HTML: &str = r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<title>Pictures Fixture</title>
<style>
  html, body { margin: 0; padding: 0; }
  #top-section {
    position: relative; width: 100%; height: 1200px; background: #cc2222;
  }
  #bottom-section {
    position: relative; width: 100%; height: 1200px; background: #22aa44;
  }
  #top-btn {
    position: absolute; left: 40px; top: 60px; width: 140px; height: 44px;
  }
  #card-click {
    position: absolute; left: 240px; top: 60px; width: 150px; height: 50px;
    cursor: pointer; background: #ffffff; color: #111111;
    display: flex; align-items: center; justify-content: center;
  }
  #badge {
    position: absolute; left: 440px; top: 60px; width: 64px; height: 64px;
  }
  #bottom-btn {
    position: absolute; left: 80px; top: 80px; width: 160px; height: 48px;
  }
</style>
</head>
<body>
  <div id="top-section">
    <button id="top-btn" type="button">Top Action</button>
    <div id="card-click">Custom Card</div>
    <img id="badge" alt="Badge" src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='64' height='64'%3E%3Crect width='64' height='64' fill='%232255ff'/%3E%3C/svg%3E">
  </div>
  <div id="bottom-section">
    <button id="bottom-btn" type="button">Bottom Action</button>
  </div>
  <script>
    const topBtn = document.getElementById('top-btn');
    topBtn.dataset.clicks = '0';
    topBtn.addEventListener('click', () => {
      topBtn.dataset.clicks = String(Number(topBtn.dataset.clicks) + 1);
    });
  </script>
</body>
</html>"#;

const DATES_HTML: &str = r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<title>Date and Time Fixture</title>
<style>
  body { font-family: sans-serif; margin: 24px; }
  label, input { display: block; margin: 10px 0; }
</style>
</head>
<body>
  <label for="day">Day</label>
  <input id="day" type="date">
  <label for="clock">Clock</label>
  <input id="clock" type="time">
  <div lang="en_US">
    <label for="bad-lang-day">Malformed Lang Date</label>
    <input id="bad-lang-day" type="date">
  </div>
</body>
</html>"#;

const GUARDS_HTML: &str = r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<title>Guards Fixture</title>
<style>
  body { font-family: sans-serif; margin: 24px; }
  #hover-wrap { position: relative; width: 160px; height: 44px; margin-bottom: 24px; }
  #trapped { width: 160px; height: 44px; }
  #cover {
    display: none; position: absolute; inset: 0; background: rgba(0, 0, 0, 0.6);
    color: white; align-items: center; justify-content: center;
  }
  #clip-frame { display: block; width: 200px; height: 100px; border: 0; margin-bottom: 16px; }
  #below-frame { display: block; width: 200px; height: 80px; }
</style>
</head>
<body>
  <div id="hover-wrap">
    <button id="trapped" type="button">Trapped</button>
    <div id="cover">Overlay</div>
  </div>
  <iframe id="clip-frame" src="/clip-child"></iframe>
  <button id="below-frame" type="button">Below Frame</button>
  <script>
    const trapped = document.getElementById('trapped');
    const cover = document.getElementById('cover');
    const below = document.getElementById('below-frame');
    trapped.dataset.clicks = '0';
    below.dataset.clicks = '0';
    trapped.addEventListener('mouseenter', () => {
      cover.style.display = 'flex';
    });
    trapped.addEventListener('click', () => {
      trapped.dataset.clicks = String(Number(trapped.dataset.clicks) + 1);
    });
    below.addEventListener('click', () => {
      below.dataset.clicks = String(Number(below.dataset.clicks) + 1);
    });
  </script>
</body>
</html>"#;

const BODY_HIDES_SIDEWAYS_HTML: &str = "<!doctype html><style>html, body { height: 100%; margin: 0 } body { overflow-x: hidden } div { height: 5000px }</style><div>Tall</div>";
const CLIP_CHILD_HTML: &str = r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<style>
  html, body { margin: 0; padding: 0; }
  #tall { width: 180px; height: 260px; display: block; }
</style>
</head>
<body>
  <button id="tall" type="button">Tall Button</button>
</body>
</html>"#;

const CONTROLS_HTML: &str = include_str!("../../../fixtures/keyboard-focus/controls.html");
const FRAMED_HTML: &str = include_str!("../../../fixtures/keyboard-focus/framed.html");
const LOGIN_HTML: &str = r#"<!doctype html><title>Login</title>
<form action="/fallback"><label>Password <input name="pass" type="password"></label></form>
<script>
const form = document.forms[0];
let blocked = 0;
let scripted = false;
form.addEventListener('submit', event => {
  if (event.defaultPrevented) document.title = 'cancelled before site handler';
  event.preventDefault();
  scripted = new FormData(form).get('pass') === 'c0rrect horse';
}, {once: true});
document.addEventListener('securitypolicyviolation', event => {
  if (event.effectiveDirective !== 'form-action') return;
  if (new URL(event.blockedURI).search) document.title = 'query exposed';
  if (++blocked === 1) {
    const button = form.appendChild(document.createElement('button'));
    button.formMethod = 'get';
    let cancelled = false;
    window.addEventListener('submit', event => {
      cancelled = event.defaultPrevented;
    }, {once: true});
    form.requestSubmit(button);
    if (!cancelled) document.title = 'uncancelled submit';
    button.remove();
    form.removeAttribute('method');
    form.submit();
  } else if (blocked === 2) {
    const replacement = form.cloneNode(false);
    form.replaceWith(replacement);
    replacement.append(form.querySelector('input'));
    replacement.submit();
  } else {
    document.body.append('all native paths blocked');
  }
});
form.addEventListener('input', () => {
  form.requestSubmit();
  if (scripted) form.submit();
}, {once: true});
</script>"#;

const EDITABLE_HTML: &str = r#"<!doctype html><title>Login</title>
<form><div contenteditable role="textbox" aria-label="Account"></div></form>"#;

fn cover_page(name: &str) -> Option<&'static str> {
    Some(match name {
        "chat-panel.html" => include_str!("../../../fixtures/covers/chat-panel.html"),
        "consent-bar.html" => include_str!("../../../fixtures/covers/consent-bar.html"),
        "framed-form.html" => include_str!("../../../fixtures/covers/framed-form.html"),
        "loading-mask.html" => include_str!("../../../fixtures/covers/loading-mask.html"),
        "misses.html" => include_str!("../../../fixtures/covers/misses.html"),
        "open-menu.html" => include_str!("../../../fixtures/covers/open-menu.html"),
        "pay-form.html" => include_str!("../../../fixtures/covers/pay-form.html"),
        "sticky-bar.html" => include_str!("../../../fixtures/covers/sticky-bar.html"),
        "sticky-cells.html" => include_str!("../../../fixtures/covers/sticky-cells.html"),
        _ => return None,
    })
}

struct LiveSite {
    origin: String,
}

impl LiveSite {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut head = Vec::new();
                    let mut byte = [0u8; 1];
                    while !head.ends_with(b"\r\n\r\n")
                        && stream.read(&mut byte).await.unwrap_or(0) == 1
                    {
                        head.push(byte[0]);
                    }
                    let text = String::from_utf8_lossy(&head);
                    let path = text
                        .lines()
                        .next()
                        .and_then(|line| line.split(' ').nth(1))
                        .and_then(|target| target.split('?').next())
                        .unwrap_or("/");
                    let (status, body) = match path {
                        "/controls.html" => ("200 OK", CONTROLS_HTML),
                        "/framed.html" => ("200 OK", FRAMED_HTML),
                        "/form" => ("200 OK", FORM_HTML),
                        "/editor" => (
                            "200 OK",
                            include_str!("../../../fixtures/contenteditable.html"),
                        ),
                        "/login" => ("200 OK", LOGIN_HTML),
                        "/editable" => ("200 OK", EDITABLE_HTML),
                        "/drag" => ("200 OK", DRAG_HTML),
                        "/pictures" => ("200 OK", PICTURES_HTML),
                        "/dates" => ("200 OK", DATES_HTML),
                        "/guards" => ("200 OK", GUARDS_HTML),
                        "/clip-child" => ("200 OK", CLIP_CHILD_HTML),
                        "/body-hides-sideways-overflow" => ("200 OK", BODY_HIDES_SIDEWAYS_HTML),
                        other => other
                            .strip_prefix("/covers/")
                            .and_then(cover_page)
                            .map_or(("404 Not Found", "not found"), |page| ("200 OK", page)),
                    };
                    let response = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    drop(stream.write_all(response.as_bytes()).await);
                });
            }
        });
        Self { origin }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.origin)
    }
}

fn chrome_dir_from_env() -> Option<PathBuf> {
    Executable::from_environment().unwrap()?;
    std::env::var_os(DIRECTORY_VARIABLE).map(PathBuf::from)
}

fn json_f64(value: &Json) -> f64 {
    match value {
        Json::Int(v) => *v as f64,
        Json::Float(v) => v.get(),
        Json::Null | Json::Bool(_) | Json::String(_) | Json::Array(_) | Json::Object(_) => {
            panic!("expected numeric JSON, got {value:?}")
        }
    }
}

async fn open_live_tab(chrome_dir: &Path, url: &str) -> (AdapterProcess, TabId) {
    let mut adapter = AdapterProcess::spawn(Some(chrome_dir));
    adapter.connect().await;
    adapter.next().await;
    assert_eq!(adapter.call(ops::Start {}).await.1, Ok(()));
    let tab = TabId::new("live");
    let (_, created) = adapter
        .call(ops::CreateTab {
            url: Some(url.to_owned()),
            tab_id: Some(tab.clone()),
            jar: None,
        })
        .await;
    assert_eq!(created.unwrap().tab_id, tab);
    let (_, settled) = adapter
        .call(ops::Settle {
            tab_id: tab.clone(),
            include_frames: false,
            quiet_ms: 100,
            timeout_ms: 5_000,
        })
        .await;
    assert_eq!(settled, Ok(()));
    (adapter, tab)
}

async fn find_role(
    adapter: &mut AdapterProcess,
    tab: &TabId,
    role: &str,
    name: &str,
) -> ElementTarget {
    let (_, found) = adapter
        .call(ops::Find {
            tab_id: tab.clone(),
            kind: LookupKind::Role,
            query: role.to_owned(),
            name: Some(name.to_owned()),
            limit: None,
        })
        .await;
    let found = found.unwrap();
    match found.as_slice() {
        [only] => only.target.clone().unwrap(),
        _ => panic!("expected one match for role={role} name={name}: {found:?}"),
    }
}

async fn find_label(adapter: &mut AdapterProcess, tab: &TabId, label: &str) -> ElementTarget {
    let (_, found) = adapter
        .call(ops::Find {
            tab_id: tab.clone(),
            kind: LookupKind::Label,
            query: label.to_owned(),
            name: None,
            limit: None,
        })
        .await;
    let found = found.unwrap();
    match found.as_slice() {
        [only] => only.target.clone().unwrap(),
        _ => panic!("expected one match for label={label}: {found:?}"),
    }
}

async fn fill_default_get_field(
    adapter: &mut AdapterProcess,
    tab: &TabId,
    target: ElementTarget,
    origin: String,
    kind: SecretFillKind,
    text: &str,
) {
    let (_, context) = adapter
        .call(ops::FieldContext {
            tab_id: tab.clone(),
            target: target.clone(),
        })
        .await;
    assert_eq!(
        context.map(|field| field.form_method),
        Ok(Some(FormMethod::DefaultGet))
    );
    let (_, result) = adapter
        .call(ops::FillSecret {
            tab_id: tab.clone(),
            target: target.clone(),
            text: text.to_owned(),
            origins: FieldOrigins {
                top_origin: origin.clone(),
                frame_origin: origin.clone(),
                form_action_origin: origin,
            },
            kind,
        })
        .await;
    assert_eq!(
        result,
        Ok(SecretFillResult {
            status: SecretFillStatus::Filled,
            filled_targets: vec![target]
        })
    );
}

#[tokio::test(flavor = "current_thread")]
async fn live_secret_is_guarded_before_the_first_input_can_submit_the_form() {
    let Some(chrome_dir) = chrome_dir_from_env() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let site = LiveSite::start().await;
    let url = site.url("/login");
    let (mut adapter, tab) = open_live_tab(&chrome_dir, &url).await;
    let pid = adapter.pid;
    let target = find_label(&mut adapter, &tab, "Password").await;
    fill_default_get_field(
        &mut adapter,
        &tab,
        target,
        site.origin,
        SecretFillKind::Password,
        "c0rrect horse",
    )
    .await;
    let (_, violation) = adapter
        .call(ops::WaitForText {
            tab_id: tab.clone(),
            text: "all native paths blocked".to_owned(),
            timeout_ms: 5_000,
        })
        .await;
    assert_eq!(violation, Ok(()));
    let (_, title) = adapter
        .call(ops::RunPageScript {
            tab_id: tab.clone(),
            script: "() => document.title".to_owned(),
            argument: Json::Null,
        })
        .await;
    assert_eq!(title, Ok(Json::String("Login".to_owned())));
    assert_eq!(adapter.call(ops::GetUrl { tab_id: tab }).await.1, Ok(url));
    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(pid).await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_secret_guards_the_ancestor_form_of_a_contenteditable_field() {
    let Some(chrome_dir) = chrome_dir_from_env() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let site = LiveSite::start().await;
    let (mut adapter, tab) = open_live_tab(&chrome_dir, &site.url("/editable")).await;
    let pid = adapter.pid;
    let target = find_role(&mut adapter, &tab, "textbox", "Account").await;
    fill_default_get_field(
        &mut adapter,
        &tab,
        target,
        site.origin,
        SecretFillKind::General,
        "alice",
    )
    .await;
    let (_, method) = adapter
        .call(ops::RunPageScript {
            tab_id: tab,
            script: "() => document.forms[0].method".to_owned(),
            argument: Json::Null,
        })
        .await;
    assert_eq!(method, Ok(Json::String("post".to_owned())));
    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(pid).await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_fill_replaces_a_focused_contenteditable_in_one_edit_before_focus_moves() {
    let Some(chrome_dir) = chrome_dir_from_env() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let site = LiveSite::start().await;
    let (mut adapter, tab) = open_live_tab(&chrome_dir, &site.url("/editor")).await;
    let draft = find_role(&mut adapter, &tab, "textbox", "Draft").await;
    let block = "Résumé 📝 <b>literal</b>\n\nAnother paragraph.\n".repeat(60) + "End.";
    let started = Instant::now();
    let ticket = adapter.send(
        ops::Fill {
            tab_id: tab.clone(),
            text: block.clone(),
            target: draft,
        },
        10_000,
    );
    let (events, result) = adapter.finish(&ticket).await;
    assert_eq!(result, Ok(None));
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(events.contains(&Event::InputVisible {
        request_id: ticket.id()
    }));
    let (_, received) = adapter
        .call(ops::RunPageScript {
            tab_id: tab,
            script: "() => {
                const draft = document.querySelector('#draft');
                return [draft.dataset.events, draft.dataset.received, document.querySelector('#other').value];
            }".into(),
            argument: Json::Null,
        })
        .await;
    assert_eq!(
        received,
        Ok(Json::Array(
            vec![
                Json::String("draft:paste:false,draft:beforeinput:false,draft:input:false".into()),
                Json::String(block),
                Json::String(String::new()),
            ]
            .into()
        ))
    );
    let pid = adapter.pid;
    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(pid).await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_contenteditable_fill_replaces_type_appends_and_empty_fill_clears() {
    let Some(chrome_dir) = chrome_dir_from_env() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let site = LiveSite::start().await;
    let (mut adapter, tab) = open_live_tab(&chrome_dir, &site.url("/editor")).await;
    let subject = find_role(&mut adapter, &tab, "textbox", "Subject").await;
    let plain = find_role(&mut adapter, &tab, "textbox", "Plain").await;
    for (target, append, text, expected) in [
        (&subject, false, "New", "New"),
        (&subject, true, "!", "New!"),
        (&subject, false, "", ""),
        (&plain, false, "One\n\nTwo", "One\n\nTwo"),
    ] {
        let (_, result) = if append {
            adapter
                .call(ops::TypeText {
                    tab_id: tab.clone(),
                    target: target.clone(),
                    text: text.into(),
                })
                .await
        } else {
            adapter
                .call(ops::Fill {
                    tab_id: tab.clone(),
                    target: target.clone(),
                    text: text.into(),
                })
                .await
        };
        assert_eq!(result, Ok(None));
        let (_, value) = adapter
            .call(ops::RunPageScript {
                tab_id: tab.clone(),
                script: "() => {
                const field = document.activeElement;
                return field.textContent ? field.innerText : '';
            }"
                .into(),
                argument: Json::Null,
            })
            .await;
        assert_eq!(value, Ok(Json::String(expected.into())));
    }
    let outer = find_role(&mut adapter, &tab, "textbox", "Outer").await;
    let (_, refused) = adapter
        .call(ops::Fill {
            tab_id: tab.clone(),
            target: outer,
            text: "Do not send".into(),
        })
        .await;
    assert!(matches!(
        refused,
        Err(AdapterError::Failed(PlainFailure {
            code: ErrorCode::InvalidTarget,
            ..
        }))
    ));
    let (_, kept) = adapter
        .call(ops::RunPageScript {
            tab_id: tab,
            script: "() => document.querySelector('#redirect input').value".into(),
            argument: Json::Null,
        })
        .await;
    assert_eq!(kept, Ok(Json::String("Keep".into())));
    let pid = adapter.pid;
    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(pid).await;
}

async fn assert_received(
    adapter: &mut AdapterProcess,
    tab: &TabId,
    target: ElementTarget,
    expected: &str,
) {
    let (_, inspected) = adapter
        .call(ops::InspectElement {
            tab_id: tab.clone(),
            target,
            kind: ElementInspectionKind::Attribute,
            attribute_name: Some("data-received".into()),
        })
        .await;
    let ElementInspection::Attribute(attribute) = inspected.unwrap() else {
        panic!("the editor did not record an edit");
    };
    assert_eq!(attribute.value, expected);
}

#[tokio::test(flavor = "current_thread")]
async fn live_contenteditable_fill_uses_editor_models_and_honors_rejection_under_trusted_types() {
    let Some(chrome_dir) = chrome_dir_from_env() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let site = LiveSite::start().await;
    let (mut adapter, tab) = open_live_tab(&chrome_dir, &site.url("/editor")).await;
    let text = "One  two\n\n  indented\nEnd.";
    let model = r#"["One  two","","  indented","End."]"#;
    let spaces = "a  b\n    indented\n\ttab\n";
    let indented = "First.  Second.\n\n  - nested\n    - deeper\n";
    for (name, value, expected) in [
        ("Paste model", text, model),
        ("Input model", text, model),
        ("Chips", "", "cleared"),
        ("Image", "", "cleared"),
        ("Placeholder widget", "", "cleared"),
        ("Placeholder widget", "", "cleared"),
        (
            "Collapsed paste",
            "if x:\n\treturn 1",
            r#"["if x:","    return 1"]"#,
        ),
        (
            "Collapsed paste",
            "One\ttwo\nThree",
            r#"["One    two","Three"]"#,
        ),
        ("Collapsed paste", "One\ttwo", r#"["One    two"]"#),
        (
            "Collapsed paste",
            "First.  Second.",
            r#"["First.  Second."]"#,
        ),
        (
            "Collapsed list",
            "if x:\n\treturn 1\n",
            r#"["if x:","    return 1",""]"#,
        ),
        (
            "Collapsed heading",
            "Hi team,\n\nFirst.  Second.\nBye",
            r#"["Hi team,","","First.  Second.","Bye"]"#,
        ),
        (
            "Draft blocks",
            "if x:\n\treturn 1\n",
            r#"["if x:","\treturn 1",""]"#,
        ),
        (
            "Draft blocks",
            "Hi team,\n\nFirst.  Second.\nBye",
            r#"["Hi team,","","First.  Second.","Bye"]"#,
        ),
        (
            "Trix blocks",
            "if x:\n\treturn 1\n",
            r#"["if x:","\treturn 1",""]"#,
        ),
        (
            "Trix blocks",
            "Hi team,\n\nFirst.  Second.\nBye",
            r#"["Hi team,","","First.  Second.","Bye"]"#,
        ),
        ("Delayed selection", "Some **bold** text", "Some bold text"),
        ("Delayed selection", "Some **bold** text", "Some bold text"),
        ("Delayed selection", "", "cleared"),
        ("Delayed selection", "", "cleared"),
        ("Block", "New", "Title\nKeep\nNew"),
        ("Block", "", "Title\nKeep\n"),
        ("Spaces", spaces, spaces),
        ("Spaces", "", ""),
        ("Wrapped", spaces, spaces),
        ("Paragraphs", indented, indented),
    ] {
        let target = find_role(&mut adapter, &tab, "textbox", name).await;
        let (_, outcome) = adapter
            .call(ops::Fill {
                tab_id: tab.clone(),
                target: target.clone(),
                text: value.into(),
            })
            .await;
        assert_eq!(outcome, Ok(None), "{name}");
        assert_received(&mut adapter, &tab, target, expected).await;
    }
    for (name, value) in [
        ("Cancel", "New"),
        ("Refuse", "New"),
        ("Revert", "New"),
        ("Refuse", ""),
        ("Revert", ""),
        ("Partial", ""),
        ("Cancel", "Old"),
    ] {
        let target = find_role(&mut adapter, &tab, "textbox", name).await;
        let (_, outcome) = adapter
            .call(ops::Fill {
                tab_id: tab.clone(),
                target,
                text: value.into(),
            })
            .await;
        if value == "Old" {
            assert_eq!(outcome, Ok(None));
            continue;
        }
        assert!(
            matches!(
                outcome,
                Err(AdapterError::Failed(PlainFailure {
                    code: ErrorCode::InvalidTarget,
                    ..
                }))
            ),
            "{name}: {outcome:?}"
        );
    }
    let (_, kept) = adapter
        .call(ops::RunPageScript {
            tab_id: tab,
            script: "() => ['cancel', 'refuse', 'revert']
            .map(id => document.getElementById(id).innerText)
            .join(',')"
                .into(),
            argument: Json::Null,
        })
        .await;
    assert_eq!(kept, Ok(Json::String("Old,Old,Old".into())));
    let pid = adapter.pid;
    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(pid).await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_multiline_fields_can_swap_on_click() {
    let Some(chrome_dir) = chrome_dir_from_env() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let site = LiveSite::start().await;
    for append in [false, true] {
        let (mut adapter, tab) = open_live_tab(&chrome_dir, &site.url("/editor")).await;
        for (name, replacement) in [("To area", "Area"), ("To editor", "Editor")] {
            let target = find_role(&mut adapter, &tab, "textbox", name).await;
            let (_, result) = if append {
                adapter
                    .call(ops::TypeText {
                        tab_id: tab.clone(),
                        target,
                        text: "!".into(),
                    })
                    .await
            } else {
                adapter
                    .call(ops::Fill {
                        tab_id: tab.clone(),
                        target,
                        text: "One\nTwo".into(),
                    })
                    .await
            };
            let actual = find_role(&mut adapter, &tab, "textbox", replacement).await;
            assert_eq!(result, Ok(Some(actual.clone())), "{name}");
            let expected = if append { "Start!" } else { "One\nTwo" };
            assert_received(&mut adapter, &tab, actual, expected).await;
        }
        let pid = adapter.pid;
        assert!(adapter.wait_exit().await.success());
        assert_no_browser_running(pid).await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn live_form_is_filled_typed_checked_unchecked_selected_pressed_hovered_and_submitted() {
    let Some(chrome_dir) = chrome_dir_from_env() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let site = LiveSite::start().await;
    let (mut adapter, tab) = open_live_tab(&chrome_dir, &site.url("/form")).await;
    let pid = adapter.pid;

    let name = find_label(&mut adapter, &tab, "Name").await;
    let notes = find_label(&mut adapter, &tab, "Notes").await;
    let agree = find_role(&mut adapter, &tab, "checkbox", "Agree to terms").await;
    let plan_b = find_role(&mut adapter, &tab, "radio", "Pro").await;
    let country = find_label(&mut adapter, &tab, "Country").await;
    let hover_box = find_role(&mut adapter, &tab, "button", "Hover target").await;
    let enter_field = find_label(&mut adapter, &tab, "Quick Submit").await;
    let submit = find_role(&mut adapter, &tab, "button", "Submit form").await;

    let ticket = adapter.send(
        ops::Fill {
            tab_id: tab.clone(),
            text: "Ada Lovelace".to_owned(),
            target: name.clone(),
        },
        30_000,
    );
    let id = ticket.id();
    let (events, result) = adapter.finish(&ticket).await;
    assert_eq!(result, Ok(None));
    assert!(
        events.contains(&Event::InputVisible { request_id: id }),
        "fill missed input_visible: {events:?}"
    );

    let ticket = adapter.send(
        ops::TypeText {
            tab_id: tab.clone(),
            text: "Line 1".to_owned(),
            target: notes.clone(),
        },
        30_000,
    );
    let id = ticket.id();
    let (events, result) = adapter.finish(&ticket).await;
    assert_eq!(result, Ok(None));
    assert!(events.contains(&Event::InputVisible { request_id: id }));

    let ticket = adapter.send(
        ops::TypeText {
            tab_id: tab.clone(),
            text: " + more".to_owned(),
            target: notes,
        },
        30_000,
    );
    let id = ticket.id();
    let (events, result) = adapter.finish(&ticket).await;
    assert_eq!(result, Ok(None));
    assert!(events.contains(&Event::InputVisible { request_id: id }));

    let ticket = adapter.send(
        ops::Check {
            tab_id: tab.clone(),
            target: agree.clone(),
        },
        30_000,
    );
    let id = ticket.id();
    let (events, result) = adapter.finish(&ticket).await;
    assert_eq!(result, Ok(()));
    assert!(events.contains(&Event::InputVisible { request_id: id }));

    let ticket = adapter.send(
        ops::Check {
            tab_id: tab.clone(),
            target: agree.clone(),
        },
        30_000,
    );
    let id = ticket.id();
    let (events, result) = adapter.finish(&ticket).await;
    assert_eq!(result, Ok(()));
    assert!(
        !events.contains(&Event::InputVisible { request_id: id }),
        "no-op check emitted input_visible: {events:?}"
    );

    let ticket = adapter.send(
        ops::Uncheck {
            tab_id: tab.clone(),
            target: agree.clone(),
        },
        30_000,
    );
    let id = ticket.id();
    let (events, result) = adapter.finish(&ticket).await;
    assert_eq!(result, Ok(()));
    assert!(events.contains(&Event::InputVisible { request_id: id }));

    let ticket = adapter.send(
        ops::Check {
            tab_id: tab.clone(),
            target: agree,
        },
        30_000,
    );
    let id = ticket.id();
    let (events, result) = adapter.finish(&ticket).await;
    assert_eq!(result, Ok(()));
    assert!(events.contains(&Event::InputVisible { request_id: id }));

    let ticket = adapter.send(
        ops::Check {
            tab_id: tab.clone(),
            target: plan_b,
        },
        30_000,
    );
    let id = ticket.id();
    let (events, result) = adapter.finish(&ticket).await;
    assert_eq!(result, Ok(()));
    assert!(events.contains(&Event::InputVisible { request_id: id }));

    let ticket = adapter.send(
        ops::Select {
            tab_id: tab.clone(),
            value: "France".to_owned(),
            target: country.clone(),
        },
        30_000,
    );
    let id = ticket.id();
    let (events, result) = adapter.finish(&ticket).await;
    assert_eq!(result, Ok(()));
    assert!(events.contains(&Event::InputVisible { request_id: id }));

    let ticket = adapter.send(
        ops::Select {
            tab_id: tab.clone(),
            value: "fr".to_owned(),
            target: country.clone(),
        },
        30_000,
    );
    let id = ticket.id();
    let (events, result) = adapter.finish(&ticket).await;
    assert_eq!(result, Ok(()));
    assert!(
        !events.contains(&Event::InputVisible { request_id: id }),
        "no-op select emitted input_visible: {events:?}"
    );

    let ticket = adapter.send(
        ops::Select {
            tab_id: tab.clone(),
            value: "de".to_owned(),
            target: country,
        },
        30_000,
    );
    let id = ticket.id();
    let (events, result) = adapter.finish(&ticket).await;
    assert!(!events.contains(&Event::InputVisible { request_id: id }));
    assert!(matches!(
        result,
        Err(AdapterError::Failed(PlainFailure {
            code: ErrorCode::InvalidTarget,
            ..
        }))
    ));

    let ticket = adapter.send(
        ops::Hover {
            tab_id: tab.clone(),
            target: hover_box,
        },
        30_000,
    );
    let id = ticket.id();
    let (events, result) = adapter.finish(&ticket).await;
    assert_eq!(result, Ok(()));
    assert!(events.contains(&Event::InputVisible { request_id: id }));

    let ticket = adapter.send(
        ops::Press {
            tab_id: tab.clone(),
            key: "Enter".to_owned(),
            target: Some(enter_field),
        },
        30_000,
    );
    let id = ticket.id();
    let (events, result) = adapter.finish(&ticket).await;
    assert_eq!(result, Ok(()));
    assert!(events.contains(&Event::InputVisible { request_id: id }));

    let ticket = adapter.send(
        ops::Click {
            tab_id: tab.clone(),
            target: submit,
            point: None,
        },
        30_000,
    );
    let id = ticket.id();
    let (events, result) = adapter.finish(&ticket).await;
    assert_eq!(result, Ok(()));
    assert!(events.contains(&Event::InputVisible { request_id: id }));

    let (_, inspected) = adapter
        .call(ops::InspectElement {
            tab_id: tab.clone(),
            target: name,
            kind: ElementInspectionKind::Value,
            attribute_name: None,
        })
        .await;
    assert!(matches!(
        inspected.unwrap(),
        ElementInspection::Value(value) if value.value == "Ada Lovelace"
    ));

    let (_, result_json) = adapter
        .call(ops::RunPageScript {
            tab_id: tab,
            script: "() => JSON.parse(document.getElementById('result').textContent)".to_owned(),
            argument: Json::Null,
        })
        .await;
    let payload = result_json.unwrap();
    let Json::Object(map) = payload else {
        panic!("expected object payload, got {payload:?}");
    };
    assert_eq!(
        map.get("name"),
        Some(&Json::String("Ada Lovelace".to_owned()))
    );
    assert_eq!(
        map.get("notes"),
        Some(&Json::String("Line 1 + more".to_owned()))
    );
    assert_eq!(map.get("agree"), Some(&Json::Bool(true)));
    assert_eq!(map.get("plan"), Some(&Json::String("pro".to_owned())));
    assert_eq!(map.get("country"), Some(&Json::String("fr".to_owned())));
    assert_eq!(map.get("hovered"), Some(&Json::Bool(true)));
    assert_eq!(map.get("entered"), Some(&Json::Bool(true)));
    assert_eq!(map.get("submitted"), Some(&Json::Bool(true)));
    assert_eq!(map.get("countryChanges"), Some(&Json::Int(1)));

    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(pid).await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_drag_moves_items_and_reports_pointer_held_and_input_visible() {
    let Some(chrome_dir) = chrome_dir_from_env() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let site = LiveSite::start().await;
    let (mut adapter, tab) = open_live_tab(&chrome_dir, &site.url("/drag")).await;
    let pid = adapter.pid;

    let card = find_role(&mut adapter, &tab, "button", "Card").await;
    let dropzone = find_role(&mut adapter, &tab, "region", "Drop zone").await;
    let slider = find_role(&mut adapter, &tab, "slider", "Handle").await;

    let drag_ticket = adapter.send(
        ops::Drag {
            tab_id: tab.clone(),
            target: card,
            source_point: None,
            destination: Some(dropzone),
            destination_point: None,
            offset: None,
            hold: false,
        },
        30_000,
    );
    let drag_id = drag_ticket.id();
    let (events, outcome) = adapter.finish(&drag_ticket).await;
    assert_eq!(outcome, Ok(()));
    assert!(events.contains(&Event::InputVisible {
        request_id: drag_id
    }));

    let (_, status) = adapter
        .call(ops::RunPageScript {
            tab_id: tab.clone(),
            script: "() => document.getElementById('status').textContent".to_owned(),
            argument: Json::Null,
        })
        .await;
    assert_eq!(status, Ok(Json::String("dropped".to_owned())));

    let hold_ticket = adapter.send(
        ops::Drag {
            tab_id: tab.clone(),
            target: slider,
            source_point: None,
            destination: None,
            destination_point: None,
            offset: Some(pt(120.0, 0.0)),
            hold: true,
        },
        30_000,
    );
    let hold_id = hold_ticket.id();
    let (events, outcome) = adapter.finish(&hold_ticket).await;
    assert_eq!(outcome, Ok(()));
    assert!(events.contains(&Event::InputVisible {
        request_id: hold_id
    }));
    assert!(events.iter().any(|event| matches!(
        event,
        Event::PointerHeld { tab_id, point: Some(_) } if tab_id == &tab
    )));

    let continue_ticket = adapter.send(
        ops::DragHeld {
            tab_id: tab.clone(),
            end: pt(300.0, 304.0),
            scroll: None,
            hold: true,
        },
        30_000,
    );
    let continue_id = continue_ticket.id();
    let (events, outcome) = adapter.finish(&continue_ticket).await;
    assert_eq!(outcome, Ok(()));
    assert!(events.contains(&Event::InputVisible {
        request_id: continue_id
    }));
    assert!(events.iter().any(|event| matches!(
        event,
        Event::PointerHeld { tab_id, point: Some(point) }
            if tab_id == &tab && (point.x.get() - 300.0).abs() < 0.5
    )));

    let release_ticket = adapter.send(
        ops::ReleaseDrag {
            tab_id: tab.clone(),
            watch: Some(rect(240.0, 260.0, 100.0, 80.0)),
        },
        30_000,
    );
    let release_id = release_ticket.id();
    let (events, outcome) = adapter.finish(&release_ticket).await;
    let watch_png = outcome.unwrap().unwrap();
    assert_eq!(png_dimensions(watch_png.as_ref()), (100, 80));
    assert!(events.contains(&Event::InputVisible {
        request_id: release_id
    }));
    assert!(events.contains(&Event::PointerHeld {
        tab_id: tab.clone(),
        point: None,
    }));

    let (_, slider_left) = adapter
        .call(ops::RunPageScript {
            tab_id: tab,
            script: "() => { const el = document.getElementById('slider'); return [el.offsetLeft, el.dataset.released === 'true']; }".to_owned(),
            argument: Json::Null,
        })
        .await;
    let Json::Array(items) = slider_left.unwrap() else {
        panic!("expected array");
    };
    let left = json_f64(&items[0]);
    assert!(
        left > 220.0,
        "expected slider to move past 220px, got {left}"
    );
    assert_eq!(items[1], Json::Bool(true));

    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(pid).await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_page_scroll_moves_a_document_whose_body_hides_sideways_overflow() {
    let Some(chrome_dir) = chrome_dir_from_env() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let site = LiveSite::start().await;
    let (mut adapter, tab) =
        open_live_tab(&chrome_dir, &site.url("/body-hides-sideways-overflow")).await;
    let pid = adapter.pid;
    let (_, scrolled) = adapter
        .call(ops::Scroll {
            tab_id: tab,
            direction: ScrollDirection::Down,
            pixels: 300,
            target: None,
        })
        .await;
    assert_eq!(scrolled.unwrap().unwrap().moved, 300);
    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(pid).await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_pictures_capture_viewport_region_scroll_marks_and_clickables() {
    let Some(chrome_dir) = chrome_dir_from_env() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let site = LiveSite::start().await;
    let (mut adapter, tab) = open_live_tab(&chrome_dir, &site.url("/pictures")).await;
    let pid = adapter.pid;

    let top_btn = find_role(&mut adapter, &tab, "button", "Top Action").await;
    let badge = find_role(&mut adapter, &tab, "img", "Badge").await;
    let bottom_btn = find_role(&mut adapter, &tab, "button", "Bottom Action").await;

    let (_, dpr_json) = adapter
        .call(ops::RunPageScript {
            tab_id: tab.clone(),
            script: "() => window.devicePixelRatio".to_owned(),
            argument: Json::Null,
        })
        .await;
    let dpr = json_f64(&dpr_json.unwrap());

    let (_, view) = adapter
        .call(ops::CaptureView {
            tab_id: tab.clone(),
            target: None,
            marks: vec![top_btn.clone()],
            media: vec![badge],
            region: None,
            redact_targets: Vec::new(),
        })
        .await;
    let view = view.unwrap();
    let (png_w, png_h) = png_dimensions(view.png.as_ref());
    assert_eq!(png_w, (view.width as f64 * dpr).round() as u32);
    assert_eq!(png_h, (view.height as f64 * dpr).round() as u32);
    let mark = view.marks[0].as_ref().expect("top button mark missing");
    assert!((mark.x.get() - 40.0).abs() <= 2.0, "{mark:?}");
    assert!((mark.y.get() - 60.0).abs() <= 2.0, "{mark:?}");
    assert!((mark.width.get() - 140.0).abs() <= 2.0, "{mark:?}");
    assert!((mark.height.get() - 44.0).abs() <= 2.0, "{mark:?}");
    assert!(
        view.clickables
            .iter()
            .any(|item| item.name.as_deref() == Some("Custom Card")),
        "missing Custom Card clickable: {:?}",
        view.clickables
    );
    assert!(view.media[0].is_some(), "badge media box missing");

    let (_, zoomed) = adapter
        .call(ops::CaptureView {
            tab_id: tab.clone(),
            target: None,
            marks: Vec::new(),
            media: Vec::new(),
            region: Some(rect(20.0, 40.0, 100.0, 80.0)),
            redact_targets: Vec::new(),
        })
        .await;
    let zoomed = zoomed.unwrap();
    assert_eq!(zoomed.width, 100);
    assert_eq!(zoomed.height, 80);
    assert_eq!(zoomed.origin, pt(20.0, 40.0));
    assert_eq!(png_dimensions(zoomed.png.as_ref()), (400, 320));

    let click_at_ticket = adapter.send(
        ops::ClickAt {
            tab_id: tab.clone(),
            point: pt(100.0, 80.0),
            scroll: view.scroll,
            watch: Some(rect(40.0, 60.0, 140.0, 44.0)),
        },
        30_000,
    );
    let click_at_id = click_at_ticket.id();
    let (events, before_click) = adapter.finish(&click_at_ticket).await;
    assert_eq!(
        png_dimensions(before_click.unwrap().unwrap().as_ref()),
        (140, 44)
    );
    assert!(events.contains(&Event::InputVisible {
        request_id: click_at_id
    }));
    let (_, clicks) = adapter
        .call(ops::RunPageScript {
            tab_id: tab.clone(),
            script: "() => Number(document.getElementById('top-btn').dataset.clicks)".to_owned(),
            argument: Json::Null,
        })
        .await;
    assert_eq!(clicks, Ok(Json::Int(1)));

    let scroll_ticket = adapter.send(
        ops::Scroll {
            tab_id: tab.clone(),
            direction: ScrollDirection::Down,
            pixels: 500,
            target: None,
        },
        30_000,
    );
    let scroll_id = scroll_ticket.id();
    let (events, scrolled) = adapter.finish(&scroll_ticket).await;
    let scrolled = scrolled.unwrap().unwrap();
    assert!(
        scrolled.moved >= 400,
        "expected scroll >= 400px, got {scrolled:?}"
    );
    assert!(events.contains(&Event::InputVisible {
        request_id: scroll_id
    }));

    let (_, pixels) = adapter
        .call(ops::CapturePixels {
            tab_id: tab.clone(),
            r#box: rect(10.0, 10.0, 100.0, 60.0),
        })
        .await;
    assert_eq!(png_dimensions(pixels.unwrap().unwrap().as_ref()), (100, 60));

    let (_, target_view) = adapter
        .call(ops::CaptureView {
            tab_id: tab,
            target: Some(bottom_btn),
            marks: Vec::new(),
            media: Vec::new(),
            region: None,
            redact_targets: Vec::new(),
        })
        .await;
    let target_view = target_view.unwrap();
    assert_eq!(target_view.width, 160);
    assert_eq!(target_view.height, 48);
    let (tw, th) = png_dimensions(target_view.png.as_ref());
    assert_eq!(tw, (160.0 * dpr).round() as u32);
    assert_eq!(th, (48.0 * dpr).round() as u32);

    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(pid).await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_date_and_time_inputs_fill_and_clear() {
    let Some(chrome_dir) = chrome_dir_from_env() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let site = LiveSite::start().await;
    let (mut adapter, tab) = open_live_tab(&chrome_dir, &site.url("/dates")).await;
    let pid = adapter.pid;

    let day = find_label(&mut adapter, &tab, "Day").await;
    let clock = find_label(&mut adapter, &tab, "Clock").await;
    let bad_lang_day = find_label(&mut adapter, &tab, "Malformed Lang Date").await;

    assert_eq!(
        adapter
            .call(ops::Fill {
                tab_id: tab.clone(),
                text: "2026-11-02".to_owned(),
                target: day.clone(),
            })
            .await
            .1,
        Ok(None)
    );
    assert_eq!(
        adapter
            .call(ops::RunPageScript {
                tab_id: tab.clone(),
                script: "() => document.getElementById('day').value".to_owned(),
                argument: Json::Null,
            })
            .await
            .1,
        Ok(Json::String("2026-11-02".to_owned()))
    );

    assert_eq!(
        adapter
            .call(ops::Fill {
                tab_id: tab.clone(),
                text: String::new(),
                target: day.clone(),
            })
            .await
            .1,
        Ok(None)
    );
    assert_eq!(
        adapter
            .call(ops::RunPageScript {
                tab_id: tab.clone(),
                script: "() => document.getElementById('day').value".to_owned(),
                argument: Json::Null,
            })
            .await
            .1,
        Ok(Json::String(String::new()))
    );
    assert_eq!(
        adapter
            .call(ops::Press {
                tab_id: tab.clone(),
                key: "0".to_owned(),
                target: None,
            })
            .await
            .1,
        Ok(())
    );
    assert_eq!(
        adapter
            .call(ops::Press {
                tab_id: tab.clone(),
                key: "5".to_owned(),
                target: None,
            })
            .await
            .1,
        Ok(())
    );
    assert_eq!(
        adapter
            .call(ops::RunPageScript {
                tab_id: tab.clone(),
                script: "() => document.getElementById('day').value".to_owned(),
                argument: Json::Null,
            })
            .await
            .1,
        Ok(Json::String(String::new()))
    );
    assert_eq!(
        adapter
            .call(ops::Fill {
                tab_id: tab.clone(),
                text: "2025-04-19".to_owned(),
                target: day,
            })
            .await
            .1,
        Ok(None)
    );
    assert_eq!(
        adapter
            .call(ops::RunPageScript {
                tab_id: tab.clone(),
                script: "() => document.getElementById('day').value".to_owned(),
                argument: Json::Null,
            })
            .await
            .1,
        Ok(Json::String("2025-04-19".to_owned()))
    );

    assert_eq!(
        adapter
            .call(ops::Fill {
                tab_id: tab.clone(),
                text: "14:30".to_owned(),
                target: clock.clone(),
            })
            .await
            .1,
        Ok(None)
    );
    assert_eq!(
        adapter
            .call(ops::RunPageScript {
                tab_id: tab.clone(),
                script: "() => document.getElementById('clock').value".to_owned(),
                argument: Json::Null,
            })
            .await
            .1,
        Ok(Json::String("14:30".to_owned()))
    );

    assert_eq!(
        adapter
            .call(ops::Fill {
                tab_id: tab.clone(),
                text: String::new(),
                target: clock.clone(),
            })
            .await
            .1,
        Ok(None)
    );
    assert_eq!(
        adapter
            .call(ops::RunPageScript {
                tab_id: tab.clone(),
                script: "() => document.getElementById('clock').value".to_owned(),
                argument: Json::Null,
            })
            .await
            .1,
        Ok(Json::String(String::new()))
    );
    assert_eq!(
        adapter
            .call(ops::Press {
                tab_id: tab.clone(),
                key: "0".to_owned(),
                target: None,
            })
            .await
            .1,
        Ok(())
    );
    assert_eq!(
        adapter
            .call(ops::Press {
                tab_id: tab.clone(),
                key: "9".to_owned(),
                target: None,
            })
            .await
            .1,
        Ok(())
    );
    assert_eq!(
        adapter
            .call(ops::RunPageScript {
                tab_id: tab.clone(),
                script: "() => document.getElementById('clock').value".to_owned(),
                argument: Json::Null,
            })
            .await
            .1,
        Ok(Json::String(String::new()))
    );
    assert_eq!(
        adapter
            .call(ops::Fill {
                tab_id: tab.clone(),
                text: "08:45".to_owned(),
                target: clock,
            })
            .await
            .1,
        Ok(None)
    );
    assert_eq!(
        adapter
            .call(ops::RunPageScript {
                tab_id: tab.clone(),
                script: "() => document.getElementById('clock').value".to_owned(),
                argument: Json::Null,
            })
            .await
            .1,
        Ok(Json::String("08:45".to_owned()))
    );

    assert_eq!(
        adapter
            .call(ops::Fill {
                tab_id: tab.clone(),
                text: "2026-07-15".to_owned(),
                target: bad_lang_day,
            })
            .await
            .1,
        Ok(None)
    );
    assert_eq!(
        adapter
            .call(ops::RunPageScript {
                tab_id: tab,
                script: "() => document.getElementById('bad-lang-day').value".to_owned(),
                argument: Json::Null,
            })
            .await
            .1,
        Ok(Json::String("2026-07-15".to_owned()))
    );

    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(pid).await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_hover_overlay_blocks_click_and_iframe_clip_blocks_outside_point() {
    let Some(chrome_dir) = chrome_dir_from_env() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let site = LiveSite::start().await;
    let (mut adapter, tab) = open_live_tab(&chrome_dir, &site.url("/guards")).await;
    let pid = adapter.pid;

    let trapped = find_role(&mut adapter, &tab, "button", "Trapped").await;
    let (_, covered) = adapter
        .call(ops::Click {
            tab_id: tab.clone(),
            target: trapped,
            point: None,
        })
        .await;
    assert!(
        matches!(
            &covered,
            Err(AdapterError::Covered(cover))
                if cover.role == "div" && cover.name.as_deref() == Some("Overlay")
        ),
        "expected covered refusal, got {covered:?}"
    );
    assert_eq!(
        adapter
            .call(ops::RunPageScript {
                tab_id: tab.clone(),
                script: "() => Number(document.getElementById('trapped').dataset.clicks)"
                    .to_owned(),
                argument: Json::Null,
            })
            .await
            .1,
        Ok(Json::Int(0))
    );

    let tall = find_role(&mut adapter, &tab, "button", "Tall Button").await;
    let (_, outside) = adapter
        .call(ops::Click {
            tab_id: tab.clone(),
            target: tall,
            point: Some(pt(50.0, 180.0)),
        })
        .await;
    assert!(
        matches!(
            &outside,
            Err(AdapterError::Failed(PlainFailure {
                code: ErrorCode::InvalidTarget,
                detail,
            })) if detail.contains("outside the viewport")
        ),
        "expected outside-viewport refusal for iframe-clipped point, got {outside:?}"
    );
    assert_eq!(
        adapter
            .call(ops::RunPageScript {
                tab_id: tab,
                script: "() => Number(document.getElementById('below-frame').dataset.clicks)"
                    .to_owned(),
                argument: Json::Null,
            })
            .await
            .1,
        Ok(Json::Int(0))
    );

    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(pid).await;
}

#[derive(Clone, Copy)]
enum Act {
    Select(&'static str),
    Check,
    Press,
}

async fn act_on(
    adapter: &mut AdapterProcess,
    tab: &TabId,
    role: &str,
    name: &str,
    act: Act,
) -> Result<(), AdapterError> {
    let target = find_role(adapter, tab, role, name).await;
    let tab_id = tab.clone();
    match act {
        Act::Select(value) => {
            let value = value.to_owned();
            let call = ops::Select {
                tab_id,
                value,
                target,
            };
            adapter.call(call).await.1
        }
        Act::Check => adapter.call(ops::Check { tab_id, target }).await.1,
        Act::Press => {
            let call = ops::Press {
                tab_id,
                key: "Enter".to_owned(),
                target: Some(target),
            };
            adapter.call(call).await.1
        }
    }
}

async fn shows(adapter: &mut AdapterProcess, tab: &TabId, query: &str) -> bool {
    let (_, found) = adapter
        .call(ops::Find {
            tab_id: tab.clone(),
            kind: LookupKind::Text,
            query: query.to_owned(),
            name: None,
            limit: None,
        })
        .await;
    !found.unwrap().is_empty()
}

#[tokio::test(flavor = "current_thread")]
async fn live_controls_take_the_keyboard_without_a_click_first() {
    let Some(chrome_dir) = chrome_dir_from_env() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let site = LiveSite::start().await;
    let (mut adapter, tab) = open_live_tab(&chrome_dir, &site.url("/controls.html")).await;
    let pid = adapter.pid;
    let mut wrong = Vec::new();
    let large = Act::Select("large");
    for (role, name, act, seen) in [
        ("button", "Stray button", Act::Press, "Stray button Enter"),
        ("combobox", "Far size", large, "far large"),
        ("combobox", "Veiled size", large, "veiled large"),
        ("combobox", "Clipped size", large, "clipped large"),
        ("combobox", "Shadowed size", large, "shadowed large"),
        ("combobox", "Framed size", large, "Framed size large"),
        ("combobox", "Stray size", large, "Stray size large"),
        ("combobox", "Shifting size", large, "shifting large"),
        ("combobox", "Restless size", large, "restless large"),
        ("combobox", "Redrawn size", large, "redrawn large"),
        ("checkbox", "Veiled box", Act::Check, "veiled-box true"),
        ("checkbox", "Skipped box", Act::Check, "skipped-box true"),
        ("checkbox", "Shadowed box", Act::Check, "shadowed-box true"),
        ("checkbox", "Late box", Act::Check, "late-box click"),
        ("radio", "Three beds", Act::Check, "bed-three on"),
        ("button", "Far button", Act::Press, "far-button Enter"),
        (
            "button",
            "Skipped button",
            Act::Press,
            "skipped-button Enter",
        ),
        (
            "button",
            "Shadowed button",
            Act::Press,
            "shadowed-button Enter",
        ),
        ("button", "Framed button", Act::Press, "Framed button Enter"),
        (
            "heading",
            "Wrapped words",
            Act::Press,
            "wrapping-link Enter",
        ),
    ] {
        let outcome = act_on(&mut adapter, &tab, role, name, act).await;
        if outcome != Ok(()) || !shows(&mut adapter, &tab, seen).await {
            wrong.push(format!("{name}: {outcome:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(pid).await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_controls_that_refuse_the_keyboard_name_the_cause_and_the_next_step() {
    let Some(chrome_dir) = chrome_dir_from_env() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let site = LiveSite::start().await;
    let (mut adapter, tab) = open_live_tab(&chrome_dir, &site.url("/controls.html")).await;
    let pid = adapter.pid;
    let opener = find_role(&mut adapter, &tab, "button", "Open notice").await;
    let mut wrong = Vec::new();
    for (role, name, act, cause) in [
        (
            "combobox",
            "Resetting size",
            Act::Select("large"),
            "the option was chosen",
        ),
        (
            "combobox",
            "Drawn size",
            Act::Select("large"),
            "betake click @REF opens it",
        ),
        (
            "button",
            "Plain button",
            Act::Press,
            "betake click @REF presses it",
        ),
        (
            "button",
            "Hoarded button",
            Act::Press,
            "the page moved the keyboard focus from the control to its button",
        ),
    ] {
        let outcome = act_on(&mut adapter, &tab, role, name, act).await;
        if !refused_for(&outcome, cause) {
            wrong.push(format!("{name}: {outcome:?}"));
        }
    }
    let behind = find_role(&mut adapter, &tab, "button", "Behind button").await;
    let (_, opened) = adapter
        .call(ops::Click {
            tab_id: tab.clone(),
            target: opener,
            point: None,
        })
        .await;
    assert!(opened.is_ok(), "{opened:?}");
    let (_, outcome) = adapter
        .call(ops::Press {
            tab_id: tab.clone(),
            key: "Enter".to_owned(),
            target: Some(behind),
        })
        .await;
    if !refused_for(&outcome, "an open dialog keeps the keyboard focus") {
        wrong.push(format!("Behind button: {outcome:?}"));
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(pid).await;
}

fn refused_for(outcome: &Result<(), AdapterError>, cause: &str) -> bool {
    matches!(
        outcome,
        Err(AdapterError::Failed(PlainFailure {
            code: ErrorCode::InvalidTarget,
            detail,
        })) if detail.contains(cause) && !detail.contains("click it first")
    )
}

async fn click(
    adapter: &mut AdapterProcess,
    tab: &TabId,
    target: ElementTarget,
) -> Result<(), AdapterError> {
    adapter
        .call(ops::Click {
            tab_id: tab.clone(),
            target,
            point: None,
        })
        .await
        .1
}

async fn cover_over(adapter: &mut AdapterProcess, tab: &TabId, target: &ElementTarget) -> Cover {
    match click(adapter, tab, target.clone()).await {
        Err(AdapterError::Covered(cover)) => *cover,
        clicked => panic!("expected a cover, got {clicked:?}"),
    }
}

async fn follow_scroll(
    adapter: &mut AdapterProcess,
    tab: &TabId,
    target: &ElementTarget,
    cover: &Cover,
) {
    let scroll = cover.scroll.clone().unwrap();
    adapter
        .call(ops::Scroll {
            tab_id: tab.clone(),
            direction: scroll.direction,
            pixels: scroll.pixels,
            target: scroll.nested.then(|| target.clone()),
        })
        .await
        .1
        .unwrap();
}

async fn run_script(adapter: &mut AdapterProcess, tab: &TabId, script: &str) -> Json {
    adapter
        .call(ops::RunPageScript {
            tab_id: tab.clone(),
            script: script.to_owned(),
            argument: Json::Null,
        })
        .await
        .1
        .unwrap()
}

async fn status(adapter: &mut AdapterProcess, tab: &TabId) -> Json {
    run_script(
        adapter,
        tab,
        "() => document.getElementById('status').textContent",
    )
    .await
}

fn control_names(cover: &Cover) -> Vec<&str> {
    cover
        .controls
        .iter()
        .map(|control| control.name.as_str())
        .collect()
}

#[tokio::test(flavor = "current_thread")]
async fn live_a_bar_that_stays_put_says_how_far_to_scroll_clear_of_it() {
    let Some(chrome_dir) = chrome_dir_from_env() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let site = LiveSite::start().await;

    let (mut adapter, tab) = open_live_tab(&chrome_dir, &site.url("/covers/sticky-bar.html")).await;
    let pid = adapter.pid;
    let subscribe = find_role(&mut adapter, &tab, "button", "Subscribe").await;
    let bar = cover_over(&mut adapter, &tab, &subscribe).await;
    assert_eq!(
        (bar.role.as_str(), bar.name.as_deref()),
        ("banner", Some("Acme Docs Pricing"))
    );
    assert_eq!(
        (bar.escapable, bar.passing, &bar.opener),
        (false, false, &None)
    );
    let scroll = bar.scroll.clone().unwrap();
    assert_eq!(
        (scroll.direction, scroll.pixels, scroll.nested),
        (ScrollDirection::Up, 62, false)
    );
    follow_scroll(&mut adapter, &tab, &subscribe, &bar).await;
    assert_eq!(click(&mut adapter, &tab, subscribe).await, Ok(()));
    assert_eq!(
        status(&mut adapter, &tab).await,
        Json::String("subscribed".to_owned())
    );
    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(pid).await;

    let (mut adapter, tab) =
        open_live_tab(&chrome_dir, &site.url("/covers/sticky-cells.html")).await;
    let pid = adapter.pid;
    let pay = find_role(&mut adapter, &tab, "button", "Pay 10").await;
    let head = cover_over(&mut adapter, &tab, &pay).await;
    assert_eq!(
        (head.role.as_str(), head.name.as_deref()),
        ("columnheader", Some("Amount"))
    );
    assert!(head.scroll.as_ref().unwrap().nested, "{head:?}");
    follow_scroll(&mut adapter, &tab, &pay, &head).await;
    assert_eq!(click(&mut adapter, &tab, pay).await, Ok(()));
    assert_eq!(
        status(&mut adapter, &tab).await,
        Json::String("paid 10".to_owned())
    );
    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(pid).await;

    let (mut adapter, tab) =
        open_live_tab(&chrome_dir, &site.url("/covers/framed-form.html")).await;
    let pid = adapter.pid;
    run_script(
        &mut adapter,
        &tab,
        "() => { document.getElementById('late').remove(); document.querySelector('iframe').style.marginTop = 0; }",
    )
    .await;
    let pay = find_role(&mut adapter, &tab, "button", "Pay now").await;
    let bar = cover_over(&mut adapter, &tab, &pay).await;
    assert_eq!(
        (bar.role.as_str(), bar.name.as_deref(), &bar.scroll),
        ("banner", Some("Acme Checkout"), &None)
    );
    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(pid).await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_a_popup_names_itself_and_the_controls_that_close_it() {
    let Some(chrome_dir) = chrome_dir_from_env() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let site = LiveSite::start().await;

    let (mut adapter, tab) = open_live_tab(&chrome_dir, &site.url("/covers/open-menu.html")).await;
    let pid = adapter.pid;
    let checkout = find_role(&mut adapter, &tab, "button", "Checkout").await;
    let menu = cover_over(&mut adapter, &tab, &checkout).await;
    assert_eq!(
        (menu.role.as_str(), menu.name.as_deref(), menu.escapable),
        ("menu", Some("Product menu"), true)
    );
    assert_eq!(menu.scroll, None);
    let opener = menu.opener.unwrap();
    assert_eq!(opener.name, "Products");
    assert_eq!(click(&mut adapter, &tab, opener.target).await, Ok(()));
    assert_eq!(click(&mut adapter, &tab, checkout).await, Ok(()));
    assert_eq!(
        status(&mut adapter, &tab).await,
        Json::String("checked out".to_owned())
    );
    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(pid).await;

    for (page, role, name, controls, closes) in [
        (
            "chat-panel",
            "dialog",
            "Ask us",
            vec!["Talk to an agent", "Close chat"],
            1,
        ),
        (
            "consent-bar",
            "div",
            "We use cookies to improve this shop. Accept all Reject all",
            vec!["Accept all", "Reject all"],
            1,
        ),
    ] {
        let (mut adapter, tab) =
            open_live_tab(&chrome_dir, &site.url(&format!("/covers/{page}.html"))).await;
        let pid = adapter.pid;
        let checkout = find_role(&mut adapter, &tab, "button", "Checkout").await;
        let panel = cover_over(&mut adapter, &tab, &checkout).await;
        assert_eq!(
            (panel.role.as_str(), panel.name.as_deref()),
            (role, Some(name))
        );
        assert_eq!(control_names(&panel), controls);
        assert_eq!((panel.passing, &panel.scroll), (false, &None));
        let close = panel.controls[closes].target.clone();
        assert_eq!(click(&mut adapter, &tab, close).await, Ok(()));
        assert_eq!(click(&mut adapter, &tab, checkout).await, Ok(()));
        assert!(adapter.wait_exit().await.success());
        assert_no_browser_running(pid).await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn live_a_click_that_cannot_land_says_why_without_naming_nothing() {
    let Some(chrome_dir) = chrome_dir_from_env() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let site = LiveSite::start().await;

    let (mut adapter, tab) =
        open_live_tab(&chrome_dir, &site.url("/covers/loading-mask.html")).await;
    let pid = adapter.pid;
    let checkout = find_role(&mut adapter, &tab, "button", "Checkout").await;
    let mask = cover_over(&mut adapter, &tab, &checkout).await;
    assert_eq!(
        (mask.role.as_str(), &mask.name, mask.passing, &mask.scroll),
        ("div", &None, true, &None)
    );
    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(pid).await;

    let (mut adapter, tab) = open_live_tab(&chrome_dir, &site.url("/covers/misses.html")).await;
    let pid = adapter.pid;
    for (role, name, said) in [
        ("button", "Locked", "ignores the pointer"),
        ("button", "Whole reel", "outside the viewport"),
        (
            "button",
            "Next slides",
            "misses the part of the ref that shows",
        ),
        ("link", "I am", "misses the part of the ref that shows"),
    ] {
        let target = find_role(&mut adapter, &tab, role, name).await;
        run_script(
            &mut adapter,
            &tab,
            "() => { document.getElementById('locked').style.pointerEvents = 'none'; }",
        )
        .await;
        let refused = click(&mut adapter, &tab, target).await;
        assert!(
            matches!(
                &refused,
                Err(AdapterError::Failed(PlainFailure {
                    code: ErrorCode::InvalidTarget,
                    detail,
                })) if detail.contains(said)
            ),
            "{refused:?}"
        );
    }
    let refresh = find_role(&mut adapter, &tab, "button", "Refresh quote").await;
    let busy = cover_over(&mut adapter, &tab, &refresh).await;
    assert_eq!(
        (busy.role.as_str(), &busy.name, busy.passing),
        ("div", &None, true)
    );
    let save = find_role(&mut adapter, &tab, "button", "Save for later").await;
    let story = cover_over(&mut adapter, &tab, &save).await;
    assert_eq!(
        (story.role.as_str(), story.name.as_deref()),
        ("link", Some("Read the story"))
    );
    assert!(
        story.controls.is_empty() && story.scroll.is_none(),
        "{story:?}"
    );
    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(pid).await;
}
