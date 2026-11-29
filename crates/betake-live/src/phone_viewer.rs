mod commands;
mod proxy;

use std::fmt::Debug;
use std::io;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use betake_cdp::protocol::input::{
    DispatchKeyEvent, DispatchMouseEvent, InsertText, KeyEventType, MouseButton, MouseEventType,
    Point as MousePoint,
};
use betake_cdp::protocol::network::LoaderId;
use betake_cdp::protocol::page::{
    self, GetNavigationHistory, Navigate, NavigateToHistoryEntry, NavigationHistory, Reload,
};
use betake_cdp::protocol::target;
use betake_cdp::protocol::target::{AttachToTarget, BrowserContextId, CreateTarget};
use betake_cdp::{Browser, Command, Event, EventStream, Executable, Page, PageScope};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::runtime::Runtime;

use crate::clock;
use commands::{
    AddScriptToEvaluateOnNewDocument, CreateProxiedContext, DispatchTouchEvent, Evaluate,
    GrantPermissions, ImeSetComposition, MediaFeature, OrientationType, ScreenOrientation,
    SetEmulatedMedia, SetFocusEmulationEnabled, SetIgnoreCertificateErrors,
    SetTouchEmulationEnabled, SetUserAgentOverride, TouchPoint, UserAgentMetadata,
};
pub use commands::{SetDeviceMetricsOverride, TouchType};
pub use proxy::{HostProxy, HostRule, HostRuleProblem, connect_target};

pub const PHONE: &str = "Pixel 7";
pub const DESKTOP: Size = Size {
    width: 1440,
    height: 900,
};
pub const INPUT_TIMEOUT: Duration = Duration::from_secs(10);
pub const SURFACE_SCRIPT: &str = r#"
() => {
  const box = document.getElementById("surface").getBoundingClientRect();
  return {x: box.left, y: box.top, width: box.width, height: box.height};
}
"#;
pub const STAGE_SCRIPT: &str = r#"
() => {
  const box = document.getElementById("stage").getBoundingClientRect();
  return {x: box.left, y: box.top, width: box.width, height: box.height};
}
"#;
pub const INPUT_EVENT_SCRIPT: &str = r#"
(inputType) => document.getElementById("keys").dispatchEvent(
  new InputEvent("beforeinput", {inputType, bubbles: true, cancelable: true})
)
"#;
pub const PASTE_SCRIPT: &str = r#"
([units, inputType]) => {
  const text = String.fromCharCode(...units);
  const transfer = new DataTransfer();
  transfer.setData("text/plain", text);
  const keys = document.getElementById("keys");
  return keys.dispatchEvent(
    inputType === null
      ? new ClipboardEvent("paste", {
          clipboardData: transfer, bubbles: true, cancelable: true
        })
      : new InputEvent("beforeinput", {
          inputType, dataTransfer: transfer, bubbles: true, cancelable: true
        })
  );
}
"#;
pub const LOGIN_SCRIPT: &str = r#"
() => {
  const keys = document.getElementById("keys");
  const form = keys.form;
  const shown = (input) => ({
    name: input === keys ? "keys" : input.name,
    type: input.type,
    autocomplete: input.getAttribute("autocomplete"),
    enabled: !input.disabled,
    hidden: input.getAttribute("aria-hidden") === "true",
    value: input.value,
  });
  return {
    form: form === null ? null : form.localName,
    focused: document.activeElement === keys,
    fields: form === null ? [shown(keys)] : [...form.elements].map(shown),
  };
}
"#;
pub const FILL_SCRIPT: &str = r#"
([values, inputType]) => {
  const keys = document.getElementById("keys");
  for (const [name, value] of values) {
    const input = name === "keys" ? keys : keys.form.elements.namedItem(name);
    const focused = document.activeElement === input;
    const fire = (type) => input.dispatchEvent(new Event(type, { bubbles: true }));
    if (!focused) {
      fire("focus");
    }
    fire("keydown");
    input.value = value;
    input.dispatchEvent(
      inputType === null
        ? new Event("input", { bubbles: true })
        : new InputEvent("input", { inputType, data: value, bubbles: true })
    );
    fire("change");
    fire("keyup");
    if (!focused) {
      fire("blur");
    }
  }
}
"#;
pub const SHORTCUT_SCRIPT: &str = r#"
(modifier) => document.getElementById("keys").dispatchEvent(
  new KeyboardEvent("keydown", {
    key: "v", code: "KeyV", [modifier]: true, bubbles: true, cancelable: true
  })
)
"#;
pub const KEY_SCRIPT: &str = r#"
([type, key, modifiers]) => document.getElementById("keys").dispatchEvent(
  new KeyboardEvent(type, {key, ...modifiers, bubbles: true, cancelable: true})
)
"#;
pub const NOTICE_SCRIPT: &str = r#"
() => {
  const notice = document.getElementById("notice");
  return notice.hidden ? null : notice.textContent;
}
"#;
pub const RIPPLE_SCRIPT: &str = r#"
() => {
  window.__ripples = [];
  new MutationObserver((records) => {
    for (const node of records.flatMap((record) => [...record.addedNodes])) {
      if (node.classList && node.classList.contains("tap-ripple")) {
        const box = node.getBoundingClientRect();
        const x = box.left + box.width / 2;
        const y = box.top + box.height / 2;
        const style = getComputedStyle(node);
        window.__ripples.push({
          x,
          y,
          events: style.pointerEvents,
          animation: style.animationName,
          through: document.elementFromPoint(x, y) !== node,
        });
      }
    }
  }).observe(document.getElementById("surface"), { childList: true });
}
"#;
pub const NO_RIPPLE: &str = "document.querySelector('.tap-ripple') === null";
pub const PINCH_HALF_SPAN_PX: f64 = 40.0;
pub const PINCH_SPREAD_PX: f64 = 80.0;
pub const KEYBOARD_SHARE: f64 = 0.4;
pub const AREA_QUIET: Duration = Duration::from_millis(800);
pub const VISUAL_VIEWPORT_RESIZE_SCRIPT: &str = r#"
() => window.visualViewport.dispatchEvent(new Event("resize"))
"#;
pub const RECORD_SCRIPT: &str = r#"
(() => {
  const Native = window.WebSocket;
  window.__sockets = [];
  window.__statuses = [];
  window.__away = false;
  window.__fields = 0;
  function counted(event) {
    if (typeof event.data !== "string") {
      return;
    }
    const message = JSON.parse(event.data);
    const field = message.type === "control" ? message.message : message;
    if (field && field.type === "field") {
      setTimeout(() => { window.__fields += 1; });
    }
  }
  function Recorded(url, ...args) {
    const target = window.__away ? String(url).replace("/ws?", "/away?") : url;
    const socket = new Native(target, ...args);
    socket.addEventListener("message", counted);
    window.__sockets.push(socket);
    return socket;
  }
  Recorded.prototype = Native.prototype;
  Object.assign(Recorded, { CONNECTING: 0, OPEN: 1, CLOSING: 2, CLOSED: 3 });
  window.WebSocket = Recorded;
  addEventListener("DOMContentLoaded", () => {
    const status = document.getElementById("status");
    new MutationObserver(() => window.__statuses.push(status.textContent)).observe(
      status, { childList: true, characterData: true, subtree: true }
    );
  });
})();
"#;
pub const CONNECTED: &str = "document.getElementById('status').textContent.startsWith('Connected')";
pub const ENDING_CONTROLS: &str =
    "['done', 'cancel'].some((id) => document.getElementById(id) !== null)";
pub const TAKEN_BACK: &str =
    "document.getElementById('status').textContent.startsWith('The agent took the tab back')";
pub const ENDED: &str = "document.getElementById('status').textContent.startsWith('Ended')";
pub const SIZED: &str = "document.getElementById('stage').getBoundingClientRect().width > 0";
pub const FITTED: &str =
    "Math.abs(document.getElementById('stage').getBoundingClientRect().width - innerWidth) < 2";
pub const ENDED_TIMEOUT: Duration = Duration::from_secs(20);
pub const PARKED: &str =
    "history.state !== null && history.state.handoffAt === history.state.handoffMiddle";
pub const ARMED: &str = "history.state !== null && history.state.handoffAt === history.state.handoffMiddle && history.state.handoffArmed === true";
pub const UNARMED: &str = "history.state !== null && history.state.handoffAt === history.state.handoffMiddle && history.state.handoffArmed === false";
pub const INACTIVE: &str = "!navigator.userActivation.isActive";
pub const AT_FIRST_ENTRY: &str = "history.state !== null && history.state.handoffAt === 0";
pub const REPLACED: &str =
    "document.getElementById('status').textContent.startsWith('Opened in another')";
pub const CHAT_URL: &str = "data:text/html,<title>Chat</title><p>chat</p>";
pub const RAPID_STEPS: usize = 3;
pub const RAPID_STEP_GAP: Duration = Duration::from_millis(1);
pub const HISTORY_ENTRIES: usize = 8;
pub const BURST_STEPS: usize = 40;
pub const STALL_MS: u64 = 800;
pub const STALLED_PRESSES: usize = 7;
pub const JUMPS: [i64; 3] = [-7, 3, -2];
pub const STALL_SCRIPT: &str = r"
(ms) => setTimeout(() => {
  const until = performance.now() + ms;
  while (performance.now() < until) {}
}, 0)
";
pub const QUIET: Duration = Duration::from_millis(500);
pub const HISTORY_CHORD_SCRIPT: &str = r#"
(() => {
  window.__chords = [];
  addEventListener("keydown", (event) => {
    if (event.key === "[" || event.key === "ArrowLeft") {
      window.__chords.push(event.defaultPrevented);
    }
  });
})();
"#;
pub const TOUCH_MOUSE_SCRIPT: &str = r#"
([x, y]) => {
  const under = document.elementFromPoint(x, y);
  const at = {clientX: x, clientY: y, button: 0, detail: 1, bubbles: true, cancelable: true};
  return ["mousedown", "mouseup", "click"].map(
    (type) => under.dispatchEvent(new MouseEvent(type, at))
  );
}
"#;
pub const FIELD_WANTED: &str = "document.getElementById('keyboard').classList.contains('wanted')";
pub const LONG_PRESS: Duration = Duration::from_millis(700);
pub const REFOCUS_SCRIPT: &str = r#"
() => {
  const keys = document.getElementById("keys");
  keys.blur();
  window.dispatchEvent(new Event("blur"));
  window.dispatchEvent(new Event("focus"));
  keys.focus();
}
"#;
pub const FIELD_INPUT_SCRIPT: &str = r#"
() => {
  const keys = document.getElementById("keys");
  const box = keys.getBoundingClientRect();
  const rect = (input) => {
    const shown = input.getBoundingClientRect();
    return [shown.left, shown.top, shown.width, shown.height];
  };
  return {
    rect: rect(keys),
    over: keys.classList.contains("over"),
    hit: document.elementFromPoint(
      box.left + box.width / 2, box.top + box.height / 2
    ) === keys,
    partners: [...keys.form.elements]
      .filter((input) => input !== keys && !input.disabled)
      .map(rect),
  };
}
"#;
pub const NATIVE_EVENTS_SCRIPT: &str = r#"
() => {
  window.__native = [];
  for (const type of ["pointerdown", "mousedown"]) {
    addEventListener(type, (event) => window.__native.push(
      [type, event.target.id || event.target.name, event.defaultPrevented]
    ));
  }
}
"#;
pub const KEYBOARD_PRESSED: &str =
    "document.getElementById('keyboard').getAttribute('aria-pressed')";
