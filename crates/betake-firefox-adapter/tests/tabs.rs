#![cfg(test)]

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use betake_adapter_protocol::types::{
    AdapterError, DiagnosticStage, DriverFailure, ErrorCode, HistoryDirection, LoadState,
    NavigationFailed, NavigationFailureReason, PageLoad, PageOpened, PlainFailure, SanitizedCause,
    Tab,
};
use betake_adapter_protocol::{
    BrokerSession, Call, DeadlineMs, Event, FromAdapter, MINORS, Outcome, TabId, Ticket, ops,
};
use serde_json::{Value, json};
use tokio::time::Instant;

const ADAPTER: &str = env!("CARGO_BIN_EXE_betake-firefox-adapter");
const FAKE_BROWSER: &str = env!("CARGO_BIN_EXE_betake-fake-browser");
const READ_BYTES: usize = 1 << 16;

struct Scene {
    directory: PathBuf,
}

impl Scene {
    fn new(name: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let directory =
            PathBuf::from("/tmp").join(format!("bt-tabs-{name}-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
        Self { directory }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.join(name)
    }

    fn command(&self, script: &Value) -> Command {
        let config = self.path("adapter-firefox.json");
        let written = json!({
            "data_dir": self.path("data"),
            "runtime_dir": self.path("runtime"),
            "browser_dir": self.path("browser"),
            "addon_paths": [],
            "disable_addons": true,
            "phishing_list": null,
            "engine": "firefox-patched",
            "release_line": "rapid",
        });
        std::fs::write(&config, written.to_string()).unwrap();
        std::fs::write(self.path("script.json"), script.to_string()).unwrap();
        let mut command = Command::new(ADAPTER);
        command
            .arg("--config")
            .arg(config)
            .arg("--scripted-browser")
            .arg(FAKE_BROWSER)
            .env("BETAKE_FAKE_BROWSER_SCRIPT", self.path("script.json"))
            .env("BETAKE_FAKE_BROWSER_RECORD", self.path("record.jsonl"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        command
    }

    fn record(&self) -> Vec<Value> {
        let Ok(content) = std::fs::read_to_string(self.path("record.jsonl")) else {
            return Vec::new();
        };
        content
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn requests(&self) -> Vec<(String, Value)> {
        self.record()
            .iter()
            .filter_map(|line| line.get("received"))
            .filter(|message| message["type"] == "request")
            .map(|message| {
                (
                    message["method"].as_str().unwrap().to_owned(),
                    message["params"].clone(),
                )
            })
            .collect()
    }

    fn methods(&self) -> Vec<String> {
        self.requests()
            .into_iter()
            .map(|(method, _)| method)
            .collect()
    }

    fn await_requests(&self, method: &str, count: usize) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let give_up = Instant::now() + Duration::from_secs(10);
        while self
            .methods()
            .iter()
            .filter(|seen| seen.as_str() == method)
            .count()
            < count
        {
            assert!(
                Instant::now() < give_up,
                "the browser never received {count} {method} requests"
            );
            runtime.block_on(async { tokio::time::sleep(Duration::from_millis(5)).await });
        }
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

struct Driven {
    child: Child,
    input: Option<ChildStdin>,
    output: Option<ChildStdout>,
    session: BrokerSession,
    events: Vec<Event>,
}

impl Driven {
    fn start(scene: &Scene, script: &Value) -> Self {
        let mut child = scene.command(script).spawn().unwrap();
        let mut driven = Self {
            input: child.stdin.take(),
            output: child.stdout.take(),
            child,
            session: BrokerSession::new(MINORS.to_vec()).unwrap(),
            events: Vec::new(),
        };
        driven.flush();
        let Some(FromAdapter::Welcomed(_)) = driven.next() else {
            panic!("the adapter sent no welcome");
        };
        assert_eq!(driven.call(ops::Start {}), Ok(()));
        driven.events.clear();
        driven
    }

    fn flush(&mut self) {
        let input = self.input.as_mut().unwrap();
        let mut batch = Vec::new();
        while let Some(encoded) = self.session.poll_transmit() {
            for chunk in encoded.chunks() {
                batch.extend_from_slice(chunk);
            }
        }
        if !batch.is_empty() {
            input.write_all(&batch).unwrap();
        }
        input.flush().unwrap();
        self.session.transmitted();
    }

    fn next(&mut self) -> Option<FromAdapter> {
        loop {
            if let Some(message) = self.session.poll_message().unwrap() {
                return Some(message);
            }
            let output = self.output.as_mut()?;
            let buffer = self.session.buffer_mut();
            let filled = buffer.len();
            buffer.resize(filled + READ_BYTES, 0);
            let read = output.read(&mut buffer[filled..]).unwrap();
            buffer.truncate(filled + read);
            if read == 0 {
                return None;
            }
        }
    }

    fn send<C: Call>(&mut self, call: C) -> Ticket<C> {
        self.send_within(call, 30_000)
    }

    fn send_within<C: Call>(&mut self, call: C, deadline_ms: i64) -> Ticket<C> {
        let ticket = self
            .session
            .send(call, Some(DeadlineMs::new(deadline_ms).unwrap()))
            .unwrap();
        self.flush();
        ticket
    }

    fn result<C: Call>(&mut self, ticket: &Ticket<C>) -> Outcome<C::Output> {
        loop {
            match self.next() {
                Some(FromAdapter::Event(event)) => self.events.push(event),
                Some(FromAdapter::Completed(completion)) => {
                    return ticket
                        .claim(completion)
                        .unwrap_or_else(|other| panic!("unexpected result {}", other.id()));
                }
                other => panic!("no result for request {}: {other:?}", ticket.id()),
            }
        }
    }

    fn either<A: Call, B: Call>(
        &mut self,
        first: &Ticket<A>,
        second: &Ticket<B>,
    ) -> (Outcome<A::Output>, Outcome<B::Output>) {
        let mut outcomes = (None, None);
        while outcomes.0.is_none() || outcomes.1.is_none() {
            match self.next() {
                Some(FromAdapter::Event(event)) => self.events.push(event),
                Some(FromAdapter::Completed(completion)) => match first.claim(completion) {
                    Ok(outcome) => outcomes.0 = Some(outcome),
                    Err(completion) => outcomes.1 = Some(second.claim(completion).unwrap()),
                },
                other => panic!("no result: {other:?}"),
            }
        }
        (outcomes.0.unwrap(), outcomes.1.unwrap())
    }

    fn call<C: Call>(&mut self, call: C) -> Outcome<C::Output> {
        let ticket = self.send(call);
        self.result(&ticket)
    }

    fn close(mut self) -> ExitStatus {
        self.input.take();
        while self.next().is_some() {}
        self.child.wait().unwrap()
    }
}

fn tab(id: &str) -> TabId {
    TabId::new(id)
}

fn failed(code: ErrorCode, detail: &str) -> AdapterError {
    AdapterError::Failed(PlainFailure {
        code,
        detail: detail.into(),
    })
}

fn open_tab_reply(handle: &str) -> Value {
    json!({"method": "open_tab", "result": {"tab": handle, "url": "about:blank", "title": ""}})
}

#[test]
fn tab_operations_cover_navigation_history_reload_getters_and_close() {
    let scene = Scene::new("ops");
    let script = json!({
        "replies": [
            open_tab_reply("h1"),
            {"method": "navigate", "params": {"tab": "h1", "url": "https://a.test/one"},
             "send": [
                 {"event": {"name": "page_load", "tab": "h1", "url": "https://a.test/one", "status": 200}},
                 {"event": {"name": "tab_navigated", "tab": "h1", "url": "https://a.test/one"}},
             ],
             "result": {"tab": "h1", "url": "https://a.test/one", "title": "One"}},
            {"method": "navigate", "params": {"tab": "h1", "url": "https://a.test/two"},
             "send": [
                 {"event": {"name": "page_load", "tab": "h1", "url": "https://a.test/two", "status": 200}},
                 {"event": {"name": "tab_navigated", "tab": "h1", "url": "https://a.test/two"}},
             ],
             "result": {"tab": "h1", "url": "https://a.test/two", "title": "Two"}},
            {"method": "traverse", "params": {"tab": "h1", "direction": "back"},
             "send": [
                 {"event": {"name": "tab_navigated", "tab": "h1", "url": "https://a.test/one"}},
             ],
             "result": {"tab": "h1", "url": "https://a.test/one", "title": "One"}},
            {"method": "traverse", "params": {"tab": "h1", "direction": "forward"},
             "send": [
                 {"event": {"name": "tab_navigated", "tab": "h1", "url": "https://a.test/two"}},
             ],
             "result": {"tab": "h1", "url": "https://a.test/two", "title": "Two"}},
            {"method": "reload", "params": {"tab": "h1"},
             "send": [
                 {"event": {"name": "page_load", "tab": "h1", "url": "https://a.test/two", "status": 304}},
                 {"event": {"name": "tab_navigated", "tab": "h1", "url": "https://a.test/two"}},
             ],
             "result": {"tab": "h1", "url": "https://a.test/two", "title": "Two Reloaded"}},
            {"method": "describe_tab", "params": {"tab": "h1"},
             "result": {"tab": "h1", "url": "https://a.test/two", "title": "Two Reloaded"}},
            {"method": "describe_tab", "params": {"tab": "h1"},
             "result": {"tab": "h1", "url": "https://a.test/two", "title": "Two Reloaded"}},
            {"method": "close_tab", "params": {"tab": "h1"}, "result": {}},
        ],
    });
    let mut adapter = Driven::start(&scene, &script);

    let created = adapter
        .call(ops::CreateTab {
            url: Some("https://a.test/one".into()),
            tab_id: None,
            jar: None,
        })
        .unwrap();
    assert_eq!(
        created,
        Tab {
            tab_id: tab("tab-1"),
            url: "https://a.test/one".into(),
            title: "One".into(),
        }
    );
    assert_eq!(
        adapter.call(ops::Navigate {
            tab_id: tab("tab-1"),
            url: "https://a.test/two".into(),
            wait_until: LoadState::Domcontentloaded,
        }),
        Ok(Tab {
            tab_id: tab("tab-1"),
            url: "https://a.test/two".into(),
            title: "Two".into(),
        })
    );
    assert_eq!(
        adapter.call(ops::TraverseHistory {
            tab_id: tab("tab-1"),
            direction: HistoryDirection::Back,
            wait_until: LoadState::Domcontentloaded,
        }),
        Ok(Tab {
            tab_id: tab("tab-1"),
            url: "https://a.test/one".into(),
            title: "One".into(),
        })
    );
    assert_eq!(
        adapter.call(ops::TraverseHistory {
            tab_id: tab("tab-1"),
            direction: HistoryDirection::Forward,
            wait_until: LoadState::Domcontentloaded,
        }),
        Ok(Tab {
            tab_id: tab("tab-1"),
            url: "https://a.test/two".into(),
            title: "Two".into(),
        })
    );
    assert_eq!(
        adapter.call(ops::Reload {
            tab_id: tab("tab-1"),
            wait_until: LoadState::Domcontentloaded,
        }),
        Ok(Tab {
            tab_id: tab("tab-1"),
            url: "https://a.test/two".into(),
            title: "Two Reloaded".into(),
        })
    );
    assert_eq!(
        adapter.call(ops::GetUrl {
            tab_id: tab("tab-1")
        }),
        Ok("https://a.test/two".into())
    );
    assert_eq!(
        adapter.call(ops::GetTitle {
            tab_id: tab("tab-1")
        }),
        Ok("Two Reloaded".into())
    );
    assert_eq!(
        adapter.call(ops::CloseTab {
            tab_id: tab("tab-1")
        }),
        Ok(())
    );
    assert_eq!(
        adapter.call(ops::GetUrl {
            tab_id: tab("tab-1")
        }),
        Err(failed(ErrorCode::NotFound, "tab was not found"))
    );

    assert_eq!(
        adapter.events,
        [
            Event::PageLoaded {
                tab_id: tab("tab-1"),
                load: PageLoad {
                    url: "https://a.test/one".into(),
                    status: Some(200),
                },
            },
            Event::TabNavigated {
                tab_id: tab("tab-1"),
                url: "https://a.test/one".into(),
            },
            Event::DocumentChanged {
                tab_id: tab("tab-1"),
            },
            Event::PageLoaded {
                tab_id: tab("tab-1"),
                load: PageLoad {
                    url: "https://a.test/two".into(),
                    status: Some(200),
                },
            },
            Event::TabNavigated {
                tab_id: tab("tab-1"),
                url: "https://a.test/two".into(),
            },
            Event::DocumentChanged {
                tab_id: tab("tab-1"),
            },
            Event::TabNavigated {
                tab_id: tab("tab-1"),
                url: "https://a.test/one".into(),
            },
            Event::DocumentChanged {
                tab_id: tab("tab-1"),
            },
            Event::TabNavigated {
                tab_id: tab("tab-1"),
                url: "https://a.test/two".into(),
            },
            Event::DocumentChanged {
                tab_id: tab("tab-1"),
            },
            Event::PageLoaded {
                tab_id: tab("tab-1"),
                load: PageLoad {
                    url: "https://a.test/two".into(),
                    status: Some(304),
                },
            },
            Event::TabNavigated {
                tab_id: tab("tab-1"),
                url: "https://a.test/two".into(),
            },
            Event::DocumentChanged {
                tab_id: tab("tab-1"),
            },
        ]
    );
    assert!(adapter.close().success());
    assert_eq!(
        scene.methods(),
        [
            "open_tab",
            "navigate",
            "navigate",
            "traverse",
            "traverse",
            "reload",
            "describe_tab",
            "describe_tab",
            "close_tab",
            "quit",
        ]
    );
}

#[test]
fn failed_create_tab_leaves_no_tab_and_emits_no_network_events() {
    let scene = Scene::new("failed-create");
    let script = json!({
        "replies": [
            open_tab_reply("h1"),
            {"method": "navigate", "params": {"tab": "h1"},
             "send": [
                 {"event": {"name": "file_chooser_opened", "tab": "h1"}},
                 {"event": {"name": "external_app_requested", "tab": "h1", "scheme": "mailto"}},
                 {"event": {"name": "print_requested", "tab": "h1"}},
                 {"event": {"name": "data_request", "tab": "h1", "request": "r1"}},
             ],
             "error": {"class": "navigation_failed", "status": "NS_ERROR_CONNECTION_REFUSED"}},
            {"method": "close_tab", "params": {"tab": "h1"}, "result": {}},
            open_tab_reply("h2"),
            {"method": "navigate", "params": {"tab": "h2"},
             "send": [
                 {"event": {"name": "print_requested", "tab": "h2"}},
                 {"event": {"name": "external_app_requested", "tab": "h2", "scheme": "s1"}},
                 {"event": {"name": "external_app_requested", "tab": "h2", "scheme": "s1"}},
                 {"event": {"name": "external_app_requested", "tab": "h2", "scheme": "Bad"}},
                 {"event": {"name": "external_app_requested", "tab": "h2", "scheme": "s2"}},
                 {"event": {"name": "external_app_requested", "tab": "h2", "scheme": "s3"}},
                 {"event": {"name": "external_app_requested", "tab": "h2", "scheme": "s4"}},
                 {"event": {"name": "external_app_requested", "tab": "h2", "scheme": "s5"}},
                 {"event": {"name": "external_app_requested", "tab": "h2", "scheme": "s6"}},
                 {"event": {"name": "external_app_requested", "tab": "h2", "scheme": "s7"}},
                 {"event": {"name": "external_app_requested", "tab": "h2", "scheme": "s8"}},
                 {"event": {"name": "external_app_requested", "tab": "h2", "scheme": "s9"}},
                 {"event": {"name": "file_chooser_opened", "tab": "h2"}},
                 {"event": {"name": "file_chooser_opened", "tab": "h2"}},
                 {"event": {"name": "data_request", "tab": "h2", "request": "r-short"}},
                 {"event": {"name": "data_request_ended", "tab": "h2", "request": "r-short"}},
                 {"event": {"name": "data_request", "tab": "h2", "request": "r-live"}},
                 {"event": {"name": "page_request", "tab": "h2", "request": "r-chunk"}},
             ],
             "result": {"tab": "h2", "url": "https://ok.test/", "title": "Ok"}},
            {"method": "close_tab", "params": {"tab": "h2"}, "result": {}},
            {"method": "ping", "repeat": true, "result": {}},
        ],
    });
    let mut adapter = Driven::start(&scene, &script);

    assert_eq!(
        adapter.call(ops::CreateTab {
            url: Some("http://127.0.0.1:1/".into()),
            tab_id: Some(tab("mine")),
            jar: None,
        }),
        Err(AdapterError::NavigationFailed(NavigationFailed {
            reason: NavigationFailureReason::ConnectionRefused,
        }))
    );
    assert!(adapter.events.is_empty(), "{:?}", adapter.events);
    assert_eq!(
        adapter.call(ops::GetUrl {
            tab_id: tab("mine")
        }),
        Err(failed(ErrorCode::NotFound, "tab was not found"))
    );

    assert_eq!(
        adapter.call(ops::CreateTab {
            url: Some("https://ok.test/".into()),
            tab_id: Some(tab("mine")),
            jar: None,
        }),
        Ok(Tab {
            tab_id: tab("mine"),
            url: "https://ok.test/".into(),
            title: "Ok".into(),
        })
    );
    assert_eq!(
        adapter.events,
        [
            Event::FileChooserOpened {
                tab_id: tab("mine"),
            },
            Event::ExternalAppRequested {
                tab_id: tab("mine"),
                scheme: "s1".into(),
            },
            Event::ExternalAppRequested {
                tab_id: tab("mine"),
                scheme: "s2".into(),
            },
            Event::ExternalAppRequested {
                tab_id: tab("mine"),
                scheme: "s3".into(),
            },
            Event::ExternalAppRequested {
                tab_id: tab("mine"),
                scheme: "s4".into(),
            },
            Event::ExternalAppRequested {
                tab_id: tab("mine"),
                scheme: "s5".into(),
            },
            Event::ExternalAppRequested {
                tab_id: tab("mine"),
                scheme: "s6".into(),
            },
            Event::ExternalAppRequested {
                tab_id: tab("mine"),
                scheme: "s7".into(),
            },
            Event::ExternalAppRequested {
                tab_id: tab("mine"),
                scheme: "s8".into(),
            },
            Event::PrintRequested {
                tab_id: tab("mine"),
            },
            Event::NetworkRequestStarted {
                tab_id: tab("mine"),
                request: "r-live".into(),
            },
            Event::NetworkRequestStarted {
                tab_id: tab("mine"),
                request: "r-chunk".into(),
            },
        ]
    );
    adapter.events.clear();

    assert_eq!(
        adapter.call(ops::CloseTab {
            tab_id: tab("mine")
        }),
        Ok(())
    );
    assert_eq!(
        adapter.events,
        [
            Event::NetworkRequestEnded {
                tab_id: tab("mine"),
                request: "r-live".into(),
            },
            Event::NetworkRequestEnded {
                tab_id: tab("mine"),
                request: "r-chunk".into(),
            },
        ]
    );
    assert!(adapter.close().success());
    assert_eq!(
        scene.methods(),
        [
            "open_tab",
            "navigate",
            "close_tab",
            "open_tab",
            "navigate",
            "close_tab",
            "quit"
        ]
    );
}

#[test]
fn every_navigation_failure_reason_maps_as_python_does() {
    let cases = [
        (
            "NS_ERROR_UNKNOWN_HOST",
            NavigationFailureReason::NameNotResolved,
        ),
        (
            "NS_ERROR_CONNECTION_REFUSED",
            NavigationFailureReason::ConnectionRefused,
        ),
        (
            "NS_ERROR_NET_RESET",
            NavigationFailureReason::ConnectionReset,
        ),
        (
            "NS_ERROR_NET_TIMEOUT",
            NavigationFailureReason::ConnectionTimedOut,
        ),
        (
            "NS_ERROR_OFFLINE",
            NavigationFailureReason::ConnectionFailed,
        ),
        (
            "SEC_ERROR_UNKNOWN_ISSUER",
            NavigationFailureReason::TlsFailed,
        ),
        ("NS_BINDING_ABORTED", NavigationFailureReason::Aborted),
        (
            "NS_ERROR_REDIRECT_LOOP",
            NavigationFailureReason::RedirectLoop,
        ),
        (
            "NS_ERROR_BLOCKED_BY_POLICY",
            NavigationFailureReason::Blocked,
        ),
        (
            "NS_BINDING_RETARGETED",
            NavigationFailureReason::DownloadStarted,
        ),
        ("NS_ERROR_FAILURE", NavigationFailureReason::Failed),
    ];
    let mut replies = vec![open_tab_reply("h1")];
    for (status, _) in cases {
        replies.push(json!({
            "method": "navigate",
            "params": {"tab": "h1", "url": format!("https://{status}.test/")},
            "error": {"class": "navigation_failed", "status": status},
        }));
    }
    replies.push(json!({
        "method": "navigate",
        "params": {"tab": "h1", "url": "not a url"},
        "error": {"class": "invalid_url"},
    }));
    let scene = Scene::new("nav-reasons");
    let mut adapter = Driven::start(&scene, &json!({"replies": replies}));
    let tab_id = adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: None,
            jar: None,
        })
        .unwrap()
        .tab_id;
    for (status, reason) in cases {
        assert_eq!(
            adapter.call(ops::Navigate {
                tab_id: tab_id.clone(),
                url: format!("https://{status}.test/"),
                wait_until: LoadState::Domcontentloaded,
            }),
            Err(AdapterError::NavigationFailed(NavigationFailed { reason })),
            "{status}"
        );
    }
    assert_eq!(
        adapter.call(ops::Navigate {
            tab_id,
            url: "not a url".into(),
            wait_until: LoadState::Domcontentloaded,
        }),
        Err(AdapterError::DriverFailure(DriverFailure {
            stage: DiagnosticStage::TargetValidation,
            cause: SanitizedCause::InvalidTarget,
            code: ErrorCode::InvalidTarget,
            detail: "the browser cannot load this URL".into(),
        }))
    );
    assert!(adapter.close().success());
}

#[test]
fn stale_tab_replies_forget_the_tab_and_end_in_flight_requests() {
    let scene = Scene::new("stale-tab");
    let script = json!({
        "replies": [
            open_tab_reply("h1"),
            open_tab_reply("h2"),
            open_tab_reply("h3"),
            open_tab_reply("h4"),
            {"method": "ping", "send": [
                {"event": {"name": "page_request", "tab": "h1", "request": "r2"}},
                {"event": {"name": "data_request", "tab": "h1", "request": "r1"}},
            ], "result": {}},
            {"method": "traverse", "params": {"tab": "h1"}, "error": {"class": "no_tab"}},
            {"method": "reload", "params": {"tab": "h2"}, "error": {"class": "no_tab"}},
            {"method": "describe_tab", "params": {"tab": "h3"}, "error": {"class": "no_tab"}},
            {"method": "describe_tab", "params": {"tab": "h4"}, "result": "bad"},
        ],
    });
    let mut adapter = Driven::start(&scene, &script);
    for _ in 0..4 {
        assert!(
            adapter
                .call(ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar: None,
                })
                .is_ok()
        );
    }
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(
        adapter.events,
        [
            Event::NetworkRequestStarted {
                tab_id: tab("tab-1"),
                request: "r2".into(),
            },
            Event::NetworkRequestStarted {
                tab_id: tab("tab-1"),
                request: "r1".into(),
            },
        ]
    );
    adapter.events.clear();

    assert_eq!(
        adapter.call(ops::TraverseHistory {
            tab_id: tab("tab-1"),
            direction: HistoryDirection::Back,
            wait_until: LoadState::Domcontentloaded,
        }),
        Err(failed(ErrorCode::NotFound, "tab was not found"))
    );
    assert_eq!(
        adapter.events,
        [
            Event::NetworkRequestEnded {
                tab_id: tab("tab-1"),
                request: "r1".into(),
            },
            Event::NetworkRequestEnded {
                tab_id: tab("tab-1"),
                request: "r2".into(),
            },
        ]
    );
    assert_eq!(
        adapter.call(ops::Reload {
            tab_id: tab("tab-2"),
            wait_until: LoadState::Domcontentloaded,
        }),
        Err(failed(ErrorCode::NotFound, "tab was not found"))
    );
    assert_eq!(
        adapter.call(ops::GetUrl {
            tab_id: tab("tab-3")
        }),
        Err(failed(ErrorCode::NotFound, "tab was not found"))
    );
    assert_eq!(
        adapter.call(ops::GetTitle {
            tab_id: tab("tab-4")
        }),
        Err(failed(
            ErrorCode::BrowserCrashed,
            "the browser described no tab"
        ))
    );
    assert_eq!(
        adapter.call(ops::GetTitle {
            tab_id: tab("tab-1")
        }),
        Err(failed(ErrorCode::NotFound, "tab was not found"))
    );
    assert!(adapter.close().success());
    assert_eq!(
        scene.methods(),
        [
            "open_tab",
            "open_tab",
            "open_tab",
            "open_tab",
            "ping",
            "traverse",
            "reload",
            "describe_tab",
            "describe_tab",
            "quit",
        ]
    );
}

#[test]
fn page_opened_events_network_events_and_tab_counter_stay_consistent_across_restarts() {
    let scene = Scene::new("events-and-counter");
    let script = json!({
        "replies": [
            open_tab_reply("h1"),
            {"method": "ping", "send": [
                {"event": {"name": "tab_opened", "tab": "h2", "opener": "h1", "url": "https://popup.test/", "title": "Popup"}},
                {"event": {"name": "tab_opened", "tab": "h2", "opener": "h1", "url": "https://popup.test/", "title": "Popup"}},
                {"event": {"name": "data_request", "tab": "h2", "request": "b"}},
                {"event": {"name": "data_request", "tab": "h2", "request": "a"}},
                {"event": {"name": "data_request", "tab": "h2", "request": "a"}},
                {"event": {"name": "data_request_ended", "tab": "h2", "request": "stray"}},
                {"event": {"name": "page_load", "tab": "h2", "url": "https://popup.test/", "status": 201}},
                {"event": {"name": "page_load", "tab": "h2", "url": "https://popup.test/", "status": 201.0}},
                {"event": {"name": "tab_closed", "tab": "h2"}},
            ], "result": {}},
            {"method": "quit", "result": {}, "exit": 0},
            open_tab_reply("h-after"),
        ],
    });
    let mut adapter = Driven::start(&scene, &script);
    let first = adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: None,
            jar: None,
        })
        .unwrap();
    assert_eq!(first.tab_id, tab("tab-1"));
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert_eq!(
        adapter.events,
        [
            Event::PageOpened {
                opened: PageOpened {
                    tab: Tab {
                        tab_id: tab("tab-2"),
                        url: "https://popup.test/".into(),
                        title: "Popup".into(),
                    },
                    opener_tab_id: Some(tab("tab-1")),
                    private: false,
                },
            },
            Event::NetworkRequestStarted {
                tab_id: tab("tab-2"),
                request: "b".into(),
            },
            Event::NetworkRequestStarted {
                tab_id: tab("tab-2"),
                request: "a".into(),
            },
            Event::PageLoaded {
                tab_id: tab("tab-2"),
                load: PageLoad {
                    url: "https://popup.test/".into(),
                    status: Some(201),
                },
            },
            Event::NetworkRequestEnded {
                tab_id: tab("tab-2"),
                request: "a".into(),
            },
            Event::NetworkRequestEnded {
                tab_id: tab("tab-2"),
                request: "b".into(),
            },
            Event::PageClosed {
                tab_id: tab("tab-2"),
            },
        ]
    );
    adapter.events.clear();
    assert_eq!(adapter.call(ops::Stop {}), Ok(()));
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    let reopened = adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: None,
            jar: None,
        })
        .unwrap();
    assert_eq!(reopened.tab_id, tab("tab-3"));
    assert!(adapter.close().success());
}

