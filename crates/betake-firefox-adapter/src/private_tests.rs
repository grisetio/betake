use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, VecDeque};
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use betake_adapter_protocol::types::{
    AdapterError, Dialog, DialogKind, DownloadWait, DownloadedFile, LoadState, MachineReport,
    Point as ProtocolPoint, Unexpected, UploadFile,
};
use betake_adapter_protocol::{
    BrokerSession, Bytes, DeadlineMs, Event, FromAdapter, Json as ProtocolJson, MINORS, RequestId,
    TabId, ops,
};
use betake_core::supervision::SupervisionPolicy;
use betake_core::time::Span;
use betake_firefox::launch::{
    Area, Build, Graphics as LaunchGraphics, LaunchConfig, MachineIdentity as LaunchIdentity,
    PatchGates, Platform as LaunchPlatform, PrefValue, Prefs, Size, launch_install, plan_launch,
};
use betake_firefox::page::Target as PageTarget;
use betake_firefox::preparation::{Scratch, prepare};
use betake_firefox::wire::event::{
    DataEnd, DialogKind as WireDialogKind, DownloadOutcome, Event as FirefoxEvent,
};
use betake_firefox::wire::ids::{DataRequest, DialogHandle, DownloadHandle, JarId, TabHandle};
use betake_machine::MachineSetupError;
use betake_profile_guard::{
    ProcessRecord, RecordedTable, ShutdownPolicy, Signal as GuardSignal, SystemClock,
};
use betake_protocol::FiniteF64;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::process::Command;
use tokio::sync::Notify;
use tokio::task::LocalSet;

use super::*;
use crate::config::{Config, DEFAULT_PRIVATE_IDLE_STOP};
use crate::dialogs::{answer_dialog, hold_dialogs, release_dialogs};
use crate::downloads::{DOWNLOAD_FOLDER, await_download, take_downloads};
use crate::extension_wire::{FrameDecoder, encode_message};
use crate::input::{drag_at, upload};
use crate::lifecycle::{Browser, check_health, recover, stop};
use crate::machine::MachineSource;
use crate::outbox::Outbox;
use crate::reading::{page_data, run_page_script, settle};
use crate::tabs::{close_tab, create_tab, get_title, get_url, navigate, open_private_tab};

#[derive(Clone, Default)]
struct BufferSink(Arc<StdMutex<Vec<u8>>>);

impl Write for BufferSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct EventTap {
    sink: BufferSink,
    outbox: Outbox,
    broker: BrokerSession,
    cursor: usize,
    events: Vec<Event>,
}

impl EventTap {
    fn new() -> (Self, Outbox) {
        let sink = BufferSink::default();
        let outbox = Outbox::start(sink.clone()).unwrap();
        let broker = BrokerSession::new(MINORS.to_vec()).unwrap();
        (
            Self {
                sink,
                outbox: outbox.clone(),
                broker,
                cursor: 0,
                events: Vec::new(),
            },
            outbox,
        )
    }

    fn greet(&mut self, adapter: &Rc<Adapter>) {
        let mut hello = Vec::new();
        while let Some(encoded) = self.broker.poll_transmit() {
            for chunk in encoded.chunks() {
                hello.extend_from_slice(chunk);
            }
        }
        let _ = adapter.feed(&hello);
        self.broker.transmitted();
    }

    async fn flush(&mut self) -> Vec<Event> {
        tokio::task::yield_now().await;
        self.outbox.wait_idle();
        let chunk = {
            let bytes = self.sink.0.lock().unwrap();
            let slice = bytes[self.cursor..].to_vec();
            self.cursor = bytes.len();
            slice
        };
        self.broker.extend(&chunk);
        while let Some(message) = self.broker.poll_message().unwrap() {
            if let FromAdapter::Event(event) = message {
                self.events.push(event);
            }
        }
        std::mem::take(&mut self.events)
    }

    async fn finish(mut self) -> Vec<Event> {
        self.outbox.close();
        self.outbox.drained().await;
        let chunk = {
            let bytes = self.sink.0.lock().unwrap();
            let slice = bytes[self.cursor..].to_vec();
            self.cursor = bytes.len();
            slice
        };
        self.broker.extend(&chunk);
        while let Some(message) = self.broker.poll_message().unwrap() {
            if let FromAdapter::Event(event) = message {
                self.events.push(event);
            }
        }
        self.events
    }
}

type CustomPeerReply = Rc<dyn Fn(&str, &Value, &Value) -> Option<Value>>;

struct FakePeerState {
    calls: Vec<(String, Value)>,
    next_jar: u64,
    next_handle: u64,
    healthy: bool,
    fail_describe: bool,
    fail_close: bool,
    open_jar_tab_entered: Option<Rc<Notify>>,
    open_jar_tab_release: Option<Rc<Notify>>,
    custom_reply: Option<CustomPeerReply>,
}

impl Default for FakePeerState {
    fn default() -> Self {
        Self {
            calls: Vec::new(),
            next_jar: 6,
            next_handle: 1,
            healthy: true,
            fail_describe: false,
            fail_close: false,
            open_jar_tab_entered: None,
            open_jar_tab_release: None,
            custom_reply: None,
        }
    }
}

fn spawn_fake_peer(mut peer: UnixStream, state: Rc<RefCell<FakePeerState>>) -> JoinHandle<()> {
    tokio::task::spawn_local(async move {
        let mut decoder = FrameDecoder::default();
        loop {
            while let Ok(Some(crate::extension_wire::Frame::Message(body))) = decoder.next_frame() {
                let message: Value = serde_json::from_slice(&body).unwrap();
                let id = message["id"].clone();
                let method = message["method"].as_str().unwrap_or_default().to_owned();
                let params = message["params"].clone();
                if method == "open_jar_tab" {
                    let gate = {
                        let guard = state.borrow();
                        guard
                            .open_jar_tab_entered
                            .clone()
                            .zip(guard.open_jar_tab_release.clone())
                    };
                    if let Some((entered, release)) = gate {
                        entered.notify_one();
                        release.notified().await;
                    }
                }
                let reply = {
                    let mut guard = state.borrow_mut();
                    guard.calls.push((method.clone(), params.clone()));
                    if let Some(custom) = guard
                        .custom_reply
                        .as_ref()
                        .and_then(|reply| reply(&method, &params, &id))
                    {
                        custom
                    } else {
                        match method.as_str() {
                            "open_jar" => {
                                let jar = guard.next_jar;
                                guard.next_jar += 1;
                                json!({"type": "response", "id": id, "result": {"jar": jar}})
                            }
                            "open_jar_tab" => {
                                let handle = guard.next_handle.to_string();
                                guard.next_handle += 1;
                                json!({
                                    "type": "response",
                                    "id": id,
                                    "result": {
                                        "tab": handle,
                                        "url": "about:blank",
                                        "title": "",
                                        "jar": params["jar"],
                                    }
                                })
                            }
                            "open_tab" => {
                                let handle = guard.next_handle.to_string();
                                guard.next_handle += 1;
                                json!({
                                    "type": "response",
                                    "id": id,
                                    "result": {
                                        "tab": handle,
                                        "url": "about:blank",
                                        "title": "",
                                    }
                                })
                            }
                            "navigate" => {
                                json!({
                                    "type": "response",
                                    "id": id,
                                    "result": {
                                        "tab": params["tab"],
                                        "url": params["url"],
                                        "title": "Navigated",
                                    }
                                })
                            }
                            "describe_tab" => {
                                if guard.fail_describe || !guard.healthy {
                                    json!({
                                        "type": "response",
                                        "id": id,
                                        "error": {"class": "other", "detail": "crashed"}
                                    })
                                } else {
                                    json!({
                                        "type": "response",
                                        "id": id,
                                        "result": {
                                            "tab": params["tab"],
                                            "url": "https://ok.test/",
                                            "title": "Title",
                                        }
                                    })
                                }
                            }
                            "close_tab" => {
                                if guard.fail_close {
                                    json!({
                                        "type": "response",
                                        "id": id,
                                        "error": {"class": "other", "detail": "close failed"}
                                    })
                                } else {
                                    json!({"type": "response", "id": id, "result": {}})
                                }
                            }
                            "close_jar" | "quit" => {
                                json!({"type": "response", "id": id, "result": {}})
                            }
                            "ping" => {
                                if guard.healthy {
                                    json!({"type": "response", "id": id, "result": {}})
                                } else {
                                    json!({
                                        "type": "response",
                                        "id": id,
                                        "error": {"class": "other", "detail": "unhealthy"}
                                    })
                                }
                            }
                            _ => json!({"type": "response", "id": id, "result": {}}),
                        }
                    }
                };
                let frame = encode_message(&serde_json::to_vec(&reply).unwrap()).unwrap();
                if peer.write_all(&frame).await.is_err() {
                    return;
                }
            }
            match peer.read_buf(decoder.buffer_mut()).await {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
        }
    })
}

struct FakePrivateControls {
    start_calls: Cell<usize>,
    stop_calls: Cell<usize>,
    start_failures: Cell<usize>,
    stop_failures: Cell<usize>,
    running: Rc<Cell<bool>>,
    active: Cell<bool>,
    probe_calls: Cell<usize>,
    peer_state: Rc<RefCell<FakePeerState>>,
    probe_plan: RefCell<VecDeque<ProbeOutcome>>,
    peer_tasks: RefCell<Vec<JoinHandle<()>>>,
}

impl FakePrivateControls {
    fn new() -> Rc<Self> {
        Rc::new(Self {
            start_calls: Cell::new(0),
            stop_calls: Cell::new(0),
            start_failures: Cell::new(0),
            stop_failures: Cell::new(0),
            running: Rc::new(Cell::new(false)),
            active: Cell::new(false),
            probe_calls: Cell::new(0),
            peer_state: Rc::new(RefCell::new(FakePeerState::default())),
            probe_plan: RefCell::new(VecDeque::new()),
            peer_tasks: RefCell::new(Vec::new()),
        })
    }

    fn calls_to(&self, method: &str) -> Vec<Value> {
        self.peer_state
            .borrow()
            .calls
            .iter()
            .filter(|(name, _)| name == method)
            .map(|(_, params)| params.clone())
            .collect()
    }
}

struct FakePrivateLifecycle {
    controls: Rc<FakePrivateControls>,
}

impl PrivateLifecycle for FakePrivateLifecycle {
    fn abort_exit_watch(&mut self) {}

    fn has_instance(&self) -> bool {
        self.controls.active.get()
    }

    fn start<'a>(
        &'a mut self,
        adapter: Rc<Adapter>,
        _request: Rc<Request>,
    ) -> LocalBoxFuture<'a, Result<(Rc<ExtensionChannel>, FrameSource), Failure>> {
        Box::pin(async move {
            self.controls
                .start_calls
                .set(self.controls.start_calls.get() + 1);
            let failures = self.controls.start_failures.get();
            if failures > 0 {
                self.controls.start_failures.set(failures - 1);
                return Err(Failure::ExitedWhileStarting);
            }
            let (ours, theirs) = UnixStream::pair().unwrap();
            let (channel, reader) = ExtensionChannel::establish(ours, FrameDecoder::default());
            let reader_channel = Rc::clone(&channel);
            let reader_adapter = Rc::clone(&adapter);
            tokio::task::spawn_local(async move {
                reader
                    .run(
                        &reader_channel,
                        |event| {
                            if reader_adapter
                                .is_active_channel_for(BrowserKind::Private, &reader_channel)
                            {
                                reader_adapter.extension_event(BrowserKind::Private, event);
                            }
                        },
                        |header, payload| {
                            if reader_adapter
                                .is_active_channel_for(BrowserKind::Private, &reader_channel)
                            {
                                reader_adapter.extension_binary(
                                    BrowserKind::Private,
                                    &reader_channel,
                                    header,
                                    payload,
                                );
                            }
                        },
                    )
                    .await;
                reader_adapter.channel_closed(BrowserKind::Private, &reader_channel);
            });
            let peer_task = spawn_fake_peer(theirs, Rc::clone(&self.controls.peer_state));
            self.controls.peer_tasks.borrow_mut().push(peer_task);
            self.controls.peer_state.borrow_mut().healthy = true;
            self.controls.peer_state.borrow_mut().fail_describe = false;
            self.controls.peer_state.borrow_mut().fail_close = false;
            self.controls.running.set(true);
            self.controls.active.set(true);
            Ok((channel, FrameSource::Snapshot))
        })
    }

    fn stop<'a>(&'a mut self) -> LocalBoxFuture<'a, Result<(), Failure>> {
        Box::pin(async move {
            self.controls
                .stop_calls
                .set(self.controls.stop_calls.get() + 1);
            self.controls.running.set(false);
            self.controls.active.set(false);
            for task in self.controls.peer_tasks.borrow_mut().drain(..) {
                task.abort();
            }
            let failures = self.controls.stop_failures.get();
            if failures > 0 {
                self.controls.stop_failures.set(failures - 1);
                return Err(Failure::DidNotExit);
            }
            Ok(())
        })
    }
}

