use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use betake_adapter_protocol::Bytes;
use betake_adapter_protocol::types::{
    BrowserMode, Capability, Dialog, DialogKind, DownloadWait, Frame, HistoryDirection,
    JsonResponse, LaunchConfiguration, LaunchFailed, LoadState, MediaBody, NavigationFailureReason,
    ShownDocument, ShownDocumentState, ShownFile, SkippedData, SkippedResponse, SkippedResponses,
    UploadFile, WindowRoom, WindowSize,
};
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::backend::{
    Backend, BackendEvent, CapturedJson, Chosen, DialogKey, DownloadEnd, DownloadKey,
    EvaluateFailure, Evaluation, EventSink, Failure, FrameInfo, FrameKey, JsonWait, KeyEvent,
    MediaArrival, MediaExpectation, MouseEvent, NavigateFailure, PageKey, ScreenshotClip,
};
use crate::scripts;

pub const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfake png";

pub const NEVER_LOADS: &str = "https://fake.test/never";
pub const REFUSES: &str = "https://fake.test/refused";
pub const OPENS_A_PAGE: &str = "https://fake.test/popup";
pub const OPENED_PAGE: &str = "https://fake.test/opened";
pub const CONFIRMS: &str = "https://fake.test/confirm";
pub const CONFIRMS_TWICE: &str = "https://fake.test/confirm-twice";
pub const PROMPTS: &str = "https://fake.test/prompt";
pub const FRAMED: &str = "https://fake.test/framed";
pub const INNER: &str = "https://fake.test/inner";
pub const NO_CHOOSER: &str = "https://fake.test/no-chooser";
pub const PICTURE: &str = "https://fake.test/picture.png";
pub const CACHED_PICTURE: &str = "https://fake.test/cached.png";
pub const PNG_BYTES: &[u8] = b"\x89PNG fake";
pub const TITLE_SCRIPT: &str = "() => document.title";
pub const ECHO_SCRIPT: &str = "(value) => value";
pub const THROWING_SCRIPT: &str = "() => { throw new Error('no'); }";
pub const SLOW_SCRIPT: &str = "() => new Promise(() => {})";
pub const JPEG: &[u8] = b"\xff\xd8fake frame\xff\xd9";

const TOP: &str = "top";
const CHILD: &str = "child";

#[derive(Debug, Default)]
struct FakePage {
    url: String,
    title: String,
    installed: HashSet<FrameKey>,
}

#[derive(Debug, Default)]
struct State {
    events: Option<EventSink>,
    pages: HashMap<PageKey, FakePage>,
    streaming: HashSet<PageKey>,
    frames: i64,
    requests: u64,
    calls: Vec<String>,
    gates: HashMap<&'static str, watch::Receiver<bool>>,
    hogs: HashMap<&'static str, Duration>,
    failing: HashSet<&'static str>,
    downloads: HashMap<DownloadKey, Bytes>,
    media: Value,
    canvas: Option<Value>,
    covering: Value,
    expected: Vec<String>,
    dialogs: u64,
    follow_ups: HashSet<PageKey>,
    watched: HashMap<FrameKey, Instant>,
    child_drawn_at: Option<Instant>,
}

#[derive(Debug)]
pub struct Gate {
    state: Arc<Mutex<State>>,
    call: &'static str,
    open: watch::Sender<bool>,
}

impl Gate {
    pub fn open(self) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .gates
            .remove(self.call);
        self.open.send_replace(true);
    }
}

#[derive(Debug, Clone, Default)]
pub struct FakeBackend {
    state: Arc<Mutex<State>>,
}

impl FakeBackend {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn started(&self, call: &str) -> Result<EventSink, Failure> {
        let (events, hog) = {
            let mut state = self.state();
            state.calls.push(call.to_owned());
            if state.failing.contains(call) {
                return Err(Failure::Engine(format!("{call} failed")));
            }
            (state.events.clone(), state.hogs.get(call).copied())
        };
        if let Some(hog) = hog {
            let until = Instant::now() + hog;
            while Instant::now() < until {
                std::hint::spin_loop();
            }
        }
        events.ok_or(Failure::Stopped)
    }

    async fn pass(&self, call: &str) {
        let gate = self.state().gates.get(call).cloned();
        if let Some(mut gate) = gate {
            drop(gate.wait_for(|open| *open).await);
        }
    }

