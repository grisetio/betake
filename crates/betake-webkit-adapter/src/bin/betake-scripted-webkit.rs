use std::collections::{BTreeMap, HashMap};
use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::process::ExitCode;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, Stdout};
use tokio::sync::Mutex as AsyncMutex;

const TINY_PNG_DATA_URL: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
const INSTALL_OPENING: &str = "() => {\n  if (typeof globalThis.betakePage";
const VIEWPORT_OPENING: &str = "() => [innerWidth, innerHeight";
const CHOOSE_CALL: &str = "element.click();";
const COLLECT_OWNERS_MARKER: &str = "querySelectorAll('iframe, frame')";
const CHILD_FRAME: &str = "child-frame";
const SAVED_DOWNLOAD: &[u8] = b"%PDF-webkit";
const LARGE_BYTES: usize = betake_core::downloads::DOWNLOAD_MAX_BYTES + 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scenario {
    Plain,
    Lingers,
    Frames,
    ViewAndInput,
    Activity,
}

impl Scenario {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "plain" => Self::Plain,
            "lingers" => Self::Lingers,
            "frames" => Self::Frames,
            "view-and-input" => Self::ViewAndInput,
            "activity" => Self::Activity,
            _ => return None,
        })
    }
}

struct PageInfo {
    context: String,
    active_target: String,
    provisional_target: Option<String>,
    frame: String,
    loader: String,
    url: String,
    title: String,
    history: Vec<(String, String)>,
    history_index: usize,
    viewport: (i64, i64),
    device_scale: f64,
    scroll_y: f64,
}

struct WorldInfo {
    target: String,
    frame: String,
    installed: bool,
}

struct FakeWebKit {
    scenario: Scenario,
    contexts: u64,
    pages_seq: u64,
    targets_seq: u64,
    loaders_seq: u64,
    worlds_seq: i64,
    pages: BTreeMap<String, PageInfo>,
    worlds: HashMap<i64, WorldInfo>,
    globals: HashMap<String, i64>,
    paused_targets: HashMap<String, Vec<(String, Value)>>,
    outbox: Vec<Value>,
    delayed: Vec<(std::time::Duration, Vec<Value>)>,
    download_path: Option<String>,
    stale_clicks: bool,
    stall_snapshot: bool,
    dialog_open: bool,
    closing: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn reply_to(message: &Value, outcome: (&str, Value)) -> Value {
    let mut reply = Map::new();
    reply.insert("id".to_owned(), message["id"].clone());
    reply.insert(outcome.0.to_owned(), outcome.1);
    if let Some(proxy_id) = message.get("pageProxyId") {
        reply.insert("pageProxyId".to_owned(), proxy_id.clone());
    }
    Value::Object(reply)
}

impl FakeWebKit {
    fn new(scenario: Scenario) -> Self {
        Self {
            scenario,
            contexts: 0,
            pages_seq: 0,
            targets_seq: 0,
            loaders_seq: 0,
            worlds_seq: 0,
            pages: BTreeMap::new(),
            worlds: HashMap::new(),
            globals: HashMap::new(),
            paused_targets: HashMap::new(),
            outbox: Vec::new(),
            delayed: Vec::new(),
            download_path: None,
            stale_clicks: false,
            stall_snapshot: false,
            dialog_open: false,
            closing: false,
        }
    }

    fn emit_browser(&mut self, method: &str, params: Value) {
        self.outbox
            .push(json!({"method": method, "params": params}));
    }

    fn emit_proxy(&mut self, proxy_id: &str, method: &str, params: Value) {
        self.outbox.push(json!({
            "method": method,
            "pageProxyId": proxy_id,
            "params": params,
        }));
    }