struct RouterRig {
    adapter: Rc<Adapter>,
    tap: EventTap,
    main_state: Rc<RefCell<FakePeerState>>,
    main_peer_task: JoinHandle<()>,
    private: Rc<FakePrivateControls>,
    next_request_id: Cell<i64>,
}

impl RouterRig {
    async fn new(idle_stop: Duration, supervision: SupervisionPolicy) -> Self {
        let mut config = dummy_config(Path::new("/tmp/betake-router-unused"));
        config.private_idle_stop = idle_stop;
        config.scripted_browser = Some(PathBuf::from("/no/scripted"));
        let (mut tap, outbox) = EventTap::new();
        let controls = FakePrivateControls::new();
        let probe_controls = Rc::clone(&controls);
        let probe_override: ProbeOverride = Rc::new(move |limit| {
            let controls = Rc::clone(&probe_controls);
            Box::pin(async move {
                controls.probe_calls.set(controls.probe_calls.get() + 1);
                let planned = controls.probe_plan.borrow_mut().pop_front();
                if let Some(planned) = planned {
                    if planned == ProbeOutcome::TimedOut {
                        crate::clock::pause(limit).await;
                    }
                    return planned;
                }
                if controls.running.get() && controls.peer_state.borrow().healthy {
                    ProbeOutcome::Healthy
                } else {
                    ProbeOutcome::Failed
                }
            })
        });
        let private = PrivateBrowser::fake(
            Box::new(FakePrivateLifecycle {
                controls: Rc::clone(&controls),
            }),
            Rc::clone(&controls.running),
            Some(probe_override),
            Rc::new(RefCell::new(ScratchSlot::default())),
        );
        let browser = Browser::default();
        let adapter = Adapter::with_browsers(config, outbox, browser, private, supervision);

        let (ours, theirs) = UnixStream::pair().unwrap();
        let (main_channel, reader) = ExtensionChannel::establish(ours, FrameDecoder::default());
        if let Browser::Scripted(scripted) = &mut *adapter.browser.borrow_mut() {
            scripted.channel = Some(Rc::clone(&main_channel));
        }
        let reader_channel = Rc::clone(&main_channel);
        let reader_adapter = Rc::clone(&adapter);
        tokio::task::spawn_local(async move {
            reader
                .run(
                    &reader_channel,
                    |event| {
                        if reader_adapter.is_active_channel_for(BrowserKind::Main, &reader_channel)
                        {
                            reader_adapter.extension_event(BrowserKind::Main, event);
                        }
                    },
                    |header, payload| {
                        if reader_adapter.is_active_channel_for(BrowserKind::Main, &reader_channel)
                        {
                            reader_adapter.extension_binary(
                                BrowserKind::Main,
                                &reader_channel,
                                header,
                                payload,
                            );
                        }
                    },
                )
                .await;
            reader_adapter.channel_closed(BrowserKind::Main, &reader_channel);
        });
        let main_state = Rc::new(RefCell::new(FakePeerState::default()));
        let main_peer_task = spawn_fake_peer(theirs, Rc::clone(&main_state));

        tap.greet(&adapter);
        let _ = tap.flush().await;
        Self {
            adapter,
            tap,
            main_state,
            main_peer_task,
            private: controls,
            next_request_id: Cell::new(1),
        }
    }

    fn req(&self) -> Rc<Request> {
        let id = self.next_request_id.get();
        self.next_request_id.set(id + 1);
        Rc::new(Request::received(
            RequestId::new(id).unwrap(),
            DeadlineMs::new(30_000).unwrap(),
        ))
    }

    fn main_calls_to(&self, method: &str) -> Vec<Value> {
        self.main_state
            .borrow()
            .calls
            .iter()
            .filter(|(name, _)| name == method)
            .map(|(_, params)| params.clone())
            .collect()
    }

    async fn finish(self) -> Vec<Event> {
        self.main_peer_task.abort();
        for task in self.private.peer_tasks.borrow_mut().drain(..) {
            task.abort();
        }
        self.adapter.shut_down().await;
        self.tap.finish().await
    }
}

fn dummy_config(root: &Path) -> Config {
    Config {
        data_dir: root.join("data"),
        runtime_dir: root.join("runtime"),
        browser_dir: root.join("browser"),
        addon_paths: Vec::new(),
        disable_addons: true,
        phishing_list: None,
        engine: "firefox-patched".into(),
        release_line: "rapid".into(),
        expected_release: None,
        firefox_prefs: Prefs::new(),
        refuse_nonlocal_connections: false,
        machine_identity: None,
        browser_output: None,
        private_idle_stop: DEFAULT_PRIVATE_IDLE_STOP,
        firefox_app_copy_dir: None,
        isolated_test_root: None,
        profile_dir: None,
        profile_authority_path: None,
        channel_parent: None,
        patch_gates: PatchGates::default(),
        launch_timeout: Duration::from_secs(5),
        handshake_timeout: Duration::from_secs(5),
        shutdown_policy: ShutdownPolicy::new(
            Duration::from_millis(50),
            Duration::from_millis(50),
            Duration::from_millis(50),
            Duration::from_millis(10),
        )
        .unwrap(),
        scripted_browser: None,
    }
}