    pub fn calls(&self) -> Vec<String> {
        self.state().calls.clone()
    }

    pub fn gate(&self, call: &'static str) -> Gate {
        let (open, gate) = watch::channel(false);
        self.state().gates.insert(call, gate);
        Gate {
            state: Arc::clone(&self.state),
            call,
            open,
        }
    }

    pub fn fail(&self, call: &'static str) {
        self.state().failing.insert(call);
    }

    pub fn capturing(&self) -> bool {
        !self.state().streaming.is_empty()
    }

    pub fn hog(&self, call: &'static str, duration: Duration) {
        self.state().hogs.insert(call, duration);
    }

    pub fn flood_frames(&self, count: usize) {
        let (events, mut streaming) = {
            let state = self.state();
            let streaming: Vec<PageKey> = state.streaming.iter().copied().collect();
            (state.events.clone(), streaming)
        };
        streaming.sort();
        if let Some(events) = events {
            for _ in 0..count {
                for page in &streaming {
                    self.frame(&events, *page);
                }
            }
        }
    }

    pub fn flood_requests(&self, count: usize) {
        let (events, mut pages) = {
            let state = self.state();
            let pages: Vec<PageKey> = state.pages.keys().copied().collect();
            (state.events.clone(), pages)
        };
        pages.sort();
        if let Some(events) = events {
            for index in 0..count {
                for page in &pages {
                    events.send(BackendEvent::RequestStarted {
                        page: *page,
                        request: format!("flood-{index}"),
                        builds_page: true,
                    });
                }
            }
        }
    }

    pub fn load_picture(&self, request: &str, ended: bool) {
        let state = self.state();
        let (Some(events), Some(page)) = (&state.events, state.pages.keys().min()) else {
            return;
        };
        let (page, request) = (*page, request.to_owned());
        events.send(if ended {
            BackendEvent::RequestEnded { page, request }
        } else {
            BackendEvent::RequestStarted {
                page,
                request,
                builds_page: false,
            }
        });
    }

    pub fn change_documents(&self) {
        let (events, mut pages) = {
            let state = self.state();
            let pages: Vec<PageKey> = state.pages.keys().copied().collect();
            (state.events.clone(), pages)
        };
        pages.sort();
        if let Some(events) = events {
            for page in pages {
                events.send(BackendEvent::DocumentChanged { page });
            }
        }
    }

    pub fn close_pages(&self) {
        let (events, mut closed) = {
            let mut state = self.state();
            state.streaming.clear();
            let closed: Vec<PageKey> = state.pages.drain().map(|(page, _)| page).collect();
            (state.events.clone(), closed)
        };
        closed.sort();
        if let Some(events) = events {
            for page in closed {
                events.send(BackendEvent::PageClosed { page });
            }
        }
    }

    pub fn start_download(&self, download: &str, suggested: &str, declared: Option<&str>) {
        let (events, page) = {
            let state = self.state();
            (state.events.clone(), state.pages.keys().min().copied())
        };
        if let (Some(events), Some(page)) = (events, page) {
            events.send(BackendEvent::DownloadStarted {
                page,
                download: DownloadKey::new(download),
                suggested: suggested.to_owned(),
                declared: declared.map(str::to_owned),
            });
        }
    }

    pub fn end_download(&self, download: &str, end: DownloadEnd, content: &'static [u8]) {
        let download = DownloadKey::new(download);
        let events = {
            let mut state = self.state();
            state
                .downloads
                .insert(download.clone(), Bytes::from_static(content));
            state.events.clone()
        };
        if let Some(events) = events {
            events.send(BackendEvent::DownloadEnded { download, end });
        }
    }

    pub fn draw_child_for(&self, duration: Duration) {
        self.state().child_drawn_at = Some(Instant::now() + duration);
    }

    pub fn show_media(&self, described: Value) {
        self.state().media = described;
    }

    pub fn draw_canvas(&self, drawn: Value) {
        self.state().canvas = Some(drawn);
    }

    pub fn cover_refs(&self, found: Value) {
        self.state().covering = found;
    }

    pub fn crash(&self) {
        let events = {
            let mut state = self.state();
            state.pages.clear();
            state.streaming.clear();
            state.events.take()
        };
        if let Some(events) = events {
            events.send(BackendEvent::Stopped);
        }
    }