#[test]
fn settle_waits_for_requests_retries_gone_and_honours_cancel_and_deadline() {
    let scene = Scene::new("settle");
    let script = json!({
        "replies": [
            open_tab_reply("h1"),
            {"method": "ping", "send": [
                {"event": {"name": "data_request", "tab": "h1", "request": "r1"}},
            ], "result": {}},
            {"method": "ping", "send": [
                {"event": {"name": "data_request_ended", "tab": "h1", "request": "r1"}},
            ], "result": {}},
            {"method": "page_run", "params": {"tab": "h1"}, "result": {"gone": true}},
            {"method": "page_run", "params": {"tab": "h1"}, "result": {"value": null}},
            {"method": "page_run", "params": {"tab": "h1"}, "silent": true, "repeat": true},
            {"method": "ping", "repeat": true, "result": {}},
        ],
    });
    let mut adapter = Driven::start(&scene, &script);
    assert!(
        adapter
            .call(ops::CreateTab {
                url: None,
                tab_id: None,
                jar: None,
            })
            .is_ok()
    );
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    let settling = adapter.send(ops::Settle {
        tab_id: tab("tab-1"),
        include_frames: false,
        quiet_ms: 40,
        timeout_ms: 5_000,
    });
    let ending = adapter.send(ops::Sync {});
    assert_eq!(adapter.either(&settling, &ending), (Ok(()), Ok(())));

    let cancelled = adapter.send(ops::Settle {
        tab_id: tab("tab-1"),
        include_frames: false,
        quiet_ms: 40,
        timeout_ms: 5_000,
    });
    scene.await_requests("page_run", 3);
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert!(adapter.session.cancel(&cancelled).unwrap());
    adapter.flush();
    assert_eq!(adapter.result(&cancelled), Err(AdapterError::Cancelled));

    let expiring = adapter.send_within(
        ops::Settle {
            tab_id: tab("tab-1"),
            include_frames: false,
            quiet_ms: 40,
            timeout_ms: 5_000,
        },
        30,
    );
    assert_eq!(
        adapter.result(&expiring),
        Err(AdapterError::DeadlineExpired)
    );
    assert!(adapter.close().success());
}