fn unique_temp_dir(name: &str) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = PathBuf::from("/tmp").join(format!("bt-priv-{name}-{}-{id}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path
}

async fn yield_many() {
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn the_private_browser_starts_only_for_a_private_tab() {
    LocalSet::new()
        .run_until(async {
            let rig = RouterRig::new(DEFAULT_PRIVATE_IDLE_STOP, SupervisionPolicy::default()).await;

            let main_tab = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: None,
                },
            )
            .await
            .unwrap();
            assert_eq!(rig.private.start_calls.get(), 0);
            assert_eq!(rig.main_calls_to("open_tab").len(), 1);
            assert!(!rig.adapter.tabs.borrow().is_private(&main_tab.tab_id));

            let private_tab = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-1".into()),
                },
            )
            .await
            .unwrap();
            assert_eq!(rig.private.start_calls.get(), 1);
            assert_eq!(rig.private.calls_to("open_jar").len(), 1);
            assert_eq!(rig.private.calls_to("open_jar_tab").len(), 1);
            assert_eq!(rig.main_calls_to("open_tab").len(), 1);
            assert!(rig.adapter.tabs.borrow().is_private(&private_tab.tab_id));
            assert!(!rig.adapter.tabs.borrow().is_private(&main_tab.tab_id));

            navigate(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::Navigate {
                    tab_id: private_tab.tab_id.clone(),
                    url: "https://a.test/".into(),
                    wait_until: LoadState::Domcontentloaded,
                },
            )
            .await
            .unwrap();
            navigate(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::Navigate {
                    tab_id: main_tab.tab_id.clone(),
                    url: "https://b.test/".into(),
                    wait_until: LoadState::Domcontentloaded,
                },
            )
            .await
            .unwrap();
            assert_eq!(
                rig.private
                    .calls_to("navigate")
                    .iter()
                    .map(|p| p["url"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                ["https://a.test/"]
            );
            assert_eq!(
                rig.main_calls_to("navigate")
                    .iter()
                    .map(|p| p["url"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                ["https://b.test/"]
            );

            let _ = rig.finish().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn the_private_browser_stops_once_idle_and_main_is_untouched() {
    LocalSet::new()
        .run_until(async {
            let mut rig =
                RouterRig::new(DEFAULT_PRIVATE_IDLE_STOP, SupervisionPolicy::default()).await;

            let first = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-1".into()),
                },
            )
            .await
            .unwrap();
            close_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CloseTab {
                    tab_id: first.tab_id,
                },
            )
            .await
            .unwrap();
            let second = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-1".into()),
                },
            )
            .await
            .unwrap();

            tokio::time::advance(Duration::from_secs(120)).await;
            yield_many().await;
            assert!(rig.adapter.private_running());
            assert_eq!(rig.private.start_calls.get(), 1);
            assert_eq!(rig.private.stop_calls.get(), 0);

            close_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CloseTab {
                    tab_id: second.tab_id,
                },
            )
            .await
            .unwrap();
            tokio::time::advance(Duration::from_secs(59)).await;
            yield_many().await;
            assert!(rig.adapter.private_running());

            tokio::time::advance(Duration::from_secs(1)).await;
            yield_many().await;
            assert!(!rig.adapter.private_running());
            assert_eq!(rig.private.stop_calls.get(), 1);
            assert!(rig.adapter.channel().is_ok());
            assert!(rig.tap.flush().await.is_empty());

            create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-1".into()),
                },
            )
            .await
            .unwrap();
            assert_eq!(rig.private.start_calls.get(), 2);

            let _ = rig.finish().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_lost_private_browser_drops_only_private_tabs() {
    LocalSet::new()
        .run_until(async {
            let mut rig =
                RouterRig::new(DEFAULT_PRIVATE_IDLE_STOP, SupervisionPolicy::default()).await;

            let main_tab = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: None,
                },
            )
            .await
            .unwrap();
            let first = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-1".into()),
                },
            )
            .await
            .unwrap();
            let second = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-2".into()),
                },
            )
            .await
            .unwrap();

            rig.private.running.set(false);
            rig.private.peer_state.borrow_mut().healthy = false;
            rig.adapter.extension_event(
                BrowserKind::Private,
                FirefoxEvent::TabClosed {
                    tab: TabHandle::new("1"),
                },
            );
            yield_many().await;

            assert_eq!(rig.private.stop_calls.get(), 1);
            let closed: BTreeSet<TabId> = rig
                .tap
                .flush()
                .await
                .into_iter()
                .filter_map(|event| {
                    if let Event::PageClosed { tab_id } = event {
                        Some(tab_id)
                    } else {
                        None
                    }
                })
                .collect();
            assert_eq!(closed, BTreeSet::from([first.tab_id, second.tab_id]));
            assert!(rig.adapter.tabs.borrow().private_tab_ids().is_empty());
            assert!(!rig.adapter.tabs.borrow().has_private_tabs());
            assert_eq!(
                check_health(Rc::clone(&rig.adapter), rig.req(), ops::CheckHealth {}).await,
                Ok(())
            );
            assert_eq!(
                get_url(
                    Rc::clone(&rig.adapter),
                    rig.req(),
                    ops::GetUrl {
                        tab_id: main_tab.tab_id,
                    },
                )
                .await,
                Ok("https://ok.test/".into())
            );

            let _ = rig.finish().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_crashed_private_operation_is_probed_and_retired() {
    LocalSet::new()
        .run_until(async {
            let supervision = SupervisionPolicy {
                probe_retry_pause: Span::ZERO,
                ..SupervisionPolicy::default()
            };
            let mut rig = RouterRig::new(DEFAULT_PRIVATE_IDLE_STOP, supervision).await;

            let tab = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-1".into()),
                },
            )
            .await
            .unwrap();
            rig.private.peer_state.borrow_mut().healthy = false;
            if let Some(channel) = rig.adapter.private.borrow().channel() {
                channel.close();
            }

            let error = get_title(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::GetTitle {
                    tab_id: tab.tab_id.clone(),
                },
            )
            .await
            .unwrap_err();
            assert!(error.is_browser_crashed(), "{error:?}");

            yield_many().await;
            assert_eq!(rig.private.stop_calls.get(), 1);
            let events = rig.tap.flush().await;
            assert_eq!(events, [Event::PageClosed { tab_id: tab.tab_id }]);
            assert_eq!(rig.main_calls_to("ping").len(), 0);
            assert!(rig.adapter.channel().is_ok());

            let _ = rig.finish().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_failed_start_backs_off_with_a_retry_hint() {
    LocalSet::new()
        .run_until(async {
            let supervision = SupervisionPolicy {
                initial_delay: Span::from_secs(60),
                ..SupervisionPolicy::default()
            };
            let rig = RouterRig::new(DEFAULT_PRIVATE_IDLE_STOP, supervision).await;
            rig.private.start_failures.set(1);

            let first = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-1".into()),
                },
            )
            .await;
            assert_eq!(first, Err(Failure::ExitedWhileStarting));

            let second = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-1".into()),
                },
            )
            .await
            .unwrap_err();
            assert!(
                second
                    .to_string()
                    .contains("the private browser failed to start; retry in about"),
                "{second}"
            );
            assert_eq!(
                AdapterError::from(second),
                AdapterError::Unexpected(Unexpected {
                    detail: "browser_unavailable".into(),
                })
            );
            assert_eq!(rig.private.start_calls.get(), 1);
            assert!(rig.adapter.channel().is_ok());

            tokio::time::advance(Duration::from_secs(60)).await;
            let third = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-1".into()),
                },
            )
            .await;
            assert!(third.is_ok(), "{third:?}");
            assert_eq!(rig.private.start_calls.get(), 2);

            let _ = rig.finish().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_successful_start_does_not_reset_failure_count_and_idle_stop_does() {
    LocalSet::new()
        .run_until(async {
            let rig = RouterRig::new(DEFAULT_PRIVATE_IDLE_STOP, SupervisionPolicy::default()).await;
            rig.private.start_failures.set(1);

            assert_eq!(
                create_tab(
                    Rc::clone(&rig.adapter),
                    rig.req(),
                    ops::CreateTab {
                        url: None,
                        tab_id: None,
                        jar: Some("session-1".into()),
                    },
                )
                .await,
                Err(Failure::ExitedWhileStarting)
            );
            assert_eq!(rig.adapter.private_state.borrow().failures, 1);

            let first = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-1".into()),
                },
            )
            .await
            .unwrap();
            assert_eq!(rig.adapter.private_state.borrow().failures, 1);

            rig.adapter.retire_private(PrivateCaller::External).await;
            assert_eq!(rig.adapter.private_state.borrow().failures, 2);

            let backed_off = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-1".into()),
                },
            )
            .await
            .unwrap_err();
            assert_eq!(
                backed_off.to_string(),
                "the private browser failed to start; retry in about 6 seconds"
            );

            tokio::time::advance(Duration::from_secs(1)).await;
            let second = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-1".into()),
                },
            )
            .await
            .unwrap();
            assert_ne!(first.tab_id, second.tab_id);
            assert_eq!(rig.adapter.private_state.borrow().failures, 2);

            close_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CloseTab {
                    tab_id: second.tab_id,
                },
            )
            .await
            .unwrap();
            tokio::time::advance(DEFAULT_PRIVATE_IDLE_STOP).await;
            yield_many().await;
            assert!(!rig.adapter.private_running());
            assert_eq!(rig.adapter.private_state.borrow().failures, 0);

            let _ = rig.finish().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn watchdog_probes_and_retries_timeouts_before_retiring() {
    LocalSet::new()
        .run_until(async {
            let mut rig =
                RouterRig::new(DEFAULT_PRIVATE_IDLE_STOP, SupervisionPolicy::default()).await;

            let tab = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-1".into()),
                },
            )
            .await
            .unwrap();
            rig.private.probe_plan.borrow_mut().extend([
                ProbeOutcome::TimedOut,
                ProbeOutcome::Healthy,
                ProbeOutcome::TimedOut,
                ProbeOutcome::TimedOut,
            ]);

            tokio::time::advance(Duration::from_secs(15)).await;
            yield_many().await;
            tokio::time::advance(Duration::from_secs(5)).await;
            yield_many().await;
            tokio::time::advance(Duration::from_millis(500)).await;
            yield_many().await;
            assert!(rig.adapter.private_running());
            assert_eq!(rig.private.stop_calls.get(), 0);

            tokio::time::advance(Duration::from_secs(15)).await;
            yield_many().await;
            tokio::time::advance(Duration::from_secs(5)).await;
            yield_many().await;
            tokio::time::advance(Duration::from_millis(500)).await;
            yield_many().await;
            tokio::time::advance(Duration::from_secs(5)).await;
            yield_many().await;

            assert!(!rig.adapter.private_running());
            assert_eq!(rig.private.stop_calls.get(), 1);
            assert_eq!(
                rig.tap.flush().await,
                [Event::PageClosed { tab_id: tab.tab_id }]
            );

            let _ = rig.finish().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn stopping_and_recovering_end_the_private_browser() {
    LocalSet::new()
        .run_until(async {
            let rig = RouterRig::new(DEFAULT_PRIVATE_IDLE_STOP, SupervisionPolicy::default()).await;

            create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-1".into()),
                },
            )
            .await
            .unwrap();
            assert!(rig.adapter.private_running());

            let _ = recover(Rc::clone(&rig.adapter), rig.req(), ops::Recover {}).await;
            assert!(!rig.adapter.private_running());
            assert!(rig.adapter.tabs.borrow().private_tab_ids().is_empty());

            create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-1".into()),
                },
            )
            .await
            .unwrap();
            rig.private.stop_failures.set(1);
            assert_eq!(
                stop(Rc::clone(&rig.adapter), rig.req(), ops::Stop {}).await,
                Ok(())
            );
            assert!(!rig.adapter.private_running());

            let _ = rig.finish().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_private_popup_is_private_and_stays_in_its_browser() {
    LocalSet::new()
        .run_until(async {
            let mut rig =
                RouterRig::new(DEFAULT_PRIVATE_IDLE_STOP, SupervisionPolicy::default()).await;

            let opener = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-1".into()),
                },
            )
            .await
            .unwrap();

            rig.adapter.extension_event(
                BrowserKind::Private,
                FirefoxEvent::TabOpened {
                    tab: TabHandle::new("9"),
                    url: "https://popup.test/".into(),
                    title: "Popup".into(),
                    opener: Some(TabHandle::new("1")),
                    jar: Some(JarId::new(6)),
                },
            );
            let events = rig.tap.flush().await;
            let [Event::PageOpened { opened }] = events.as_slice() else {
                panic!("expected one page_opened event, got {events:?}");
            };
            assert!(opened.private);
            assert_eq!(opened.opener_tab_id, Some(opener.tab_id));
            assert!(rig.adapter.tabs.borrow().is_private(&opened.tab.tab_id));

            close_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CloseTab {
                    tab_id: opened.tab.tab_id.clone(),
                },
            )
            .await
            .unwrap();
            assert_eq!(
                rig.private
                    .calls_to("close_tab")
                    .iter()
                    .map(|p| p["tab"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                ["9"]
            );
            assert!(rig.main_calls_to("close_tab").is_empty());

            let _ = rig.finish().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn private_tab_reopens_in_its_session_jar_and_stays_private_through_reclaim_and_restart() {
    LocalSet::new()
        .run_until(async {
            let rig = RouterRig::new(DEFAULT_PRIVATE_IDLE_STOP, SupervisionPolicy::default()).await;

            let tab = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: Some("https://a.test/page".into()),
                    tab_id: None,
                    jar: Some("session-1".into()),
                },
            )
            .await
            .unwrap();
            assert!(rig.adapter.tabs.borrow().is_private(&tab.tab_id));

            close_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CloseTab {
                    tab_id: tab.tab_id.clone(),
                },
            )
            .await
            .unwrap();
            yield_many().await;
            assert!(!rig.adapter.tabs.borrow().is_private(&tab.tab_id));

            let reclaimed = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: Some("https://a.test/page".into()),
                    tab_id: Some(tab.tab_id.clone()),
                    jar: Some("session-1".into()),
                },
            )
            .await
            .unwrap();
            assert_eq!(reclaimed.tab_id, tab.tab_id);
            assert!(rig.adapter.tabs.borrow().is_private(&reclaimed.tab_id));

            let _ = recover(Rc::clone(&rig.adapter), rig.req(), ops::Recover {}).await;
            let restarted = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: Some("https://a.test/page".into()),
                    tab_id: Some(tab.tab_id.clone()),
                    jar: Some("session-1".into()),
                },
            )
            .await
            .unwrap();
            assert_eq!(restarted.tab_id, tab.tab_id);
            assert!(rig.adapter.tabs.borrow().is_private(&restarted.tab_id));

            assert_eq!(rig.private.calls_to("open_jar").len(), 3);
            assert_eq!(
                rig.private
                    .calls_to("open_jar_tab")
                    .iter()
                    .map(|p| p["jar"].as_u64().unwrap())
                    .collect::<Vec<_>>(),
                [6, 7, 8]
            );
            assert_eq!(rig.private.calls_to("navigate").len(), 3);
            assert!(rig.main_calls_to("open_tab").is_empty());
            assert!(rig.main_calls_to("navigate").is_empty());

            let _ = rig.finish().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_private_popup_never_resolves_a_main_tab_as_its_opener() {
    LocalSet::new()
        .run_until(async {
            let mut rig =
                RouterRig::new(DEFAULT_PRIVATE_IDLE_STOP, SupervisionPolicy::default()).await;

            let _main_tab = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: None,
                },
            )
            .await
            .unwrap();
            let _private_tab = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-1".into()),
                },
            )
            .await
            .unwrap();

            rig.adapter.extension_event(
                BrowserKind::Private,
                FirefoxEvent::TabOpened {
                    tab: TabHandle::new("10"),
                    url: "about:blank".into(),
                    title: String::new(),
                    opener: Some(TabHandle::new("99")),
                    jar: None,
                },
            );
            rig.adapter.extension_event(
                BrowserKind::Private,
                FirefoxEvent::TabOpened {
                    tab: TabHandle::new("11"),
                    url: "about:blank".into(),
                    title: String::new(),
                    opener: None,
                    jar: None,
                },
            );
            let events = rig.tap.flush().await;
            assert_eq!(events.len(), 2);
            for event in events {
                let Event::PageOpened { opened } = event else {
                    panic!("expected page_opened, got {event:?}");
                };
                assert!(opened.private);
                assert_eq!(opened.opener_tab_id, None);
                close_tab(
                    Rc::clone(&rig.adapter),
                    rig.req(),
                    ops::CloseTab {
                        tab_id: opened.tab.tab_id,
                    },
                )
                .await
                .unwrap();
            }
            assert!(rig.main_calls_to("close_tab").is_empty());
            assert_eq!(rig.private.calls_to("close_tab").len(), 2);

            let _ = rig.finish().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn each_session_opens_one_jar_and_closes_when_last_tab_and_popup_close() {
    LocalSet::new()
        .run_until(async {
            let rig = RouterRig::new(DEFAULT_PRIVATE_IDLE_STOP, SupervisionPolicy::default()).await;

            let first = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("first".into()),
                },
            )
            .await
            .unwrap();
            let sibling = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("first".into()),
                },
            )
            .await
            .unwrap();
            let other = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("second".into()),
                },
            )
            .await
            .unwrap();
            assert_eq!(rig.private.calls_to("open_jar").len(), 2);
            assert_eq!(
                rig.private
                    .calls_to("open_jar_tab")
                    .iter()
                    .map(|p| p["jar"].as_u64().unwrap())
                    .collect::<Vec<_>>(),
                [6, 6, 7]
            );
            assert_eq!(
                BTreeSet::from([
                    first.tab_id.clone(),
                    sibling.tab_id.clone(),
                    other.tab_id.clone()
                ])
                .len(),
                3
            );
            assert_eq!(
                rig.adapter.private_jars.borrow().names(),
                ["first", "second"]
            );

            rig.adapter.extension_event(
                BrowserKind::Private,
                FirefoxEvent::TabOpened {
                    tab: TabHandle::new("9"),
                    url: "about:blank".into(),
                    title: String::new(),
                    opener: Some(TabHandle::new("1")),
                    jar: Some(JarId::new(6)),
                },
            );
            close_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CloseTab {
                    tab_id: first.tab_id,
                },
            )
            .await
            .unwrap();
            close_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CloseTab {
                    tab_id: sibling.tab_id,
                },
            )
            .await
            .unwrap();
            yield_many().await;
            assert!(rig.private.calls_to("close_jar").is_empty());

            rig.adapter.extension_event(
                BrowserKind::Private,
                FirefoxEvent::TabClosed {
                    tab: TabHandle::new("9"),
                },
            );
            yield_many().await;
            assert_eq!(
                rig.private
                    .calls_to("close_jar")
                    .iter()
                    .map(|p| p["jar"].as_u64().unwrap())
                    .collect::<Vec<_>>(),
                [6]
            );
            assert_eq!(rig.adapter.private_jars.borrow().names(), ["second"]);

            create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("first".into()),
                },
            )
            .await
            .unwrap();
            assert_eq!(
                rig.private.calls_to("open_jar_tab").last().unwrap()["jar"],
                json!(8)
            );

            let _ = rig.finish().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_stopped_private_browser_opens_no_jar() {
    LocalSet::new()
        .run_until(async {
            let rig = RouterRig::new(DEFAULT_PRIVATE_IDLE_STOP, SupervisionPolicy::default()).await;

            let stopped = open_private_tab(&rig.adapter, &rig.req(), None, None, "session".into())
                .await
                .unwrap_err();
            assert_eq!(stopped, Failure::PrivateNotRunning);
            assert_eq!(stopped.to_string(), "the private browser is not running");
            assert!(rig.private.calls_to("open_jar").is_empty());

            let _ = rig.finish().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn both_browsers_share_one_tab_numbering() {
    LocalSet::new()
        .run_until(async {
            let rig = RouterRig::new(DEFAULT_PRIVATE_IDLE_STOP, SupervisionPolicy::default()).await;

            let first = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: None,
                },
            )
            .await
            .unwrap();
            let second = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session".into()),
                },
            )
            .await
            .unwrap();
            let third = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: None,
                },
            )
            .await
            .unwrap();
            assert_eq!(
                [first.tab_id, second.tab_id, third.tab_id],
                [
                    TabId::new("tab-1"),
                    TabId::new("tab-2"),
                    TabId::new("tab-3")
                ]
            );

            let _ = rig.finish().await;
        })
        .await;
}