    fn frame(&self, events: &EventSink, page: PageKey) {
        let width = {
            let mut state = self.state();
            state.frames += 1;
            state.frames
        };
        events.send(BackendEvent::Frame {
            page,
            frame: Frame {
                jpeg: Bytes::from_static(JPEG),
                width,
                height: 1,
            },
        });
    }

    fn load(&self, events: &EventSink, page: PageKey, url: &str) -> Result<(), NavigateFailure> {
        let request = {
            let mut state = self.state();
            state.requests += 1;
            let title = format!("Fake {url}");
            let shown = state.pages.get_mut(&page).ok_or(Failure::Gone)?;
            shown.url = url.to_owned();
            shown.title.clone_from(&title);
            shown.installed.clear();
            format!("request-{}", state.requests)
        };
        let url = url.to_owned();
        for event in [
            BackendEvent::RequestStarted {
                page,
                request: request.clone(),
                builds_page: true,
            },
            BackendEvent::Navigated {
                page,
                url: url.clone(),
            },
            BackendEvent::Titled {
                page,
                title: format!("Fake {url}"),
            },
            BackendEvent::Loaded {
                page,
                url: url.clone(),
                status: Some(200),
            },
            BackendEvent::RequestEnded { page, request },
        ] {
            events.send(event);
        }
        if url == OPENS_A_PAGE {
            let opened = events.new_page();
            self.state().pages.insert(
                opened,
                FakePage {
                    url: OPENED_PAGE.to_owned(),
                    ..FakePage::default()
                },
            );
            events.send(BackendEvent::PageOpened {
                page: opened,
                opener: Some(page),
                url: OPENED_PAGE.to_owned(),
                title: String::new(),
            });
        }
        if url == CONFIRMS || url == CONFIRMS_TWICE {
            if url == CONFIRMS_TWICE {
                self.state().follow_ups.insert(page);
            }
            self.confirm(events, page, "Proceed?");
        }
        if url == PROMPTS {
            self.open_dialog(events, page, DialogKind::Prompt, "Name?", "Ada");
        }
        Ok(())
    }

    fn observed(&self, page: PageKey, frame: &FrameKey, argument: &Value, document: &str) -> Value {
        if frame.as_str() == CHILD {
            return json!({
                "ready": true,
                "document": document,
                "url": INNER,
                "entries": [
                    {"depth": 0, "role": "document"},
                    {"depth": 1, "role": "button", "name": "Inner", "ref": "e1"},
                ],
            });
        }
        let url = self
            .state()
            .pages
            .get(&page)
            .map(|shown| shown.url.clone())
            .unwrap_or_default();
        let mut entries = vec![
            json!({"depth": 0, "role": "document"}),
            json!({"depth": 1, "role": "heading", "name": "Fake page", "ref": "e1"}),
            json!({"depth": 1, "role": "link", "name": "More", "ref": "e2", "hit": true}),
            json!({"depth": 1, "role": "textbox", "name": "Search", "ref": "e3", "value": "typed"}),
            json!({"depth": 1, "role": "paragraph"}),
            json!({"depth": 2, "role": "text", "value": "Plain words"}),
        ];
        if let Some(child) = argument.pointer("/frames/0") {
            entries.push(json!({"depth": 1, "role": "iframe", "ref": "e4", "frame": child}));
        }
        json!({"ready": true, "document": document, "url": url, "entries": entries})
    }

    fn quiet(&self, frame: &FrameKey, argument: &Value) -> Value {
        let now = Instant::now();
        let mut state = self.state();
        let watched = *state.watched.entry(frame.clone()).or_insert(now);
        let changed = state
            .child_drawn_at
            .filter(|_| frame.as_str() == CHILD)
            .map_or(watched, |drawn| watched.max(now.min(drawn)));
        let quiet = i64::try_from(now.duration_since(changed).as_millis()).unwrap_or(i64::MAX);
        json!({"quietMs": quiet, "frames": argument.get("frames")})
    }

    fn confirm(&self, events: &EventSink, page: PageKey, message: &str) {
        self.open_dialog(events, page, DialogKind::Confirm, message, "");
    }

    fn open_dialog(
        &self,
        events: &EventSink,
        page: PageKey,
        kind: DialogKind,
        message: &str,
        default_value: &str,
    ) {
        let key = {
            let mut state = self.state();
            state.dialogs += 1;
            DialogKey(state.dialogs)
        };
        events.send(BackendEvent::DialogOpened {
            page,
            key,
            dialog: Dialog {
                kind,
                message: message.to_owned(),
                default_value: default_value.to_owned(),
            },
        });
    }

