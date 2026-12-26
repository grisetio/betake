use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};
use std::process::ExitCode;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, Stdout};
use tokio::sync::Mutex as AsyncMutex;

const RELOAD_PAUSE: Duration = Duration::from_millis(300);
const LATE_RELOAD_LOAD: Duration = Duration::from_millis(300);
const DISPOSE_STALL: Duration = Duration::from_millis(2000);
const FRAME_NETWORK_STALL: Duration = Duration::from_millis(500);
const POPUP_SETUP_STALL: Duration = Duration::from_millis(500);
const SELF_CLOSE: Duration = Duration::from_millis(200);
const FRAME_DIALOG: Duration = Duration::from_millis(100);
const FRAME_DETACH: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scenario {
    Plain,
    Lingers,
    CloseStallsOnce,
    PopupWhileClosing,
    FirstReloadRefused,
    LateStaleReload,
    DisposeStalls,
    FrameRequest,
    PopupSetupStalls,
    Frames,
    FramesStall,
    ViewAndInput,
    ViewScale2,
    Activity,
    Proxied,
    Silent,
    Credentials,
}

impl Scenario {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "plain" => Self::Plain,
            "lingers" => Self::Lingers,
            "close-stalls-once" => Self::CloseStallsOnce,
            "popup-while-closing" => Self::PopupWhileClosing,
            "first-reload-refused" => Self::FirstReloadRefused,
            "late-stale-reload" => Self::LateStaleReload,
            "dispose-stalls" => Self::DisposeStalls,
            "frame-request" => Self::FrameRequest,
            "popup-setup-stalls" => Self::PopupSetupStalls,
            "frames" => Self::Frames,
            "frames-stall" => Self::FramesStall,
            "view-and-input" => Self::ViewAndInput,
            "view-scale-2" => Self::ViewScale2,
            "activity" => Self::Activity,
            "proxied" => Self::Proxied,
            "silent" => Self::Silent,
            "credentials" => Self::Credentials,
            _ => return None,
        })
    }

    fn framed(self) -> bool {
        matches!(self, Self::Frames | Self::FramesStall)
    }

    fn view_and_input(self) -> bool {
        matches!(self, Self::ViewAndInput | Self::ViewScale2)
    }

    fn scripted_world(self) -> bool {
        self.framed() || self.view_and_input()
    }
}

struct Target {
    context: String,
    session: String,
    frame: String,
    loader: String,
    url: String,
    title: String,
    opener: Option<String>,
}

struct World {
    session: String,
    frame: String,
    generation: u64,
    installed: bool,
}

const SAME_FRAME: &str = "same";
const SAME_OWNER: i64 = 11;
const REMOTE_OWNER: i64 = 12;
const INSTALL_OPENING: &str = "() => {\n  if (typeof globalThis.betakePage";
const TINY_PNG_BASE64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
const VIEWPORT_OPENING: &str = "() => [innerWidth, innerHeight";
const FRAME_JPEG: &str = "/9j/2Q==";
const CHOOSE_CALL: &str = "element.click();";
const CHOSEN_NODE: i64 = 9;
const WINDOW_TOP: i64 = 20;
const WINDOW_CHROME_HEIGHT: i64 = 80;
const SCREEN_BOTTOM: i64 = 900;
const NORMAL_WINDOW: (i64, i64) = (1280, 800);
const SAVED: &[u8] = b"%PDF";
const API_URL: &str = "https://lab.test/api";
const PURGED_URL: &str = "https://lab.test/purged?token=hidden";
const OVERSIZED_URL: &str = "https://lab.test/huge?token=hidden";
const SOCKET_URL: &str = "wss://lab.test/feed";
const PICTURE_URL: &str = "https://lab.test/pic.png";
const STALLED_URL: &str = "https://lab.test/stalled.png";
const PICTURE_BODY: &str = "iVBORw==";
const LOAD_MEDIA_CALL: &str = "const image = new Image();";
const LARGE_BYTES: usize = betake_core::downloads::DOWNLOAD_MAX_BYTES + 1;
const PROXY_FLAG: &str = "--proxy-server=http://";
const PROXY_WAIT: Duration = Duration::from_secs(5);
const UNREACHED: &str = "net::ERR_TUNNEL_CONNECTION_FAILED";