#[test]
fn the_private_profile_is_scratch_outside_installation_carries_no_mark_and_keeps_drm_off() {
    let root = unique_temp_dir("profile");
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let persistent_profile = data.join("firefox-profile");

    let scratch = default_scratch_factory()().unwrap();
    let scratch_path = scratch.path().to_path_buf();
    let name = scratch_path.file_name().unwrap().to_str().unwrap();
    assert!(
        name.starts_with("tmp")
            && name.len() > 3
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
        "unexpected scratch name: {name}"
    );
    assert_eq!(
        std::fs::canonicalize(scratch_path.parent().unwrap()).unwrap(),
        std::fs::canonicalize(std::env::temp_dir()).unwrap()
    );

    let (_, scratch) = claim_private_profile(&persistent_profile, scratch).unwrap();
    assert!(scratch.profile().is_dir());
    assert_eq!(std::fs::read_dir(scratch.profile()).unwrap().count(), 0);
    assert!(!scratch.path().starts_with(&data));
    assert_eq!(std::fs::read_dir(&data).unwrap().count(), 0);

    let mut extra_prefs = Prefs::new();
    extra_prefs.set("media.navigator.streams.fake", PrefValue::Bool(true));
    let launch = plan_launch(
        &LaunchConfig {
            platform: LaunchPlatform::current(),
            build: Build::Signed,
            profile_dir: scratch.profile(),
            browser_home: scratch.browser_home(),
            extra_prefs,
            refuse_nonlocal_connections: false,
        },
        betake_firefox::launch::Addons::default(),
        &root.join("chan"),
        std::env::vars_os(),
        &SystemWallClock,
    )
    .unwrap();
    assert_eq!(
        launch.prefs.get("media.eme.enabled"),
        Some(&PrefValue::Bool(false))
    );
    assert_eq!(
        launch.prefs.get("media.navigator.streams.fake"),
        Some(&PrefValue::Bool(true))
    );
    let data_text = data.to_string_lossy().into_owned();
    let resolved_data = std::fs::canonicalize(&data)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    for (_, value) in launch.prefs.iter() {
        if let PrefValue::Text(text) = value {
            assert!(!text.contains(&data_text), "{text}");
            assert!(!text.contains(&resolved_data), "{text}");
        }
    }

    remove_scratch(scratch);
    assert!(!scratch_path.exists());
    assert_eq!(std::fs::read_dir(&data).unwrap().count(), 0);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_private_profile_reuses_openh264_retires_before_removal_and_refuses_inside_persistent() {
    let root = unique_temp_dir("openh264");
    let persistent = root.join("data/firefox-profile");
    let plugin_dir = persistent.join("gmp-gmpopenh264/2.6.0");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::set_permissions(&persistent, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(plugin_dir.join("libgmpopenh264.dylib"), b"dylib").unwrap();
    std::fs::write(plugin_dir.join("gmpopenh264.info"), b"info").unwrap();
    let version_line = "user_pref(\"media.gmp-gmpopenh264.version\", \"2.6.0\");";
    std::fs::write(persistent.join("prefs.js"), format!("{version_line}\n")).unwrap();

    let scratch = Scratch::create(&PrivateFs, &root).unwrap();
    let original_path = scratch.path().to_path_buf();
    let (_, mut scratch) = claim_private_profile(&persistent, scratch).unwrap();
    assert!(
        scratch
            .profile()
            .join("gmp-gmpopenh264/2.6.0/libgmpopenh264.dylib")
            .is_file()
    );
    assert!(
        std::fs::read_to_string(scratch.profile().join("prefs.js"))
            .unwrap()
            .contains(version_line)
    );

    scratch.retire();
    scratch.retire();
    let retired = scratch.path().to_path_buf();
    assert!(!original_path.exists());
    assert_eq!(retired.parent(), original_path.parent());
    assert!(retired.join("profile").is_dir());

    remove_scratch(scratch);
    assert!(!retired.exists());
    assert!(plugin_dir.join("libgmpopenh264.dylib").is_file());

    let inside_path = persistent.join("scratch");
    std::fs::create_dir_all(&inside_path).unwrap();
    let inside = Scratch::at(inside_path.clone());
    assert_eq!(
        claim_private_profile(&persistent, inside).unwrap_err(),
        Failure::PrivateProfileInsidePersistent
    );
    assert!(!inside_path.exists());

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn a_browser_that_exits_on_its_own_leaves_no_profile() {
    LocalSet::new()
        .run_until(async {
            let root = unique_temp_dir("self-exit");
            let scratch = Scratch::create(&PrivateFs, &root).unwrap();
            let profile = scratch.profile();
            let scratch_path = scratch.path().to_path_buf();
            let _ = prepare(&PrivateFs, &profile).unwrap();
            let shared = Rc::new(RefCell::new(ScratchSlot::default()));
            let (generation, previous) = shared.borrow_mut().install(scratch);
            assert!(previous.is_none());

            let child = Command::new("/bin/sh")
                .args(["-c", "exit 0"])
                .spawn()
                .unwrap();
            let watch = spawn_exit_watch(child, Rc::clone(&shared), generation);
            let _ = watch.task.await;

            assert!(!profile.exists());
            assert!(!scratch_path.exists());
            assert!(!shared.borrow().is_some());
            let _ = std::fs::remove_dir_all(&root);
        })
        .await;
}

#[tokio::test]
async fn a_stop_whose_browser_does_not_exit_keeps_processes_and_start_closes_them_first() {
    LocalSet::new()
        .run_until(async {
            let root = unique_temp_dir("stuck-stop");
            let scratch = Scratch::create(&PrivateFs, &root).unwrap();
            let profile = scratch.profile();
            let scratch_path = scratch.path().to_path_buf();
            let _ = prepare(&PrivateFs, &profile).unwrap();

            let table = Arc::new(RecordedTable::default());
            let stuck_pid: i64 = 999_222;
            table.put([ProcessRecord {
                pid: stuck_pid,
                parent_pid: i64::from(std::process::id()),
                started: "t0".into(),
                command: format!("/firefox -no-remote -profile {}", profile.display()),
                defunct: false,
            }]);
            table.make_immune([
                (stuck_pid, GuardSignal::Terminate),
                (stuck_pid, GuardSignal::Kill),
            ]);
            let config = dummy_config(&root);
            let mut processes =
                BrowserProcesses::new(&profile, std::process::id(), config.shutdown_policy);
            processes.adopt(&*table);

            let scratch_parent = root.join("next-scratch");
            std::fs::create_dir_all(&scratch_parent).unwrap();
            std::fs::set_permissions(&scratch_parent, std::fs::Permissions::from_mode(0o700))
                .unwrap();
            let scratch_parent_for_factory = scratch_parent.clone();
            let shared_scratch = Rc::new(RefCell::new(ScratchSlot::from_scratch(Some(scratch))));
            let mut lifecycle = RealPrivateLifecycle {
                config: config.clone(),
                machine: None,
                table: Arc::clone(&table),
                clock: Arc::new(SystemClock::default()),
                scratch_factory: Box::new(move || {
                    Scratch::create(&PrivateFs, &scratch_parent_for_factory)
                        .map_err(from_prepare_error)
                }),
                scratch: Rc::clone(&shared_scratch),
                channel: None,
                processes: Some(Arc::new(StdMutex::new(processes))),
                child_pid: Some(999_222),
                exit_rx: None,
                exit_watch: None,
            };

            assert_eq!(lifecycle.stop().await, Err(Failure::DidNotExit));
            assert!(!profile.exists());
            assert!(!scratch_path.exists());
            assert!(!shared_scratch.borrow().is_some());
            assert!(lifecycle.processes.is_some());
            assert!(lifecycle.child_pid.is_none());
            assert!(!lifecycle.has_instance());

            let private_for_adapter = PrivateBrowser::new(&config, None);
            let adapter = Adapter::with_browsers(
                config,
                Outbox::start(io::sink()).unwrap(),
                Browser::default(),
                private_for_adapter,
                SupervisionPolicy::default(),
            );
            let req = Rc::new(Request::received(
                RequestId::new(1).unwrap(),
                DeadlineMs::new(30_000).unwrap(),
            ));
            assert!(matches!(
                lifecycle.start(Rc::clone(&adapter), Rc::clone(&req)).await,
                Err(Failure::DidNotExit)
            ));
            assert!(lifecycle.processes.is_some());
            assert!(
                std::fs::read_dir(&scratch_parent).unwrap().next().is_none(),
                "start must not create a new scratch while stuck processes remain"
            );

            table.exit([stuck_pid]);
            let after_exit = lifecycle.start(Rc::clone(&adapter), req).await;
            assert!(after_exit.is_err());
            assert!(lifecycle.processes.is_none());
            assert!(lifecycle.child_pid.is_none());

            adapter.shut_down().await;
            let _ = std::fs::remove_dir_all(&root);
        })
        .await;
}

#[tokio::test]
async fn a_stop_cancelled_while_jars_close_still_removes_the_profile() {
    LocalSet::new()
        .run_until(async {
            let root = unique_temp_dir("cancel-jars");
            let scratch = Scratch::create(&PrivateFs, &root).unwrap();
            let profile = scratch.profile();
            let scratch_path = scratch.path().to_path_buf();
            let _ = prepare(&PrivateFs, &profile).unwrap();
            let shared_scratch = Rc::new(RefCell::new(ScratchSlot::from_scratch(Some(scratch))));

            let watch_aborted = Rc::new(Cell::new(false));
            let stop_entered = Rc::new(Notify::new());
            struct SlowJarLifecycle {
                watch_aborted: Rc<Cell<bool>>,
                stop_entered: Rc<Notify>,
            }
            impl PrivateLifecycle for SlowJarLifecycle {
                fn abort_exit_watch(&mut self) {
                    self.watch_aborted.set(true);
                }
                fn has_instance(&self) -> bool {
                    true
                }
                fn start<'a>(
                    &'a mut self,
                    _adapter: Rc<Adapter>,
                    _request: Rc<Request>,
                ) -> LocalBoxFuture<'a, Result<(Rc<ExtensionChannel>, FrameSource), Failure>>
                {
                    Box::pin(async { Err(Failure::PrivateNotRunning) })
                }
                fn stop<'a>(&'a mut self) -> LocalBoxFuture<'a, Result<(), Failure>> {
                    let stop_entered = Rc::clone(&self.stop_entered);
                    Box::pin(async move {
                        stop_entered.notify_one();
                        std::future::pending::<Result<(), Failure>>().await
                    })
                }
            }

            let config = dummy_config(&root);
            let private = PrivateBrowser::fake(
                Box::new(SlowJarLifecycle {
                    watch_aborted: Rc::clone(&watch_aborted),
                    stop_entered: Rc::clone(&stop_entered),
                }),
                Rc::new(Cell::new(true)),
                None,
                Rc::clone(&shared_scratch),
            );
            let adapter = Adapter::with_browsers(
                config,
                Outbox::start(io::sink()).unwrap(),
                Browser::default(),
                private,
                SupervisionPolicy::default(),
            );

            let entered = Rc::new(Notify::new());
            let entered_bg = Rc::clone(&entered);
            let slow_jar = tokio::task::spawn_local(async move {
                entered_bg.notify_one();
                std::future::pending::<()>().await;
            });
            adapter.private_jars.borrow_mut().track_closing(slow_jar);
            entered.notified().await;

            let adapter_for_stop = Rc::clone(&adapter);
            let stop_task =
                tokio::task::spawn_local(async move { adapter_for_stop.stop_private().await });
            stop_entered.notified().await;
            stop_task.abort();
            let _ = stop_task.await;

            assert!(!profile.exists());
            assert!(!scratch_path.exists());
            assert!(adapter.private.borrow().scratch_path().is_none());
            assert!(watch_aborted.get());
            let _ = std::fs::remove_dir_all(&root);
        })
        .await;
}