    fn ran(
        &self,
        page: PageKey,
        frame: &FrameKey,
        source: &str,
        argument: &Value,
        document: &str,
    ) -> Value {
        let receiver = argument
            .pointer("/receiver/$document")
            .and_then(Value::as_str);
        if receiver.is_some_and(|receiver| receiver != document) {
            return json!({"stale": true});
        }
        let value = if source == scripts::OBSERVE {
            self.observed(page, frame, argument, document)
        } else if source == scripts::RENDERED_BODY {
            json!({"frames": [], "parts": [{"text": "Fake page\n"}]})
        } else if source == scripts::CONNECTED || source == scripts::VISIBILITY {
            json!(true)
        } else if source == scripts::EMBEDDED_DATA {
            json!({
                "scripts": [["json-ld", "", "{\"@type\":\"Thing\"}"], ["unknown", "", "x"]],
                "meta": [["description", "A fake page"], ["broken"]],
                "skipped": {"count": 3, "latest": [["state", "__STATE__", 9], ["unknown", "", 1]]},
            })
        } else if source == scripts::MEDIA {
            self.state().media.clone()
        } else if source == scripts::CANVAS_PNG {
            self.state()
                .canvas
                .clone()
                .unwrap_or_else(|| json!("data:image/png;base64,iVBORw=="))
        } else if source == scripts::LOAD_MEDIA {
            json!(argument.get("arg") != Some(&json!(NEVER_LOADS)))
        } else if source == scripts::LINK_URL {
            json!("https://fake.test/more")
        } else if source == scripts::QUIET {
            self.quiet(frame, argument)
        } else if source == scripts::LOOK_SETTLE {
            Value::Null
        } else if source == scripts::VIEWPORT {
            json!([1280, 800])
        } else if source == scripts::SCROLL {
            json!([0, 0])
        } else if source == scripts::SCALE {
            json!(1.0)
        } else if source == scripts::BOX {
            json!([10.0, 20.0, 100.0, 40.0])
        } else if source == scripts::UNCOVERED {
            json!(true)
        } else if source == scripts::SAME_ELEMENT || source == scripts::FRAME_BOXES {
            json!([])
        } else if source == scripts::CLICKABLES {
            json!({
                "found": [{ "$element": "e2", "$document": document }],
                "described": {
                    "details": [[10.0, 20.0, 80.0, 30.0, "More"]],
                    "absorbed": [],
                }
            })
        } else if source == scripts::SAVEABLE_MEDIA {
            let count = argument
                .pointer("/arg/media")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            Value::Array(vec![Value::Bool(true); count])
        } else if source == scripts::INPUT_VIEWPORT {
            json!({
                "width": 1280,
                "height": 800,
                "clientWidth": 1280,
                "clientHeight": 800,
                "scrollX": 0,
                "scrollY": 0,
            })
        } else if source == scripts::INPUT_ACTIONABLE {
            json!({
                "ready": true,
                "box": [10.0, 20.0, 100.0, 40.0],
                "view": {
                    "width": 1280,
                    "height": 800,
                    "clientWidth": 1280,
                    "clientHeight": 800,
                    "scrollX": 0,
                    "scrollY": 0,
                }
            })
        } else if source == scripts::INPUT_COVERING {
            self.state().covering.clone()
        } else if source == scripts::INPUT_FRAME_COVERING {
            Value::Null
        } else if source == scripts::INPUT_REVEAL {
            json!({ "stranded": false })
        } else if source == scripts::INPUT_CHOICE {
            json!({
                "checkable": false,
                "type": null,
                "hidden": null,
                "labelled": false,
                "checked": null,
                "focused": false,
            })
        } else if source == scripts::INPUT_CONTROL {
            json!({
                "tag": "input",
                "type": "text",
                "select": false,
                "multiple": false,
                "focused": true,
                "documentFocused": true,
                "value": "",
                "text": null,
            })
        } else if source == scripts::INPUT_TYPABLE {
            json!("line")
        } else if source == scripts::INPUT_FOCUSED_ELEMENT {
            Value::Null
        } else if source == scripts::INPUT_TYPING_FOCUS {
            json!({ "focused": true })
        } else if source == TITLE_SCRIPT {
            let title = self
                .state()
                .pages
                .get(&page)
                .map(|shown| shown.title.clone());
            json!(title)
        } else if source == ECHO_SCRIPT {
            argument.get("arg").cloned().unwrap_or(Value::Null)
        } else if source == THROWING_SCRIPT {
            return json!({"thrown": "Error: no"});
        } else {
            Value::Null
        };
        json!({ "value": value })
    }
}

