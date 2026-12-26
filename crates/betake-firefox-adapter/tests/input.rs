#![cfg(test)]

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use betake_adapter_protocol::types::{
    AdapterError, Cover, CoverScroll, DiagnosticStage, DriverFailure, ErrorCode, PlainFailure,
    Point, SanitizedCause, ScrollDirection,
};
use betake_adapter_protocol::{
    BrokerSession, Call, DeadlineMs, ElementTarget, Event, FiniteF64, FromAdapter, MINORS, Outcome,
    TabId, Ticket, ops,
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
            PathBuf::from("/tmp").join(format!("bt-input-{name}-{}-{id}", std::process::id()));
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

fn token() -> ElementTarget {
    ElementTarget::new("[0, \"doc-1\", \"el-1\"]").unwrap()
}

fn point(x: f64, y: f64) -> Point {
    Point {
        x: FiniteF64::new(x).unwrap(),
        y: FiniteF64::new(y).unwrap(),
    }
}

fn invalid(detail: &str) -> AdapterError {
    AdapterError::DriverFailure(DriverFailure {
        stage: DiagnosticStage::TargetValidation,
        cause: SanitizedCause::InvalidTarget,
        code: ErrorCode::InvalidTarget,
        detail: detail.to_owned(),
    })
}

fn read(name: &str, value: Value) -> Value {
    json!({"method": "input_read", "params": {"name": name}, "repeat": true, "result": {"value": value}})
}

fn viewport() -> Value {
    json!({"clientWidth": 800, "clientHeight": 600, "scrollX": 0, "scrollY": 0, "screenX": 0, "screenY": 0})
}

fn page(first: Vec<Value>) -> Value {
    let mut replies = vec![
        json!({"method": "open_tab", "result": {"tab": "h1", "url": "about:blank", "title": ""}}),
        json!({"method": "open_tab", "result": {"tab": "h2", "url": "about:blank", "title": ""}}),
    ];
    replies.extend(first);
    replies.extend([
        read("viewport", viewport()),
        read(
            "actionable",
            json!({"ready": true, "box": [100.0, 100.0, 50.0, 20.0], "view": viewport()}),
        ),
        read("choice", json!({"checkable": false, "hidden": null})),
        read("typable", json!("text")),
        read("typingFocus", json!({"focused": true})),
        read("inputAllowed", json!(true)),
        read("focused", json!(true)),
        json!({"method": "input_read", "repeat": true, "result": {"value": null}}),
        json!({"method": "input_covered", "repeat": true, "result": null}),
        json!({"method": "input_pointer", "repeat": true, "result": [10.0, 20.0]}),
        json!({"method": "input_release", "repeat": true, "result": {"released": 1}}),
        json!({"method": "input_activate", "repeat": true, "result": {}}),
        json!({"method": "input_run", "repeat": true, "result": {}}),
        json!({"method": "close_tab", "repeat": true, "result": {}}),
    ]);
    json!({ "replies": replies })
}

fn opened(adapter: &mut Driven, count: usize) {
    for _ in 0..count {
        adapter
            .call(ops::CreateTab {
                url: None,
                tab_id: None,
                jar: None,
            })
            .unwrap();
    }
    adapter.events.clear();
}

fn named(requests: &[(String, Value)]) -> Vec<String> {
    requests
        .iter()
        .map(|(method, params)| match params["name"].as_str() {
            Some(name) if method == "input_read" => name.to_owned(),
            _ => method.clone(),
        })
        .collect()
}

fn kinds(run: &Value) -> Vec<String> {
    run["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| step["kind"].as_str().unwrap().to_owned())
        .collect()
}

fn runs(scene: &Scene) -> Vec<Value> {
    scene
        .requests()
        .into_iter()
        .filter(|(method, _)| method == "input_run")
        .map(|(_, params)| params)
        .collect()
}

#[test]
fn a_click_waits_until_ready_reveals_checks_the_point_and_presses() {
    let scene = Scene::new("click");
    let script = page(vec![
        json!({"method": "input_read", "params": {"name": "actionable"},
               "result": {"value": {"ready": false, "state": "enabled"}}}),
    ]);
    let mut adapter = Driven::start(&scene, &script);
    opened(&mut adapter, 1);
    let ticket = adapter.send(ops::Click {
        tab_id: tab("tab-1"),
        target: token(),
        point: None,
    });
    assert_eq!(adapter.result(&ticket), Ok(()));
    assert_eq!(
        adapter.events,
        [Event::InputVisible {
            request_id: ticket.id()
        }]
    );
    let order = named(&scene.requests());
    let position = |name: &str| order.iter().position(|seen| seen == name).unwrap();
    assert!(
        position("actionable") < position("revealRoute"),
        "{order:?}"
    );
    assert!(
        position("revealRoute") < position("input_covered"),
        "{order:?}"
    );
    assert!(
        position("input_covered") < position("input_run"),
        "{order:?}"
    );
    let run = &runs(&scene)[0];
    assert_eq!(run["tab"], "h1");
    assert_eq!(run["check"]["uncovered"], true);
    assert_eq!(kinds(run)[kinds(run).len() - 2..], ["down", "up"]);
    let steps = run["steps"].as_array().unwrap();
    let down = &steps[steps.len() - 2];
    let (x, y) = (down["x"].as_f64().unwrap(), down["y"].as_f64().unwrap());
    assert!((100.0..=150.0).contains(&x) && (100.0..=120.0).contains(&y));
    assert_eq!(run["check"]["point"], json!([down["x"], down["y"]]));
    assert!(adapter.close().success());
}

#[test]
fn a_covered_target_is_refused_with_what_covers_it() {
    let scene = Scene::new("covered");
    let bar = json!({"$element": "9", "$document": "doc"});
    let script = page(vec![
        json!({"method": "input_covered", "repeat": true, "result": {"by": "cover", "frame": 0,
            "cover": {"role": "banner", "name": "Acme", "target": bar, "controls": [],
                "opener": null, "escapable": false, "passing": false,
                "scroll": {"direction": "up", "pixels": 84, "nested": false}}}}),
    ]);
    let mut adapter = Driven::start(&scene, &script);
    opened(&mut adapter, 1);
    assert_eq!(
        adapter.call(ops::Click {
            tab_id: tab("tab-1"),
            target: token(),
            point: None,
        }),
        Err(AdapterError::Covered(Box::new(Cover {
            role: "banner".to_owned(),
            name: Some("Acme".to_owned()),
            target: ElementTarget::new("[0, \"doc\", \"9\"]").unwrap(),
            controls: Vec::new(),
            opener: None,
            escapable: false,
            passing: false,
            scroll: Some(CoverScroll {
                direction: ScrollDirection::Up,
                pixels: 84,
                nested: false,
            }),
        })))
    );
    assert!(adapter.events.is_empty());
    assert!(runs(&scene).is_empty());
    assert!(adapter.close().success());
}

#[test]
fn a_held_drag_reports_the_pointer_and_lets_go_after_a_failed_step() {
    let scene = Scene::new("held");
    let script = page(vec![
        json!({"method": "input_run", "params": {"hold": true}, "result": {}}),
        json!({"method": "input_run", "params": {"hold": true},
               "error": {"class": "target_moved"}}),
    ]);
    let mut adapter = Driven::start(&scene, &script);
    opened(&mut adapter, 1);
    let ticket = adapter.send(ops::DragAt {
        tab_id: tab("tab-1"),
        start: point(10.0, 10.0),
        end: point(200.0, 50.0),
        scroll: point(0.0, 0.0),
        hold: true,
    });
    assert_eq!(adapter.result(&ticket), Ok(()));
    assert_eq!(
        adapter.events,
        [
            Event::InputVisible {
                request_id: ticket.id()
            },
            Event::PointerHeld {
                tab_id: tab("tab-1"),
                point: Some(point(200.0, 50.0)),
            },
        ]
    );
    adapter.events.clear();
    assert_eq!(
        adapter.call(ops::DragHeld {
            tab_id: tab("tab-1"),
            end: point(300.0, 60.0),
            scroll: None,
            hold: true,
        }),
        Err(AdapterError::Failed(PlainFailure {
            code: ErrorCode::StaleRef,
            detail: "the element moved before the input started; run look again".into(),
        }))
    );
    assert_eq!(
        adapter.events.last(),
        Some(&Event::PointerHeld {
            tab_id: tab("tab-1"),
            point: None,
        })
    );
    let order = named(&scene.requests());
    let failed = order.iter().rposition(|seen| seen == "input_run").unwrap();
    assert_eq!(order[failed + 1..], ["input_pointer", "input_release"]);
    assert_eq!(
        adapter.call(ops::ReleaseDrag {
            tab_id: tab("tab-1"),
            watch: None,
        }),
        Err(invalid("no drag holds the button; drag --hold starts one"))
    );
    assert!(adapter.close().success());
}

#[test]
fn releasing_a_held_drag_presses_up_where_it_stopped() {
    let scene = Scene::new("release");
    let mut adapter = Driven::start(&scene, &page(Vec::new()));
    opened(&mut adapter, 1);
    assert_eq!(
        adapter.call(ops::DragAt {
            tab_id: tab("tab-1"),
            start: point(10.0, 10.0),
            end: point(200.0, 50.0),
            scroll: point(0.0, 0.0),
            hold: true,
        }),
        Ok(())
    );
    adapter.events.clear();
    assert_eq!(
        adapter.call(ops::ReleaseDrag {
            tab_id: tab("tab-1"),
            watch: None,
        }),
        Ok(None)
    );
    assert_eq!(
        adapter.events.last(),
        Some(&Event::PointerHeld {
            tab_id: tab("tab-1"),
            point: None,
        })
    );
    let release = runs(&scene).pop().unwrap();
    assert_eq!(kinds(&release), ["up"]);
    assert_eq!(release["steps"][0]["x"].as_f64(), Some(200.0));
    assert!(adapter.close().success());
}

#[test]
fn a_cancelled_or_expired_input_recovers_the_pointer() {
    let scene = Scene::new("cancel");
    let script = page(vec![
        json!({"method": "input_run", "silent": true}),
        json!({"method": "input_run", "silent": true}),
    ]);
    let mut adapter = Driven::start(&scene, &script);
    opened(&mut adapter, 1);
    let ticket = adapter.send(ops::Press {
        tab_id: tab("tab-1"),
        key: "Enter".into(),
        target: None,
    });
    scene.await_requests("input_run", 1);
    assert!(adapter.session.cancel(&ticket).unwrap());
    adapter.flush();
    assert_eq!(adapter.result(&ticket), Err(AdapterError::Cancelled));
    let expired = adapter.send_within(
        ops::Press {
            tab_id: tab("tab-1"),
            key: "Enter".into(),
            target: None,
        },
        1200,
    );
    assert_eq!(adapter.result(&expired), Err(AdapterError::DeadlineExpired));
    assert_eq!(
        adapter.events,
        [
            Event::InputVisible {
                request_id: ticket.id()
            },
            Event::InputVisible {
                request_id: expired.id()
            },
        ]
    );
    let order = named(&scene.requests());
    let first = order.iter().position(|seen| seen == "input_run").unwrap();
    assert_eq!(
        order[first..],
        ["input_run", "input_pointer", "input_run", "input_pointer"]
    );
    assert!(adapter.close().success());
}

#[test]
fn input_on_two_tabs_never_interleaves() {
    let scene = Scene::new("gate");
    let script = page(vec![
        json!({"method": "input_run", "repeat": true, "delay_ms": 40, "result": {}}),
    ]);
    let mut adapter = Driven::start(&scene, &script);
    opened(&mut adapter, 2);
    let first = adapter.send(ops::Fill {
        tab_id: tab("tab-1"),
        text: "one".into(),
        target: token(),
    });
    let second = adapter.send(ops::Fill {
        tab_id: tab("tab-2"),
        text: "two".into(),
        target: token(),
    });
    assert_eq!(adapter.either(&first, &second), (Ok(None), Ok(None)));
    let steps: Vec<String> = scene
        .requests()
        .into_iter()
        .filter(|(method, params)| method == "input_run" || params["name"] == "typingFocus")
        .map(|(_, params)| params["tab"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(steps.len(), 6, "{steps:?}");
    assert!(
        steps == ["h1", "h1", "h1", "h2", "h2", "h2"]
            || steps == ["h2", "h2", "h2", "h1", "h1", "h1"],
        "the input of two tabs interleaved: {steps:?}"
    );
    assert!(adapter.close().success());
}

#[test]
fn closing_a_tab_lets_go_of_its_held_pointer() {
    let scene = Scene::new("close");
    let mut adapter = Driven::start(&scene, &page(Vec::new()));
    opened(&mut adapter, 1);
    assert_eq!(
        adapter.call(ops::DragAt {
            tab_id: tab("tab-1"),
            start: point(10.0, 10.0),
            end: point(200.0, 50.0),
            scroll: point(0.0, 0.0),
            hold: true,
        }),
        Ok(())
    );
    adapter.events.clear();
    assert_eq!(
        adapter.call(ops::CloseTab {
            tab_id: tab("tab-1")
        }),
        Ok(())
    );
    assert_eq!(
        adapter.events,
        [Event::PointerHeld {
            tab_id: tab("tab-1"),
            point: None,
        }]
    );
    let order = named(&scene.requests());
    let released = order
        .iter()
        .position(|seen| seen == "input_release")
        .unwrap();
    let closed = order.iter().position(|seen| seen == "close_tab").unwrap();
    assert!(released < closed, "{order:?}");
    assert!(adapter.close().success());
}