struct FakeMachine {
    identity: LaunchIdentity,
    current_calls: Arc<AtomicUsize>,
    apply_called: Arc<AtomicBool>,
    observed: Arc<StdMutex<Vec<Option<LaunchGraphics>>>>,
}

impl MachineSource for FakeMachine {
    fn apply(&mut self) -> Result<(), MachineSetupError> {
        self.apply_called.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn current(&mut self) -> Result<LaunchIdentity, MachineSetupError> {
        self.current_calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.identity.clone())
    }

    fn observe_graphics(
        &mut self,
        graphics: Option<LaunchGraphics>,
    ) -> Result<(), MachineSetupError> {
        self.observed.lock().unwrap().push(graphics);
        Ok(())
    }

    fn take_reports(&mut self) -> Vec<MachineReport> {
        Vec::new()
    }
}

fn sample_identity() -> LaunchIdentity {
    LaunchIdentity {
        screen: Size {
            width: 1440,
            height: 900,
        },
        available: Area {
            left: 0,
            top: 25,
            width: 1440,
            height: 875,
        },
        pixel_ratio: 2,
        colour_depth: 24,
        hdr: false,
        refresh_rate: 60,
        graphics: None,
        fonts: vec!["Helvetica".into()],
        logical_cores: 8,
        time_zone: "UTC".into(),
        languages: vec!["en-US".into()],
    }
}

#[tokio::test]
async fn the_private_browser_never_reaps_leftovers_and_reports_no_renderer_or_launch_config() {
    LocalSet::new()
        .run_until(async {
            let root = unique_temp_dir("real-priv");
            let browser_dir = root.join("browser");
            let platform = LaunchPlatform::current();
            let app = match platform {
                LaunchPlatform::MacOs => browser_dir.join("Firefox.app"),
                LaunchPlatform::Linux => browser_dir.clone(),
            };
            let executable = platform.executable(&app);
            std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
            std::fs::write(&executable, "#!/bin/sh\nexit 1\n").unwrap();
            std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
            let ini = platform.application_ini(&app);
            std::fs::create_dir_all(ini.parent().unwrap()).unwrap();
            std::fs::write(&ini, "[App]\nVersion=160.0\nBuildID=20261101000000\n").unwrap();
            std::fs::write(
                platform.patch_manifest(&app),
                r#"{"format": 1, "tag": "FIREFOX_160_0_RELEASE", "patches": []}"#,
            )
            .unwrap();

            let mut config = dummy_config(&root);
            config.patch_gates = PatchGates::new([]).unwrap();
            let current_calls = Arc::new(AtomicUsize::new(0));
            let apply_called = Arc::new(AtomicBool::new(false));
            let observed = Arc::new(StdMutex::new(Vec::new()));
            let machine: SharedMachine = Arc::new(StdMutex::new(Box::new(FakeMachine {
                identity: sample_identity(),
                current_calls: Arc::clone(&current_calls),
                apply_called: Arc::clone(&apply_called),
                observed: Arc::clone(&observed),
            })));

            let table = Arc::new(RecordedTable::default());
            let orphan_pid: i64 = 777_001;
            let main_exec = platform.executable(&launch_install(&config.browser_home()));
            table.put([ProcessRecord {
                pid: orphan_pid,
                parent_pid: 1,
                started: "t0".into(),
                command: format!(
                    "{} -no-remote -profile {}",
                    main_exec.display(),
                    config.profile_dir().display()
                ),
                defunct: false,
            }]);

            let scratch_parent = root.join("scratches");
            std::fs::create_dir_all(&scratch_parent).unwrap();
            std::fs::set_permissions(&scratch_parent, std::fs::Permissions::from_mode(0o700))
                .unwrap();
            let scratch_parent_clone = scratch_parent.clone();
            let private = PrivateBrowser::real_with(
                &config,
                Some(machine),
                Arc::clone(&table),
                Arc::new(SystemClock::default()),
                Box::new(move || {
                    Scratch::create(&PrivateFs, &scratch_parent_clone).map_err(from_prepare_error)
                }),
            );
            let (mut tap, outbox) = EventTap::new();
            let adapter = Adapter::with_browsers(
                config,
                outbox,
                Browser::default(),
                private,
                SupervisionPolicy::default(),
            );
            tap.greet(&adapter);
            let initial_events = tap.flush().await;
            assert_eq!(initial_events.len(), 1);

            let req = Rc::new(Request::received(
                RequestId::new(1).unwrap(),
                DeadlineMs::new(30_000).unwrap(),
            ));
            let outcome = create_tab(
                Rc::clone(&adapter),
                req,
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session".into()),
                },
            )
            .await;
            assert_eq!(outcome, Err(Failure::ExitedWhileStarting));

            assert!(table.sent().is_empty());
            assert_eq!(current_calls.load(Ordering::SeqCst), 1);
            assert!(!apply_called.load(Ordering::SeqCst));
            assert!(observed.lock().unwrap().is_empty());
            let events = tap.flush().await;
            assert!(
                !events.iter().any(|event| matches!(
                    event,
                    Event::LaunchConfiguration { .. } | Event::MachineReport { .. }
                )),
                "unexpected events: {events:?}"
            );
            assert!(
                std::fs::read_dir(&scratch_parent).unwrap().next().is_none(),
                "scratch directory was left behind after failed private launch"
            );

            adapter.shut_down().await;
            let _ = tap.finish().await;
            let _ = std::fs::remove_dir_all(&root);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn restart_over_lost_private_browser_retires_old_tabs_keeps_new_scratch_and_one_watchdog() {
    LocalSet::new()
        .run_until(async {
            let root = unique_temp_dir("restart-lost");
            let mut rig =
                RouterRig::new(DEFAULT_PRIVATE_IDLE_STOP, SupervisionPolicy::default()).await;

            let first_tab = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-1".into()),
                },
            )
            .await
            .unwrap();

            let first_scratch = Scratch::create(&PrivateFs, &root).unwrap();
            let first_scratch_path = first_scratch.path().to_path_buf();
            let scratch_slot = rig.adapter.private.borrow().scratch_slot();
            let (first_gen, _) = scratch_slot.borrow_mut().install(first_scratch);

            let old_exit_gate = Rc::new(Notify::new());
            let old_exit_gate_bg = Rc::clone(&old_exit_gate);
            let old_slot_bg = Rc::clone(&scratch_slot);
            let delayed_old_exit_watch = tokio::task::spawn_local(async move {
                old_exit_gate_bg.notified().await;
                remove_scratch_generation_async(&old_slot_bg, first_gen).await;
            });

            if let Some(channel) = rig.adapter.private.borrow().channel() {
                channel.close();
            }
            rig.private.running.set(false);
            rig.private.peer_state.borrow_mut().next_handle = 1;

            let second_tab = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-2".into()),
                },
            )
            .await
            .unwrap();
            assert_ne!(first_tab.tab_id, second_tab.tab_id);
            assert_eq!(rig.private.stop_calls.get(), 1);
            assert_eq!(rig.private.start_calls.get(), 2);
            assert!(!first_scratch_path.exists());

            let events = rig.tap.flush().await;
            assert_eq!(
                events,
                [Event::PageClosed {
                    tab_id: first_tab.tab_id.clone()
                }]
            );
            assert_eq!(
                rig.adapter.tabs.borrow().private_tab_ids(),
                vec![second_tab.tab_id.clone()]
            );

            let second_scratch = Scratch::create(&PrivateFs, &root).unwrap();
            let second_scratch_path = second_scratch.path().to_path_buf();
            let _ = scratch_slot.borrow_mut().install(second_scratch);

            old_exit_gate.notify_one();
            let _ = delayed_old_exit_watch.await;
            assert!(
                second_scratch_path.is_dir(),
                "old exit watch deleted the new browser's scratch"
            );

            rig.private.probe_calls.set(0);
            tokio::time::advance(Duration::from_secs(15)).await;
            yield_many().await;
            assert_eq!(
                rig.private.probe_calls.get(),
                1,
                "expected exactly one active watchdog"
            );

            let _ = rig.finish().await;
            let _ = std::fs::remove_dir_all(&root);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn open_private_tab_refuses_to_bind_when_private_channel_changed() {
    LocalSet::new()
        .run_until(async {
            let rig = RouterRig::new(DEFAULT_PRIVATE_IDLE_STOP, SupervisionPolicy::default()).await;

            let _first = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-1".into()),
                },
            )
            .await
            .unwrap();

            let entered = Rc::new(Notify::new());
            let release = Rc::new(Notify::new());
            {
                let mut state = rig.private.peer_state.borrow_mut();
                state.open_jar_tab_entered = Some(Rc::clone(&entered));
                state.open_jar_tab_release = Some(Rc::clone(&release));
            }

            let adapter_for_open = Rc::clone(&rig.adapter);
            let req = rig.req();
            let opening = tokio::task::spawn_local(async move {
                open_private_tab(&adapter_for_open, &req, None, None, "session-1".into()).await
            });
            entered.notified().await;

            let (new_ours, _new_theirs) = UnixStream::pair().unwrap();
            let (replacement, _reader) =
                ExtensionChannel::establish(new_ours, FrameDecoder::default());
            rig.adapter
                .private
                .borrow_mut()
                .set_channel(Some(replacement));
            rig.adapter.reset_browser_tabs(BrowserKind::Private);
            release.notify_one();

            assert_eq!(opening.await.unwrap(), Err(Failure::ChannelLost));
            assert!(rig.adapter.tabs.borrow().private_tab_ids().is_empty());

            let _ = rig.finish().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn failed_private_close_tab_forgets_binding_and_allows_idle_stop() {
    LocalSet::new()
        .run_until(async {
            let rig = RouterRig::new(DEFAULT_PRIVATE_IDLE_STOP, SupervisionPolicy::default()).await;

            let tab = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-1".into()),
                },
            )
            .await
            .unwrap();

            rig.private.peer_state.borrow_mut().fail_close = true;
            let result = close_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CloseTab {
                    tab_id: tab.tab_id.clone(),
                },
            )
            .await;
            assert!(result.is_err());
            assert!(!rig.adapter.tabs.borrow().has_private_tabs());
            assert!(rig.adapter.private_jars.borrow().names().is_empty());

            tokio::time::advance(DEFAULT_PRIVATE_IDLE_STOP).await;
            yield_many().await;
            assert!(!rig.adapter.private_running());
            assert_eq!(rig.private.stop_calls.get(), 1);

            let _ = rig.finish().await;
        })
        .await;
}