#[test]
fn concurrent_operations_on_two_tabs_resolve_independently() {
    let scene = Scene::new("concurrent");
    let script = json!({
        "replies": [
            open_tab_reply("h1"),
            open_tab_reply("h2"),
            {"method": "describe_tab", "params": {"tab": "h1"}, "defer": true,
             "result": {"tab": "h1", "url": "https://one.test/", "title": "One"}},
            {"method": "describe_tab", "params": {"tab": "h2"},
             "result": {"tab": "h2", "url": "https://two.test/", "title": "Two"}},
        ],
    });
    let mut adapter = Driven::start(&scene, &script);
    assert!(
        adapter
            .call(ops::CreateTab {
                url: None,
                tab_id: None,
                jar: None,
            })
            .is_ok()
    );
    assert!(
        adapter
            .call(ops::CreateTab {
                url: None,
                tab_id: None,
                jar: None,
            })
            .is_ok()
    );
    let url_one = adapter.send(ops::GetUrl {
        tab_id: tab("tab-1"),
    });
    let title_two = adapter.send(ops::GetTitle {
        tab_id: tab("tab-2"),
    });
    assert_eq!(
        adapter.either(&url_one, &title_two),
        (Ok("https://one.test/".into()), Ok("Two".into()))
    );
    assert!(adapter.close().success());
}