pub const DRAG_STEPS: u32 = 12;
pub const DRAG_STEP_PIXELS: f64 = 20.0;
pub const DRAG_STEP_SECONDS: f64 = 0.016;
pub const FIELD_LINE_PX: f64 = 28.0;
pub const DOUBLE_TAP: Duration = Duration::from_millis(400);
pub const FIELD_MARGIN_PX: f64 = 12.0;
pub const ZOOMED: &str =
    "document.getElementById('stage').getBoundingClientRect().width > innerWidth + 1";
pub const SETTLE: Duration = Duration::from_millis(200);

pub type Region = [f64; 4];
pub type Point = (f64, f64);

pub const FIELD: Region = [400.0, 300.0, 300.0, 40.0];
pub const CARET: Region = [410.0, 310.0, 0.0, 20.0];
pub const SCROLLED_FIELD: Region = [400.0, 100.0, 300.0, 40.0];
pub const SCROLLED_CARET: Region = [410.0, 110.0, 0.0, 20.0];
pub const OTHER_FIELD: Region = [200.0, 500.0, 300.0, 40.0];
pub const OTHER_CARET: Region = [210.0, 510.0, 0.0, 20.0];
pub const SMALL_CARET: Region = [210.0, 510.0, 0.0, 10.0];
pub const TYPED_FIELD: Region = [400.0, 250.0, 300.0, 40.0];
pub const TYPED_CARET: Region = [650.0, 260.0, 0.0, 20.0];

const POLL: Duration = Duration::from_millis(10);
const PIXEL_7_USER_AGENT: &str = "Mozilla/5.0 (Linux; Android 14; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/151.0.7922.34 Mobile Safari/537.36";
const CLIPBOARD_PERMISSIONS: [&str; 2] = ["clipboardReadWrite", "clipboardSanitizedWrite"];
const CLICK_TARGET_SCRIPT: &str = r"
(selector) => {
  const element = document.querySelector(selector);
  if (element === null) {
    return null;
  }
  element.scrollIntoViewIfNeeded();
  const box = element.getBoundingClientRect();
  return {x: box.left, y: box.top, width: box.width, height: box.height};
}
";
#[cfg(target_os = "macos")]
const SYSTEM_CHROME: &str = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
#[cfg(not(target_os = "macos"))]
const SYSTEM_CHROME: &str = "/opt/google/chrome/chrome";

pub fn failing_history(pushes: usize) -> String {
    format!(
        r#"
(() => {{
  const push = History.prototype.pushState;
  let left = {pushes};
  History.prototype.pushState = function (...args) {{
    if (left === 0) {{
      throw new DOMException("too many history entries", "SecurityError");
    }}
    left -= 1;
    return push.apply(this, args);
  }};
}})();
"#
    )
}

#[derive(Debug, thiserror::Error)]
pub enum PhoneError {
    #[error(transparent)]
    Browser(#[from] betake_cdp::Error),
    #[error("no Chrome to drive: set BETAKE_CHROME_FOR_TESTING_DIR or install Chrome at {0}")]
    NoChrome(String),
    #[error("{what} failed: {kind}")]
    Io {
        what: &'static str,
        kind: io::ErrorKind,
    },
    #[error("{expression} threw: {text}")]
    Threw { expression: String, text: String },
    #[error("{what} returned {value}, which is not the expected shape: {detail}")]
    Shape {
        what: String,
        value: Value,
        detail: String,
    },
    #[error("{0} did not happen within {1:?}")]
    Timeout(String, Duration),
    #[error("{0}")]
    Expected(String),
}

impl PhoneError {
    pub fn io(what: &'static str) -> impl FnOnce(io::Error) -> Self {
        move |error| Self::Io {
            what,
            kind: error.kind(),
        }
    }
}

pub fn ensure(holds: bool, what: impl FnOnce() -> String) -> Result<(), PhoneError> {
    if holds {
        Ok(())
    } else {
        Err(PhoneError::Expected(what()))
    }
}

pub fn ensure_eq<T: PartialEq + Debug>(want: T, got: T, what: &str) -> Result<(), PhoneError> {
    ensure(want == got, || {
        format!("{what}: expected {want:?}, got {got:?}")
    })
}

pub fn ensure_near(want: f64, got: f64, delta: f64, what: &str) -> Result<(), PhoneError> {
    ensure((want - got).abs() <= delta, || {
        format!("{what}: expected {want} within {delta}, got {got}")
    })
}

pub fn wait_until(
    what: &str,
    timeout: Duration,
    mut condition: impl FnMut() -> Result<bool, PhoneError>,
) -> Result<(), PhoneError> {
    let deadline = clock::now() + timeout;
    while !condition()? {
        if clock::now() > deadline {
            return Err(PhoneError::Timeout(what.to_owned(), timeout));
        }
        clock::pause(POLL);
    }
    Ok(())
}

pub fn until_directions(
    what: &str,
    directions: &mut dyn FnMut() -> Vec<String>,
    expected: &[String],
) -> Result<(), PhoneError> {
    let mut last = Vec::new();
    let waited = wait_until(what, INPUT_TIMEOUT, || {
        last = directions();
        Ok(last == expected)
    });
    match waited {
        Err(PhoneError::Timeout(..)) => Err(PhoneError::Expected(format!(
            "{what}: expected {expected:?}, got {last:?}"
        ))),
        other => other,
    }
}

pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

pub fn call_expression(function: &str, argument: &Value) -> String {
    format!("({function})({argument})")
}

pub fn utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

impl Size {
    pub fn keyboard_open(self) -> Self {
        let shown = (f64::from(self.height) * (1.0 - KEYBOARD_SHARE)).round_ties_even();
        Self {
            width: self.width,
            height: u32::try_from(shown as i64).unwrap_or(self.height),
        }
    }