#[test]
fn resolve_lenient_resolves_symlinks_before_parent_dir() {
    let root = unique_temp_dir("resolve-sym");
    let persistent = root.join("persistent");
    let persistent_sub = persistent.join("sub");
    let outside = root.join("outside");
    std::fs::create_dir_all(&persistent_sub).unwrap();
    std::fs::create_dir_all(&outside).unwrap();

    let link = outside.join("link");
    std::os::unix::fs::symlink(&persistent_sub, &link).unwrap();

    let traversed = link.join("..").join("scratch");
    assert_eq!(
        resolve_lenient(&traversed),
        std::fs::canonicalize(&persistent).unwrap().join("scratch")
    );

    let nonexistent_persistent = root.join("missing").join("persistent");
    let link_to_missing = outside.join("missing-link");
    std::os::unix::fs::symlink(nonexistent_persistent.join("sub"), &link_to_missing).unwrap();
    assert_eq!(
        claim_private_profile(
            &nonexistent_persistent,
            Scratch::at(link_to_missing.join("..").join("scratch")),
        )
        .unwrap_err(),
        Failure::PrivateProfileInsidePersistent
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn failed_profile_preparation_returns_error_and_removes_scratch_without_panicking() {
    LocalSet::new()
        .run_until(async {
            let root = unique_temp_dir("prep-fail");
            let browser_dir = root.join("browser");
            let platform = LaunchPlatform::current();
            let app = match platform {
                LaunchPlatform::MacOs => browser_dir.join("Firefox.app"),
                LaunchPlatform::Linux => browser_dir.clone(),
            };
            let executable = platform.executable(&app);
            std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
            std::fs::write(&executable, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
            let ini = platform.application_ini(&app);
            std::fs::create_dir_all(ini.parent().unwrap()).unwrap();
            std::fs::write(&ini, "[App]\nVersion=160.0\nBuildID=20261101000000\n").unwrap();
            std::fs::write(
                platform.patch_manifest(&app),
                r#"{"format": 1, "tag": "FIREFOX_160_0_RELEASE", "patches": []}"#,
            )
            .unwrap();

            let mut config = dummy_config(&root);
            config.patch_gates = PatchGates::new([]).unwrap();
            let scratch_parent = root.join("scratches");
            std::fs::create_dir_all(&scratch_parent).unwrap();
            std::fs::set_permissions(&scratch_parent, std::fs::Permissions::from_mode(0o700))
                .unwrap();
            let scratch_parent_for_factory = scratch_parent.clone();
            let private = PrivateBrowser::real_with(
                &config,
                None,
                Arc::new(RecordedTable::default()),
                Arc::new(SystemClock::default()),
                Box::new(move || {
                    let scratch = Scratch::create(&PrivateFs, &scratch_parent_for_factory)
                        .map_err(from_prepare_error)?;
                    std::fs::write(scratch.browser_home(), b"not a directory").unwrap();
                    Ok(scratch)
                }),
            );
            let adapter = Adapter::with_browsers(
                config,
                Outbox::start(io::sink()).unwrap(),
                Browser::default(),
                private,
                SupervisionPolicy::default(),
            );
            let req = Rc::new(Request::received(
                RequestId::new(1).unwrap(),
                DeadlineMs::new(30_000).unwrap(),
            ));
            let outcome = create_tab(
                Rc::clone(&adapter),
                req,
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session".into()),
                },
            )
            .await;
            assert!(outcome.is_err());
            assert!(
                std::fs::read_dir(&scratch_parent).unwrap().next().is_none(),
                "scratch directory was left behind after failed profile preparation"
            );

            adapter.shut_down().await;
            let _ = std::fs::remove_dir_all(&root);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_stale_probe_from_an_older_browser_does_not_retire_a_fresh_restart() {
    LocalSet::new()
        .run_until(async {
            let supervision = SupervisionPolicy {
                probe_retry_pause: Span::from_secs(1),
                ..SupervisionPolicy::default()
            };
            let mut rig = RouterRig::new(DEFAULT_PRIVATE_IDLE_STOP, supervision).await;

            let first = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-1".into()),
                },
            )
            .await
            .unwrap();
            let first_generation = rig.adapter.private.borrow().generation();

            let probe_entered = Rc::new(Notify::new());
            let probe_release = Rc::new(Notify::new());
            let probe_entered_bg = Rc::clone(&probe_entered);
            let probe_release_bg = Rc::clone(&probe_release);
            let stale_probe: ProbeOverride = Rc::new(move |_limit| {
                let entered = Rc::clone(&probe_entered_bg);
                let release = Rc::clone(&probe_release_bg);
                Box::pin(async move {
                    entered.notify_one();
                    release.notified().await;
                    ProbeOutcome::Failed
                })
            });
            rig.adapter.private.borrow_mut().probe_override = Some(stale_probe);
            rig.adapter.probe_private_soon();
            probe_entered.notified().await;

            if let Some(channel) = rig.adapter.private.borrow().channel() {
                channel.close();
            }
            rig.private.running.set(false);

            let second = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("session-2".into()),
                },
            )
            .await
            .unwrap();
            assert_ne!(first.tab_id, second.tab_id);
            assert!(rig.adapter.private.borrow().generation() > first_generation);
            let stops_after_restart = rig.private.stop_calls.get();

            probe_release.notify_one();
            yield_many().await;
            rig.adapter
                .retire_private_for(PrivateCaller::Probe, first_generation)
                .await;

            assert!(rig.adapter.private_running());
            assert_eq!(rig.private.stop_calls.get(), stops_after_restart);
            assert_eq!(
                rig.adapter.tabs.borrow().private_tab_ids(),
                vec![second.tab_id]
            );
            let _ = rig.tap.flush().await;

            let _ = rig.finish().await;
        })
        .await;
}

fn protocol_point(x: f64, y: f64) -> ProtocolPoint {
    ProtocolPoint {
        x: FiniteF64::new(x).unwrap(),
        y: FiniteF64::new(y).unwrap(),
    }
}

fn viewport_reply(id: &Value) -> Value {
    json!({
        "type": "response",
        "id": id,
        "result": {
            "value": {
                "clientWidth": 800,
                "clientHeight": 600,
                "scrollX": 0,
                "scrollY": 0,
                "screenX": 0,
                "screenY": 0,
            }
        }
    })
}

#[tokio::test]
async fn observation_and_page_data_route_to_private_browser_and_probe_on_crash() {
    LocalSet::new()
        .run_until(async {
            let mut rig =
                RouterRig::new(DEFAULT_PRIVATE_IDLE_STOP, SupervisionPolicy::default()).await;

            let main_tab = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: None,
                },
            )
            .await
            .unwrap();
            let private_tab = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("obs".into()),
                },
            )
            .await
            .unwrap();

            rig.private.peer_state.borrow_mut().custom_reply =
                Some(Rc::new(|method, params, id| {
                    if method != "page_run" {
                        return None;
                    }
                    let result = if params.get("fn").and_then(Value::as_str) == Some("embeddedData")
                    {
                        json!({"value": {"embedded": [], "meta": {}}})
                    } else {
                        json!({"value": "from-private"})
                    };
                    Some(json!({"type": "response", "id": id, "result": result}))
                }));

            let script_out = run_page_script(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::RunPageScript {
                    tab_id: private_tab.tab_id.clone(),
                    script: "return 'from-private'".into(),
                    argument: ProtocolJson::Null,
                },
            )
            .await
            .unwrap();
            assert_eq!(script_out, ProtocolJson::String("from-private".into()));
            assert_eq!(rig.private.calls_to("page_run").len(), 1);
            assert!(
                !rig.main_state
                    .borrow()
                    .calls
                    .iter()
                    .any(|(method, _)| method == "page_run")
            );

            rig.adapter.extension_event(
                BrowserKind::Main,
                FirefoxEvent::DataRequest {
                    tab: TabHandle::new("1"),
                    request: DataRequest::new("r-main"),
                },
            );
            rig.adapter.extension_event(
                BrowserKind::Main,
                FirefoxEvent::DataResponse {
                    tab: TabHandle::new("1"),
                    request: DataRequest::new("r-main"),
                    url: "https://main.test/api".into(),
                    declared: Some("application/json".into()),
                    length: None,
                    body: true,
                    skipped: None,
                    navigation: false,
                },
            );
            rig.adapter.extension_event(
                BrowserKind::Main,
                FirefoxEvent::DataBody {
                    tab: TabHandle::new("1"),
                    request: DataRequest::new("r-main"),
                    body: DataEnd::Body("eyJzb3VyY2UiOiJtYWluIn0=".into()),
                },
            );

            rig.adapter.extension_event(
                BrowserKind::Private,
                FirefoxEvent::DataRequest {
                    tab: TabHandle::new("1"),
                    request: DataRequest::new("r-priv"),
                },
            );
            rig.adapter.extension_event(
                BrowserKind::Private,
                FirefoxEvent::DataResponse {
                    tab: TabHandle::new("1"),
                    request: DataRequest::new("r-priv"),
                    url: "https://private.test/api".into(),
                    declared: Some("application/json".into()),
                    length: None,
                    body: true,
                    skipped: None,
                    navigation: false,
                },
            );
            rig.adapter.extension_event(
                BrowserKind::Private,
                FirefoxEvent::DataBody {
                    tab: TabHandle::new("1"),
                    request: DataRequest::new("r-priv"),
                    body: DataEnd::Body("eyJzb3VyY2UiOiJwcml2YXRlIn0=".into()),
                },
            );

            let data = page_data(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::PageData {
                    tab_id: private_tab.tab_id.clone(),
                    quiet_ms: 150,
                    hold_ms: 1_000,
                    timeout_ms: 1_000,
                },
            )
            .await
            .unwrap();
            assert_eq!(data.responses.len(), 1);
            assert_eq!(data.responses[0].url, "https://private.test/api");
            assert_eq!(
                data.responses[0].content,
                Bytes::from(br#"{"source":"private"}"#.to_vec())
            );
            assert!(
                !rig.main_state
                    .borrow()
                    .calls
                    .iter()
                    .any(|(method, _)| method == "page_run")
            );

            rig.private.peer_state.borrow_mut().healthy = false;
            rig.private.peer_state.borrow_mut().custom_reply = Some(Rc::new(|method, _, id| {
                (method == "page_run").then(|| {
                    json!({
                        "type": "response",
                        "id": id,
                        "error": {"class": "other", "detail": "crashed"}
                    })
                })
            }));
            let failed = run_page_script(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::RunPageScript {
                    tab_id: private_tab.tab_id.clone(),
                    script: "return 1".into(),
                    argument: ProtocolJson::Null,
                },
            )
            .await;
            assert!(failed.is_err());
            yield_many().await;
            assert!(!rig.adapter.private_running());
            let events = rig.tap.flush().await;
            assert!(events.contains(&Event::PageClosed {
                tab_id: private_tab.tab_id,
            }));
            assert!(rig.adapter.tabs.borrow().binding(&main_tab.tab_id).is_ok());

            let _ = rig.finish().await;
        })
        .await;
}