    fn emit_target(&mut self, proxy_id: &str, target_id: &str, method: &str, params: Value) {
        let inner = json!({"method": method, "params": params}).to_string();
        self.emit_proxy(
            proxy_id,
            "Target.dispatchMessageFromTarget",
            json!({"targetId": target_id, "message": inner}),
        );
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

    fn answer_inner(&mut self, proxy_id: &str, target_id: &str, inner_id: &Value, result: Value) {
        let inner = json!({"id": inner_id, "result": result}).to_string();
        self.emit_proxy(
            proxy_id,
            "Target.dispatchMessageFromTarget",
            json!({"targetId": target_id, "message": inner}),
        );
    }

    fn refuse_inner(&mut self, proxy_id: &str, target_id: &str, inner_id: &Value, text: &str) {
        let inner = json!({"id": inner_id, "error": {"code": -32000, "message": text}}).to_string();
        self.emit_proxy(
            proxy_id,
            "Target.dispatchMessageFromTarget",
            json!({"targetId": target_id, "message": inner}),
        );
    }

    fn create_world(&mut self, proxy_id: &str, target_id: &str, frame_id: &str) -> i64 {
        self.worlds_seq += 1;
        let id = self.worlds_seq;
        self.worlds.insert(
            id,
            WorldInfo {
                target: target_id.to_owned(),
                frame: frame_id.to_owned(),
                installed: false,
            },
        );
        self.emit_target(
            proxy_id,
            target_id,
            "Runtime.executionContextCreated",
            json!({
                "context": {
                    "id": id,
                    "type": "user",
                    "name": "betake",
                    "frameId": frame_id,
                }
            }),
        );
        id
    }

    fn create_page(&mut self, context: String, opener: Option<String>) -> String {
        self.pages_seq += 1;
        let page_num = self.pages_seq;
        let proxy_id = format!("P{page_num}");
        self.targets_seq += 1;
        let target_id = format!("T{}", self.targets_seq);
        let frame_id = format!("F{page_num}");
        let loader_id = format!("L{page_num}-0");
        self.pages.insert(
            proxy_id.clone(),
            PageInfo {
                context: context.clone(),
                active_target: target_id.clone(),
                provisional_target: None,
                frame: frame_id,
                loader: loader_id,
                url: "about:blank".to_owned(),
                title: String::new(),
                history: vec![("about:blank".to_owned(), String::new())],
                history_index: 0,
                viewport: (1280, 800),
                device_scale: 1.0,
                scroll_y: 0.0,
            },
        );
        let mut created = json!({
            "browserContextId": context,
            "pageProxyId": proxy_id,
        });
        if let Some(opener) = opener {
            created["openerId"] = json!(opener);
            self.paused_targets.insert(target_id.clone(), Vec::new());
        }
        self.emit_browser("Playwright.pageProxyCreated", created);
        self.emit_proxy(
            &proxy_id,
            "Target.targetCreated",
            json!({
                "targetInfo": {
                    "targetId": target_id,
                    "type": "page",
                    "isProvisional": false,
                    "isPaused": true,
                }
            }),
        );
        proxy_id
    }

    fn handle(&mut self, message: &Value) {
        let method = message["method"].as_str().unwrap_or_default();
        let params = &message["params"];
        match message["pageProxyId"].as_str() {
            None => self.handle_browser(message, method, params),
            Some(proxy_id) => self.handle_proxy(message, proxy_id, method, params),
        }
    }

    fn handle_browser(&mut self, message: &Value, method: &str, params: &Value) {
        match method {
            "Playwright.enable" => self.answer(message, json!({})),
            "Playwright.getInfo" => self.answer(message, json!({"os": "Linux"})),
            "Playwright.createContext" => {
                self.contexts += 1;
                let ctx = format!("C{}", self.contexts);
                self.answer(message, json!({"browserContextId": ctx}));
            }
            "Playwright.deleteContext" => {
                let ctx = params["browserContextId"].as_str().unwrap_or_default();
                let doomed: Vec<String> = self
                    .pages
                    .iter()
                    .filter(|(_, page)| page.context == ctx)
                    .map(|(proxy_id, _)| proxy_id.clone())
                    .collect();
                for proxy_id in doomed {
                    self.pages.remove(&proxy_id);
                    self.emit_browser(
                        "Playwright.pageProxyDestroyed",
                        json!({"pageProxyId": proxy_id}),
                    );
                }
                self.answer(message, json!({}));
            }
            "Playwright.createPage" => {
                let ctx = params["browserContextId"]
                    .as_str()
                    .unwrap_or("default")
                    .to_owned();
                let proxy_id = self.create_page(ctx, None);
                self.answer(message, json!({"pageProxyId": proxy_id}));
            }
            "Playwright.closePage" => {
                let proxy_id = params["pageProxyId"].as_str().unwrap_or_default();
                if self.pages.remove(proxy_id).is_some() {
                    self.answer(message, json!({}));
                    self.emit_browser(
                        "Playwright.pageProxyDestroyed",
                        json!({"pageProxyId": proxy_id}),
                    );
                } else {
                    self.refuse(message, "Page closed");
                }
            }
            "Playwright.setDownloadBehavior" => {
                self.download_path = params["downloadPath"].as_str().map(str::to_owned);
                self.answer(message, json!({}));
            }
            "Playwright.grantFileReadAccess" | "Playwright.cancelDownload" => {
                self.answer(message, json!({}));
            }
            "Playwright.navigate" => {
                let proxy_id = params["pageProxyId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                let url = params["url"].as_str().unwrap_or_default().to_owned();
                self.handle_navigate(message, &proxy_id, &url);
            }
            "Playwright.close" => {
                self.answer(message, json!({}));
                self.closing = self.scenario != Scenario::Lingers;
            }
            _ => self.answer(message, json!({})),
        }
    }

    fn handle_navigate(&mut self, message: &Value, proxy_id: &str, url: &str) {
        let Some(page) = self.pages.get(proxy_id) else {
            self.refuse(message, "Page closed");
            return;
        };
        let frame = page.frame.clone();
        let active_target = page.active_target.clone();
        let context = page.context.clone();

        if let Some(fragment) = url.strip_prefix("about:blank#") {
            self.answer(message, json!({}));
            match fragment {
                "confirm" => {
                    self.dialog_open = true;
                    self.emit_proxy(
                        proxy_id,
                        "Dialog.javascriptDialogOpening",
                        json!({"type": "confirm", "message": "Proceed?"}),
                    );
                }
                "prompt" => {
                    self.dialog_open = true;
                    self.emit_proxy(
                        proxy_id,
                        "Dialog.javascriptDialogOpening",
                        json!({"type": "prompt", "message": "Name?", "defaultPrompt": "Ada"}),
                    );
                }
                "post-load-dialog" => {
                    self.loaders_seq += 1;
                    let loader_id = format!("L{}", self.loaders_seq);
                    if let Some(page) = self.pages.get_mut(proxy_id) {
                        page.loader.clone_from(&loader_id);
                        page.url = url.to_owned();
                    }
                    self.emit_target(
                        proxy_id,
                        &active_target,
                        "Page.frameNavigated",
                        json!({
                            "frame": {
                                "id": frame,
                                "loaderId": loader_id,
                                "url": url,
                                "securityOrigin": "http://127.0.0.1",
                                "mimeType": "text/html",
                            }
                        }),
                    );
                    self.emit_target(
                        proxy_id,
                        &active_target,
                        "Page.domContentEventFired",
                        json!({"timestamp": 5.0, "frameId": frame}),
                    );
                    self.emit_target(
                        proxy_id,
                        &active_target,
                        "Page.loadEventFired",
                        json!({"timestamp": 5.0, "frameId": frame}),
                    );
                    self.dialog_open = true;
                    self.emit_proxy(
                        proxy_id,
                        "Dialog.javascriptDialogOpening",
                        json!({"type": "confirm", "message": "After load?"}),
                    );
                }
                "stall-snapshot" => self.stall_snapshot = true,
                "stale-click" => self.stale_clicks = true,
                "popup" => {
                    self.create_page(context, Some(proxy_id.to_owned()));
                }
                "delayed-download" => {
                    if let Some(path) = &self.download_path {
                        drop(std::fs::write(format!("{path}/D3"), SAVED_DOWNLOAD));
                    }
                    self.emit_browser(
                        "Playwright.downloadCreated",
                        json!({"pageProxyId": proxy_id, "frameId": frame, "uuid": "D3", "url": url}),
                    );
                    self.delayed.push((
                        std::time::Duration::from_millis(150),
                        vec![
                            json!({
                                "method": "Playwright.downloadFilenameSuggested",
                                "params": {"uuid": "D3", "suggestedFilename": "Delayed.pdf"},
                            }),
                            json!({
                                "method": "Playwright.downloadFinished",
                                "params": {"uuid": "D3", "error": ""},
                            }),
                        ],
                    ));
                }
                "download" => {
                    if let Some(path) = &self.download_path {
                        drop(std::fs::write(format!("{path}/D1"), SAVED_DOWNLOAD));
                    }
                    self.emit_browser(
                        "Playwright.downloadCreated",
                        json!({"pageProxyId": proxy_id, "frameId": frame, "uuid": "D1", "url": url}),
                    );
                    self.emit_browser(
                        "Playwright.downloadFilenameSuggested",
                        json!({"uuid": "D1", "suggestedFilename": "Q3 report.pdf"}),
                    );
                    self.emit_browser(
                        "Playwright.downloadFinished",
                        json!({"uuid": "D1", "error": ""}),
                    );
                }
                "large-download" => {
                    if let Some(path) = &self.download_path {
                        drop(std::fs::write(format!("{path}/D2"), vec![0u8; LARGE_BYTES]));
                    }
                    self.emit_browser(
                        "Playwright.downloadCreated",
                        json!({"pageProxyId": proxy_id, "frameId": frame, "uuid": "D2", "url": url}),
                    );
                    self.emit_browser(
                        "Playwright.downloadFilenameSuggested",
                        json!({"uuid": "D2", "suggestedFilename": "big.bin"}),
                    );
                    self.emit_browser(
                        "Playwright.downloadFinished",
                        json!({"uuid": "D2", "error": ""}),
                    );
                }
                _ => {
                    if let Some(page) = self.pages.get_mut(proxy_id) {
                        page.url = url.to_owned();
                    }
                    self.emit_target(
                        proxy_id,
                        &active_target,
                        "Page.navigatedWithinDocument",
                        json!({"frameId": frame, "url": url}),
                    );
                }
            }
            return;
        }

        self.loaders_seq += 1;
        let loader_id = format!("L{}", self.loaders_seq);

        if url.contains("refused.invalid") {
            self.answer(message, json!({"loaderId": loader_id}));
            self.emit_browser(
                "Playwright.provisionalLoadFailed",
                json!({
                    "pageProxyId": proxy_id,
                    "loaderId": loader_id,
                    "error": "Could not connect to 127.0.0.1: Connection refused",
                }),
            );
            return;
        }

        if url.contains("cross-site.test") {
            self.targets_seq += 1;
            let new_target = format!("T{}", self.targets_seq);
            let title = "Swapped Origin".to_owned();
            if let Some(page) = self.pages.get_mut(proxy_id) {
                page.provisional_target = Some(new_target.clone());
                page.loader.clone_from(&loader_id);
                page.url = url.to_owned();
                page.title = title;
                let next_idx = page.history_index + 1;
                page.history.truncate(next_idx);
                page.history.push((url.to_owned(), page.title.clone()));
                page.history_index = next_idx;
            }
            self.emit_proxy(
                proxy_id,
                "Target.targetCreated",
                json!({
                    "targetInfo": {
                        "targetId": new_target,
                        "type": "page",
                        "isProvisional": true,
                        "isPaused": true,
                    }
                }),
            );
            self.answer(message, json!({"loaderId": loader_id}));
            return;
        }

        let (mime_type, title) = if url.ends_with(".json") {
            ("application/json", "JSON".to_owned())
        } else {
            ("text/html", format!("Title for {url}"))
        };
        if let Some(page) = self.pages.get_mut(proxy_id) {
            page.loader.clone_from(&loader_id);
            page.url = url.to_owned();
            page.title.clone_from(&title);
            let next_idx = page.history_index + 1;
            page.history.truncate(next_idx);
            page.history.push((url.to_owned(), title));
            page.history_index = next_idx;
        }
        self.answer(message, json!({"loaderId": loader_id}));
        let req_id = format!("R-{}", self.loaders_seq);
        self.emit_target(
            proxy_id,
            &active_target,
            "Network.requestWillBeSent",
            json!({
                "requestId": req_id,
                "frameId": frame,
                "loaderId": loader_id,
                "documentURL": url,
                "request": {"url": url, "method": "GET", "headers": {}},
                "timestamp": 1.0,
                "walltime": 1.0,
                "initiator": {"type": "other"},
                "type": "Document",
            }),
        );
        self.emit_target(
            proxy_id,
            &active_target,
            "Network.responseReceived",
            json!({
                "requestId": req_id,
                "frameId": frame,
                "loaderId": loader_id,
                "timestamp": 1.0,
                "type": "Document",
                "response": {
                    "url": url,
                    "status": 200,
                    "statusText": "OK",
                    "headers": {"Content-Type": mime_type, "Content-Length": "13"},
                    "mimeType": mime_type,
                    "source": "network",
                },
            }),
        );
        self.emit_target(
            proxy_id,
            &active_target,
            "Network.loadingFinished",
            json!({"requestId": req_id, "timestamp": 1.0}),
        );
        let picture = format!("{req_id}-picture");
        self.emit_target(
            proxy_id,
            &active_target,
            "Network.requestWillBeSent",
            json!({
                "requestId": picture,
                "frameId": frame,
                "loaderId": loader_id,
                "documentURL": url,
                "request": {"url": format!("{url}/picture.png"), "method": "GET", "headers": {}},
                "timestamp": 1.0,
                "walltime": 1.0,
                "initiator": {"type": "other"},
                "type": "Image",
            }),
        );
        self.emit_target(
            proxy_id,
            &active_target,
            "Network.loadingFinished",
            json!({"requestId": picture, "timestamp": 1.0}),
        );
        self.emit_target(
            proxy_id,
            &active_target,
            "Page.frameNavigated",
            json!({
                "frame": {
                    "id": frame,
                    "loaderId": loader_id,
                    "url": url,
                    "securityOrigin": "http://127.0.0.1",
                    "mimeType": mime_type,
                }
            }),
        );
        self.create_world(proxy_id, &active_target, &frame);
        self.emit_target(
            proxy_id,
            &active_target,
            "Page.domContentEventFired",
            json!({"timestamp": 1.0, "frameId": frame}),
        );
        self.emit_target(
            proxy_id,
            &active_target,
            "Page.loadEventFired",
            json!({"timestamp": 1.0, "frameId": frame}),
        );
    }

    fn handle_proxy(&mut self, message: &Value, proxy_id: &str, method: &str, params: &Value) {
        match method {
            "Target.resume" => {
                let target_id = params["targetId"].as_str().unwrap_or_default().to_owned();
                self.answer(message, json!({}));
                if let Some(queued) = self.paused_targets.remove(&target_id) {
                    for (queued_proxy, inner) in queued {
                        self.handle_target(&queued_proxy, &target_id, &inner);
                    }
                }
                let swapped = self.pages.get_mut(proxy_id).and_then(|page| {
                    if page.provisional_target.as_deref() == Some(target_id.as_str()) {
                        let old = std::mem::replace(&mut page.active_target, target_id.clone());
                        page.provisional_target = None;
                        let new_frame = format!("F-swap-{}", self.targets_seq);
                        page.frame.clone_from(&new_frame);
                        Some((old, new_frame, page.loader.clone(), page.url.clone()))
                    } else {
                        None
                    }
                });
                if let Some((old_target, frame, loader, url)) = swapped {
                    let mime_type = if url.ends_with(".json") {
                        "application/json"
                    } else {
                        "text/html"
                    };
                    let req_id = format!("R-swap-{}", self.loaders_seq);
                    self.emit_target(
                        proxy_id,
                        &target_id,
                        "Network.requestWillBeSent",
                        json!({
                            "requestId": req_id,
                            "frameId": frame,
                            "loaderId": loader,
                            "documentURL": url,
                            "request": {"url": url, "method": "GET", "headers": {}},
                            "timestamp": 2.0,
                            "walltime": 2.0,
                            "initiator": {"type": "other"},
                            "type": "Document",
                        }),
                    );
                    self.emit_target(
                        proxy_id,
                        &target_id,
                        "Network.responseReceived",
                        json!({
                            "requestId": req_id,
                            "frameId": frame,
                            "loaderId": loader,
                            "timestamp": 2.0,
                            "type": "Document",
                            "response": {
                                "url": url,
                                "status": 200,
                                "statusText": "OK",
                                "headers": {"Content-Type": mime_type, "Content-Length": "13"},
                                "mimeType": mime_type,
                                "source": "network",
                            },
                        }),
                    );
                    self.emit_target(
                        proxy_id,
                        &target_id,
                        "Network.loadingFinished",
                        json!({"requestId": req_id, "timestamp": 2.0}),
                    );
                    self.dialog_open = false;
                    self.emit_proxy(
                        proxy_id,
                        "Target.didCommitProvisionalTarget",
                        json!({"oldTargetId": old_target, "newTargetId": target_id}),
                    );
                    self.emit_proxy(
                        proxy_id,
                        "Target.targetDestroyed",
                        json!({"targetId": old_target, "crashed": false}),
                    );
                    self.emit_target(
                        proxy_id,
                        &target_id,
                        "Page.frameNavigated",
                        json!({
                            "frame": {
                                "id": frame,
                                "loaderId": loader,
                                "url": url,
                                "securityOrigin": "http://cross-site.test",
                                "mimeType": mime_type,
                            }
                        }),
                    );
                    self.create_world(proxy_id, &target_id, &frame);
                    self.emit_target(
                        proxy_id,
                        &target_id,
                        "Page.domContentEventFired",
                        json!({"timestamp": 2.0, "frameId": frame}),
                    );
                    self.emit_target(
                        proxy_id,
                        &target_id,
                        "Page.loadEventFired",
                        json!({"timestamp": 2.0, "frameId": frame}),
                    );
                }
            }
            "Target.sendMessageToTarget" => {
                let target_id = params["targetId"].as_str().unwrap_or_default().to_owned();
                let inner_str = params["message"].as_str().unwrap_or_default();
                let Ok(inner) = serde_json::from_str::<Value>(inner_str) else {
                    self.refuse(message, "invalid inner message");
                    return;
                };
                self.answer(message, json!({}));
                if let Some(queued) = self.paused_targets.get_mut(&target_id) {
                    queued.push((proxy_id.to_owned(), inner));
                } else {
                    self.handle_target(proxy_id, &target_id, &inner);
                }
            }
            "Emulation.setDeviceMetricsOverride" => {
                if let Some(page) = self.pages.get_mut(proxy_id) {
                    if let (Some(w), Some(h)) =
                        (params["width"].as_i64(), params["height"].as_i64())
                    {
                        page.viewport = (w, h);
                    }
                    if let Some(scale) = params["deviceScaleFactor"].as_f64() {
                        page.device_scale = scale;
                    }
                }
                self.answer(message, json!({}));
            }
            "Input.dispatchWheelEvent" => {
                if let Some(page) = self.pages.get_mut(proxy_id)
                    && let Some(dy) = params["deltaY"].as_f64()
                {
                    page.scroll_y = (page.scroll_y + dy).clamp(0.0, 1000.0);
                }
                self.answer(message, json!({}));
            }
            "Dialog.handleJavaScriptDialog" => {
                self.dialog_open = false;
                self.answer(message, json!({}));
            }
            "Emulation.setActiveAndFocused"
            | "Dialog.enable"
            | "Input.dispatchMouseEvent"
            | "Input.dispatchKeyEvent" => {
                self.answer(message, json!({}));
            }
            _ => self.answer(message, json!({})),
        }
    }

    fn handle_target(&mut self, proxy_id: &str, target_id: &str, inner: &Value) {
        let inner_id = &inner["id"];
        let method = inner["method"].as_str().unwrap_or_default();
        let params = &inner["params"];
        match method {
            "Page.enable"
            | "Runtime.enable"
            | "Network.enable"
            | "Page.setInterceptFileChooserDialog"
            | "Page.setScreenSizeOverride"
            | "Page.insertText"
            | "DOM.setInputFiles"
            | "Runtime.releaseObject"
            | "Runtime.releaseObjectGroup" => {
                self.answer_inner(proxy_id, target_id, inner_id, json!({}));
            }
            "Page.createUserWorld" => {
                let frames: Vec<String> = self
                    .pages
                    .get(proxy_id)
                    .map(|page| {
                        let mut list = vec![page.frame.clone()];
                        if self.scenario == Scenario::Frames {
                            list.push(CHILD_FRAME.to_owned());
                        }
                        list
                    })
                    .unwrap_or_default();
                for frame in frames {
                    self.create_world(proxy_id, target_id, &frame);
                }
                self.answer_inner(proxy_id, target_id, inner_id, json!({}));
            }
            "Page.getResourceTree" => {
                if self.dialog_open {
                    return;
                }
                let Some(page) = self.pages.get(proxy_id) else {
                    self.refuse_inner(proxy_id, target_id, inner_id, "Target closed");
                    return;
                };
                let mut tree = json!({
                    "frame": {
                        "id": page.frame,
                        "loaderId": page.loader,
                        "url": page.url,
                        "securityOrigin": "http://127.0.0.1",
                        "mimeType": "text/html",
                    },
                    "resources": [],
                });
                if self.scenario == Scenario::Frames {
                    tree["childFrames"] = json!([
                        {
                            "frame": {
                                "id": CHILD_FRAME,
                                "parentId": page.frame,
                                "loaderId": "L-child",
                                "url": "http://child.test/",
                                "securityOrigin": "http://child.test",
                                "mimeType": "text/html",
                            },
                            "resources": [],
                        }
                    ]);
                }
                self.answer_inner(proxy_id, target_id, inner_id, json!({"frameTree": tree}));
            }
            "Page.reload" => {
                self.answer_inner(proxy_id, target_id, inner_id, json!({}));
                self.loaders_seq += 1;
                let loader = format!("L{}", self.loaders_seq);
                if let Some(page) = self.pages.get_mut(proxy_id) {
                    page.loader.clone_from(&loader);
                    page.title = format!("Reloaded {}", self.loaders_seq);
                    let frame = page.frame.clone();
                    let url = page.url.clone();
                    self.emit_target(
                        proxy_id,
                        target_id,
                        "Page.frameNavigated",
                        json!({
                            "frame": {
                                "id": frame,
                                "loaderId": loader,
                                "url": url,
                                "securityOrigin": "http://127.0.0.1",
                                "mimeType": "text/html",
                            }
                        }),
                    );
                    self.create_world(proxy_id, target_id, &frame);
                    if self.scenario == Scenario::Frames {
                        self.create_world(proxy_id, target_id, CHILD_FRAME);
                    }
                    self.emit_target(
                        proxy_id,
                        target_id,
                        "Page.domContentEventFired",
                        json!({"timestamp": 3.0, "frameId": frame}),
                    );
                    self.emit_target(
                        proxy_id,
                        target_id,
                        "Page.loadEventFired",
                        json!({"timestamp": 3.0, "frameId": frame}),
                    );
                }
            }
            "Page.goBack" | "Page.goForward" => {
                let delta: isize = if method == "Page.goBack" { -1 } else { 1 };
                let target_entry = self.pages.get_mut(proxy_id).and_then(|page| {
                    let next = page.history_index.checked_add_signed(delta)?;
                    let (url, title) = page.history.get(next)?.clone();
                    page.history_index = next;
                    page.url.clone_from(&url);
                    page.title = title;
                    Some((page.frame.clone(), url))
                });
                let Some((frame, url)) = target_entry else {
                    self.refuse_inner(proxy_id, target_id, inner_id, "Cannot navigate history");
                    return;
                };
                self.loaders_seq += 1;
                let loader = format!("L{}", self.loaders_seq);
                if let Some(page) = self.pages.get_mut(proxy_id) {
                    page.loader.clone_from(&loader);
                }
                self.answer_inner(proxy_id, target_id, inner_id, json!({}));
                self.emit_target(
                    proxy_id,
                    target_id,
                    "Page.frameNavigated",
                    json!({
                        "frame": {
                            "id": frame,
                            "loaderId": loader,
                            "url": url,
                            "securityOrigin": "http://127.0.0.1",
                            "mimeType": "text/html",
                        }
                    }),
                );
                self.emit_target(
                    proxy_id,
                    target_id,
                    "Page.domContentEventFired",
                    json!({"timestamp": 4.0, "frameId": frame}),
                );
                self.emit_target(
                    proxy_id,
                    target_id,
                    "Page.loadEventFired",
                    json!({"timestamp": 4.0, "frameId": frame}),
                );
            }
            "Page.snapshotRect" => {
                if self.stall_snapshot {
                    let inner = json!({"id": inner_id, "result": {"dataURL": TINY_PNG_DATA_URL}});
                    self.delayed.push((
                        std::time::Duration::from_secs(10),
                        vec![json!({
                            "method": "Target.dispatchMessageFromTarget",
                            "pageProxyId": proxy_id,
                            "params": {"targetId": target_id, "message": inner.to_string()},
                        })],
                    ));
                } else {
                    self.answer_inner(
                        proxy_id,
                        target_id,
                        inner_id,
                        json!({"dataURL": TINY_PNG_DATA_URL}),
                    );
                }
            }
            "Network.getResponseBody" => {
                self.answer_inner(
                    proxy_id,
                    target_id,
                    inner_id,
                    json!({"body": "{\"lab\": true}", "base64Encoded": false}),
                );
            }
            "Runtime.evaluate" => {
                let expr = params["expression"].as_str().unwrap_or_default();
                if expr == "document.title" {
                    if self.dialog_open {
                        return;
                    }
                    let title = self
                        .pages
                        .get(proxy_id)
                        .map(|page| page.title.clone())
                        .unwrap_or_default();
                    self.answer_inner(
                        proxy_id,
                        target_id,
                        inner_id,
                        json!({"result": {"type": "string", "value": title}}),
                    );
                } else if expr == "document.readyState" {
                    self.answer_inner(
                        proxy_id,
                        target_id,
                        inner_id,
                        json!({"result": {"type": "string", "value": "complete"}}),
                    );
                } else if expr == "globalThis" {
                    let context_id = params["contextId"].as_i64().unwrap_or_default();
                    if self.worlds.contains_key(&context_id) {
                        let global_id = format!("global-{context_id}");
                        self.globals.insert(global_id.clone(), context_id);
                        self.answer_inner(
                            proxy_id,
                            target_id,
                            inner_id,
                            json!({"result": {"type": "object", "objectId": global_id}}),
                        );
                    } else {
                        self.refuse_inner(
                            proxy_id,
                            target_id,
                            inner_id,
                            "Cannot find context with specified id",
                        );
                    }
                } else if expr.contains(COLLECT_OWNERS_MARKER) {
                    self.answer_inner(
                        proxy_id,
                        target_id,
                        inner_id,
                        json!({"result": {"type": "object", "objectId": "owners-arr"}}),
                    );
                } else {
                    self.answer_inner(
                        proxy_id,
                        target_id,
                        inner_id,
                        json!({"result": {"type": "undefined"}}),
                    );
                }
            }
            "Runtime.getProperties" => {
                if params["objectId"].as_str() == Some("owners-arr")
                    && self.scenario == Scenario::Frames
                {
                    self.answer_inner(
                        proxy_id,
                        target_id,
                        inner_id,
                        json!({
                            "properties": [
                                {
                                    "name": "0",
                                    "value": {"type": "object", "objectId": "iframe-owner-0"},
                                }
                            ]
                        }),
                    );
                } else {
                    self.answer_inner(proxy_id, target_id, inner_id, json!({"properties": []}));
                }
            }
            "DOM.describeNode" => {
                if params["objectId"].as_str() == Some("iframe-owner-0") {
                    self.answer_inner(
                        proxy_id,
                        target_id,
                        inner_id,
                        json!({"contentFrameId": CHILD_FRAME}),
                    );
                } else {
                    self.answer_inner(proxy_id, target_id, inner_id, json!({}));
                }
            }
            "Runtime.callFunctionOn" => {
                self.handle_call_function(proxy_id, target_id, inner_id, params);
            }
            _ => self.answer_inner(proxy_id, target_id, inner_id, json!({})),
        }
    }

    fn handle_call_function(
        &mut self,
        proxy_id: &str,
        target_id: &str,
        inner_id: &Value,
        params: &Value,
    ) {
        let object_id = params["objectId"].as_str().unwrap_or_default();
        let Some(&context_id) = self.globals.get(object_id) else {
            self.refuse_inner(
                proxy_id,
                target_id,
                inner_id,
                "Could not find object with given id",
            );
            return;
        };
        let Some(world) = self.worlds.get_mut(&context_id) else {
            self.refuse_inner(
                proxy_id,
                target_id,
                inner_id,
                "Cannot find context with specified id",
            );
            return;
        };
        if world.target != target_id {
            self.refuse_inner(
                proxy_id,
                target_id,
                inner_id,
                "Execution context was destroyed",
            );
            return;
        }
        let frame = world.frame.clone();
        let function = params["functionDeclaration"].as_str().unwrap_or_default();

        if function.starts_with(VIEWPORT_OPENING) {
            let (w, h) = self
                .pages
                .get(proxy_id)
                .map_or((1280, 800), |page| page.viewport);
            self.answer_inner(
                proxy_id,
                target_id,
                inner_id,
                json!({"result": {"type": "object", "value": [w, h, h]}}),
            );
            return;
        }

        let value = if function.starts_with(INSTALL_OPENING) {
            world.installed = true;
            json!({"installed": true})
        } else if !world.installed {
            json!({"missing": true})
        } else {
            let arg = &params["arguments"][0]["value"];
            let receiver = &arg["receiver"];
            let document = format!("doc-{context_id}");
            let stale = receiver
                .get("$document")
                .and_then(Value::as_str)
                .is_some_and(|wanted| wanted != document);
            if stale {
                json!({"stale": true})
            } else if function.contains("betakeLabInput.viewport()") {
                let (w, h) = self
                    .pages
                    .get(proxy_id)
                    .map_or((1280, 800), |page| page.viewport);
                json!({"value": {"clientWidth": w, "clientHeight": h, "scrollX": 12, "scrollY": 340}})
            } else if function.contains("betakeLabInput.actionable(") {
                let (w, h) = self
                    .pages
                    .get(proxy_id)
                    .map_or((1280, 800), |page| page.viewport);
                json!({"value": {"ready": true, "box": [40, 60, 120, 40], "view": {"clientWidth": w, "clientHeight": h, "scrollX": 12, "scrollY": 340}}})
            } else if function.contains("betakeLabInput.covering(")
                || function.contains("betakeLabInput.frameCovering(")
            {
                json!({"value": null})
            } else if function.contains("betakeLabInput.reveal(") {
                json!({"value": {"stranded": false}})
            } else if function.contains("betakeLabInput.choice(") {
                json!({
                    "value": {
                        "checkable": false,
                        "type": null,
                        "hidden": null,
                        "labelled": false,
                        "checked": null,
                        "focused": false,
                    }
                })
            } else if function.contains("betakeLabInput.typable(") {
                json!({"value": "line"})
            } else if function.contains("betakeLabInput.typingFocus(") {
                json!({"value": {"focused": true}})
            } else if function.contains("betakeLabInput.focusedElement()") {
                json!({"value": null})
            } else if function.contains("betakeLabInput.pageScrollPoint(") {
                json!({"value": {"point": [200, 200], "still": true, "same": false}})
            } else if function.contains("betakeLabInput.pageScrollState(") {
                let pos = self.pages.get(proxy_id).map_or(0.0, |page| page.scroll_y);
                json!({"value": [pos, 1000.0, 800.0]})
            } else if function.contains("betakeClickable") {
                json!({
                    "value": {
                        "found": [{"$element": "e2", "$document": document}],
                        "described": {"details": [[40, 60, 120, 40, "Action"]], "absorbed": []},
                    }
                })
            } else if function.contains("elementFromPoint") {
                json!({"value": true})
            } else if function.contains("frameElements()") || function.contains("saveable") {
                json!({"value": []})
            } else if function.contains("getClientRects") {
                json!({"value": [40, 60, 120, 40]})
            } else if function.contains("() => [window.innerWidth, window.innerHeight]") {
                let (w, h) = self
                    .pages
                    .get(proxy_id)
                    .map_or((1280, 800), |page| page.viewport);
                json!({"value": [w, h]})
            } else if function.contains("() => [window.scrollX, window.scrollY]") {
                json!({"value": [12, 340]})
            } else if function.contains("window.devicePixelRatio") {
                json!({"value": 1.0})
            } else if function.contains("betakePage.observe") || function.contains("lookup") {
                let owners = params["arguments"]
                    .as_array()
                    .and_then(|args| args.get(1..))
                    .unwrap_or_default();
                let frames_arr = &arg["frames"];
                let entries = if frame == CHILD_FRAME {
                    json!([{"depth": 0, "role": "button", "name": "Child button", "ref": "1"}])
                } else if self.scenario == Scenario::Frames {
                    let mut iframe_entry = json!({"depth": 0, "role": "iframe", "ref": "2"});
                    if owners
                        .first()
                        .is_some_and(|owner| owner["objectId"] == "iframe-owner-0")
                        && let Some(idx) = frames_arr.get(0)
                    {
                        iframe_entry["frame"] = idx.clone();
                    }
                    json!([
                        {"depth": 0, "role": "heading", "name": "WebKit top", "ref": "1"},
                        iframe_entry,
                    ])
                } else {
                    let title = self
                        .pages
                        .get(proxy_id)
                        .map(|page| page.title.clone())
                        .unwrap_or_default();
                    json!([{"depth": 0, "role": "heading", "name": title, "ref": "1"}])
                };
                json!({
                    "value": {
                        "ready": true,
                        "document": document,
                        "url": format!("http://{frame}.test/"),
                        "entries": entries,
                    }
                })
            } else if function.contains("isConnected") && !function.contains(CHOOSE_CALL) {
                json!({"value": true})
            } else if function.contains(CHOOSE_CALL) {
                if params["emulateUserGesture"] == json!(true) && !self.stale_clicks {
                    self.emit_target(
                        proxy_id,
                        target_id,
                        "Page.fileChooserOpened",
                        json!({
                            "frameId": frame,
                            "element": {"type": "object", "objectId": "file-input-1"},
                        }),
                    );
                }
                json!({"value": true})
            } else if function.contains("document.title") {
                let title = self
                    .pages
                    .get(proxy_id)
                    .map(|page| page.title.clone())
                    .unwrap_or_default();
                json!({"value": title})
            } else {
                json!({"value": true})
            }
        };
        self.answer_inner(
            proxy_id,
            target_id,
            inner_id,
            json!({"result": {"type": "object", "value": value}}),
        );
    }
}

fn log_message(log: &mut Option<File>, message: &Value) {
    let Some(file) = log.as_mut() else {
        return;
    };
    drop(writeln!(file, "{message}"));
    if message["method"].as_str() == Some("Target.sendMessageToTarget")
        && let Some(inner_str) = message["params"]["message"].as_str()
        && let Ok(mut inner) = serde_json::from_str::<Value>(inner_str)
    {
        if let Some(obj) = inner.as_object_mut() {
            obj.insert(
                "_targetId".to_owned(),
                message["params"]["targetId"].clone(),
            );
            if let Some(proxy) = message.get("pageProxyId") {
                obj.insert("_pageProxyId".to_owned(), proxy.clone());
            }
        }
        drop(writeln!(file, "{inner}"));
    }
    drop(file.flush());
}

async fn write_messages(writer: &Arc<AsyncMutex<Stdout>>, messages: Vec<Value>) {
    let mut out = writer.lock().await;
    for message in messages {
        if let Ok(mut bytes) = serde_json::to_vec(&message) {
            bytes.push(0);
            if out.write_all(&bytes).await.is_err() {
                return;
            }
        }
    }
    drop(out.flush().await);
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(scenario_name) = args.first() else {
        return ExitCode::from(2);
    };
    let Some(scenario) = Scenario::named(scenario_name) else {
        return ExitCode::from(2);
    };
    let mut log = args
        .get(1)
        .and_then(|path| OpenOptions::new().create(true).append(true).open(path).ok());
    let state = Arc::new(Mutex::new(FakeWebKit::new(scenario)));
    let writer = Arc::new(AsyncMutex::new(tokio::io::stdout()));
    let mut stdin = tokio::io::stdin();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];

    while let Ok(read) = stdin.read(&mut chunk).await {
        if read == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..read]);
        while let Some(pos) = buf.iter().position(|&byte| byte == 0) {
            let frame: Vec<u8> = buf.drain(..=pos).collect();
            let payload = &frame[..frame.len().saturating_sub(1)];
            let Ok(message) = serde_json::from_slice::<Value>(payload) else {
                continue;
            };
            log_message(&mut log, &message);
            let (outbox, delayed, closing) = {
                let mut guard = lock(&state);
                guard.handle(&message);
                (
                    std::mem::take(&mut guard.outbox),
                    std::mem::take(&mut guard.delayed),
                    guard.closing,
                )
            };
            write_messages(&writer, outbox).await;
            for (delay, messages) in delayed {
                let writer = Arc::clone(&writer);
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    write_messages(&writer, messages).await;
                });
            }
            if closing {
                return ExitCode::SUCCESS;
            }
        }
    }
    if scenario == Scenario::Lingers {
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    }
    ExitCode::SUCCESS
}