impl Backend for FakeBackend {
    const ENGINE: &'static str = "fake";
    const CAPABILITIES: &'static [Capability] = &[
        Capability::Core,
        Capability::Observe,
        Capability::PageScript,
        Capability::PageData,
        Capability::PageActivity,
        Capability::Uploads,
        Capability::Dialogs,
        Capability::Downloads,
        Capability::FrameStream,
        Capability::Window,
    ];

    fn version(&self) -> String {
        "1.0".to_owned()
    }

    async fn start(&self, events: EventSink) -> Result<LaunchConfiguration, LaunchFailed> {
        {
            let mut state = self.state();
            state.calls.push("start".to_owned());
            state.events = Some(events);
        }
        self.pass("start").await;
        Ok(LaunchConfiguration {
            browser_mode: BrowserMode::Headless,
            browser_build: "fake 1.0".to_owned(),
            addons: Vec::new(),
            identity_digest: "fake".to_owned(),
        })
    }

    async fn stop(&self) {
        self.state().calls.push("stop".to_owned());
        self.pass("stop").await;
        let mut state = self.state();
        state.events = None;
        state.pages.clear();
        state.streaming.clear();
    }

    async fn round_trip(&self) -> Result<(), Failure> {
        let events = self.started("round_trip")?;
        let mut streaming: Vec<PageKey> = self.state().streaming.iter().copied().collect();
        streaming.sort();
        for page in streaming {
            self.frame(&events, page);
        }
        Ok(())
    }

    async fn open_page(&self, page: PageKey) -> Result<(), Failure> {
        self.started("open_page")?;
        self.state().pages.insert(
            page,
            FakePage {
                url: "about:blank".to_owned(),
                ..FakePage::default()
            },
        );
        Ok(())
    }

    async fn close_page(&self, page: PageKey) -> Result<(), Failure> {
        self.started("close_page")?;
        self.pass("close_page").await;
        let mut state = self.state();
        state.streaming.remove(&page);
        state.pages.remove(&page).map(drop).ok_or(Failure::Gone)
    }

    async fn navigate(
        &self,
        page: PageKey,
        url: &str,
        _: LoadState,
    ) -> Result<(), NavigateFailure> {
        let events = self.started("navigate")?;
        if url == NEVER_LOADS {
            return std::future::pending().await;
        }
        if url == REFUSES {
            return Err(NavigateFailure::Refused(
                NavigationFailureReason::ConnectionRefused,
            ));
        }
        self.load(&events, page, url)
    }

    async fn reload(&self, page: PageKey, _: LoadState) -> Result<(), NavigateFailure> {
        let events = self.started("reload")?;
        let url = self
            .state()
            .pages
            .get(&page)
            .map(|shown| shown.url.clone())
            .ok_or(Failure::Gone)?;
        self.load(&events, page, &url)
    }

    async fn traverse_history(
        &self,
        page: PageKey,
        _: HistoryDirection,
        _: LoadState,
    ) -> Result<(), NavigateFailure> {
        let events = self.started("traverse_history")?;
        self.load(&events, page, "about:blank")
    }

    async fn frames(&self, page: PageKey) -> Result<Vec<FrameInfo>, Failure> {
        let state = self.state();
        let shown = state.pages.get(&page).ok_or(Failure::Gone)?;
        let mut frames = vec![FrameInfo {
            frame: FrameKey::new(TOP),
            parent: None,
            url: shown.url.clone(),
        }];
        if shown.url == FRAMED {
            frames.push(FrameInfo {
                frame: FrameKey::new(CHILD),
                parent: Some(FrameKey::new(TOP)),
                url: INNER.to_owned(),
            });
        }
        Ok(frames)
    }

    async fn evaluate(
        &self,
        page: PageKey,
        frame: &FrameKey,
        evaluation: Evaluation,
    ) -> Result<Value, EvaluateFailure> {
        tokio::task::yield_now().await;
        let installing = evaluation.function == scripts::install();
        if installing {
            self.pass("install").await;
        }
        let installed = {
            let mut state = self.state();
            let shown = state.pages.get_mut(&page).ok_or(Failure::Gone)?;
            let installed = shown.installed.contains(frame);
            if installing && !installed {
                shown.installed.insert(frame.clone());
                state.calls.push(format!("install {}", frame.as_str()));
            }
            installed
        };
        if installing {
            return Ok(json!({"installed": true}));
        }
        let Some(source) = scripts::called(&evaluation.function) else {
            return Err(EvaluateFailure::Thrown(
                "the fake page runs only the adapter's calls".to_owned(),
            ));
        };
        if !installed {
            return Ok(json!({"missing": true}));
        }
        if source == SLOW_SCRIPT {
            self.pass("slow_script").await;
        }
        if source == scripts::QUIET && frame.as_str() == CHILD {
            self.pass("child_quiet").await;
        }
        let document = if frame.as_str() == CHILD {
            "inner"
        } else {
            "main"
        };
        Ok(self.ran(page, frame, source, &evaluation.argument, document))
    }

    async fn shown_document(&self, page: PageKey) -> Result<ShownDocument, Failure> {
        let state = self.state();
        let shown = state.pages.get(&page).ok_or(Failure::Gone)?;
        Ok(ShownDocument {
            url: shown.url.clone(),
            state: ShownDocumentState::WebPage,
            body: None,
            file_name: String::new(),
        })
    }

    async fn shown_file(&self, page: PageKey) -> Result<Option<ShownFile>, Failure> {
        self.state()
            .pages
            .get(&page)
            .map(|_| None)
            .ok_or(Failure::Gone)
    }

    async fn answer_dialog(
        &self,
        page: PageKey,
        key: DialogKey,
        accept: bool,
        text: Option<String>,
    ) -> Result<(), Failure> {
        let events = self.started(&format!("answer_dialog {} {accept} {text:?}", key.0))?;
        self.pass("answer_dialog").await;
        let follows = accept && self.state().follow_ups.remove(&page);
        if follows {
            self.confirm(&events, page, "Again?");
        }
        Ok(())
    }

    async fn start_frames(&self, page: PageKey) -> Result<(), Failure> {
        let events = self.started("start_frames")?;
        self.state().streaming.insert(page);
        self.frame(&events, page);
        self.pass("start_frames").await;
        let mut state = self.state();
        if state.failing.contains("start_frames") {
            state.streaming.remove(&page);
            return Err(Failure::Engine("start_frames failed".to_owned()));
        }
        Ok(())
    }

    async fn stop_frames(&self, page: PageKey) -> Result<(), Failure> {
        self.started("stop_frames")?;
        self.pass("stop_frames").await;
        self.state().streaming.remove(&page);
        Ok(())
    }

    async fn window_room(&self, _: PageKey) -> Result<Option<WindowRoom>, Failure> {
        self.started("window_room")?;
        Ok(Some(WindowRoom {
            normal: WindowSize {
                width: 1280,
                height: 800,
            },
            chrome: WindowSize {
                width: 0,
                height: 80,
            },
            available_height: 900,
        }))
    }

    async fn size_window(&self, _: PageKey, size: Option<WindowSize>) -> Result<(), Failure> {
        self.started(&format!("size_window {size:?}")).map(drop)
    }

    async fn capture_screenshot(&self, _: PageKey, clip: ScreenshotClip) -> Result<Bytes, Failure> {
        self.started("capture_screenshot")?;
        self.started(&format!(
            "capture_screenshot {},{} {}x{} @{}",
            clip.x, clip.y, clip.width, clip.height, clip.scale
        ))?;
        Ok(Bytes::from_static(PNG))
    }

    async fn dispatch_mouse(&self, _: PageKey, events: Vec<MouseEvent>) -> Result<(), Failure> {
        self.started("dispatch_mouse")?;
        self.pass("dispatch_mouse").await;
        for event in events {
            let kind = match event {
                MouseEvent::Move { buttons: 0, .. } => "mouse_move",
                MouseEvent::Move { .. } => "mouse_drag",
                MouseEvent::Press { .. } => "mouse_press",
                MouseEvent::Release { .. } => "mouse_release",
                MouseEvent::Wheel { .. } => "mouse_wheel",
            };
            self.started(kind)?;
        }
        Ok(())
    }

    async fn dispatch_key(&self, _: PageKey, event: KeyEvent) -> Result<(), Failure> {
        let kind = match event.kind {
            crate::backend::KeyEventKind::Down => "key_down",
            crate::backend::KeyEventKind::RawDown => "key_raw_down",
            crate::backend::KeyEventKind::Up => "key_up",
        };
        self.started(&format!("{kind} {}", event.key)).map(drop)
    }

    async fn insert_text(&self, _: PageKey, text: &str) -> Result<(), Failure> {
        self.started(&format!("insert_text {text}")).map(drop)
    }

    async fn upload(
        &self,
        page: PageKey,
        frame: &FrameKey,
        click: Evaluation,
        file: UploadFile,
    ) -> Result<Chosen, EvaluateFailure> {
        self.started(&format!("upload {} {}", file.name, file.content.len()))?;
        let reply = self.evaluate(page, frame, click).await?;
        let shown = self.state().pages.get(&page).map(|shown| shown.url.clone());
        Ok(Chosen {
            reply,
            answered: shown.as_deref() != Some(NO_CHOOSER),
        })
    }

    async fn await_download(
        &self,
        _page: PageKey,
        since: Duration,
        wait: Duration,
    ) -> Result<DownloadWait, Failure> {
        self.started(&format!(
            "await_download {} {}",
            since.as_millis(),
            wait.as_millis()
        ))?;
        Ok(DownloadWait {
            started: false,
            loading: None,
        })
    }

    async fn read_download(&self, download: &DownloadKey) -> Result<Option<Bytes>, Failure> {
        self.started(&format!("read_download {}", download.as_str()))?;
        Ok(self.state().downloads.get(download).cloned())
    }

    async fn json_responses(&self, page: PageKey, wait: JsonWait) -> Result<CapturedJson, Failure> {
        self.started(&format!(
            "json_responses {} {} {}",
            wait.quiet.as_millis(),
            wait.hold.as_millis(),
            wait.timeout.as_millis()
        ))?;
        let shown = self.state().pages.contains_key(&page);
        if !shown {
            return Err(Failure::Gone);
        }
        Ok(CapturedJson {
            responses: vec![JsonResponse {
                sequence: 3,
                url: "https://fake.test/api".to_owned(),
                size: 11,
                content: Bytes::from_static(b"{\"ok\":true}"),
            }],
            loading: 1,
            skipped: SkippedData {
                too_large: SkippedResponses {
                    count: 1,
                    latest: vec![SkippedResponse {
                        url: "https://fake.test/large".to_owned(),
                        size: Some(3_000_000),
                    }],
                },
                ..SkippedData::default()
            },
        })
    }

    async fn received_media(
        &self,
        _page: PageKey,
        url: &str,
        wait: Duration,
    ) -> Result<Option<MediaBody>, Failure> {
        self.started(&format!("received_media {url} {}", wait.as_millis()))?;
        Ok((url == PICTURE).then(|| MediaBody {
            content: Bytes::from_static(PNG_BYTES),
            declared_type: Some("image/png".to_owned()),
        }))
    }

    async fn expect_media(&self, _page: PageKey, url: &str) -> Result<MediaExpectation, Failure> {
        self.started(&format!("expect_media {url}"))?;
        let mut state = self.state();
        state.expected.push(url.to_owned());
        Ok(MediaExpectation(state.expected.len() as u64 - 1))
    }

    async fn media_arrival(
        &self,
        _page: PageKey,
        expected: MediaExpectation,
        drawn: bool,
        _wait: Duration,
    ) -> Result<MediaArrival, Failure> {
        let url = usize::try_from(expected.0)
            .ok()
            .and_then(|index| self.state().expected.get(index).cloned())
            .ok_or(Failure::Gone)?;
        self.started(&format!("media_arrival {url} {drawn}"))?;
        Ok(match (url.as_str(), drawn) {
            (PICTURE, true) => MediaArrival::Body(MediaBody {
                content: Bytes::from_static(PNG_BYTES),
                declared_type: Some("image/png".to_owned()),
            }),
            (CACHED_PICTURE, true) => MediaArrival::MemoryCached,
            (_, true) => MediaArrival::Revalidated,
            (_, false) => MediaArrival::Unloaded,
        })
    }

    async fn discard_download(&self, download: &DownloadKey) {
        let mut state = self.state();
        state
            .calls
            .push(format!("discard_download {}", download.as_str()));
        state.downloads.remove(download);
    }
}