#[tokio::test]
async fn input_and_upload_route_to_private_browser_and_clean_up_held_pointer() {
    LocalSet::new()
        .run_until(async {
            let mut rig =
                RouterRig::new(DEFAULT_PRIVATE_IDLE_STOP, SupervisionPolicy::default()).await;

            let input_handler: CustomPeerReply = Rc::new(|method, params, id| match method {
                "input_read" => match params.get("name").and_then(Value::as_str) {
                    Some("viewport") => Some(viewport_reply(id)),
                    Some("choice") => Some(json!({
                        "type": "response",
                        "id": id,
                        "result": {"value": {"checkable": false, "hidden": null, "labelled": false}}
                    })),
                    Some("inputAllowed") => Some(json!({
                        "type": "response",
                        "id": id,
                        "result": {"value": true}
                    })),
                    Some("actionable") => Some(json!({
                        "type": "response",
                        "id": id,
                        "result": {
                            "value": {
                                "ready": true,
                                "box": [10, 10, 40, 20],
                                "view": {
                                    "clientWidth": 800,
                                    "clientHeight": 600,
                                    "scrollX": 0,
                                    "scrollY": 0,
                                    "screenX": 0,
                                    "screenY": 0,
                                }
                            }
                        }
                    })),
                    Some("revealRoute") => Some(json!({
                        "type": "response",
                        "id": id,
                        "result": {"value": null}
                    })),
                    _ => None,
                },
                "input_covered" => Some(json!({"type": "response", "id": id, "result": null})),
                "upload_arm" => {
                    Some(json!({"type": "response", "id": id, "result": {"window": 7}}))
                }
                "upload_answered" => {
                    Some(json!({"type": "response", "id": id, "result": "answered"}))
                }
                _ => None,
            });
            rig.main_state.borrow_mut().custom_reply = Some(Rc::clone(&input_handler));
            rig.private.peer_state.borrow_mut().custom_reply = Some(Rc::clone(&input_handler));

            let main_tab = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: None,
                },
            )
            .await
            .unwrap();
            let private_tab = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("inp".into()),
                },
            )
            .await
            .unwrap();

            drag_at(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::DragAt {
                    tab_id: main_tab.tab_id.clone(),
                    start: protocol_point(10.0, 10.0),
                    end: protocol_point(40.0, 40.0),
                    scroll: protocol_point(0.0, 0.0),
                    hold: true,
                },
            )
            .await
            .unwrap();
            let main_calls_before_private = rig.main_state.borrow().calls.len();

            drag_at(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::DragAt {
                    tab_id: private_tab.tab_id.clone(),
                    start: protocol_point(20.0, 20.0),
                    end: protocol_point(60.0, 60.0),
                    scroll: protocol_point(0.0, 0.0),
                    hold: true,
                },
            )
            .await
            .unwrap();
            assert_eq!(
                rig.main_state.borrow().calls.len(),
                main_calls_before_private
            );
            assert_eq!(rig.private.calls_to("input_run").len(), 1);
            assert!(
                rig.adapter
                    .input
                    .borrow()
                    .held(&private_tab.tab_id)
                    .is_some()
            );

            close_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CloseTab {
                    tab_id: private_tab.tab_id.clone(),
                },
            )
            .await
            .unwrap();
            assert_eq!(
                rig.main_state.borrow().calls.len(),
                main_calls_before_private
            );
            assert_eq!(rig.private.calls_to("input_release").len(), 1);
            assert!(
                rig.adapter
                    .input
                    .borrow()
                    .held(&private_tab.tab_id)
                    .is_none()
            );
            assert!(rig.adapter.input.borrow().held(&main_tab.tab_id).is_some());

            let private_tab_two = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("inp-2".into()),
                },
            )
            .await
            .unwrap();
            let adapter_for_upload = Rc::clone(&rig.adapter);
            let upload_handle = rig
                .adapter
                .tabs
                .borrow()
                .binding(&private_tab_two.tab_id)
                .unwrap()
                .handle;
            rig.private.peer_state.borrow_mut().custom_reply =
                Some(Rc::new(move |method, params, id| {
                    if method == "input_run" {
                        adapter_for_upload.extension_event(
                            BrowserKind::Private,
                            FirefoxEvent::FileChooserOpened {
                                tab: TabHandle::new(upload_handle.clone()),
                            },
                        );
                    }
                    input_handler(method, params, id)
                }));

            upload(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::Upload {
                    tab_id: private_tab_two.tab_id.clone(),
                    target: PageTarget::new(0, "doc-1", "file-1").token().unwrap(),
                    file: UploadFile {
                        name: "report.txt".into(),
                        content: Bytes::from(b"secret".to_vec()),
                    },
                },
            )
            .await
            .unwrap();
            assert_eq!(
                rig.main_state.borrow().calls.len(),
                main_calls_before_private
            );
            assert_eq!(rig.private.calls_to("upload_arm").len(), 1);
            assert_eq!(
                rig.private.calls_to("input_close_choosers_on_press").len(),
                1
            );
            assert_eq!(rig.private.calls_to("upload_answered").len(), 1);
            assert_eq!(rig.private.calls_to("input_keep_choosers").len(), 1);
            assert_eq!(rig.private.calls_to("upload_disarm").len(), 1);
            let events_after_upload = rig.tap.flush().await;
            assert!(
                !events_after_upload
                    .iter()
                    .any(|event| matches!(event, Event::FileChooserOpened { .. }))
            );

            drag_at(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::DragAt {
                    tab_id: private_tab_two.tab_id.clone(),
                    start: protocol_point(15.0, 15.0),
                    end: protocol_point(35.0, 35.0),
                    scroll: protocol_point(0.0, 0.0),
                    hold: true,
                },
            )
            .await
            .unwrap();
            let _ = rig.tap.flush().await;

            rig.adapter.retire_private(PrivateCaller::Watchdog).await;
            let crash_events = rig.tap.flush().await;
            assert!(crash_events.contains(&Event::PointerHeld {
                tab_id: private_tab_two.tab_id.clone(),
                point: None,
            }));
            assert!(crash_events.contains(&Event::PageClosed {
                tab_id: private_tab_two.tab_id,
            }));
            assert!(rig.adapter.input.borrow().held(&main_tab.tab_id).is_some());

            let _ = rig.finish().await;
        })
        .await;
}

#[tokio::test]
async fn dialogs_on_private_tab_route_dismiss_and_answer_to_private_and_clean_up_on_crash() {
    LocalSet::new()
        .run_until(async {
            let mut rig =
                RouterRig::new(DEFAULT_PRIVATE_IDLE_STOP, SupervisionPolicy::default()).await;

            let main_tab = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: None,
                },
            )
            .await
            .unwrap();
            let private_tab = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("dlg".into()),
                },
            )
            .await
            .unwrap();
            let _ = rig.tap.flush().await;

            rig.adapter.extension_event(
                BrowserKind::Private,
                FirefoxEvent::DialogOpened {
                    tab: TabHandle::new("1"),
                    dialog: DialogHandle::new("d-unheld"),
                    kind: WireDialogKind::Confirm,
                    message: "Leave?".into(),
                    default: String::new(),
                },
            );
            yield_many().await;
            let unheld_events = rig.tap.flush().await;
            assert_eq!(
                unheld_events,
                [Event::DialogOpened {
                    tab_id: private_tab.tab_id.clone(),
                    dialog: Dialog {
                        kind: DialogKind::Confirm,
                        message: "Leave?".into(),
                        default_value: String::new(),
                    },
                    held: false,
                }]
            );
            let answers = rig.private.calls_to("dialog_answer");
            assert_eq!(answers.len(), 1);
            assert_eq!(answers[0]["dialog"], json!("d-unheld"));
            assert_eq!(answers[0]["accept"], json!(false));
            assert!(
                !rig.main_state
                    .borrow()
                    .calls
                    .iter()
                    .any(|(method, _)| method == "dialog_answer")
            );

            let hold_id = RequestId::new(900).unwrap();
            hold_dialogs(
                &rig.adapter,
                ops::HoldDialogs {
                    tab_id: private_tab.tab_id.clone(),
                },
                hold_id,
            )
            .unwrap();
            rig.adapter.extension_event(
                BrowserKind::Private,
                FirefoxEvent::DialogOpened {
                    tab: TabHandle::new("1"),
                    dialog: DialogHandle::new("d-held"),
                    kind: WireDialogKind::Prompt,
                    message: "Name?".into(),
                    default: "anon".into(),
                },
            );
            yield_many().await;
            let held_events = rig.tap.flush().await;
            assert_eq!(
                held_events,
                [Event::DialogOpened {
                    tab_id: private_tab.tab_id.clone(),
                    dialog: Dialog {
                        kind: DialogKind::Prompt,
                        message: "Name?".into(),
                        default_value: "anon".into(),
                    },
                    held: true,
                }]
            );
            assert_eq!(rig.private.calls_to("dialog_answer").len(), 1);

            settle(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::Settle {
                    tab_id: private_tab.tab_id.clone(),
                    include_frames: false,
                    quiet_ms: 50,
                    timeout_ms: 500,
                },
            )
            .await
            .unwrap();
            assert!(rig.private.calls_to("page_run").is_empty());

            answer_dialog(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::AnswerDialog {
                    tab_id: private_tab.tab_id.clone(),
                    accept: true,
                    text: Some("ada".into()),
                },
            )
            .await
            .unwrap();
            let answers = rig.private.calls_to("dialog_answer");
            assert_eq!(answers.len(), 2);
            assert_eq!(answers[0]["dialog"], json!("d-unheld"));
            assert_eq!(answers[0]["accept"], json!(false));
            assert_eq!(answers[1]["dialog"], json!("d-held"));
            assert_eq!(answers[1]["accept"], json!(true));
            assert_eq!(answers[1]["text"], json!("ada"));
            assert!(
                !rig.main_state
                    .borrow()
                    .calls
                    .iter()
                    .any(|(method, _)| method == "dialog_answer")
            );
            let answered_events = rig.tap.flush().await;
            assert_eq!(
                answered_events,
                [Event::DialogClosed {
                    tab_id: private_tab.tab_id.clone(),
                }]
            );

            let main_hold_id = RequestId::new(901).unwrap();
            hold_dialogs(
                &rig.adapter,
                ops::HoldDialogs {
                    tab_id: main_tab.tab_id.clone(),
                },
                main_hold_id,
            )
            .unwrap();
            rig.adapter.extension_event(
                BrowserKind::Main,
                FirefoxEvent::DialogOpened {
                    tab: TabHandle::new("1"),
                    dialog: DialogHandle::new("d-main"),
                    kind: WireDialogKind::Confirm,
                    message: "Main?".into(),
                    default: String::new(),
                },
            );
            rig.adapter.extension_event(
                BrowserKind::Private,
                FirefoxEvent::DialogOpened {
                    tab: TabHandle::new("1"),
                    dialog: DialogHandle::new("d-priv-crash"),
                    kind: WireDialogKind::Confirm,
                    message: "Crash?".into(),
                    default: String::new(),
                },
            );
            let _ = rig.tap.flush().await;

            rig.adapter.retire_private(PrivateCaller::Watchdog).await;
            let crash_events = rig.tap.flush().await;
            assert_eq!(
                crash_events,
                [
                    Event::DialogClosed {
                        tab_id: private_tab.tab_id.clone(),
                    },
                    Event::PageClosed {
                        tab_id: private_tab.tab_id,
                    },
                ]
            );

            answer_dialog(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::AnswerDialog {
                    tab_id: main_tab.tab_id.clone(),
                    accept: true,
                    text: None,
                },
            )
            .await
            .unwrap();
            let main_answers: Vec<Value> = rig
                .main_state
                .borrow()
                .calls
                .iter()
                .filter(|(method, _)| method == "dialog_answer")
                .map(|(_, params)| params.clone())
                .collect();
            assert_eq!(main_answers.len(), 1);
            assert_eq!(main_answers[0]["dialog"], json!("d-main"));
            assert_eq!(main_answers[0]["accept"], json!(true));
            release_dialogs(
                &rig.adapter,
                ops::ReleaseDialogs {
                    hold: betake_adapter_protocol::HoldId(hold_id.get()),
                },
                RequestId::new(902).unwrap(),
            )
            .unwrap();
            release_dialogs(
                &rig.adapter,
                ops::ReleaseDialogs {
                    hold: betake_adapter_protocol::HoldId(main_hold_id.get()),
                },
                RequestId::new(903).unwrap(),
            )
            .unwrap();

            let _ = rig.finish().await;
        })
        .await;
}