fn through_proxy(proxy: SocketAddr, url: &str) -> Option<String> {
    let rest = url.strip_prefix("http://")?;
    let host = rest.split('/').next()?;
    let mut stream = TcpStream::connect_timeout(&proxy, PROXY_WAIT).ok()?;
    stream.set_read_timeout(Some(PROXY_WAIT)).ok()?;
    write!(
        stream,
        "GET {url} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )
    .ok()?;
    let mut response = String::new();
    stream.read_to_string(&mut response).ok()?;
    let (head, body) = response.split_once("\r\n\r\n")?;
    head.starts_with("HTTP/1.1 200").then(|| body.to_owned())
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = text.find(open)? + open.len();
    let length = text.get(start..)?.find(close)?;
    text.get(start..start + length)
}

fn embedded(page: &str) -> Vec<String> {
    page.split("src=\"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .map(str::to_owned)
        .collect()
}

type Deferred = Box<dyn FnOnce(&mut Chrome) + Send>;

struct Chrome {
    pinned: String,
    scenario: Scenario,
    targets: BTreeMap<String, Target>,
    sessions: HashMap<String, String>,
    frame_sessions: HashSet<String>,
    enabled: HashSet<String>,
    contexts: u64,
    created: u64,
    loaders: u64,
    closes: u64,
    reloads: u64,
    stale_reload: Option<String>,
    worlds: HashMap<i64, World>,
    generations: HashMap<String, u64>,
    outbox: Vec<Value>,
    deferred: Vec<(Duration, Deferred)>,
    closing: bool,
    windows: HashMap<i64, (i64, i64)>,
    download_path: Option<String>,
    stale_clicks: bool,
    proxy: Option<SocketAddr>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn reply_to(message: &Value, outcome: (&str, Value)) -> Value {
    let mut reply = Map::new();
    reply.insert("id".to_owned(), message["id"].clone());
    reply.insert(outcome.0.to_owned(), outcome.1);
    if let Some(session) = message.get("sessionId") {
        reply.insert("sessionId".to_owned(), session.clone());
    }
    Value::Object(reply)
}

impl Chrome {
    fn loaded(
        &mut self,
        session: &str,
        frame: &str,
        request: &str,
        kind: &str,
        url: &str,
        mime_type: &str,
    ) {
        self.loaded_with_size(session, frame, request, kind, url, mime_type, None, 8);
    }

    #[expect(clippy::too_many_arguments, reason = "test double helper")]
    fn loaded_with_size(
        &mut self,
        session: &str,
        frame: &str,
        request: &str,
        kind: &str,
        url: &str,
        mime_type: &str,
        declared_length: Option<u64>,
        encoded_bytes: u64,
    ) {
        let mut headers = json!({"Content-Type": mime_type});
        if let Some(length) = declared_length {
            headers["Content-Length"] = json!(length.to_string());
        }
        self.emit(
            "Network.requestWillBeSent",
            json!({"requestId": request, "loaderId": "L0", "request": {"url": url, "method": "GET"}, "type": kind, "frameId": frame, "timestamp": 1.0}),
            Some(session),
        );
        self.emit(
            "Network.responseReceived",
            json!({"requestId": request, "loaderId": "L0", "type": kind, "response": {"url": url, "status": 200, "mimeType": mime_type, "headers": headers}, "frameId": frame, "timestamp": 1.0}),
            Some(session),
        );
        self.emit(
            "Network.loadingFinished",
            json!({"requestId": request, "encodedDataLength": encoded_bytes, "timestamp": 1.0}),
            Some(session),
        );
    }

    fn emit(&mut self, method: &str, params: Value, session: Option<&str>) {
        let mut message = json!({"method": method, "params": params});
        if let Some(session) = session {
            message["sessionId"] = json!(session);
        }
        self.outbox.push(message);
    }

    fn answer(&mut self, message: &Value, result: Value) {
        self.outbox.push(reply_to(message, ("result", result)));
    }

    fn refuse(&mut self, message: &Value, text: &str) {
        self.outbox.push(reply_to(
            message,
            ("error", json!({"code": -32000, "message": text})),
        ));
    }

    fn later(&mut self, after: Duration, action: impl FnOnce(&mut Self) + Send + 'static) {
        self.deferred.push((after, Box::new(action)));
    }

    fn proxied_navigation(&mut self, message: &Value, target_id: &str) {
        let url = message["params"]["url"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let frame = self
            .targets
            .get(target_id)
            .map(|target| target.frame.clone())
            .unwrap_or_default();
        let page = self.proxy.and_then(|proxy| through_proxy(proxy, &url));
        let Some(page) = page else {
            self.answer(message, json!({"frameId": frame, "errorText": UNREACHED}));
            return;
        };
        if let Some(proxy) = self.proxy {
            for embed in embedded(&page) {
                drop(through_proxy(proxy, &embed));
            }
        }
        if let Some(target) = self.targets.get_mut(target_id) {
            target.url.clone_from(&url);
        }
        let loader = format!("L{}", self.loaders + 1);
        self.answer(message, json!({"frameId": frame, "loaderId": loader}));
        let title = between(&page, "<title>", "</title>").unwrap_or_default();
        self.load(target_id, title.to_owned());
    }

    fn window(&self, window: i64) -> (i64, i64) {
        self.windows.get(&window).copied().unwrap_or(NORMAL_WINDOW)
    }

    fn activity(&mut self, message: &Value, method: &str, session: &str, target_id: &str) -> bool {
        let Some(frame) = self
            .targets
            .get(target_id)
            .map(|target| target.frame.clone())
        else {
            return false;
        };
        let params = &message["params"];
        match method {
            "Page.navigate" => {
                self.answer(message, json!({"frameId": frame}));
                let url = params["url"].as_str().unwrap_or_default();
                let fragment = url.rsplit_once('#').map_or("", |(_, fragment)| fragment);
                let dialog = |kind: &str, text: &str| json!({"url": url, "message": text, "type": kind, "hasBrowserHandler": false, "defaultPrompt": if kind == "prompt" { "Ada" } else { "" }});
                match fragment {
                    "confirm" => self.emit(
                        "Page.javascriptDialogOpening",
                        dialog("confirm", "Proceed?"),
                        Some(session),
                    ),
                    "prompt" => self.emit(
                        "Page.javascriptDialogOpening",
                        dialog("prompt", "Name?"),
                        Some(session),
                    ),
                    "stale-click" => self.stale_clicks = true,
                    "frame-dialog" => {
                        let child = format!("{session}-frame");
                        let child_target = format!("{target_id}-frame");
                        let context = self
                            .targets
                            .get(target_id)
                            .map(|target| target.context.clone())
                            .unwrap_or_default();
                        self.frame_sessions.insert(child.clone());
                        self.emit(
                            "Target.attachedToTarget",
                            json!({
                                "sessionId": child,
                                "targetInfo": {
                                    "targetId": child_target,
                                    "type": "iframe",
                                    "title": "",
                                    "url": "http://remote.test/",
                                    "attached": true,
                                    "browserContextId": context,
                                },
                                "waitingForDebugger": false,
                            }),
                            Some(session),
                        );
                        let inside = dialog("confirm", "Inside?");
                        let opening = child.clone();
                        self.later(FRAME_DIALOG, move |chrome| {
                            chrome.emit("Page.javascriptDialogOpening", inside, Some(&opening));
                        });
                        let parent = session.to_owned();
                        self.later(FRAME_DETACH, move |chrome| {
                            chrome.frame_sessions.remove(&child);
                            chrome.emit(
                                "Target.detachedFromTarget",
                                json!({"sessionId": child, "targetId": child_target}),
                                Some(&parent),
                            );
                        });
                    }
                    "closes-itself" => {
                        self.emit(
                            "Network.requestWillBeSent",
                            json!({"requestId": "I9", "loaderId": "L0", "request": {"url": STALLED_URL, "method": "GET"}, "type": "Image", "frameId": frame, "timestamp": 1.0}),
                            Some(session),
                        );
                        let target_id = target_id.to_owned();
                        self.later(SELF_CLOSE, move |chrome| chrome.destroy(&target_id));
                    }
                    "chooser" => self.emit(
                        "Page.fileChooserOpened",
                        json!({"frameId": frame, "mode": "selectSingle", "backendNodeId": 7}),
                        Some(session),
                    ),
                    "download" => {
                        if let Some(path) = &self.download_path {
                            drop(std::fs::write(format!("{path}/G1"), SAVED));
                        }
                        self.emit(
                            "Browser.downloadWillBegin",
                            json!({"frameId": frame, "guid": "G1", "url": url, "suggestedFilename": "Q3 report.pdf"}),
                            None,
                        );
                        self.emit(
                            "Browser.downloadProgress",
                            json!({"guid": "G1", "totalBytes": SAVED.len(), "receivedBytes": SAVED.len(), "state": "completed"}),
                            None,
                        );
                    }
                    "data" => {
                        self.loaded(session, &frame, "J1", "Fetch", API_URL, "application/json");
                        self.loaded(session, &frame, "I1", "Image", PICTURE_URL, "image/png");
                    }
                    "skipped" => {
                        self.loaded_with_size(
                            session,
                            &frame,
                            "J2",
                            "Fetch",
                            PURGED_URL,
                            "application/json",
                            Some(4096),
                            4096,
                        );
                        self.loaded_with_size(
                            session,
                            &frame,
                            "J3",
                            "Fetch",
                            OVERSIZED_URL,
                            "application/json",
                            None,
                            3_145_728,
                        );
                        self.emit(
                            "Network.webSocketCreated",
                            json!({"requestId": "W1", "url": SOCKET_URL}),
                            Some(session),
                        );
                        for (opcode, payload) in [(1, "h\u{e9}llo"), (2, "AAEC")] {
                            self.emit(
                                "Network.webSocketFrameReceived",
                                json!({"requestId": "W1", "timestamp": 1.0, "response": {"opcode": opcode, "mask": false, "payloadData": payload}}),
                                Some(session),
                            );
                        }
                    }
                    "large" => {
                        self.emit(
                            "Browser.downloadWillBegin",
                            json!({"frameId": frame, "guid": "G2", "url": url, "suggestedFilename": "big.bin"}),
                            None,
                        );
                        self.emit(
                            "Browser.downloadProgress",
                            json!({"guid": "G2", "totalBytes": LARGE_BYTES, "receivedBytes": 0, "state": "inProgress"}),
                            None,
                        );
                    }
                    _ => {}
                }
            }
            "Page.handleJavaScriptDialog" => {
                self.answer(message, json!({}));
                self.emit(
                    "Page.javascriptDialogClosed",
                    json!({"result": params["accept"], "userInput": params["promptText"].as_str().unwrap_or_default()}),
                    Some(session),
                );
            }
            "Page.startScreencast" => {
                self.answer(message, json!({}));
                self.emit(
                    "Page.screencastFrame",
                    json!({"data": FRAME_JPEG, "metadata": {"offsetTop": 0, "pageScaleFactor": 1, "deviceWidth": 800, "deviceHeight": 600, "scrollOffsetX": 0, "scrollOffsetY": 0}, "sessionId": 1}),
                    Some(session),
                );
            }
            "Page.createIsolatedWorld" => self.create_world(message, session, &[&frame]),
            "Runtime.callFunctionOn"
                if params["functionDeclaration"]
                    .as_str()
                    .is_some_and(|function| function.starts_with(VIEWPORT_OPENING)) =>
            {
                let (width, height) = self.window(window_of(target_id));
                self.answer(
                    message,
                    json!({"result": {"type": "object", "value": [width, height - WINDOW_CHROME_HEIGHT, SCREEN_BOTTOM]}}),
                );
            }
            "Network.getResponseBody" => match params["requestId"].as_str() {
                Some("J1") => self.answer(
                    message,
                    json!({"body": "{\"ok\": true}", "base64Encoded": false}),
                ),
                Some("J2" | "J3") => {
                    self.refuse(message, "Request content was evicted from inspector cache");
                }
                Some("I1" | "I2") => self.answer(
                    message,
                    json!({"body": PICTURE_BODY, "base64Encoded": true}),
                ),
                _ => self.refuse(message, "No resource with given identifier found"),
            },
            "Runtime.callFunctionOn" => {
                self.call_function(message, session);
                let loads = params["functionDeclaration"]
                    .as_str()
                    .is_some_and(|function| function.contains(LOAD_MEDIA_CALL));
                if loads {
                    let url = params["arguments"][0]["value"]["arg"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    self.loaded(session, &frame, "I2", "Image", &url, "image/png");
                }
                let chooses = params["functionDeclaration"]
                    .as_str()
                    .is_some_and(|function| function.contains(CHOOSE_CALL));
                if chooses && params["userGesture"] == json!(true) && !self.stale_clicks {
                    self.emit(
                        "Page.fileChooserOpened",
                        json!({"frameId": frame, "mode": "selectSingle", "backendNodeId": CHOSEN_NODE}),
                        Some(session),
                    );
                }
            }
            _ => return false,
        }
        true
    }

    fn info(&self, target_id: &str) -> Value {
        let Some(target) = self.targets.get(target_id) else {
            return Value::Null;
        };
        let mut described = json!({
            "targetId": target_id,
            "type": "page",
            "title": target.title,
            "url": target.url,
            "attached": true,
            "browserContextId": target.context,
        });
        if let Some(opener) = &target.opener {
            described["openerId"] = json!(opener);
        }
        described
    }

    fn create(&mut self, context: String, opener: Option<String>) -> String {
        self.created += 1;
        let number = self.created;
        let target_id = format!("T{number}");
        let session = format!("S{number}");
        self.targets.insert(
            target_id.clone(),
            Target {
                context,
                session: session.clone(),
                frame: format!("F{number}"),
                loader: format!("L{number}-initial"),
                url: "about:blank".to_owned(),
                title: String::new(),
                opener,
            },
        );
        self.sessions.insert(session.clone(), target_id.clone());
        let info = self.info(&target_id);
        self.emit(
            "Target.targetCreated",
            json!({"targetInfo": info.clone()}),
            None,
        );
        self.emit(
            "Target.attachedToTarget",
            json!({"sessionId": session, "targetInfo": info, "waitingForDebugger": true}),
            None,
        );
        target_id
    }

    fn destroy(&mut self, target_id: &str) {
        let Some(target) = self.targets.remove(target_id) else {
            return;
        };
        self.sessions.remove(&target.session);
        self.emit(
            "Target.detachedFromTarget",
            json!({"sessionId": target.session, "targetId": target_id}),
            None,
        );
        self.emit(
            "Target.targetDestroyed",
            json!({"targetId": target_id}),
            None,
        );
    }

    fn load(&mut self, target_id: &str, title: String) {
        self.loaders += 1;
        let loader = format!("L{}", self.loaders);
        let Some(target) = self.targets.get_mut(target_id) else {
            return;
        };
        target.loader.clone_from(&loader);
        target.title = title;
        let session = target.session.clone();
        let frame = target.frame.clone();
        let url = target.url.clone();
        *self.generations.entry(session.clone()).or_default() += 1;
        if !self.enabled.contains(&session) {
            return;
        }
        if self.scenario.framed() {
            self.emit(
                "Runtime.executionContextsCleared",
                json!({}),
                Some(&session),
            );
        }
        self.emit(
            "Page.frameNavigated",
            json!({"frame": {"id": frame, "loaderId": loader, "url": url}, "type": "Navigation"}),
            Some(&session),
        );
        self.emit(
            "Page.lifecycleEvent",
            json!({"frameId": frame, "loaderId": loader, "name": "DOMContentLoaded", "timestamp": 1}),
            Some(&session),
        );
    }

    fn close_target(&mut self, message: &Value, target_id: &str) {
        self.closes += 1;
        let first = self.closes == 1;
        let Some(context) = self.targets.get(target_id).map(|t| t.context.clone()) else {
            self.refuse(message, "No target with given id found");
            return;
        };
        if first && self.scenario == Scenario::CloseStallsOnce {
            return;
        }
        if first && self.scenario == Scenario::PopupWhileClosing {
            self.create(context, Some(target_id.to_owned()));
        }
        self.answer(message, json!({"success": true}));
        self.destroy(target_id);
    }

    fn browser_command(&mut self, message: &Value, method: &str, params: &Value) {
        match method {
            "Browser.getVersion" => {
                let product = format!("Chrome/{}", self.pinned);
                self.answer(
                    message,
                    json!({
                        "protocolVersion": "1.3",
                        "product": product,
                        "revision": "scripted",
                        "userAgent": "",
                        "jsVersion": "",
                    }),
                );
            }
            "Target.createBrowserContext" => {
                self.contexts += 1;
                let context = format!("C{}", self.contexts);
                self.answer(message, json!({"browserContextId": context}));
            }
            "Target.createTarget" => {
                let context = params["browserContextId"].as_str().unwrap_or_default();
                let target_id = self.create(context.to_owned(), None);
                self.answer(message, json!({"targetId": target_id}));
            }
            "Target.closeTarget" => {
                let target_id = params["targetId"].as_str().unwrap_or_default().to_owned();
                self.close_target(message, &target_id);
            }
            "Target.disposeBrowserContext" => {
                let context = params["browserContextId"].as_str().unwrap_or_default();
                let doomed: Vec<String> = self
                    .targets
                    .iter()
                    .filter(|(_, target)| target.context == context)
                    .map(|(target_id, _)| target_id.clone())
                    .collect();
                for target_id in doomed {
                    self.destroy(&target_id);
                }
                if self.scenario == Scenario::DisposeStalls {
                    let message = message.clone();
                    self.later(DISPOSE_STALL, move |chrome| {
                        chrome.answer(&message, json!({}));
                    });
                } else {
                    self.answer(message, json!({}));
                }
            }
            "Browser.getWindowForTarget" if self.scenario == Scenario::Activity => {
                let window = window_of(params["targetId"].as_str().unwrap_or_default());
                let (width, height) = self.window(window);
                self.answer(
                    message,
                    json!({"windowId": window, "bounds": {"left": 0, "top": WINDOW_TOP, "width": width, "height": height, "windowState": "normal"}}),
                );
            }
            "Browser.setWindowBounds" if self.scenario == Scenario::Activity => {
                let window = params["windowId"].as_i64().unwrap_or_default();
                let bounds = &params["bounds"];
                let (width, height) = self.window(window);
                self.windows.insert(
                    window,
                    (
                        bounds["width"].as_i64().unwrap_or(width),
                        bounds["height"].as_i64().unwrap_or(height),
                    ),
                );
                self.answer(message, json!({}));
            }
            "Browser.setDownloadBehavior" if self.scenario == Scenario::Activity => {
                self.download_path = params["downloadPath"].as_str().map(str::to_owned);
                self.answer(message, json!({}));
            }
            "Browser.cancelDownload" if self.scenario == Scenario::Activity => {
                self.answer(message, json!({}));
                self.emit(
                    "Browser.downloadProgress",
                    json!({"guid": params["guid"], "totalBytes": LARGE_BYTES, "receivedBytes": LARGE_BYTES, "state": "canceled"}),
                    None,
                );
            }
            "Storage.getCookies" if self.scenario == Scenario::Credentials => {
                let cookie = |name: &str, value: &str, domain: &str| {
                    json!({"name": name, "value": value, "domain": domain, "path": "/",
                           "expires": -1.0, "httpOnly": true, "secure": true, "session": true})
                };
                let cookies = match params["browserContextId"].as_str() {
                    Some(context) => json!([
                        cookie("sid", &format!("in-{context}"), ".bank.test"),
                        cookie("auth", &format!("in-{context}"), "login.bank.test"),
                    ]),
                    None => json!([cookie("sid", "in-default", ".bank.test")]),
                };
                self.answer(message, json!({ "cookies": cookies }));
            }
            "Browser.close" => {
                self.answer(message, json!({}));
                self.closing = self.scenario != Scenario::Lingers;
            }
            _ => self.answer(message, json!({})),
        }
    }

    fn reload(&mut self, message: &Value, target_id: &str) {
        self.reloads += 1;
        let reloads = self.reloads;
        if self.scenario == Scenario::LateStaleReload {
            if reloads == 1 {
                self.stale_reload = Some(target_id.to_owned());
                return;
            }
            if let Some(stale) = self.stale_reload.take() {
                self.load(&stale, "Reload 1".to_owned());
            }
            self.answer(message, json!({}));
            let target_id = target_id.to_owned();
            self.later(LATE_RELOAD_LOAD, move |chrome| {
                chrome.load(&target_id, format!("Reload {reloads}"));
            });
            return;
        }
        if reloads == 1 {
            let message = message.clone();
            let target_id = target_id.to_owned();
            self.later(RELOAD_PAUSE, move |chrome| {
                if chrome.scenario == Scenario::FirstReloadRefused {
                    chrome.refuse(&message, "reload refused");
                } else {
                    chrome.answer(&message, json!({}));
                    chrome.load(&target_id, "Reload 1".to_owned());
                }
            });
            return;
        }
        self.answer(message, json!({}));
        self.load(target_id, format!("Reload {reloads}"));
    }

    fn attach_frame(&mut self, target_id: &str) {
        let Some(target) = self.targets.get(target_id) else {
            return;
        };
        let session = target.session.clone();
        let context = target.context.clone();
        let frame_session = format!("{session}-frame");
        if !self.frame_sessions.insert(frame_session.clone()) {
            return;
        }
        self.emit(
            "Target.attachedToTarget",
            json!({
                "sessionId": frame_session,
                "targetInfo": {
                    "targetId": format!("{target_id}-frame"),
                    "type": "iframe",
                    "title": "",
                    "url": "http://frame.test/",
                    "attached": true,
                    "browserContextId": context,
                },
                "waitingForDebugger": true,
            }),
            Some(&session),
        );
        self.emit(
            "Network.requestWillBeSent",
            json!({
                "requestId": format!("{target_id}-frame-request"),
                "loaderId": format!("{target_id}-frame-loader"),
                "request": {"url": "http://frame.test/script.js", "method": "GET"},
                "type": "Script",
                "frameId": format!("{target_id}-frame"),
                "timestamp": 1,
            }),
            Some(&frame_session),
        );
    }

    fn remote_frame(session: &str) -> Option<String> {
        session
            .strip_suffix("-frame")
            .map(|page| format!("{page}-remote"))
    }

    fn attach_remote(&mut self, session: &str, target_id: &str) {
        let Some(context) = self.targets.get(target_id).map(|t| t.context.clone()) else {
            return;
        };
        let frame_session = format!("{session}-frame");
        if !self.frame_sessions.insert(frame_session.clone()) {
            return;
        }
        let Some(remote) = Self::remote_frame(&frame_session) else {
            return;
        };
        self.emit(
            "Target.attachedToTarget",
            json!({
                "sessionId": frame_session,
                "targetInfo": {
                    "targetId": remote,
                    "type": "iframe",
                    "title": "",
                    "url": "http://remote.test/",
                    "attached": true,
                    "browserContextId": context,
                },
                "waitingForDebugger": true,
            }),
            Some(session),
        );
    }

    fn create_world(&mut self, message: &Value, session: &str, frames: &[&str]) {
        let frame = message["params"]["frameId"].as_str().unwrap_or_default();
        if !frames.contains(&frame) {
            self.refuse(message, "No frame for given id found");
            return;
        }
        let page = session.strip_suffix("-frame").unwrap_or(session);
        let generation = self.generations.get(page).copied().unwrap_or_default();
        let context = i64::try_from(self.worlds.len()).unwrap_or_default() + 1;
        self.worlds.insert(
            context,
            World {
                session: session.to_owned(),
                frame: frame.to_owned(),
                generation,
                installed: false,
            },
        );
        self.answer(message, json!({"executionContextId": context}));
    }

    fn frame_owner(&mut self, message: &Value, remote: &str) {
        let owner = match message["params"]["frameId"].as_str() {
            Some(SAME_FRAME) => SAME_OWNER,
            Some(frame) if frame == remote => REMOTE_OWNER,
            Some(_) | None => {
                self.refuse(message, "Frame with the given id was not found.");
                return;
            }
        };
        self.answer(message, json!({"backendNodeId": owner}));
    }

    fn resolve_node(&mut self, message: &Value) {
        let params = &message["params"];
        let object = format!(
            "owner-{}-{}",
            params["backendNodeId"], params["executionContextId"]
        );
        self.answer(
            message,
            json!({"object": {"type": "object", "objectId": object}}),
        );
    }

    fn observed(frame: &str, document: &str, frames: &Value, owners: &[Value]) -> Value {
        let context = document.strip_prefix("doc-").unwrap_or_default();
        let held = |owner: i64| {
            let object = json!(format!("owner-{owner}-{context}"));
            owners
                .iter()
                .position(|known| known["objectId"] == object)
                .map_or(Value::Null, |index| frames[index].clone())
        };
        let entries = match frame {
            SAME_FRAME => {
                json!([{"depth": 0, "role": "button", "name": "Same process", "ref": "1"}])
            }
            frame if frame.ends_with("-remote") => {
                json!([{"depth": 0, "role": "button", "name": "Other process", "ref": "1"}])
            }
            _ => {
                let mut same = json!({"depth": 0, "role": "iframe", "ref": "2"});
                let mut remote = json!({"depth": 0, "role": "iframe", "ref": "3"});
                for (entry, owner) in [(&mut same, SAME_OWNER), (&mut remote, REMOTE_OWNER)] {
                    let frame = held(owner);
                    if !frame.is_null() {
                        entry["frame"] = frame;
                    }
                }
                json!([{"depth": 0, "role": "heading", "name": "Scripted top", "ref": "1"}, same, remote])
            }
        };
        json!({"ready": true, "document": document, "url": format!("http://{frame}.test/"), "entries": entries})
    }

    fn call_function(&mut self, message: &Value, session: &str) {
        let params = &message["params"];
        let context = params["executionContextId"].as_i64().unwrap_or_default();
        let page = session.strip_suffix("-frame").unwrap_or(session);
        let generation = self.generations.get(page).copied().unwrap_or_default();
        let Some(world) = self
            .worlds
            .get_mut(&context)
            .filter(|world| world.session == session && world.generation == generation)
        else {
            self.refuse(message, "Cannot find context with specified id");
            return;
        };
        let function = params["functionDeclaration"].as_str().unwrap_or_default();
        let value = if function.starts_with(INSTALL_OPENING) {
            world.installed = true;
            json!({"installed": true})
        } else if !world.installed {
            json!({"missing": true})
        } else {
            let arguments = params["arguments"].as_array().cloned().unwrap_or_default();
            let argument = arguments.first().map(|first| first["value"].clone());
            let argument = argument.unwrap_or_default();
            let document = format!("doc-{context}");
            let receiver = &argument["receiver"];
            if (!receiver.is_null() && receiver["$document"] != json!(document))
                || (self.stale_clicks && function.contains(CHOOSE_CALL))
            {
                json!({"stale": true})
            } else if function.contains("betakePage.observe(spec)") {
                let owners = arguments.get(1..).unwrap_or_default();
                if self.scenario == Scenario::FramesStall
                    && owners.iter().any(|owner| owner.get("objectId").is_some())
                {
                    return;
                }
                json!({"value": Self::observed(&world.frame, &document, &argument["frames"], owners)})
            } else if function.contains("element.isConnected") {
                json!({"value": true})
            } else if self.scenario.view_and_input() {
                Self::view_and_input_call(self.scenario, function, &document, &argument)
            } else {
                json!({"value": null})
            }
        };
        self.answer(
            message,
            json!({"result": {"type": "object", "value": value}}),
        );
    }

    fn view_and_input_call(
        scenario: Scenario,
        function: &str,
        document: &str,
        argument: &Value,
    ) -> Value {
        let value = if function.contains("window.innerWidth, window.innerHeight") {
            json!([1280, 800])
        } else if function.contains("window.scrollX, window.scrollY") {
            json!([12, 340])
        } else if function.contains("window.devicePixelRatio") {
            json!(if scenario == Scenario::ViewScale2 {
                2.0
            } else {
                1.0
            })
        } else if function.contains("getBoundingClientRect") && function.contains("box.x") {
            json!([10.0, 20.0, 120.0, 40.0])
        } else if function.contains("elementFromPoint") && function.contains("contains(hit)") {
            json!(true)
        } else if function.contains("mark === target")
            || function.contains("betakePage.frameElements()")
        {
            json!([])
        } else if function.contains("betakeClickable.controls") {
            json!({
                "found": [{ "$element": "c1", "$document": document }],
                "described": {
                    "details": [[30.0, 40.0, 90.0, 30.0, "Action"]],
                    "absorbed": [],
                }
            })
        } else if function.contains("saveableMedia") {
            let count = argument
                .pointer("/arg/media")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            Value::Array(vec![Value::Bool(true); count])
        } else if function.contains("betakeLabInput.viewport()") {
            json!({
                "width": 1280,
                "height": 800,
                "clientWidth": 1280,
                "clientHeight": 800,
                "scrollX": 12,
                "scrollY": 340,
            })
        } else if function.contains("betakeLabInput.actionable(") {
            json!({
                "ready": true,
                "box": [10.0, 20.0, 120.0, 40.0],
                "view": {
                    "width": 1280,
                    "height": 800,
                    "clientWidth": 1280,
                    "clientHeight": 800,
                    "scrollX": 12,
                    "scrollY": 340,
                }
            })
        } else if function.contains("betakeLabInput.covering(")
            || function.contains("betakeLabInput.frameCovering(")
            || function.contains("betakeLabInput.focusedElement()")
        {
            Value::Null
        } else if function.contains("betakeLabInput.reveal(") {
            json!({ "stranded": false })
        } else if function.contains("betakeLabInput.choice(") {
            json!({
                "checkable": false,
                "type": null,
                "hidden": null,
                "labelled": false,
                "checked": null,
                "focused": false,
            })
        } else if function.contains("betakeLabInput.typable(") {
            json!("line")
        } else if function.contains("betakeLabInput.typingFocus(") {
            json!({ "focused": true })
        } else {
            Value::Null
        };
        json!({"value": value})
    }

    fn frames_command(&mut self, message: &Value, method: &str, session: &str) -> bool {
        let Some(remote) = Self::remote_frame(session) else {
            return false;
        };
        let page_frame = session
            .strip_suffix("-frame")
            .and_then(|page| self.sessions.get(page))
            .and_then(|target_id| self.targets.get(target_id))
            .map(|target| target.frame.clone());
        match method {
            "Page.getFrameTree" => self.answer(
                message,
                json!({"frameTree": {"frame": {"id": remote, "parentId": page_frame, "loaderId": "LR", "url": "http://remote.test/"}}}),
            ),
            "Page.createIsolatedWorld" => self.create_world(message, session, &[&remote]),
            "Runtime.callFunctionOn" => self.call_function(message, session),
            _ => return false,
        }
        true
    }

    fn frame_command(&mut self, message: &Value, method: &str) {
        let session = message["sessionId"].as_str().unwrap_or_default().to_owned();
        if self.scenario.framed() && self.frames_command(message, method, &session) {
            return;
        }
        if method == "Network.enable" && self.scenario == Scenario::FrameRequest {
            let message = message.clone();
            self.later(FRAME_NETWORK_STALL, move |chrome| {
                chrome.answer(&message, json!({}));
            });
        } else {
            self.answer(message, json!({}));
        }
    }

    fn page_command(&mut self, message: &Value, method: &str) {
        let session = message["sessionId"].as_str().unwrap_or_default();
        if self.frame_sessions.contains(session) {
            self.frame_command(message, method);
            return;
        }
        let Some(target_id) = self.sessions.get(session).cloned() else {
            self.refuse(message, "Session with given id not found");
            return;
        };
        let Some(target) = self.targets.get(&target_id) else {
            self.refuse(message, "Session with given id not found");
            return;
        };
        let frame = json!({"id": target.frame, "loaderId": target.loader, "url": target.url});
        let entry = json!({"id": 1, "url": target.url, "title": target.title});
        let title = target.title.clone();
        let context = target.context.clone();
        let popup = target.opener.is_some();
        let top = target.frame.clone();
        if self.scenario == Scenario::Activity
            && self.activity(message, method, session, &target_id)
        {
            return;
        }
        match method {
            "Page.navigate" if self.scenario == Scenario::Proxied => {
                self.proxied_navigation(message, &target_id);
            }
            "Page.enable" => {
                let message = message.clone();
                let session = session.to_owned();
                let enable = move |chrome: &mut Self| {
                    chrome.enabled.insert(session);
                    chrome.answer(&message, json!({}));
                };
                if popup && self.scenario == Scenario::PopupSetupStalls {
                    self.later(POPUP_SETUP_STALL, enable);
                } else {
                    enable(self);
                }
            }
            "Runtime.runIfWaitingForDebugger" => {
                self.answer(message, json!({}));
                if self.scenario == Scenario::PopupSetupStalls && self.created == 1 {
                    self.create(context, Some(target_id));
                }
            }
            "Page.getFrameTree" if self.scenario.framed() => {
                let same = json!({"frame": {"id": SAME_FRAME, "parentId": top, "loaderId": "LS", "url": "http://same.test/"}});
                self.answer(
                    message,
                    json!({"frameTree": {"frame": frame, "childFrames": [same]}}),
                );
            }
            "Page.getFrameTree" => self.answer(message, json!({"frameTree": {"frame": frame}})),
            "Target.setAutoAttach" if self.scenario.framed() => {
                self.answer(message, json!({}));
                self.attach_remote(session, &target_id);
            }
            "Page.createIsolatedWorld" if self.scenario.scripted_world() => {
                self.create_world(message, session, &[&top, SAME_FRAME]);
            }
            "DOM.getFrameOwner" if self.scenario.framed() => {
                let remote = format!("{session}-remote");
                self.frame_owner(message, &remote);
            }
            "DOM.resolveNode" if self.scenario.framed() => self.resolve_node(message),
            "Runtime.callFunctionOn" if self.scenario.scripted_world() => {
                let session = session.to_owned();
                self.call_function(message, &session);
            }
            "Page.getLayoutMetrics" if self.scenario.view_and_input() => {
                let metrics = if self.scenario == Scenario::ViewScale2 {
                    json!({
                        "layoutViewport": {
                            "pageX": 24,
                            "pageY": 680,
                            "clientWidth": 2560,
                            "clientHeight": 1600,
                        },
                        "cssLayoutViewport": {
                            "pageX": 12,
                            "pageY": 340,
                            "clientWidth": 1280,
                            "clientHeight": 800,
                        },
                        "cssVisualViewport": {
                            "pageX": 20.0,
                            "pageY": 400.0,
                            "clientWidth": 640.0,
                            "clientHeight": 400.0,
                            "scale": 2.0,
                        }
                    })
                } else {
                    json!({
                        "layoutViewport": {
                            "pageX": 12,
                            "pageY": 340,
                            "clientWidth": 1280,
                            "clientHeight": 800,
                        },
                        "cssLayoutViewport": {
                            "pageX": 12,
                            "pageY": 340,
                            "clientWidth": 1280,
                            "clientHeight": 800,
                        },
                        "cssVisualViewport": {
                            "pageX": 12.0,
                            "pageY": 340.0,
                            "clientWidth": 1280.0,
                            "clientHeight": 800.0,
                            "scale": 1.0,
                        }
                    })
                };
                self.answer(message, metrics);
            }
            "Page.captureScreenshot" if self.scenario.view_and_input() => {
                self.answer(message, json!({"data": TINY_PNG_BASE64}));
            }
            "Page.getNavigationHistory" => {
                if self.scenario == Scenario::FrameRequest {
                    self.attach_frame(&target_id);
                }
                self.answer(message, json!({"currentIndex": 0, "entries": [entry]}));
            }
            "Runtime.evaluate" => {
                self.answer(
                    message,
                    json!({"result": {"type": "string", "value": title}}),
                );
            }
            "Page.reload" => self.reload(message, &target_id),
            "Page.stopLoading" => {
                self.stale_reload = None;
                self.answer(message, json!({}));
            }
            _ => self.answer(message, json!({})),
        }
    }

    fn command(&mut self, message: &Value) {
        if self.scenario == Scenario::Silent {
            return;
        }
        let method = message["method"].as_str().unwrap_or_default().to_owned();
        if message.get("sessionId").is_some() {
            self.page_command(message, &method);
        } else {
            let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
            self.browser_command(message, &method, &params);
        }
    }
}

fn window_of(target_id: &str) -> i64 {
    target_id
        .strip_prefix('T')
        .and_then(|number| number.parse().ok())
        .unwrap_or_default()
}

struct Wire {
    output: AsyncMutex<Stdout>,
    chrome: Mutex<Chrome>,
}

struct Taken {
    outbox: Vec<Value>,
    deferred: Vec<(Duration, Deferred)>,
    closing: bool,
}

impl Wire {
    fn take(&self, run: impl FnOnce(&mut Chrome)) -> Taken {
        let mut chrome = lock(&self.chrome);
        run(&mut chrome);
        Taken {
            outbox: std::mem::take(&mut chrome.outbox),
            deferred: std::mem::take(&mut chrome.deferred),
            closing: chrome.closing,
        }
    }

    async fn write(&self, outbox: Vec<Value>) -> bool {
        let mut output = self.output.lock().await;
        for message in outbox {
            let mut bytes = message.to_string().into_bytes();
            bytes.push(0);
            if output.write_all(&bytes).await.is_err() {
                return false;
            }
        }
        output.flush().await.is_ok()
    }
}

fn schedule(wire: &Arc<Wire>, deferred: Vec<(Duration, Deferred)>) {
    for (after, action) in deferred {
        let wire = Arc::clone(wire);
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            let taken = wire.take(action);
            if wire.write(taken.outbox).await {
                schedule(&wire, taken.deferred);
            }
        });
    }
}

async fn deliver(wire: &Arc<Wire>, run: impl FnOnce(&mut Chrome)) -> bool {
    let taken = wire.take(run);
    let written = wire.write(taken.outbox).await;
    schedule(wire, taken.deferred);
    written && !taken.closing
}

async fn run(chrome: Chrome, mut log: File) -> Result<(), String> {
    let lingers = chrome.scenario == Scenario::Lingers;
    let wire = Arc::new(Wire {
        output: AsyncMutex::new(tokio::io::stdout()),
        chrome: Mutex::new(chrome),
    });
    let mut input = tokio::io::stdin();
    let mut buffered = Vec::new();
    loop {
        let read = input
            .read_buf(&mut buffered)
            .await
            .map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        while let Some(end) = buffered.iter().position(|&byte| byte == 0) {
            let frame: Vec<u8> = buffered.drain(..=end).collect();
            let message: Value = serde_json::from_slice(frame.get(..end).unwrap_or_default())
                .map_err(|error| error.to_string())?;
            let logged = json!({
                "method": message["method"],
                "params": message.get("params").cloned().unwrap_or_else(|| json!({})),
                "sessionId": message.get("sessionId").cloned().unwrap_or_default(),
            });
            writeln!(log, "{logged}").map_err(|error| error.to_string())?;
            if !deliver(&wire, |chrome| chrome.command(&message)).await {
                return Ok(());
            }
        }
    }
    if lingers {
        std::future::pending::<()>().await;
    }
    Ok(())
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [pinned, scenario, log_path, flags @ ..] = arguments.as_slice() else {
        eprintln!("usage: betake-scripted-chrome PINNED SCENARIO LOG [FLAG...]");
        return ExitCode::FAILURE;
    };
    let proxy = flags
        .iter()
        .find_map(|flag| flag.strip_prefix(PROXY_FLAG))
        .and_then(|address| address.parse().ok());
    let Some(scenario) = Scenario::named(scenario) else {
        eprintln!("betake-scripted-chrome: unknown scenario {scenario}");
        return ExitCode::FAILURE;
    };
    let log = match OpenOptions::new().create(true).append(true).open(log_path) {
        Ok(log) => log,
        Err(error) => {
            eprintln!("betake-scripted-chrome: {log_path}: {error}");
            return ExitCode::FAILURE;
        }
    };
    let chrome = Chrome {
        pinned: pinned.clone(),
        scenario,
        targets: BTreeMap::new(),
        sessions: HashMap::new(),
        frame_sessions: HashSet::new(),
        enabled: HashSet::new(),
        contexts: 0,
        created: 0,
        loaders: 0,
        closes: 0,
        reloads: 0,
        stale_reload: None,
        worlds: HashMap::new(),
        generations: HashMap::new(),
        outbox: Vec::new(),
        deferred: Vec::new(),
        closing: false,
        windows: HashMap::new(),
        download_path: None,
        stale_clicks: false,
        proxy,
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("betake-scripted-chrome: {error}");
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(run(chrome, log));
    runtime.shutdown_background();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("betake-scripted-chrome: {error}");
            ExitCode::FAILURE
        }
    }
}