    pub fn rotated(self) -> Self {
        Self {
            width: self.height,
            height: self.width,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Device {
    pub viewport: Size,
    pub screen: Size,
    pub device_scale_factor: f64,
    pub is_mobile: bool,
    pub has_touch: bool,
    pub user_agent: Option<&'static str>,
}

pub const PIXEL_7: Device = Device {
    viewport: Size {
        width: 412,
        height: 839,
    },
    screen: Size {
        width: 412,
        height: 915,
    },
    device_scale_factor: 2.625,
    is_mobile: true,
    has_touch: true,
    user_agent: Some(PIXEL_7_USER_AGENT),
};

impl Device {
    pub const fn sized(viewport: Size) -> Self {
        Self {
            viewport,
            screen: viewport,
            device_scale_factor: 1.0,
            is_mobile: false,
            has_touch: false,
            user_agent: None,
        }
    }

    pub fn metrics(&self, viewport: Size, screen: Size) -> SetDeviceMetricsOverride {
        let screen_orientation = if !self.is_mobile || screen.width > screen.height {
            ScreenOrientation {
                kind: OrientationType::LandscapePrimary,
                angle: if self.is_mobile { 90 } else { 0 },
            }
        } else {
            ScreenOrientation {
                kind: OrientationType::PortraitPrimary,
                angle: 0,
            }
        };
        SetDeviceMetricsOverride {
            width: viewport.width,
            height: viewport.height,
            device_scale_factor: self.device_scale_factor,
            mobile: self.is_mobile,
            screen_width: screen.width,
            screen_height: screen.height,
            screen_orientation,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContextOptions {
    pub device: Device,
    pub ignore_https_errors: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Launch {
    pub host_rules: Vec<HostRule>,
    pub ignore_https_errors: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn at(self, fx: f64, fy: f64) -> Point {
        (self.x + self.width * fx, self.y + self.height * fy)
    }

    pub fn middle(self) -> Point {
        self.at(0.5, 0.5)
    }
}

pub fn scaled(stage: Rect, region: Region, frame_width: f64) -> Region {
    let scale = stage.width / frame_width;
    let [x, y, width, height] = region;
    [
        stage.x + x * scale,
        stage.y + y * scale,
        width * scale,
        height * scale,
    ]
}

pub fn clipped(region: Region, surface: Rect) -> Region {
    let [x, y, width, height] = region;
    let left = x.max(surface.x);
    let top = y.max(surface.y);
    let right = (x + width).min(surface.x + surface.width);
    let bottom = (y + height).min(surface.y + surface.height);
    [left, top, right - left, bottom - top]
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Ripple {
    pub x: f64,
    pub y: f64,
    pub events: String,
    pub animation: String,
    pub through: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct FieldInput {
    pub rect: Region,
    pub over: bool,
    pub hit: bool,
    pub partners: Vec<Region>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LoginField {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub autocomplete: Option<String>,
    pub enabled: bool,
    pub hidden: bool,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LoginSurface {
    pub form: Option<String>,
    pub focused: bool,
    pub fields: Vec<LoginField>,
}

pub trait Broker {
    fn place_field(&mut self, region: Region, caret: Region);
    fn answer(&mut self, kind: &str) -> Result<(), PhoneError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub key: &'static str,
    pub code: &'static str,
    pub key_code: u32,
    pub location: u32,
    pub modifier: u32,
}

pub const ESCAPE: Key = Key {
    key: "Escape",
    code: "Escape",
    key_code: 27,
    location: 0,
    modifier: 0,
};
pub const META: Key = Key {
    key: "Meta",
    code: "MetaLeft",
    key_code: 91,
    location: 1,
    modifier: 4,
};
pub const ALT: Key = Key {
    key: "Alt",
    code: "AltLeft",
    key_code: 18,
    location: 1,
    modifier: 1,
};
pub const BRACKET_LEFT: Key = Key {
    key: "[",
    code: "BracketLeft",
    key_code: 219,
    location: 0,
    modifier: 0,
};
pub const ARROW_LEFT: Key = Key {
    key: "ArrowLeft",
    code: "ArrowLeft",
    key_code: 37,
    location: 0,
    modifier: 0,
};

pub fn history_chord(apple: bool) -> (Key, Key) {
    if apple {
        (META, BRACKET_LEFT)
    } else {
        (ALT, ARROW_LEFT)
    }
}

pub fn chrome_executable() -> Result<Executable, PhoneError> {
    if let Some(executable) = Executable::from_environment()? {
        return Ok(executable);
    }
    Executable::new(PathBuf::from(SYSTEM_CHROME))
        .map_err(|_| PhoneError::NoChrome(SYSTEM_CHROME.to_owned()))
}

#[expect(
    clippy::disallowed_methods,
    reason = "touch timestamps are seconds since the epoch, as the browser reads them"
)]
fn wall_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

fn decode<T: DeserializeOwned>(what: &str, value: Value) -> Result<T, PhoneError> {
    serde_json::from_value(value.clone()).map_err(|error| PhoneError::Shape {
        what: what.to_owned(),
        value,
        detail: error.to_string(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TabId(usize);

#[derive(Debug)]
struct Tab {
    page: Page,
    events: EventStream,
    context: BrowserContextId,
    device: Device,
    viewport: Size,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Commit {
    AnyNavigation,
    NewDocument,
    Load,
}

#[derive(Debug)]
pub struct PhoneBrowser {
    tabs: Vec<Tab>,
    current: TabId,
    options: ContextOptions,
    url: String,
    frame_width: f64,
    proxy: Option<HostProxy>,
    browser: Browser,
    runtime: Runtime,
}

impl Drop for PhoneBrowser {
    fn drop(&mut self) {
        self.runtime.block_on(self.browser.shutdown());
    }
}

impl PhoneBrowser {
    pub fn open_phone(url: &str, launch: Launch, frame_width: f64) -> Result<Self, PhoneError> {
        let executable = chrome_executable()?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(PhoneError::io("starting the browser runtime"))?;
        let browser = runtime.block_on(Browser::launch(&executable))?;
        let proxy = if launch.host_rules.is_empty() {
            None
        } else {
            Some(
                HostProxy::start(launch.host_rules)
                    .map_err(PhoneError::io("starting the host proxy"))?,
            )
        };
        let mut phone = Self {
            tabs: Vec::new(),
            current: TabId(0),
            options: ContextOptions {
                device: PIXEL_7,
                ignore_https_errors: launch.ignore_https_errors,
            },
            url: url.to_owned(),
            frame_width,
            proxy,
            browser,
            runtime,
        };
        phone.current = phone.new_page(url)?;
        phone.until(SIZED)?;
        Ok(phone)
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn frame_width(&self) -> f64 {
        self.frame_width
    }

    pub fn page(&self) -> TabId {
        self.current
    }

    fn tab(&self, tab: TabId) -> Result<&Tab, PhoneError> {
        self.tabs
            .get(tab.0)
            .ok_or_else(|| PhoneError::Expected(format!("no tab {}", tab.0)))
    }

    fn tab_mut(&mut self, tab: TabId) -> Result<&mut Tab, PhoneError> {
        self.tabs
            .get_mut(tab.0)
            .ok_or_else(|| PhoneError::Expected(format!("no tab {}", tab.0)))
    }

    fn send<C: Command<Scope = PageScope>>(
        &self,
        tab: TabId,
        command: C,
    ) -> Result<C::Returns, PhoneError> {
        let page = &self.tab(tab)?.page;
        Ok(self.runtime.block_on(page.call(command))?)
    }

    fn open_context(
        &mut self,
        options: ContextOptions,
        scripts: &[&str],
    ) -> Result<TabId, PhoneError> {
        let proxy_server = self.proxy.as_ref().map(HostProxy::server);
        let context = self
            .runtime
            .block_on(self.browser.call(CreateProxiedContext { proxy_server }))?
            .browser_context_id;
        let target = self
            .runtime
            .block_on(
                self.browser
                    .call(CreateTarget::blank_in_context(context.clone())),
            )?
            .target_id;
        let session = self
            .runtime
            .block_on(self.browser.call(AttachToTarget::new(target.clone())))?
            .session_id;
        let mut page = self.browser.attach_claimed(target, session)?;
        let events = page.take_events().ok_or(betake_cdp::Error::Detached)?;
        let device = options.device;
        self.tabs.push(Tab {
            page,
            events,
            context,
            device,
            viewport: device.viewport,
        });
        let tab = TabId(self.tabs.len() - 1);
        self.send(tab, page::Enable {})?;
        self.send(tab, SetFocusEmulationEnabled { enabled: true })?;
        if options.ignore_https_errors {
            self.send(tab, SetIgnoreCertificateErrors { ignore: true })?;
        }
        self.send(tab, device.metrics(device.viewport, device.screen))?;
        self.send(
            tab,
            SetTouchEmulationEnabled {
                enabled: device.has_touch,
            },
        )?;
        if let Some(user_agent) = device.user_agent {
            self.send(
                tab,
                SetUserAgentOverride {
                    user_agent,
                    user_agent_metadata: UserAgentMetadata {
                        platform: "Android",
                        platform_version: "14",
                        architecture: "arm",
                        model: "",
                        mobile: device.is_mobile,
                    },
                },
            )?;
        }
        for script in scripts {
            self.send(
                tab,
                AddScriptToEvaluateOnNewDocument {
                    source: (*script).to_owned(),
                },
            )?;
        }
        Ok(tab)
    }

    fn drain_events(&mut self, tab: TabId) -> Result<(), PhoneError> {
        let events = &mut self.tab_mut(tab)?.events;
        while events.try_next()?.is_some() {}
        Ok(())
    }

    fn wait_for_commit(
        &mut self,
        tab: TabId,
        commit: Commit,
        loader: Option<LoaderId>,
    ) -> Result<(), PhoneError> {
        let runtime = &self.runtime;
        let events = &mut self
            .tabs
            .get_mut(tab.0)
            .ok_or_else(|| PhoneError::Expected(format!("no tab {}", tab.0)))?
            .events;
        let commits = async {
            let mut navigated = false;
            loop {
                match events.next().await? {
                    Event::Page(page::Event::FrameNavigated(shown))
                        if shown.frame.parent_id.is_none()
                            && loader
                                .as_ref()
                                .is_none_or(|wanted| *wanted == shown.frame.loader_id) =>
                    {
                        if commit != Commit::Load {
                            return Ok::<(), betake_cdp::Error>(());
                        }
                        navigated = true;
                    }
                    Event::Page(page::Event::NavigatedWithinDocument(_))
                        if commit == Commit::AnyNavigation =>
                    {
                        return Ok(());
                    }
                    Event::Page(page::Event::LoadEventFired(_)) if navigated => return Ok(()),
                    Event::Browser(_)
                    | Event::Target(_)
                    | Event::Page(_)
                    | Event::Network(_)
                    | Event::Runtime(_)
                    | Event::Unrecognized(_) => {}
                }
            }
        };
        let waited = runtime.block_on(async { tokio::time::timeout(INPUT_TIMEOUT, commits).await });
        match waited {
            Ok(result) => result.map_err(PhoneError::from),
            Err(_) => Err(PhoneError::Timeout(
                format!("the navigation of tab {} to {commit:?}", tab.0),
                INPUT_TIMEOUT,
            )),
        }
    }

    pub fn goto(&mut self, tab: TabId, url: &str) -> Result<(), PhoneError> {
        self.send(tab, GetNavigationHistory {})?;
        self.drain_events(tab)?;
        let navigated = self.send(
            tab,
            Navigate {
                url: url.to_owned(),
            },
        )?;
        if let Some(error) = navigated.error_text {
            return Err(PhoneError::Expected(format!("{url} did not load: {error}")));
        }
        self.wait_for_commit(tab, Commit::Load, navigated.loader_id)
    }

    pub fn reload(&mut self, tab: TabId) -> Result<(), PhoneError> {
        self.send(tab, GetNavigationHistory {})?;
        self.drain_events(tab)?;
        self.send(tab, Reload::default())?;
        self.wait_for_commit(tab, Commit::Load, None)
    }

    pub fn history(&self, tab: TabId) -> Result<NavigationHistory, PhoneError> {
        self.send(tab, GetNavigationHistory {})
    }

    pub fn url_of(&self, tab: TabId) -> Result<String, PhoneError> {
        let history = self.history(tab)?;
        Ok(history
            .current_entry()
            .map(|entry| entry.url.clone())
            .unwrap_or_default())
    }

    pub fn go(&mut self, tab: TabId, delta: i64) -> Result<(), PhoneError> {
        let history = self.history(tab)?;
        let (Some(current), Some(entry)) = (history.current_entry(), history.entry_at(delta))
        else {
            return Ok(());
        };
        let commit = if current.url == entry.url {
            Commit::AnyNavigation
        } else {
            Commit::NewDocument
        };
        let entry_id = entry.id;
        self.drain_events(tab)?;
        self.send(tab, NavigateToHistoryEntry { entry_id })?;
        self.wait_for_commit(tab, commit, None)
    }

    pub fn go_back(&mut self, tab: TabId) -> Result<(), PhoneError> {
        self.go(tab, -1)
    }

    pub fn go_forward(&mut self, tab: TabId) -> Result<(), PhoneError> {
        self.go(tab, 1)
    }

    fn run(&self, tab: TabId, expression: &str, user_gesture: bool) -> Result<Value, PhoneError> {
        let reply = self.send(
            tab,
            Evaluate {
                expression: expression.to_owned(),
                return_by_value: true,
                await_promise: true,
                user_gesture,
            },
        )?;
        if let Some(details) = reply.exception_details {
            let text = details
                .exception
                .and_then(|exception| exception.description)
                .unwrap_or(details.text);
            return Err(PhoneError::Threw {
                expression: expression.trim().to_owned(),
                text,
            });
        }
        Ok(reply.result.value.unwrap_or(Value::Null))
    }

    pub fn evaluate_on(&self, tab: TabId, expression: &str) -> Result<Value, PhoneError> {
        self.run(tab, expression, true)
    }

    pub fn evaluate(&self, expression: &str) -> Result<Value, PhoneError> {
        self.evaluate_on(self.current, expression)
    }

    pub fn call_on(
        &self,
        tab: TabId,
        function: &str,
        argument: &Value,
    ) -> Result<Value, PhoneError> {
        self.evaluate_on(tab, &call_expression(function, argument))
    }

    pub fn call(&self, function: &str, argument: &Value) -> Result<Value, PhoneError> {
        self.call_on(self.current, function, argument)
    }

    fn evaluated<T: DeserializeOwned>(&self, function: &str) -> Result<T, PhoneError> {
        decode(function.trim(), self.call(function, &Value::Null)?)
    }

    pub fn new_page(&mut self, url: &str) -> Result<TabId, PhoneError> {
        let tab = self.open_context(self.options, &[RECORD_SCRIPT])?;
        self.goto(tab, url)?;
        Ok(tab)
    }

    fn poll(&self, tab: TabId, expression: &str, user_gesture: bool) -> Result<bool, PhoneError> {
        match self.run(tab, expression, user_gesture) {
            Ok(value) => Ok(truthy(&value)),
            Err(PhoneError::Browser(betake_cdp::Error::Refused { .. })) => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub fn until_on(&self, tab: TabId, expression: &str) -> Result<(), PhoneError> {
        self.until_within(tab, expression, INPUT_TIMEOUT)
    }

    pub fn until_within(
        &self,
        tab: TabId,
        expression: &str,
        timeout: Duration,
    ) -> Result<(), PhoneError> {
        wait_until(expression, timeout, || self.poll(tab, expression, true))
    }

    pub fn until(&self, expression: &str) -> Result<(), PhoneError> {
        self.until_on(self.current, expression)
    }

    fn count(&self, expression: &str) -> Result<u64, PhoneError> {
        decode(expression, self.evaluate(expression)?)
    }

    pub fn drop_socket_and_reconnect(&self) -> Result<Vec<String>, PhoneError> {
        self.until(CONNECTED)?;
        let sockets = self.count("window.__sockets.length")?;
        self.evaluate("window.__statuses.length = 0")?;
        self.evaluate("window.__sockets.at(-1).close()")?;
        self.until(&format!("window.__sockets.length > {sockets}"))?;
        self.until(CONNECTED)?;
        decode("window.__statuses", self.evaluate("window.__statuses")?)
    }

    pub fn lose_socket_and_stay_away(&self) -> Result<(String, bool), PhoneError> {
        self.until(CONNECTED)?;
        let sockets = self.count("window.__sockets.length")?;
        self.evaluate("window.__away = true")?;
        self.evaluate("window.__sockets.at(-1).close()")?;
        self.until(&format!("window.__sockets.length > {}", sockets + 2))?;
        let status = self.evaluate("document.getElementById('status').textContent")?;
        let reconnecting = self.evaluate("document.body.classList.contains('reconnecting')")?;
        Ok((
            status.as_str().map(str::to_owned).unwrap_or_default(),
            truthy(&reconnecting),
        ))
    }

    pub fn stage(&self) -> Result<Rect, PhoneError> {
        self.evaluated(STAGE_SCRIPT)
    }

    pub fn surface(&self) -> Result<Rect, PhoneError> {
        self.evaluated(SURFACE_SCRIPT)
    }

    pub fn surface_on(&self, tab: TabId) -> Result<Rect, PhoneError> {
        decode(
            SURFACE_SCRIPT.trim(),
            self.call_on(tab, SURFACE_SCRIPT, &Value::Null)?,
        )
    }

    pub fn surface_point(&self, fx: f64, fy: f64) -> Result<Point, PhoneError> {
        Ok(self.stage()?.at(fx, fy))
    }

    pub fn touch(
        &self,
        kind: TouchType,
        point: Option<Point>,
        at: Option<f64>,
    ) -> Result<(), PhoneError> {
        let points: Vec<Point> = point.into_iter().collect();
        self.fingers(kind, &points, at)
    }

    pub fn fingers(
        &self,
        kind: TouchType,
        points: &[Point],
        at: Option<f64>,
    ) -> Result<(), PhoneError> {
        self.send(
            self.current,
            DispatchTouchEvent {
                kind,
                touch_points: points.iter().map(|&(x, y)| TouchPoint { x, y }).collect(),
                timestamp: at,
            },
        )?;
        Ok(())
    }

    pub fn tap_at(&self, point: Point) -> Result<(), PhoneError> {
        self.touch(TouchType::Start, Some(point), None)?;
        self.touch(TouchType::End, None, None)
    }

    pub fn pinch_out(&self, center: Point) -> Result<(), PhoneError> {
        let (x, y) = center;
        let (near, far) = (PINCH_HALF_SPAN_PX, PINCH_HALF_SPAN_PX + PINCH_SPREAD_PX);
        self.fingers(TouchType::Start, &[(x - near, y)], None)?;
        self.fingers(TouchType::Start, &[(x - near, y), (x + near, y)], None)?;
        self.fingers(TouchType::Move, &[(x - far, y), (x + far, y)], None)?;
        self.fingers(TouchType::End, &[], None)
    }

    pub fn ripple_of_tap(&self, point: Point) -> Result<Ripple, PhoneError> {
        let count = self.count("window.__ripples.length")?;
        self.tap_at(point)?;
        self.until(&format!("window.__ripples.length > {count}"))?;
        decode(
            "window.__ripples.at(-1)",
            self.evaluate("window.__ripples.at(-1)")?,
        )
    }

    pub fn emulate_reduced_motion(&self) -> Result<(), PhoneError> {
        self.send(
            self.current,
            SetEmulatedMedia {
                media: "",
                features: vec![MediaFeature {
                    name: "prefers-reduced-motion",
                    value: "reduce",
                }],
            },
        )?;
        Ok(())
    }

    pub fn assert_taps_ripple_under_the_finger(&self) -> Result<(), PhoneError> {
        self.call(RIPPLE_SCRIPT, &Value::Null)?;
        let center = self.surface()?.middle();
        self.pinch_out(center)?;
        self.until(
            "document.getElementById('stage').getBoundingClientRect().width > innerWidth * 1.5",
        )?;
        let point = (center.0 - 30.0, center.1 + 50.0);
        let ripple = self.ripple_of_tap(point)?;
        ensure_near(point.0, ripple.x, 1.0, "the ripple's x")?;
        ensure_near(point.1, ripple.y, 1.0, "the ripple's y")?;
        ensure_eq(
            "none",
            ripple.events.as_str(),
            "the ripple's pointer events",
        )?;
        ensure(ripple.through, || {
            "the ripple took the point under the finger".to_owned()
        })?;
        ensure_eq(
            "tap-ripple",
            ripple.animation.as_str(),
            "the ripple's animation",
        )?;
        self.until(NO_RIPPLE)?;
        self.emulate_reduced_motion()?;
        let faded = self.ripple_of_tap((center.0 + 60.0, center.1 - 60.0))?;
        ensure_eq(
            "tap-fade",
            faded.animation.as_str(),
            "the reduced-motion ripple",
        )?;
        self.until(NO_RIPPLE)
    }

    fn history_length(&self, tab: TabId) -> Result<Value, PhoneError> {
        self.evaluate_on(tab, "history.length")
    }

    fn stepped(
        &mut self,
        tab: TabId,
        step: Step,
        directions: &mut dyn FnMut() -> Vec<String>,
        expected: &mut Vec<String>,
        url: &str,
        armed_length: &Value,
    ) -> Result<(), PhoneError> {
        match step {
            Step::GoBack => self.go_back(tab)?,
            Step::GoForward => self.go_forward(tab)?,
            Step::ScriptBack => drop(self.evaluate_on(tab, "history.back()")?),
            Step::ScriptForward => drop(self.evaluate_on(tab, "history.forward()")?),
        }
        expected.push(step.direction().to_owned());
        until_directions("the history steps to reach the tab", directions, expected)?;
        self.until_on(tab, PARKED)?;
        ensure_eq(url, self.url_of(tab)?.as_str(), "the view's URL")?;
        ensure_eq(armed_length, &self.history_length(tab)?, "history.length")
    }

    pub fn assert_browser_history_steps_the_tab(
        &mut self,
        directions: &mut dyn FnMut() -> Vec<String>,
        page: Option<TabId>,
    ) -> Result<(), PhoneError> {
        let shown = page.unwrap_or(self.current);
        self.until_on(shown, CONNECTED)?;
        self.until_on(shown, PARKED)?;
        let url = self.url_of(shown)?;
        let armed_length = self.history_length(shown)?;
        let mut expected = Vec::new();
        for step in [
            Step::GoBack,
            Step::GoForward,
            Step::ScriptBack,
            Step::ScriptForward,
        ] {
            self.stepped(shown, step, directions, &mut expected, &url, &armed_length)?;
        }
        for _ in 0..RAPID_STEPS {
            self.evaluate_on(shown, "history.back()")?;
            clock::pause(RAPID_STEP_GAP);
        }
        expected.extend(std::iter::repeat_n("back".to_owned(), RAPID_STEPS));
        until_directions("the rapid steps to reach the tab", directions, &expected)?;
        self.until_on(shown, PARKED)?;
        clock::pause(QUIET);
        ensure_eq(&expected, &directions(), "the steps the tab took")?;
        ensure_eq(
            &armed_length,
            &self.history_length(shown)?,
            "history.length",
        )?;
        self.reload(shown)?;
        self.until_on(shown, CONNECTED)?;
        self.until_on(shown, PARKED)?;
        ensure_eq(
            &armed_length,
            &self.history_length(shown)?,
            "history.length after a reload",
        )?;
        self.stepped(
            shown,
            Step::GoBack,
            directions,
            &mut expected,
            &url,
            &armed_length,
        )
    }

    pub fn reopen_after_chat(
        &mut self,
        scripts: &[&str],
        viewport: Option<Size>,
    ) -> Result<TabId, PhoneError> {
        let options = viewport.map_or(self.options, |viewport| ContextOptions {
            device: Device::sized(viewport),
            ignore_https_errors: self.options.ignore_https_errors,
        });
        let mut all = vec![RECORD_SCRIPT];
        all.extend_from_slice(scripts);
        let tab = self.open_context(options, &all)?;
        self.goto(tab, CHAT_URL)?;
        let url = self.url.clone();
        self.goto(tab, &url)?;
        self.current = tab;
        self.until(SIZED)?;
        Ok(tab)
    }

    pub fn assert_back_returns_to_the_chat(&mut self) -> Result<(), PhoneError> {
        self.until(AT_FIRST_ENTRY)?;
        self.go_back(self.current)?;
        ensure_eq(
            CHAT_URL,
            self.url_of(self.current)?.as_str(),
            "the URL after back",
        )
    }

    pub fn assert_back_leaves_the_view_once_the_handoff_ends(
        &mut self,
        end: &mut dyn FnMut() -> Result<(), PhoneError>,
    ) -> Result<(), PhoneError> {
        self.reopen_after_chat(&[], None)?;
        self.until(CONNECTED)?;
        self.arm_history_with_a_tap()?;
        end()?;
        self.until(TAKEN_BACK)?;
        self.assert_back_returns_to_the_chat()
    }

    pub fn mouse_move(&self, tab: TabId, point: Point) -> Result<(), PhoneError> {
        self.send(
            tab,
            DispatchMouseEvent {
                kind: MouseEventType::Moved,
                at: MousePoint {
                    x: point.0,
                    y: point.1,
                },
                button: MouseButton::None,
                buttons: Some(0),
                click_count: 0,
                modifiers: None,
                force: None,
                delta_x: None,
                delta_y: None,
            },
        )?;
        Ok(())
    }

    pub fn mouse_click(&self, tab: TabId, point: Point) -> Result<(), PhoneError> {
        let at = MousePoint {
            x: point.0,
            y: point.1,
        };
        let event = |kind, button, buttons| DispatchMouseEvent {
            kind,
            at,
            button,
            buttons: Some(buttons),
            click_count: u32::from(kind != MouseEventType::Moved),
            modifiers: None,
            force: None,
            delta_x: None,
            delta_y: None,
        };
        self.send(tab, event(MouseEventType::Moved, MouseButton::None, 0))?;
        self.send(tab, event(MouseEventType::Pressed, MouseButton::Left, 1))?;
        self.send(tab, event(MouseEventType::Released, MouseButton::Left, 0))?;
        Ok(())
    }

    pub fn click(&self, selector: &str) -> Result<(), PhoneError> {
        let mut target = None;
        wait_until(selector, INPUT_TIMEOUT, || {
            let found = self.call(CLICK_TARGET_SCRIPT, &json!(selector))?;
            if found.is_null() {
                return Ok(false);
            }
            let rect: Rect = decode(selector, found)?;
            let shown = rect.width > 0.0 && rect.height > 0.0;
            target = Some(rect);
            Ok(shown)
        })?;
        let rect = target.ok_or_else(|| PhoneError::Expected(format!("no {selector}")))?;
        self.mouse_click(self.current, rect.middle())
    }

    pub fn assert_back_leaves_a_replaced_desktop_view(&mut self) -> Result<(), PhoneError> {
        let page = self.reopen_after_chat(&[], Some(DESKTOP))?;
        self.until(CONNECTED)?;
        self.until(PARKED)?;
        let box_ = self.surface_on(page)?;
        self.mouse_click(page, box_.middle())?;
        self.until(ARMED)?;
        let url = self.url.clone();
        let second = self.new_page(&url)?;
        self.until_on(second, CONNECTED)?;
        self.until(REPLACED)?;
        self.assert_back_returns_to_the_chat()
    }

    pub fn assert_a_view_whose_history_fails_still_works(
        &mut self,
        pushes: usize,
        taps: &mut dyn FnMut() -> usize,
    ) -> Result<(), PhoneError> {
        self.reopen_after_chat(&[&failing_history(pushes)], None)?;
        self.until(CONNECTED)?;
        let tapped = taps();
        self.tap_at(self.surface_point(0.5, 0.5)?)?;
        wait_until("a tap to reach the tab", INPUT_TIMEOUT, || {
            Ok(taps() > tapped)
        })?;
        self.assert_back_returns_to_the_chat()
    }

    pub fn press(&self, delta: i64) -> Result<(), PhoneError> {
        let history = self.history(self.current)?;
        if let Some(entry) = history.entry_at(delta) {
            self.send(self.current, NavigateToHistoryEntry { entry_id: entry.id })?;
        }
        Ok(())
    }

    fn burst_stepped(
        &self,
        burst: &dyn Fn() -> Result<(), PhoneError>,
        direction: &str,
        most: usize,
        directions: &mut dyn FnMut() -> Vec<String>,
        url: &str,
    ) -> Result<(), PhoneError> {
        let before = directions().len();
        burst()?;
        wait_until("the burst to reach the tab", INPUT_TIMEOUT, || {
            Ok(directions().len() > before)
        })?;
        self.until(PARKED)?;
        clock::pause(QUIET);
        self.until(PARKED)?;
        let sent: Vec<String> = directions().into_iter().skip(before).collect();
        ensure_eq(
            &vec![direction.to_owned(); sent.len()],
            &sent,
            "the burst's directions",
        )?;
        ensure(sent.len() <= most, || {
            format!("the burst took {} steps, more than {most}", sent.len())
        })?;
        ensure_eq(url, self.url_of(self.current)?.as_str(), "the view's URL")?;
        ensure_eq(
            Value::Bool(true),
            self.evaluate("window.__view")?,
            "the same document",
        )
    }

    pub fn assert_bursts_stay_in_the_view_and_never_overstep(
        &self,
        directions: &mut dyn FnMut() -> Vec<String>,
    ) -> Result<(), PhoneError> {
        self.arm_history_with_a_tap()?;
        let url = self.url_of(self.current)?;
        self.evaluate("window.__view = true")?;
        let presses = |expression: &'static str| {
            move || -> Result<(), PhoneError> {
                for _ in 0..BURST_STEPS {
                    self.evaluate(expression)?;
                }
                Ok(())
            }
        };
        self.burst_stepped(
            &presses("history.back()"),
            "back",
            BURST_STEPS,
            directions,
            &url,
        )?;
        self.burst_stepped(
            &presses("history.forward()"),
            "forward",
            BURST_STEPS,
            directions,
            &url,
        )?;
        let stalled = |delta: i64| {
            move || -> Result<(), PhoneError> {
                self.call(STALL_SCRIPT, &json!(STALL_MS))?;
                for _ in 0..STALLED_PRESSES {
                    self.press(delta)?;
                }
                Ok(())
            }
        };
        self.burst_stepped(&stalled(-1), "back", STALLED_PRESSES, directions, &url)?;
        self.burst_stepped(&stalled(1), "forward", STALLED_PRESSES, directions, &url)?;
        for jump in JUMPS {
            let go = move || -> Result<(), PhoneError> {
                self.evaluate(&format!("history.go({jump})"))?;
                Ok(())
            };
            let direction = if jump < 0 { "back" } else { "forward" };
            let most = usize::try_from(jump.unsigned_abs()).unwrap_or(usize::MAX);
            self.burst_stepped(&go, direction, most, directions, &url)?;
        }
        Ok(())
    }

    pub fn without_a_gesture(&self, expression: &str, page: TabId) -> Result<Value, PhoneError> {
        self.run(page, expression, false)
    }

    pub fn until_without_a_gesture(&self, expression: &str, page: TabId) -> Result<(), PhoneError> {
        wait_until(expression, INPUT_TIMEOUT, || {
            Ok(self.without_a_gesture(expression, page)? == Value::Bool(true))
        })
    }

    fn key(
        &self,
        tab: TabId,
        kind: KeyEventType,
        key: Key,
        modifiers: u32,
    ) -> Result<(), PhoneError> {
        self.send(
            tab,
            DispatchKeyEvent {
                kind,
                modifiers: Some(modifiers),
                text: None,
                unmodified_text: None,
                code: Some(key.code.to_owned()),
                key: key.key.to_owned(),
                windows_virtual_key_code: Some(key.key_code),
                native_virtual_key_code: None,
                location: Some(key.location),
                commands: None,
            },
        )?;
        Ok(())
    }

    pub fn press_key(&self, tab: TabId, held: Option<Key>, key: Key) -> Result<(), PhoneError> {
        let modifiers = held.map_or(0, |held| held.modifier);
        if let Some(held) = held {
            self.key(tab, KeyEventType::RawDown, held, modifiers)?;
        }
        self.key(tab, KeyEventType::RawDown, key, modifiers)?;
        self.key(tab, KeyEventType::Up, key, modifiers)?;
        if let Some(held) = held {
            self.key(tab, KeyEventType::Up, held, 0)?;
        }
        Ok(())
    }

    pub fn request_close(&self, page: TabId, count: usize) -> Result<(), PhoneError> {
        for _ in 0..count {
            self.press_key(page, None, ESCAPE)?;
        }
        Ok(())
    }

    pub fn assert_close_requests_step_the_tab_until_the_first_touch(
        &mut self,
        directions: &mut dyn FnMut() -> Vec<String>,
    ) -> Result<(), PhoneError> {
        let page = self.current;
        self.until_without_a_gesture(&format!("{CONNECTED} && {UNARMED}"), page)?;
        let url = self.url_of(page)?;
        let length = self.without_a_gesture("history.length", page)?;
        let mut expected: Vec<String> = Vec::new();
        for count in [1, 2] {
            self.until_without_a_gesture(&format!("{UNARMED} && {INACTIVE}"), page)?;
            self.request_close(page, count)?;
            expected.extend(std::iter::repeat_n("back".to_owned(), count));
            until_directions("the close requests to reach the tab", directions, &expected)?;
            clock::pause(QUIET);
            ensure_eq(&expected, &directions(), "the steps the tab took")?;
            ensure_eq(
                Value::Bool(true),
                self.without_a_gesture(UNARMED, page)?,
                "the view stays unarmed",
            )?;
            ensure_eq(url.as_str(), self.url_of(page)?.as_str(), "the view's URL")?;
            ensure_eq(
                &length,
                &self.without_a_gesture("history.length", page)?,
                "history.length",
            )?;
        }
        self.arm_history_with_a_tap()?;
        self.evaluate("document.activeElement.blur()")?;
        self.request_close(page, 1)?;
        clock::pause(QUIET);
        ensure_eq(&expected, &directions(), "the steps after an armed close")?;
        self.go_back(page)?;
        expected.push("back".to_owned());
        until_directions("the back step to reach the tab", directions, &expected)?;
        self.until(ARMED)?;
        clock::pause(QUIET);
        ensure_eq(&expected, &directions(), "the steps the tab took")?;
        ensure_eq(url.as_str(), self.url_of(page)?.as_str(), "the view's URL")
    }

    pub fn assert_a_jump_before_the_first_touch_is_one_step(
        &self,
        directions: &mut dyn FnMut() -> Vec<String>,
    ) -> Result<(), PhoneError> {
        let page = self.current;
        self.until_without_a_gesture(&format!("{CONNECTED} && {UNARMED}"), page)?;
        let length = self.without_a_gesture("history.length", page)?;
        let mut expected: Vec<String> = Vec::new();
        for (jump, direction) in [(3, "forward"), (-2, "back")] {
            self.without_a_gesture(&format!("history.go({jump})"), page)?;
            expected.push(direction.to_owned());
            until_directions("the jump to reach the tab", directions, &expected)?;
            self.until_without_a_gesture(UNARMED, page)?;
            clock::pause(QUIET);
            ensure_eq(&expected, &directions(), "the steps the tab took")?;
        }
        ensure_eq(
            length,
            self.without_a_gesture("history.length", page)?,
            "history.length",
        )
    }

    pub fn assert_a_desktop_close_request_steps_nothing(
        &mut self,
        directions: &mut dyn FnMut() -> Vec<String>,
    ) -> Result<(), PhoneError> {
        let options = ContextOptions {
            device: Device::sized(DESKTOP),
            ignore_https_errors: self.options.ignore_https_errors,
        };
        let page = self.open_context(options, &[])?;
        let url = self.url_of(self.current)?;
        self.goto(page, &url)?;
        self.until_without_a_gesture(&format!("{CONNECTED} && {UNARMED} && {INACTIVE}"), page)?;
        let seen = directions();
        self.request_close(page, 1)?;
        clock::pause(QUIET);
        ensure_eq(&seen, &directions(), "the steps after a desktop close")?;
        self.until_on(page, UNARMED)
    }

    pub fn arm_history_with_a_tap(&self) -> Result<(), PhoneError> {
        self.until(PARKED)?;
        self.tap_at(self.surface_point(0.5, 0.5)?)?;
        self.until(ARMED)
    }

    pub fn open_desktop(&mut self) -> Result<TabId, PhoneError> {
        let options = ContextOptions {
            device: Device::sized(DESKTOP),
            ignore_https_errors: self.options.ignore_https_errors,
        };
        let page = self.open_context(options, &[RECORD_SCRIPT, HISTORY_CHORD_SCRIPT])?;
        let url = self.url_of(self.current)?;
        self.goto(page, &url)?;
        self.until_on(page, CONNECTED)?;
        self.until_on(page, PARKED)?;
        self.until_on(page, SIZED)?;
        let box_ = self.surface_on(page)?;
        self.mouse_click(page, box_.middle())?;
        self.until_on(page, ARMED)?;
        Ok(page)
    }

    pub fn press_history_chord(&self, page: TabId) -> Result<Vec<bool>, PhoneError> {
        let apple = self.evaluate_on(page, "/Mac|iPhone|iPad|iPod/.test(navigator.platform)")?;
        let (held, key) = history_chord(truthy(&apple));
        self.press_key(page, Some(held), key)?;
        wait_until("the chord to reach the page", INPUT_TIMEOUT, || {
            Ok(decode::<u64>(
                "window.__chords.length",
                self.evaluate_on(page, "window.__chords.length")?,
            )? > 0)
        })?;
        decode(
            "window.__chords",
            self.evaluate_on(page, "window.__chords")?,
        )
    }

    pub fn drag_up(&self, start: Point) -> Result<f64, PhoneError> {
        let (x, y) = start;
        let began = wall_seconds();
        self.touch(TouchType::Start, Some((x, y)), Some(began))?;
        for step in 1..=DRAG_STEPS {
            let at = began + f64::from(step) * DRAG_STEP_SECONDS;
            self.touch(
                TouchType::Move,
                Some((x, y - f64::from(step) * DRAG_STEP_PIXELS)),
                Some(at),
            )?;
        }
        self.touch(
            TouchType::End,
            None,
            Some(began + f64::from(DRAG_STEPS + 1) * DRAG_STEP_SECONDS),
        )?;
        Ok(f64::from(DRAG_STEPS) * DRAG_STEP_PIXELS)
    }

    pub fn touch_mouse(&self, point: Point) -> Result<Vec<bool>, PhoneError> {
        decode(
            TOUCH_MOUSE_SCRIPT.trim(),
            self.call(TOUCH_MOUSE_SCRIPT, &json!([point.0, point.1]))?,
        )
    }

    pub fn hold_clipboard(&self, text: &str) -> Result<(), PhoneError> {
        let browser_context_id = self.tab(self.current)?.context.clone();
        self.runtime.block_on(self.browser.call(GrantPermissions {
            permissions: CLIPBOARD_PERMISSIONS.to_vec(),
            browser_context_id,
        }))?;
        self.call(
            "(text) => navigator.clipboard.writeText(text)",
            &json!(text),
        )?;
        Ok(())
    }

    pub fn surface_middle(&self) -> Result<Point, PhoneError> {
        Ok(self.surface()?.middle())
    }

    pub fn hand_focus_back_unasked(&self) -> Result<(), PhoneError> {
        self.call(REFOCUS_SCRIPT, &Value::Null)?;
        Ok(())
    }

    pub fn assert_the_keyboard_is_shown_closed_until_reopened(&self) -> Result<(), PhoneError> {
        ensure(!self.keyboard_focused()?, || {
            "the keyboard is focused before it is reopened".to_owned()
        })?;
        ensure_eq(
            json!("false"),
            self.evaluate(KEYBOARD_PRESSED)?,
            "aria-pressed",
        )?;
        ensure(truthy(&self.evaluate(FIELD_WANTED)?), || {
            "the keyboard button does not show a field wants it".to_owned()
        })?;
        self.click("#keyboard")?;
        ensure(self.keyboard_focused()?, || {
            "the reopened keyboard is not focused".to_owned()
        })?;
        ensure_eq(
            json!("true"),
            self.evaluate(KEYBOARD_PRESSED)?,
            "aria-pressed",
        )?;
        self.input_event("deleteContentBackward")
    }

    pub fn field_input(&self) -> Result<FieldInput, PhoneError> {
        self.evaluated(FIELD_INPUT_SCRIPT)
    }

    pub fn field_on_screen(&self, region: Region, frame_width: f64) -> Result<Region, PhoneError> {
        Ok(scaled(self.stage()?, region, frame_width))
    }

    pub fn assert_field_input_over(
        &self,
        region: Region,
        frame_width: f64,
    ) -> Result<FieldInput, PhoneError> {
        wait_until("the field input to cover the field", INPUT_TIMEOUT, || {
            let shown = self.field_input()?;
            let surface = self.surface()?;
            let expected = clipped(self.field_on_screen(region, frame_width)?, surface);
            Ok(shown.over
                && shown
                    .rect
                    .iter()
                    .zip(expected)
                    .all(|(got, want)| (got - want).abs() < 1.0))
        })?;
        let shown = self.field_input()?;
        ensure(shown.hit, || {
            "the field input is not under its own middle".to_owned()
        })?;
        Ok(shown)
    }

    pub fn assert_field_input_idle(&self) -> Result<(), PhoneError> {
        let surface = self.surface()?;
        wait_until("the field input to go idle", INPUT_TIMEOUT, || {
            Ok(!self.field_input()?.over)
        })?;
        let rect = self.field_input()?.rect;
        for (want, got) in [surface.x, surface.y, 1.0, 1.0].into_iter().zip(rect) {
            ensure_near(want, got, 0.5, "the idle field input")?;
        }
        Ok(())
    }

    pub fn record_native_events(&self) -> Result<(), PhoneError> {
        self.call(NATIVE_EVENTS_SCRIPT, &Value::Null)?;
        Ok(())
    }

    pub fn native_events(&self) -> Result<Vec<Value>, PhoneError> {
        decode("window.__native", self.evaluate("window.__native")?)
    }

    pub fn field_point(&self, fx: f64, fy: f64) -> Result<Point, PhoneError> {
        let [x, y, width, height] = self.field_input()?.rect;
        Ok((x + width * fx, y + height * fy))
    }

    pub fn long_press(&self, start: Point, dragged: f64) -> Result<(), PhoneError> {
        let (x, y) = start;
        let began = wall_seconds();
        self.touch(TouchType::Start, Some((x, y)), Some(began))?;
        clock::pause(LONG_PRESS);
        let held = began + LONG_PRESS.as_secs_f64();
        self.touch(TouchType::Move, Some((x + 3.0, y + 3.0)), Some(held))?;
        if dragged != 0.0 {
            for step in 1..=DRAG_STEPS {
                let at = held + f64::from(step) * DRAG_STEP_SECONDS;
                let moved = y - f64::from(step) * dragged / f64::from(DRAG_STEPS);
                self.touch(TouchType::Move, Some((x, moved)), Some(at))?;
            }
        }
        self.touch(
            TouchType::End,
            None,
            Some(held + f64::from(DRAG_STEPS + 1) * DRAG_STEP_SECONDS),
        )
    }

    pub fn android_type(&self, text: &str) -> Result<(), PhoneError> {
        let unidentified = |kind| DispatchKeyEvent {
            kind,
            modifiers: None,
            text: None,
            unmodified_text: None,
            code: None,
            key: "Unidentified".to_owned(),
            windows_virtual_key_code: Some(229),
            native_virtual_key_code: None,
            location: None,
            commands: None,
        };
        self.send(self.current, unidentified(KeyEventType::RawDown))?;
        self.send(
            self.current,
            InsertText {
                text: text.to_owned(),
            },
        )?;
        self.send(self.current, unidentified(KeyEventType::Up))?;
        Ok(())
    }

    pub fn input_event(&self, input_type: &str) -> Result<(), PhoneError> {
        self.call(INPUT_EVENT_SCRIPT, &json!(input_type))?;
        Ok(())
    }

    pub fn portrait(&self) -> Result<Size, PhoneError> {
        Ok(self.tab(self.current)?.viewport)
    }

    pub fn set_viewport_size(&mut self, size: Size) -> Result<(), PhoneError> {
        let tab = self.tab_mut(self.current)?;
        tab.viewport = size;
        let metrics = tab.device.metrics(size, size);
        self.send(self.current, metrics)?;
        Ok(())
    }

    pub fn open_keyboard_resizing_the_page(&mut self) -> Result<Size, PhoneError> {
        let portrait = self.portrait()?;
        self.click("#keyboard")?;
        self.set_viewport_size(portrait.keyboard_open())?;
        self.call(VISUAL_VIEWPORT_RESIZE_SCRIPT, &Value::Null)?;
        clock::pause(AREA_QUIET);
        Ok(portrait)
    }

    pub fn close_keyboard(&mut self, portrait: Size) -> Result<(), PhoneError> {
        self.set_viewport_size(portrait)?;
        self.evaluate("document.getElementById('keys').blur()")?;
        clock::pause(AREA_QUIET);
        Ok(())
    }

    pub fn rotate(&mut self, portrait: Size) -> Result<(), PhoneError> {
        self.set_viewport_size(portrait.rotated())
    }

    pub fn paste(&self, units: &[u16], input_type: Option<&str>) -> Result<bool, PhoneError> {
        Ok(truthy(
            &self.call(PASTE_SCRIPT, &json!([units, input_type]))?,
        ))
    }

    pub fn key_event(
        &self,
        kind: &str,
        key: &str,
        modifiers: &[(&str, bool)],
    ) -> Result<bool, PhoneError> {
        let modifiers: serde_json::Map<String, Value> = modifiers
            .iter()
            .map(|(name, held)| ((*name).to_owned(), Value::Bool(*held)))
            .collect();
        Ok(truthy(
            &self.call(KEY_SCRIPT, &json!([kind, key, modifiers]))?,
        ))
    }

    pub fn notice(&self) -> Result<Option<String>, PhoneError> {
        Ok(self
            .call(NOTICE_SCRIPT, &Value::Null)?
            .as_str()
            .map(str::to_owned))
    }

    pub fn login_surface(&self) -> Result<LoginSurface, PhoneError> {
        self.evaluated(LOGIN_SCRIPT)
    }

    pub fn fill(
        &self,
        values: &[(&str, &str)],
        input_type: Option<&str>,
    ) -> Result<(), PhoneError> {
        self.call(FILL_SCRIPT, &json!([values, input_type]))?;
        Ok(())
    }

    pub fn compose(&self, steps: &[&str]) -> Result<(), PhoneError> {
        let Some((last, composing)) = steps.split_last() else {
            return Ok(());
        };
        for text in composing {
            let length = text.chars().count();
            self.send(
                self.current,
                ImeSetComposition {
                    text: (*text).to_owned(),
                    selection_start: length,
                    selection_end: length,
                },
            )?;
        }
        self.send(
            self.current,
            InsertText {
                text: (*last).to_owned(),
            },
        )?;
        Ok(())
    }

    pub fn switch_to_desktop(&mut self, url: &str) -> Result<(), PhoneError> {
        let browser_context_id = self.tab(self.current)?.context.clone();
        self.runtime.block_on(
            self.browser
                .call(target::DisposeBrowserContext { browser_context_id }),
        )?;
        self.options = ContextOptions {
            device: Device::sized(DESKTOP),
            ignore_https_errors: false,
        };
        self.current = self.new_page(url)?;
        self.until("document.getElementById('stage').getBoundingClientRect().width > 0")
    }

    pub fn paste_shortcut(&self, modifier: &str) -> Result<bool, PhoneError> {
        Ok(truthy(&self.call(SHORTCUT_SCRIPT, &json!(modifier))?))
    }

    pub fn keyboard_focused(&self) -> Result<bool, PhoneError> {
        Ok(truthy(
            &self.evaluate("document.activeElement.id === 'keys'")?,
        ))
    }

    pub fn reported(&self, count: usize) -> Result<(), PhoneError> {
        self.until(&format!("window.__fields >= {count}"))
    }

    pub fn middle(&self, fy: f64) -> Result<Point, PhoneError> {
        Ok(self.surface()?.at(0.5, fy))
    }

    pub fn scale(&self) -> Result<f64, PhoneError> {
        Ok(self.stage()?.width / self.frame_width)
    }

    pub fn on_screen(&self, region: Region) -> Result<Rect, PhoneError> {
        let [x, y, width, height] = scaled(self.stage()?, region, self.frame_width);
        Ok(Rect {
            x,
            y,
            width,
            height,
        })
    }

    pub fn zoom_to_a_tapped_field(&self, broker: &mut dyn Broker) -> Result<(), PhoneError> {
        broker.place_field(FIELD, CARET);
        self.click("#keyboard")?;
        self.tap_at(self.middle(0.5)?)?;
        broker.answer("tap")?;
        self.reported(1)?;
        self.until(ZOOMED)
    }

    pub fn scroll_the_tab(
        &self,
        broker: &mut dyn Broker,
        reports: usize,
    ) -> Result<(), PhoneError> {
        broker.place_field(SCROLLED_FIELD, SCROLLED_CARET);
        self.drag_up(self.middle(0.8)?)?;
        broker.answer("pan")?;
        self.reported(reports)
    }

    pub fn assert_same_view(&self, before: Rect) -> Result<(), PhoneError> {
        let after = self.stage()?;
        ensure_near(before.x, after.x, 1.0, "x")?;
        ensure_near(before.y, after.y, 1.0, "y")?;
        ensure_near(before.width, after.width, 1.0, "width")?;
        ensure_near(before.height, after.height, 1.0, "height")
    }

    fn assert_within(&self, shown: Rect, sides: Sides) -> Result<(), PhoneError> {
        let surface = self.surface()?;
        let checks = [
            (sides.left, shown.x >= surface.x, "left"),
            (sides.top, shown.y >= surface.y, "top"),
            (
                sides.bottom,
                shown.y + shown.height <= surface.y + surface.height,
                "bottom",
            ),
        ];
        for (checked, holds, side) in checks {
            if checked {
                ensure(holds, || {
                    format!("{shown:?} passes the {side} of the surface {surface:?}")
                })?;
            }
        }
        Ok(())
    }

    pub fn assert_a_scroll_leaves_the_zoom_alone(
        &self,
        broker: &mut dyn Broker,
    ) -> Result<(), PhoneError> {
        self.zoom_to_a_tapped_field(broker)?;
        let before = self.stage()?;
        self.scroll_the_tab(broker, 2)?;
        ensure(self.keyboard_focused()?, || {
            "the scroll closed the keyboard".to_owned()
        })?;
        self.assert_same_view(before)
    }

    pub fn assert_a_tap_after_a_scroll_zooms_to_the_field(
        &self,
        broker: &mut dyn Broker,
    ) -> Result<(), PhoneError> {
        self.zoom_to_a_tapped_field(broker)?;
        let before = self.stage()?;
        self.scroll_the_tab(broker, 2)?;
        self.assert_same_view(before)?;
        broker.place_field(OTHER_FIELD, OTHER_CARET);
        self.tap_at(self.middle(0.3)?)?;
        broker.answer("tap")?;
        self.reported(3)?;
        ensure_near(
            FIELD_LINE_PX / OTHER_CARET[3],
            self.scale()?,
            0.01,
            "the zoom to the other field",
        )?;
        self.assert_within(
            self.on_screen(OTHER_FIELD)?,
            Sides {
                left: true,
                top: true,
                bottom: true,
            },
        )
    }

    pub fn assert_typing_after_a_tap_that_changed_nothing_follows_the_caret(
        &self,
        broker: &mut dyn Broker,
    ) -> Result<(), PhoneError> {
        self.zoom_to_a_tapped_field(broker)?;
        let zoomed = self.scale()?;
        self.tap_at(self.middle(0.8)?)?;
        broker.answer("tap")?;
        self.reported(2)?;
        broker.place_field(OTHER_FIELD, SMALL_CARET);
        self.android_type("x")?;
        broker.answer("text")?;
        self.reported(3)?;
        ensure_near(zoomed, self.scale()?, 0.01, "the zoom after typing")?;
        self.assert_within(
            self.on_screen(SMALL_CARET)?,
            Sides {
                left: true,
                top: true,
                bottom: true,
            },
        )
    }

    pub fn assert_the_keyboard_a_tap_on_the_field_opens_zooms_to_it(
        &self,
        broker: &mut dyn Broker,
    ) -> Result<(), PhoneError> {
        broker.place_field(FIELD, CARET);
        self.tap_at(self.middle(0.5)?)?;
        broker.answer("tap")?;
        self.reported(1)?;
        self.assert_field_input_over(FIELD, self.frame_width.round_ties_even())?;
        ensure(!self.keyboard_focused()?, || {
            "the first tap opened the keyboard".to_owned()
        })?;
        clock::pause(DOUBLE_TAP);
        self.tap_at(self.field_point(0.5, 0.5)?)?;
        broker.answer("tap")?;
        self.reported(2)?;
        ensure(self.keyboard_focused()?, || {
            "the tap on the field did not open the keyboard".to_owned()
        })?;
        ensure(!truthy(&self.evaluate(ZOOMED)?), || {
            "the view zoomed before the keyboard resized it".to_owned()
        })?;
        self.call(VISUAL_VIEWPORT_RESIZE_SCRIPT, &Value::Null)?;
        ensure_near(
            FIELD_LINE_PX / CARET[3],
            self.scale()?,
            0.01,
            "the zoom to the field",
        )
    }

    fn pinch_beyond_the_field_zoom(&self) -> Result<f64, PhoneError> {
        self.pinch_out(self.middle(0.5)?)?;
        clock::pause(SETTLE);
        let chosen = self.scale()?;
        ensure(chosen > FIELD_LINE_PX / CARET[3] + 0.1, || {
            format!("the pinch left the zoom at {chosen}")
        })?;
        Ok(chosen)
    }

    pub fn assert_a_resize_keeps_the_zoom_the_person_chose(
        &self,
        broker: &mut dyn Broker,
    ) -> Result<(), PhoneError> {
        self.zoom_to_a_tapped_field(broker)?;
        let chosen = self.pinch_beyond_the_field_zoom()?;
        self.call(VISUAL_VIEWPORT_RESIZE_SCRIPT, &Value::Null)?;
        ensure(self.keyboard_focused()?, || {
            "the resize closed the keyboard".to_owned()
        })?;
        ensure_near(chosen, self.scale()?, 0.01, "the chosen zoom")?;
        self.assert_within(
            self.on_screen(CARET)?,
            Sides {
                left: false,
                top: true,
                bottom: true,
            },
        )
    }

    pub fn assert_typing_follows_the_caret_at_the_chosen_zoom(
        &self,
        broker: &mut dyn Broker,
    ) -> Result<(), PhoneError> {
        self.zoom_to_a_tapped_field(broker)?;
        let chosen = self.pinch_beyond_the_field_zoom()?;
        broker.place_field(TYPED_FIELD, TYPED_CARET);
        self.android_type("hello")?;
        broker.answer("text")?;
        self.reported(2)?;
        ensure_near(chosen, self.scale()?, 0.01, "the chosen zoom")?;
        let caret = self.on_screen(TYPED_CARET)?;
        let surface = self.surface()?;
        ensure(caret.x >= surface.x + FIELD_MARGIN_PX - 1.0, || {
            format!("the caret {caret:?} is left of the margin of {surface:?}")
        })?;
        ensure(
            caret.x <= surface.x + surface.width - FIELD_MARGIN_PX + 1.0,
            || format!("the caret {caret:?} is right of the margin of {surface:?}"),
        )?;
        self.assert_within(
            caret,
            Sides {
                left: false,
                top: true,
                bottom: true,
            },
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    GoBack,
    GoForward,
    ScriptBack,
    ScriptForward,
}

impl Step {
    fn direction(self) -> &'static str {
        match self {
            Self::GoBack | Self::ScriptBack => "back",
            Self::GoForward | Self::ScriptForward => "forward",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sides {
    left: bool,
    top: bool,
    bottom: bool,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        ARMED, CARET, DESKTOP, Device, FIELD, KEYBOARD_SHARE, PARKED, PIXEL_7, Rect, Size, UNARMED,
        call_expression, clipped, failing_history, history_chord, scaled, truthy, utf16,
    };

    #[test]
    fn the_phone_is_playwrights_pixel_7_and_the_desktop_a_plain_viewport() {
        assert_eq!(
            (412, 839, 412, 915),
            (
                PIXEL_7.viewport.width,
                PIXEL_7.viewport.height,
                PIXEL_7.screen.width,
                PIXEL_7.screen.height
            )
        );
        assert!((PIXEL_7.device_scale_factor - 2.625).abs() < f64::EPSILON);
        assert_eq!((true, true), (PIXEL_7.is_mobile, PIXEL_7.has_touch));
        assert!(
            PIXEL_7
                .user_agent
                .unwrap()
                .starts_with("Mozilla/5.0 (Linux; Android 14; Pixel 7) ")
        );
        let desktop = Device::sized(DESKTOP);
        assert_eq!(
            (1440, 900),
            (desktop.viewport.width, desktop.viewport.height)
        );
        assert_eq!(desktop.viewport, desktop.screen);
        assert_eq!(
            (false, false, None),
            (desktop.is_mobile, desktop.has_touch, desktop.user_agent)
        );
    }

    #[test]
    fn device_metrics_carry_the_screen_and_its_orientation() {
        assert_eq!(
            json!({
                "width": 412, "height": 839, "deviceScaleFactor": 2.625, "mobile": true,
                "screenWidth": 412, "screenHeight": 915,
                "screenOrientation": {"type": "portraitPrimary", "angle": 0},
            }),
            serde_json::to_value(PIXEL_7.metrics(PIXEL_7.viewport, PIXEL_7.screen)).unwrap()
        );
        let rotated = PIXEL_7.viewport.rotated();
        assert_eq!(
            json!({"type": "landscapePrimary", "angle": 90}),
            serde_json::to_value(PIXEL_7.metrics(rotated, rotated)).unwrap()["screenOrientation"]
        );
        let desktop = Device::sized(DESKTOP);
        assert_eq!(
            json!({"type": "landscapePrimary", "angle": 0}),
            serde_json::to_value(desktop.metrics(DESKTOP, DESKTOP)).unwrap()["screenOrientation"]
        );
    }

    #[test]
    fn the_keyboard_takes_its_share_of_the_rounded_height() {
        assert!((KEYBOARD_SHARE - 0.4).abs() < f64::EPSILON);
        assert_eq!(
            Size {
                width: 412,
                height: 503
            },
            PIXEL_7.viewport.keyboard_open()
        );
        assert_eq!(
            Size {
                width: 10,
                height: 3
            },
            Size {
                width: 10,
                height: 5
            }
            .keyboard_open()
        );
        assert_eq!(
            Size {
                width: 839,
                height: 412
            },
            PIXEL_7.viewport.rotated()
        );
    }

    #[test]
    fn a_failing_history_allows_its_pushes_then_throws() {
        let script = failing_history(8);
        assert!(script.contains("let left = 8;"));
        assert!(script.contains("History.prototype.pushState = function (...args) {"));
        assert!(
            script.contains(
                r#"throw new DOMException("too many history entries", "SecurityError");"#
            )
        );
        assert!(script.trim().starts_with("(() => {") && script.trim().ends_with("})();"));
        assert!(failing_history(0).contains("let left = 0;"));
    }

    #[test]
    fn a_field_in_frame_pixels_lands_on_the_stage_at_its_scale() {
        let stage = Rect {
            x: 10.0,
            y: 20.0,
            width: 640.0,
            height: 360.0,
        };
        assert_eq!([210.0, 170.0, 150.0, 20.0], scaled(stage, FIELD, 1280.0));
        assert_eq!([215.0, 175.0, 0.0, 10.0], scaled(stage, CARET, 1280.0));
    }

    #[test]
    fn a_field_past_the_surface_is_clipped_to_it() {
        let surface = Rect {
            x: 0.0,
            y: 50.0,
            width: 400.0,
            height: 300.0,
        };
        assert_eq!(
            [0.0, 50.0, 100.0, 50.0],
            clipped([-50.0, 20.0, 150.0, 80.0], surface)
        );
        assert_eq!(
            [10.0, 60.0, 20.0, 30.0],
            clipped([10.0, 60.0, 20.0, 30.0], surface)
        );
    }

    #[test]
    fn a_point_on_a_rect_is_a_share_of_its_sides() {
        let rect = Rect {
            x: 10.0,
            y: 20.0,
            width: 100.0,
            height: 200.0,
        };
        assert_eq!((60.0, 120.0), rect.middle());
        assert_eq!((35.0, 180.0), rect.at(0.25, 0.8));
    }

    #[test]
    fn values_are_truthy_as_javascript_reads_them() {
        for falsy in [json!(null), json!(false), json!(0), json!(""), json!(0.0)] {
            assert!(!truthy(&falsy), "{falsy}");
        }
        for value in [json!(true), json!(1), json!("x"), json!([]), json!({})] {
            assert!(truthy(&value), "{value}");
        }
    }

    #[test]
    fn a_function_is_called_with_its_argument_as_json() {
        assert_eq!(
            "((ms) => ms)(800)",
            call_expression("(ms) => ms", &json!(800))
        );
        assert_eq!(
            r#"((a) => a)(["x",null])"#,
            call_expression("(a) => a", &json!(["x", null]))
        );
    }

    #[test]
    fn text_is_pasted_as_utf16_units() {
        assert_eq!(vec![0x61, 0x0d, 0x0a], utf16("a\r\n"));
        assert_eq!(vec![0x00e9], utf16("é"));
        assert_eq!(vec![0xd83d, 0xde00], utf16("😀"));
    }

    #[test]
    fn the_history_chord_is_meta_bracket_on_apple_and_alt_arrow_elsewhere() {
        let (held, key) = history_chord(true);
        assert_eq!(
            ("Meta", 4, "BracketLeft", "["),
            (held.key, held.modifier, key.code, key.key)
        );
        let (held, key) = history_chord(false);
        assert_eq!(("Alt", 1, "ArrowLeft"), (held.key, held.modifier, key.code));
    }

    #[test]
    fn armed_and_unarmed_are_parked_states() {
        assert!(ARMED.starts_with(PARKED) && ARMED.ends_with("handoffArmed === true"));
        assert!(UNARMED.starts_with(PARKED) && UNARMED.ends_with("handoffArmed === false"));
    }
}