#[tokio::test]
async fn downloads_on_private_tab_use_private_scratch_and_channel_even_after_tab_closes() {
    LocalSet::new()
        .run_until(async {
            let root = unique_temp_dir("dl-private");
            let main_profile = root.join("main-profile");
            let main_dl = main_profile.join(DOWNLOAD_FOLDER);
            std::fs::create_dir_all(&main_dl).unwrap();
            let scratch_root = root.join("scratch");
            std::fs::create_dir_all(scratch_root.join("profile").join(DOWNLOAD_FOLDER)).unwrap();
            let private_dl = scratch_root.join("profile").join(DOWNLOAD_FOLDER);

            let mut config = dummy_config(&root);
            config.profile_dir = Some(main_profile);
            config.scripted_browser = Some(PathBuf::from("/no/scripted"));
            let (mut tap, outbox) = EventTap::new();
            let controls = FakePrivateControls::new();
            let scratch_slot = Rc::new(RefCell::new(ScratchSlot::default()));
            let private = PrivateBrowser::fake(
                Box::new(FakePrivateLifecycle {
                    controls: Rc::clone(&controls),
                }),
                Rc::clone(&controls.running),
                None,
                Rc::clone(&scratch_slot),
            );
            let adapter = Adapter::with_browsers(
                config,
                outbox,
                Browser::default(),
                private,
                SupervisionPolicy::default(),
            );

            let (ours, theirs) = UnixStream::pair().unwrap();
            let (main_channel, reader) = ExtensionChannel::establish(ours, FrameDecoder::default());
            if let Browser::Scripted(scripted) = &mut *adapter.browser.borrow_mut() {
                scripted.channel = Some(Rc::clone(&main_channel));
            }
            let reader_channel = Rc::clone(&main_channel);
            let reader_adapter = Rc::clone(&adapter);
            tokio::task::spawn_local(async move {
                reader
                    .run(
                        &reader_channel,
                        |event| {
                            if reader_adapter
                                .is_active_channel_for(BrowserKind::Main, &reader_channel)
                            {
                                reader_adapter.extension_event(BrowserKind::Main, event);
                            }
                        },
                        |header, payload| {
                            if reader_adapter
                                .is_active_channel_for(BrowserKind::Main, &reader_channel)
                            {
                                reader_adapter.extension_binary(
                                    BrowserKind::Main,
                                    &reader_channel,
                                    header,
                                    payload,
                                );
                            }
                        },
                    )
                    .await;
                reader_adapter.channel_closed(BrowserKind::Main, &reader_channel);
            });
            let main_state = Rc::new(RefCell::new(FakePeerState::default()));
            let main_peer_task = spawn_fake_peer(theirs, Rc::clone(&main_state));
            tap.greet(&adapter);
            let _ = tap.flush().await;

            let req = |id: i64| {
                Rc::new(Request::received(
                    RequestId::new(id).unwrap(),
                    DeadlineMs::new(30_000).unwrap(),
                ))
            };

            let main_tab = create_tab(
                Rc::clone(&adapter),
                req(1),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: None,
                },
            )
            .await
            .unwrap();
            let private_tab = create_tab(
                Rc::clone(&adapter),
                req(2),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("dl".into()),
                },
            )
            .await
            .unwrap();
            let _ = scratch_slot.borrow_mut().install(Scratch::at(scratch_root));

            controls.peer_state.borrow_mut().custom_reply = Some(Rc::new(|method, _, id| {
                (method == "download_await")
                    .then(|| json!({"type": "response", "id": id, "result": {"loading": "https://private.test/file.bin"}}))
            }));
            let waited = await_download(
                Rc::clone(&adapter),
                req(3),
                ops::AwaitDownload {
                    tab_id: private_tab.tab_id.clone(),
                    since_ms: 0,
                    timeout_ms: 500,
                },
            )
            .await
            .unwrap();
            assert_eq!(
                waited,
                DownloadWait {
                    started: false,
                    loading: Some("https://private.test/file.bin".into()),
                }
            );
            assert_eq!(controls.calls_to("download_await").len(), 1);
            assert!(
                !main_state
                    .borrow()
                    .calls
                    .iter()
                    .any(|(method, _)| method == "download_await")
            );

            let main_file = main_dl.join("main.txt");
            let private_file = private_dl.join("private.txt");
            std::fs::write(&main_file, b"main-bytes").unwrap();
            std::fs::write(&private_file, b"private-bytes").unwrap();

            adapter.extension_event(
                BrowserKind::Main,
                FirefoxEvent::DownloadStarted {
                    tab: TabHandle::new("1"),
                    download: DownloadHandle::new("dl-1"),
                    filename: "main.txt".into(),
                    declared: "text/plain".into(),
                },
            );
            adapter.extension_event(
                BrowserKind::Private,
                FirefoxEvent::DownloadStarted {
                    tab: TabHandle::new("1"),
                    download: DownloadHandle::new("dl-1"),
                    filename: "private.txt".into(),
                    declared: "text/plain".into(),
                },
            );
            adapter.extension_event(
                BrowserKind::Main,
                FirefoxEvent::DownloadFinished {
                    tab: TabHandle::new("1"),
                    download: DownloadHandle::new("dl-1"),
                    outcome: DownloadOutcome::Saved {
                        path: main_file.to_string_lossy().into_owned(),
                    },
                },
            );
            adapter.extension_event(
                BrowserKind::Private,
                FirefoxEvent::DownloadFinished {
                    tab: TabHandle::new("1"),
                    download: DownloadHandle::new("dl-1"),
                    outcome: DownloadOutcome::Saved {
                        path: private_file.to_string_lossy().into_owned(),
                    },
                },
            );

            adapter.extension_event(
                BrowserKind::Private,
                FirefoxEvent::TabClosed {
                    tab: TabHandle::new("1"),
                },
            );
            assert!(adapter.tabs.borrow().binding(&private_tab.tab_id).is_err());

            let private_taken = take_downloads(
                Rc::clone(&adapter),
                req(4),
                ops::TakeDownloads {
                    tab_id: private_tab.tab_id.clone(),
                    timeout_ms: 1_000,
                },
            )
            .await
            .unwrap();
            assert_eq!(
                private_taken,
                vec![DownloadedFile {
                    name: "private.txt".into(),
                    mime_type: "text/plain".into(),
                    content: Bytes::from(b"private-bytes".to_vec()),
                    failure: None,
                }]
            );
            let private_discards = controls.calls_to("download_discard");
            assert_eq!(private_discards.len(), 1);
            assert_eq!(private_discards[0]["download"], json!("dl-1"));
            assert!(
                !main_state
                    .borrow()
                    .calls
                    .iter()
                    .any(|(method, _)| method == "download_discard")
            );

            let main_taken = take_downloads(
                Rc::clone(&adapter),
                req(5),
                ops::TakeDownloads {
                    tab_id: main_tab.tab_id.clone(),
                    timeout_ms: 1_000,
                },
            )
            .await
            .unwrap();
            assert_eq!(
                main_taken,
                vec![DownloadedFile {
                    name: "main.txt".into(),
                    mime_type: "text/plain".into(),
                    content: Bytes::from(b"main-bytes".to_vec()),
                    failure: None,
                }]
            );
            let main_discards: Vec<Value> = main_state
                .borrow()
                .calls
                .iter()
                .filter(|(method, _)| method == "download_discard")
                .map(|(_, params)| params.clone())
                .collect();
            assert_eq!(main_discards.len(), 1);
            assert_eq!(main_discards[0]["download"], json!("dl-1"));

            let private_tab_two = create_tab(
                Rc::clone(&adapter),
                req(6),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("dl-2".into()),
                },
            )
            .await
            .unwrap();
            adapter.extension_event(
                BrowserKind::Main,
                FirefoxEvent::DownloadStarted {
                    tab: TabHandle::new("1"),
                    download: DownloadHandle::new("dl-main-keep"),
                    filename: "main.txt".into(),
                    declared: "text/plain".into(),
                },
            );
            adapter.extension_event(
                BrowserKind::Main,
                FirefoxEvent::DownloadFinished {
                    tab: TabHandle::new("1"),
                    download: DownloadHandle::new("dl-main-keep"),
                    outcome: DownloadOutcome::Saved {
                        path: main_file.to_string_lossy().into_owned(),
                    },
                },
            );
            adapter.extension_event(
                BrowserKind::Private,
                FirefoxEvent::DownloadStarted {
                    tab: TabHandle::new("2"),
                    download: DownloadHandle::new("dl-priv-lost"),
                    filename: "lost.txt".into(),
                    declared: "text/plain".into(),
                },
            );

            adapter.retire_private(PrivateCaller::Watchdog).await;
            assert!(
                take_downloads(
                    Rc::clone(&adapter),
                    req(7),
                    ops::TakeDownloads {
                        tab_id: private_tab_two.tab_id,
                        timeout_ms: 100,
                    },
                )
                .await
                .unwrap()
                .is_empty()
            );
            let main_kept = take_downloads(
                Rc::clone(&adapter),
                req(8),
                ops::TakeDownloads {
                    tab_id: main_tab.tab_id,
                    timeout_ms: 1_000,
                },
            )
            .await
            .unwrap();
            assert_eq!(main_kept.len(), 1);
            assert_eq!(main_kept[0].content, Bytes::from(b"main-bytes".to_vec()));

            main_peer_task.abort();
            if let Ok(channel) = adapter.channel() {
                channel.close();
            }
            let _ = adapter.stop_private().await;
            let _ = tap.finish().await;
            let _ = std::fs::remove_dir_all(&root);
        })
        .await;
}

#[tokio::test]
async fn a_private_close_tab_cancelled_while_letting_go_keeps_the_tab_open() {
    LocalSet::new()
        .run_until(async {
            let rig = RouterRig::new(DEFAULT_PRIVATE_IDLE_STOP, SupervisionPolicy::default()).await;
            let input_handler: CustomPeerReply = Rc::new(|method, params, id| match method {
                "input_run" | "input_release" => {
                    Some(json!({"type": "response", "id": id, "result": {}}))
                }
                "input_read" if params.get("name").and_then(Value::as_str) == Some("viewport") => {
                    Some(viewport_reply(id))
                }
                _ => None,
            });
            rig.private.peer_state.borrow_mut().custom_reply = Some(input_handler);

            let private_tab = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("held-cancel".into()),
                },
            )
            .await
            .unwrap();

            drag_at(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::DragAt {
                    tab_id: private_tab.tab_id.clone(),
                    start: protocol_point(20.0, 20.0),
                    end: protocol_point(60.0, 60.0),
                    scroll: protocol_point(0.0, 0.0),
                    hold: true,
                },
            )
            .await
            .unwrap();

            let gate_hold = rig.adapter.input_gate.lock().await;
            let cancel_req = rig.req();
            let cancel_trigger = Rc::clone(&cancel_req);
            let adapter_for_close = Rc::clone(&rig.adapter);
            let tab_for_close = private_tab.tab_id.clone();
            let closing = tokio::task::spawn_local(async move {
                close_tab(
                    adapter_for_close,
                    cancel_req,
                    ops::CloseTab {
                        tab_id: tab_for_close,
                    },
                )
                .await
            });

            yield_many().await;
            cancel_trigger.cancel.raise();
            let outcome = closing.await.unwrap();
            assert_eq!(outcome, Err(Failure::Cancelled));
            drop(gate_hold);

            assert!(rig.private.calls_to("close_tab").is_empty());
            assert!(
                rig.adapter
                    .tabs
                    .borrow()
                    .binding(&private_tab.tab_id)
                    .is_ok()
            );
            assert!(
                rig.adapter
                    .private_jars
                    .borrow()
                    .has_tab(&private_tab.tab_id)
            );

            let _ = rig.finish().await;
        })
        .await;
}

#[tokio::test]
async fn a_probe_after_retirement_does_not_double_count_private_failures() {
    LocalSet::new()
        .run_until(async {
            let rig = RouterRig::new(DEFAULT_PRIVATE_IDLE_STOP, SupervisionPolicy::default()).await;
            let _ = create_tab(
                Rc::clone(&rig.adapter),
                rig.req(),
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: Some("probe-once".into()),
                },
            )
            .await
            .unwrap();
            let generation = rig.adapter.private.borrow().generation();

            rig.adapter.retire_private(PrivateCaller::Watchdog).await;
            assert_eq!(rig.adapter.private_state.borrow().failures, 1);

            rig.adapter
                .retire_private_for(PrivateCaller::Probe, generation)
                .await;
            assert_eq!(rig.adapter.private_state.borrow().failures, 1);

            let _ = rig.finish().await;
        })
        .await;
}
