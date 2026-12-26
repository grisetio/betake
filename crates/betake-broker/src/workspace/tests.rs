use std::path::{Path, PathBuf};
use std::rc::Rc;

use betake_core::browser::{Browser, IDLE_STOP, Supervise};
use betake_core::navigation::Direction;
use betake_core::{Command, Deadline, Inspection, SessionId, SessionValue, SupervisionPolicy};
use betake_journal::SiteBreaker;
use betake_observation::LookupKind;
use betake_protocol::{
    ClockCommand, ClockStep, JsonString, Object, Outcome, RequestId, Value as Wire,
};
use betake_registry::Operation;
use serde_json::{Value, json};
use tokio::runtime::Builder;
use tokio::task::LocalSet;

use crate::broker::{Admitted, Broker, BrowserSetup, Submitted};
use crate::clock::Clock;
use crate::engine::Launcher;
use crate::identity::random_uuid;
use crate::race::{First, first};
use crate::recorder::Recorder;
use crate::requests::Recorded;
use crate::security::Security;
use crate::usage::ClientUsage;
use crate::workspace::utc_second;

pub const MINUTE_US: u64 = 60 * 1_000_000;

pub struct Scripted {
    directory: PathBuf,
    breakers: Vec<SiteBreaker>,
}

impl Scripted {
    pub fn new(name: &str, replies: &Value) -> Self {
        Self::able(name, &["core"], replies)
    }

    pub fn able(name: &str, capabilities: &[&str], replies: &Value) -> Self {
        let directory =
            std::env::temp_dir().join(format!("betake-workspace-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("scratch directory");
        let script = json!({"replies": replies, "welcome": {"capabilities": capabilities}});
        std::fs::write(directory.join("script-1.json"), script.to_string()).expect("script");
        Self {
            directory,
            breakers: Vec::new(),
        }
    }

    pub fn breaking(mut self, breakers: Vec<SiteBreaker>) -> Self {
        self.breakers = breakers;
        self
    }

    fn launcher(&self) -> Launcher {
        Launcher {
            command: crate::fake_adapter::launches(&self.directory),
            config: None,
        }
    }

    pub fn protected(&self) -> PathBuf {
        self.directory.join("protected")
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    fn stores(&self, clock: &Clock, open_captures: bool) -> crate::broker::ArtifactStores {
        let now = betake_artifacts::Wall::from_micros(clock.wall().as_micros());
        crate::broker::ArtifactStores {
            captures: open_captures
                .then(|| {
                    betake_artifacts::ArtifactStore::open(self.directory.join("capture"), now).ok()
                })
                .flatten(),
            looks: betake_artifacts::ArtifactStore::open(self.directory.join("looks"), now).ok(),
            downloads: betake_artifacts::ArtifactStore::open(self.directory.join("downloads"), now)
                .ok(),
            protected: vec![self.protected()],
        }
    }

    pub fn stored_files(&self, store: &str) -> Vec<PathBuf> {
        let mut directories = vec![self.directory.join(store)];
        let mut found = Vec::new();
        while let Some(directory) = directories.pop() {
            for entry in std::fs::read_dir(&directory).expect("artifact directory") {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    directories.push(path);
                } else {
                    found.push(path);
                }
            }
        }
        found
    }

    pub fn asked(&self) -> Vec<Value> {
        std::fs::read_to_string(self.directory.join("asked-1.jsonl"))
            .expect("record")
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).expect("line")["received"].take())
            .filter(|message| message["type"] == "request" && message["operation"] != "sync")
            .map(|request| json!([request["operation"], request["arguments"]]))
            .collect()
    }

    pub fn requests(&self) -> Vec<Value> {
        std::fs::read_to_string(self.directory.join("asked-1.jsonl"))
            .expect("record")
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).expect("line")["received"].take())
            .filter(|message| message["type"] == "request" && message["operation"] != "sync")
            .collect()
    }

    pub fn cancels(&self) -> usize {
        std::fs::read_to_string(self.directory.join("asked-1.jsonl"))
            .expect("record")
            .lines()
            .filter(|line| {
                serde_json::from_str::<Value>(line).expect("line")["received"]["type"] == "cancel"
            })
            .count()
    }
}

impl Drop for Scripted {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

pub fn session(name: &str) -> SessionId {
    SessionId::for_session(Some(&SessionValue::new(name).expect("session")))
}

pub fn created(tab: &str) -> Value {
    json!({"operation": "create_tab", "result": {"tab_id": tab, "url": "about:blank", "title": ""}})
}

pub fn scenario<Done: std::future::Future<Output = ()>>(
    script: &Scripted,
    test: impl FnOnce(Rc<Broker>) -> Done,
) {
    scenario_starting(script, false, test);
}

pub fn scenario_starting<Done: std::future::Future<Output = ()>>(
    script: &Scripted,
    start_browser: bool,
    test: impl FnOnce(Rc<Broker>) -> Done,
) {
    scenario_with(script, start_browser, false, false, test);
}

pub fn scenario_harness<Done: std::future::Future<Output = ()>>(
    script: &Scripted,
    test: impl FnOnce(Rc<Broker>) -> Done,
) {
    scenario_with(script, false, true, false, test);
}

pub fn scenario_with_stores<Done: std::future::Future<Output = ()>>(
    script: &Scripted,
    test: impl FnOnce(Rc<Broker>) -> Done,
) {
    scenario_with(script, false, false, true, test);
}

fn scenario_with<Done: std::future::Future<Output = ()>>(
    script: &Scripted,
    start_browser: bool,
    harness_control: bool,
    open_stores: bool,
    test: impl FnOnce(Rc<Broker>) -> Done,
) {
    scenario_vaulted(
        script,
        (start_browser, harness_control, open_stores),
        crate::credentials::VaultSettings::absent(),
        test,
    );
}

pub fn scenario_vaulted<Done: std::future::Future<Output = ()>>(
    script: &Scripted,
    (start_browser, harness_control, open_stores): (bool, bool, bool),
    vault: crate::credentials::VaultSettings,
    test: impl FnOnce(Rc<Broker>) -> Done,
) {
    let journal = script.directory.join("journal");
    let clock = Clock::controllable();
    let recorder =
        Recorder::open(&journal, random_uuid().expect("uuid"), clock.wall()).expect("journal");
    let setup = BrowserSetup {
        launcher: Some(script.launcher()),
        stores: script.stores(&clock, open_stores),
        security: Security::new(&script.directory, None),
        policy: SupervisionPolicy::default(),
        start_browser,
        classifier: Rc::new(betake_classifier::PageClassifier::load().expect("classifier")),
        account_sites: Vec::new(),
        handoff_view: crate::broker::HandoffViewSetup::NotSetUp,
        machine_setup: None,
        search_engines: Vec::new(),
        harness_control,
        lab: crate::lab::LabSettings::signed_in_only(),
        vault,
    };
    let broker = Rc::new(Broker::new(clock, recorder, script.breakers.clone(), setup));
    let runtime = Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .expect("runtime");
    LocalSet::new().block_on(&runtime, async {
        broker.start_housekeeping();
        test(Rc::clone(&broker)).await;
        broker.stop().await;
    });
}

pub async fn settle(broker: &Broker) {
    let clock = broker.clock.controls().expect("a controllable clock");
    clock
        .answer(ClockCommand::Read {
            until_wait_us: None,
        })
        .await;
}

pub async fn move_wall(broker: &Broker, us: u64) {
    let clock = broker.clock.controls().expect("a controllable clock");
    let now = u64::try_from(broker.clock.wall().as_micros()).expect("a wall time");
    clock
        .answer(ClockCommand::SetWall {
            wall_us: betake_protocol::Microseconds::new(now + us).expect("a wall time"),
        })
        .await;
}

pub async fn advance(broker: &Broker, us: u64) {
    let clock = broker.clock.controls().expect("a controllable clock");
    clock
        .answer(ClockCommand::Advance {
            us: ClockStep::new(us).expect("a step"),
        })
        .await;
}

pub async fn ask(
    broker: &Rc<Broker>,
    session: SessionId,
    name: &str,
    command: Command,
) -> Rc<Recorded> {
    ask_within(broker, session, name, command, None).await
}

pub async fn ask_within(
    broker: &Rc<Broker>,
    session: SessionId,
    name: &str,
    command: Command,
    execution_timeout_ms: Option<u64>,
) -> Rc<Recorded> {
    ask_as(broker, (session, None), name, command, execution_timeout_ms).await
}

pub async fn ask_as(
    broker: &Rc<Broker>,
    (session, vault_session): (SessionId, Option<&str>),
    name: &str,
    command: Command,
    execution_timeout_ms: Option<u64>,
) -> Rc<Recorded> {
    let operation = match &command {
        Command::PageGetUrl { .. } => Operation::PageGetUrl,
        Command::PageGetTitle { .. } => Operation::PageGetTitle,
        Command::PageSnapshot { .. } => Operation::PageSnapshot,
        Command::PageRead { .. } => Operation::PageRead,
        Command::PageData { .. } => Operation::PageData,
        Command::PageSave { .. } => Operation::PageSave,
        Command::PageOpen { .. } => Operation::PageOpen,
        Command::PageReload { .. } => Operation::PageReload,
        Command::PageTraverse {
            direction: Direction::Back,
            ..
        } => Operation::PageBack,
        Command::PageTraverse {
            direction: Direction::Forward,
            ..
        } => Operation::PageForward,
        Command::PageFind { lookup, .. } => match lookup.kind {
            LookupKind::Role => Operation::PageFindRole,
            LookupKind::Label => Operation::PageFindLabel,
            LookupKind::Text => Operation::PageFindText,
        },
        Command::PageInspect { inspection, .. } => match inspection {
            Inspection::Text => Operation::PageGetText,
            Inspection::Value => Operation::PageGetValue,
            Inspection::Attribute { .. } => Operation::PageGetAttribute,
        },
        Command::PageWaitUrl { .. } => Operation::PageWaitUrl,
        Command::PageWaitText { .. } => Operation::PageWaitText,
        Command::PageWaitIdle { .. } => Operation::PageWaitIdle,
        Command::PageWaitRef { .. } => Operation::PageWaitRef,
        Command::TabList => Operation::TabList,
        Command::TabNew { .. } => Operation::TabNew,
        Command::TabSelect { .. } => Operation::TabSelect,
        Command::TabClose { .. } => Operation::TabClose,
        Command::TabHandoff { .. } => Operation::TabHandoff,
        Command::TabTakeBack { .. } => Operation::TabTakeBack,
        Command::MachineSetup => Operation::MachineSetup,
        Command::LabOpen { .. } => Operation::LabOpen,
        Command::WebSearch { .. } => Operation::WebSearch,
        Command::WebFetch { .. } => Operation::WebFetch,
        Command::ViewStatus => Operation::ViewStatus,
        Command::PageInput { input, .. } => input.operation(),
        Command::PageNamedInput { named, .. } => named.operation(),
        Command::PageFillSecret { .. } => Operation::PageFillSecret,
        Command::PageCaptureSecret { .. } => Operation::PageCaptureSecret,
        Command::PageCaptureReveal { .. } => Operation::PageCaptureReveal,
        Command::PageCaptureEnd { .. } => Operation::PageCaptureEnd,
        Command::DialogAnswer { answer, .. } => answer.operation(),
        Command::PageImage { imaging, .. } => imaging.operation(),
        Command::PageWaitDownload => Operation::PageWaitDownload,
        Command::ViewSetup => Operation::ViewSetup,
        Command::CaptureStart { .. } => Operation::DiagnosticsCaptureStart,
        Command::CaptureStop => Operation::DiagnosticsCaptureStop,
        Command::CaptureStatus => Operation::DiagnosticsCaptureStatus,
        Command::CapturePurge => Operation::DiagnosticsCapturePurge,
        Command::LogsList(_) => Operation::LogsList,
        Command::RequestStatus { .. }
        | Command::LogsExport(_)
        | Command::UsageReport(_)
        | Command::DetectionReport { .. }
        | Command::SecurityStatus => panic!("not a scripted command"),
    };
    broker.enter(session, None);
    let slot = broker.request_slot().await.expect("slot");
    let id = RequestId::new(&JsonString::from(name)).expect("request id");
    let admitted = Admitted::Ready {
        operation,
        command,
        queue_deadline: Deadline::new(broker.clock.monotonic(), 60_000),
        execution_timeout_ms,
    };
    let Submitted { mut progress, .. } = broker
        .submit(
            session,
            &id,
            admitted,
            ClientUsage::default(),
            vault_session.map(|value| SessionValue::new(value).expect("vault session")),
            slot,
        )
        .expect("submitted");
    let progress = progress
        .wait_for(|progress| progress.terminal().is_some())
        .await
        .expect("a terminal result");
    progress.terminal().cloned().expect("terminal")
}

pub fn succeeded(recorded: &Recorded) -> &Object {
    match &recorded.terminal.outcome {
        Outcome::Succeeded(result) => result,
        Outcome::Failed(failure) => panic!("failed: {failure:?}"),
    }
}

pub fn failed(recorded: &Recorded) -> (String, String) {
    match &recorded.terminal.outcome {
        Outcome::Succeeded(result) => panic!("succeeded: {result:?}"),
        Outcome::Failed(failure) => (
            failure.code.text().to_utf8().expect("code"),
            failure.detail.to_string(),
        ),
    }
}

pub fn text(result: &Object, name: &str) -> String {
    match result.get(name) {
        Some(Wire::String(text)) => text.to_utf8().expect("utf-8"),
        other => panic!("{name} is {other:?}"),
    }
}

pub fn warning_codes(recorded: &Recorded) -> Vec<String> {
    recorded
        .terminal
        .warnings
        .iter()
        .filter_map(|warning| warning.code.text().to_utf8())
        .collect()
}

fn listed(result: &Object) -> Vec<(String, bool, bool, bool)> {
    let Some(Wire::Array(tabs)) = result.get("tabs") else {
        panic!("no tabs");
    };
    tabs.iter()
        .map(|tab| {
            let Wire::Object(tab) = tab else {
                panic!("a tab is not an object");
            };
            let flag = |name: &str| matches!(tab.get(name), Some(Wire::Bool(true)));
            let loaded = !matches!(tab.get("loaded"), Some(Wire::Bool(false)));
            (
                text(tab, "tab_id"),
                flag("current"),
                loaded,
                flag("private"),
            )
        })
        .collect()
}

#[test]
fn the_first_command_opens_a_tab_lazily_and_a_private_tab_opens_in_its_own_jar() {
    let agent = session("agent");
    let script = Scripted::new(
        "private",
        &json!([
            {"operation": "start", "result": null},
            created("tab-1"),
            {"operation": "create_tab", "arguments": {"jar": agent.to_string()},
             "result": {"tab_id": "tab-2", "url": "about:blank", "title": ""}},
            {"operation": "get_url", "result": "about:blank", "repeat": true},
            {"operation": "stop", "result": null},
        ]),
    );
    scenario(&script, |broker| async move {
        let url = ask(&broker, agent, "r1", Command::PageGetUrl { tab: None }).await;
        assert_eq!("about:blank", text(succeeded(&url), "url"));
        let opened = ask(
            &broker,
            agent,
            "r2",
            Command::TabNew {
                private: true,
                url: None,
            },
        )
        .await;
        assert_eq!("tab-2", text(succeeded(&opened), "tab_id"));
        let tabs = ask(&broker, agent, "r3", Command::TabList).await;
        assert_eq!(
            vec![
                ("tab-1".to_owned(), false, true, false),
                ("tab-2".to_owned(), true, true, true),
            ],
            listed(succeeded(&tabs))
        );
        assert_eq!(
            Some(&Wire::Integer(8_i64.into())),
            succeeded(&tabs).get("limit")
        );
    });
    assert_eq!(
        vec![
            json!(["start", {}]),
            json!(["create_tab", {"url": null, "tab_id": null, "jar": null}]),
            json!(["get_url", {"tab_id": "tab-1"}]),
            json!(["create_tab", {"url": null, "tab_id": null, "jar": agent.to_string()}]),
            json!(["stop", {}]),
        ],
        script.asked()
    );
}

#[test]
fn a_popup_past_the_limit_is_closed_with_a_warning_and_a_ninth_tab_is_refused() {
    let agent = session("agent");
    let mut replies = vec![json!({"operation": "start", "result": null})];
    replies.extend((1..=8).map(|number| created(&format!("tab-{number}"))));
    replies.push(json!({
        "operation": "get_url",
        "result": "about:blank",
        "send": [{"event": "page_opened", "data": {"opened": {
            "tab": {"tab_id": "tab-9", "url": "about:blank", "title": ""},
            "opener_tab_id": "tab-8",
            "private": false,
        }}}],
    }));
    replies
        .push(json!({"operation": "close_tab", "arguments": {"tab_id": "tab-9"}, "result": null}));
    replies.push(json!({"operation": "stop", "result": null}));
    let script = Scripted::new("limit", &Value::Array(replies));
    scenario(&script, |broker| async move {
        for number in 1..=8 {
            let opened = ask(
                &broker,
                agent,
                &format!("new-{number}"),
                Command::TabNew {
                    private: false,
                    url: None,
                },
            )
            .await;
            assert_eq!(format!("tab-{number}"), text(succeeded(&opened), "tab_id"));
        }
        let url = ask(&broker, agent, "popup", Command::PageGetUrl { tab: None }).await;
        succeeded(&url);
        settle(&broker).await;
        let refused = ask(
            &broker,
            agent,
            "ninth",
            Command::TabNew {
                private: false,
                url: None,
            },
        )
        .await;
        assert_eq!(
            (
                "tab_limit_reached".to_owned(),
                "session already owns the maximum of 8 tabs".to_owned()
            ),
            failed(&refused)
        );
        assert_eq!(vec!["popup_closed_tab_limit"], warning_codes(&refused));
        let warning = &refused.terminal.warnings[0];
        assert_eq!(
            "popup tab-9 from tab-8 was closed because the session already owns 8 tabs",
            warning.detail.to_string()
        );
        assert_eq!(
            Some(&Wire::Integer(8_i64.into())),
            warning.fields.get("limit")
        );
    });
    assert!(
        script
            .asked()
            .contains(&json!(["close_tab", {"tab_id": "tab-9"}]))
    );
}

#[test]
fn closing_the_current_tab_selects_the_last_and_closing_the_last_opens_a_replacement() {
    let agent = session("agent");
    let script = Scripted::new(
        "close",
        &json!([
            {"operation": "start", "result": null},
            created("tab-1"),
            created("tab-2"),
            created("tab-3"),
            {"operation": "close_tab", "result": null, "repeat": true},
            {"operation": "stop", "result": null},
        ]),
    );
    scenario(&script, |broker| async move {
        ask(
            &broker,
            agent,
            "r1",
            Command::TabNew {
                private: false,
                url: None,
            },
        )
        .await;
        ask(
            &broker,
            agent,
            "r2",
            Command::TabNew {
                private: false,
                url: None,
            },
        )
        .await;
        let selected = ask(
            &broker,
            agent,
            "r3",
            Command::TabSelect {
                tab: JsonString::from("tab-1"),
            },
        )
        .await;
        assert_eq!("tab-1", text(succeeded(&selected), "tab_id"));
        let closed = ask(
            &broker,
            agent,
            "r4",
            Command::TabClose {
                tab: JsonString::from("tab-1"),
            },
        )
        .await;
        assert_eq!(
            ("tab-1".to_owned(), "tab-2".to_owned()),
            (
                text(succeeded(&closed), "closed_tab_id"),
                text(succeeded(&closed), "current_tab_id")
            )
        );
        let last = ask(
            &broker,
            agent,
            "r5",
            Command::TabClose {
                tab: JsonString::from("tab-2"),
            },
        )
        .await;
        assert_eq!("tab-3", text(succeeded(&last), "current_tab_id"));
        let missing = ask(
            &broker,
            agent,
            "r6",
            Command::TabSelect {
                tab: JsonString::from("tab-2"),
            },
        )
        .await;
        assert_eq!("not_found", failed(&missing).0);
        let other = ask(
            &broker,
            session("other"),
            "o1",
            Command::TabClose {
                tab: JsonString::from("tab-3"),
            },
        )
        .await;
        assert_eq!("not_found", failed(&other).0);
    });
}

#[test]
fn a_page_closed_outside_the_broker_is_replaced_once_a_probe_finds_the_browser_healthy() {
    let agent = session("agent");
    let script = Scripted::new(
        "external",
        &json!([
            {"operation": "start", "result": null},
            created("tab-1"),
            {"operation": "get_url", "arguments": {"tab_id": "tab-1"}, "result": "about:blank",
             "send": [{"event": "page_closed", "data": {"tab_id": "tab-1"}}]},
            {"operation": "check_health", "result": null, "repeat": true},
            created("tab-2"),
            {"operation": "get_url", "arguments": {"tab_id": "tab-2"}, "result": "about:blank"},
            {"operation": "stop", "result": null},
        ]),
    );
    scenario(&script, |broker| async move {
        let _ = succeeded(&*ask(&broker, agent, "r1", Command::PageGetUrl { tab: None }).await);
        settle(&broker).await;
        let _ = succeeded(&*ask(&broker, agent, "r2", Command::PageGetUrl { tab: None }).await);
        let missing = ask(
            &broker,
            agent,
            "r3",
            Command::PageGetUrl {
                tab: Some(JsonString::from("tab-1")),
            },
        )
        .await;
        assert_eq!("not_found", failed(&missing).0);
    });
    let asked = script.asked();
    assert_eq!(
        vec![
            json!(["start", {}]),
            json!(["create_tab", {"url": null, "tab_id": null, "jar": null}]),
            json!(["get_url", {"tab_id": "tab-1"}]),
            json!(["check_health", {}]),
            json!(["create_tab", {"url": null, "tab_id": null, "jar": null}]),
            json!(["get_url", {"tab_id": "tab-2"}]),
            json!(["stop", {}]),
        ],
        asked
    );
}

#[test]
fn an_idle_session_loses_its_pages_then_gets_them_back_under_the_same_ids_and_is_later_forgotten() {
    let agent = session("agent");
    let other = session("other");
    let script = Scripted::new(
        "reclaim",
        &json!([
            {"operation": "start", "result": null},
            created("tab-1"),
            created("tab-2"),
            {"operation": "get_url", "result": "about:blank", "repeat": true},
            {"operation": "check_health", "result": null, "repeat": true},
            {"operation": "close_tab", "result": null, "repeat": true},
            {"operation": "create_tab", "arguments": {"tab_id": "tab-1"},
             "result": {"tab_id": "tab-1", "url": "about:blank", "title": ""}},
            {"operation": "stop", "result": null},
            {"operation": "start", "result": null},
            created("tab-3"),
        ]),
    );
    scenario(&script, |broker| async move {
        let _ = succeeded(&*ask(&broker, agent, "r1", Command::PageGetUrl { tab: None }).await);
        advance(&broker, 29 * MINUTE_US).await;
        let _ = succeeded(&*ask(&broker, other, "o1", Command::PageGetUrl { tab: None }).await);
        advance(&broker, MINUTE_US).await;
        let tabs = ask(&broker, agent, "r2", Command::TabList).await;
        assert_eq!(
            vec![("tab-1".to_owned(), true, false, false)],
            listed(succeeded(&tabs))
        );
        let warning = &tabs.terminal.warnings[0];
        assert_eq!(
            "tabs_reclaimed",
            warning.code.text().to_utf8().expect("code")
        );
        assert!(
            warning
                .detail
                .to_string()
                .ends_with("its tabs reopen at their last URL when used: tab-1")
        );
        let _ = succeeded(&*ask(&broker, agent, "r3", Command::PageGetUrl { tab: None }).await);
        advance(&broker, 24 * 60 * MINUTE_US).await;
        let fresh = ask(&broker, agent, "r4", Command::TabList).await;
        assert_eq!(
            vec![("tab-3".to_owned(), true, true, false)],
            listed(succeeded(&fresh))
        );
        assert!(fresh.terminal.warnings.is_empty());
    });
    let asked = script.asked();
    let closed = asked
        .iter()
        .position(|request| *request == json!(["close_tab", {"tab_id": "tab-1"}]))
        .expect("the idle page was closed");
    let reopened = asked
        .iter()
        .position(|request| {
            *request == json!(["create_tab", {"url": null, "tab_id": "tab-1", "jar": null}])
        })
        .expect("the page reopened under its id");
    assert!(closed < reopened);
}

#[test]
fn a_warning_time_is_the_utc_second_python_prints() {
    let at = |micros: i64| utc_second(betake_core::Wall::from_micros(micros));
    assert_eq!("2100-01-01T00:00:01Z", at(4_102_444_801_000_000));
    assert_eq!("2024-02-29T23:59:59Z", at(1_709_251_199_999_999));
    assert_eq!("1970-01-01T00:00:00Z", at(0));
}

#[test]
fn closing_an_idle_session_pages_holds_off_the_browser_idle_stop() {
    let agent = session("agent");
    let script = Scripted::new(
        "maintained",
        &json!([
            {"operation": "start", "result": null},
            created("tab-1"),
            {"operation": "get_url", "result": "about:blank"},
            {"operation": "close_tab", "arguments": {"tab_id": "tab-1"}, "result": null,
             "await_sync": true},
            {"operation": "stop", "result": null},
        ]),
    );
    scenario(&script, |broker| async move {
        let _ = succeeded(&*ask(&broker, agent, "r1", Command::PageGetUrl { tab: None }).await);
        settle(&broker).await;
        let idle = broker.clock.monotonic().saturating_add(IDLE_STOP);
        let watched = async {
            for _ in 0..1_000 {
                if broker.lifecycle.borrow().in_use() > 0 {
                    break;
                }
                tokio::task::yield_now().await;
            }
            assert_eq!(1, broker.lifecycle.borrow().in_use());
            assert!(matches!(
                broker.lifecycle.borrow_mut().supervise(idle, false),
                Supervise::Sleep(_)
            ));
            settle(&broker).await;
        };
        tokio::join!(broker.reclaim(agent), watched);
        assert_eq!(0, broker.lifecycle.borrow().in_use());
        assert!(matches!(
            broker.lifecycle.borrow().browser(),
            Browser::Running { .. }
        ));
    });
    assert!(
        script
            .asked()
            .contains(&json!(["close_tab", {"tab_id": "tab-1"}]))
    );
}

#[test]
fn a_close_that_meets_an_outside_close_of_its_tab_waits_without_holding_tab_creation() {
    let agent = session("agent");
    let script = Scripted::new(
        "close-meets-outside",
        &json!([
            {"operation": "start", "result": null},
            created("tab-1"),
            created("tab-2"),
            {"operation": "check_health", "result": null, "repeat": true},
            {"operation": "stop", "result": null},
        ]),
    );
    scenario(&script, |broker| async move {
        ask(
            &broker,
            agent,
            "r1",
            Command::TabNew {
                private: false,
                url: None,
            },
        )
        .await;
        ask(
            &broker,
            agent,
            "r2",
            Command::TabNew {
                private: false,
                url: None,
            },
        )
        .await;
        let held = broker.creating.acquire().await.expect("the creation turn");
        let closing = ask(
            &broker,
            agent,
            "r3",
            Command::TabClose {
                tab: JsonString::from("tab-1"),
            },
        );
        let outside = async {
            settle(&broker).await;
            broker.page_closed(&betake_adapter_protocol::TabId::new("tab-1".to_owned()));
            drop(held);
            settle(&broker).await;
        };
        let First::Left(closed) = first(closing, outside).await else {
            panic!("the close never finished");
        };
        assert_eq!("not_found", failed(&closed).0);
        let tabs = ask(&broker, agent, "r4", Command::TabList).await;
        assert_eq!(
            vec![("tab-2".to_owned(), true, true, false)],
            listed(succeeded(&tabs))
        );
    });
}

#[test]
fn a_tab_that_navigated_on_its_own_is_refreshed_when_listed() {
    let agent = session("agent");
    let script = Scripted::new(
        "navigated",
        &json!([
            {"operation": "start", "result": null},
            created("tab-1"),
            {"operation": "get_url", "result": "about:blank",
             "send": [{"event": "tab_navigated",
                       "data": {"tab_id": "tab-1", "url": "https://example.com/next"}}]},
            {"operation": "get_url", "result": "https://example.com/next"},
            {"operation": "get_title", "result": "Next"},
            {"operation": "stop", "result": null},
        ]),
    );
    scenario(&script, |broker| async move {
        let _ = succeeded(&*ask(&broker, agent, "r1", Command::PageGetUrl { tab: None }).await);
        settle(&broker).await;
        let tabs = ask(&broker, agent, "r2", Command::TabList).await;
        let Some(Wire::Array(shown)) = succeeded(&tabs).get("tabs") else {
            panic!("no tabs");
        };
        let Some(Wire::Object(tab)) = shown.first() else {
            panic!("no tab");
        };
        assert_eq!(
            ("https://example.com/next".to_owned(), "Next".to_owned()),
            (text(tab, "url"), text(tab, "title"))
        );
    });
    assert_eq!(
        vec![
            json!(["start", {}]),
            json!(["create_tab", {"url": null, "tab_id": null, "jar": null}]),
            json!(["get_url", {"tab_id": "tab-1"}]),
            json!(["get_url", {"tab_id": "tab-1"}]),
            json!(["get_title", {"tab_id": "tab-1"}]),
            json!(["stop", {}]),
        ],
        script.asked()
    );
}

#[test]
fn a_restore_goes_to_the_canonical_address_without_blocking_new_tabs_and_closes_its_page_if_cut() {
    let agent = session("agent");
    let other = session("other");
    let script = Scripted::new(
        "restore",
        &json!([
            {"operation": "start", "result": null},
            {"operation": "create_tab", "arguments": {"tab_id": "tab-1"},
             "result": {"tab_id": "tab-1", "url": "about:blank", "title": ""}, "repeat": true},
            created("tab-1"),
            created("tab-2"),
            created("tab-3"),
            {"operation": "get_url", "result": "about:blank",
             "send": [{"event": "tab_navigated",
                       "data": {"tab_id": "tab-1", "url": "HTTPS://Example.COM/Path"}}]},
            {"operation": "get_url", "result": "about:blank", "repeat": true},
            {"operation": "check_health", "result": null, "repeat": true},
            {"operation": "close_tab", "result": null, "repeat": true},
            {"operation": "navigate", "await_cancel": true},
            {"operation": "navigate",
             "result": {"tab_id": "tab-1", "url": "https://example.com/Path", "title": "Example"}},
            {"operation": "stop", "result": null},
        ]),
    );
    scenario(&script, |broker| async move {
        let _ = succeeded(&*ask(&broker, agent, "r1", Command::PageGetUrl { tab: None }).await);
        advance(&broker, 29 * MINUTE_US).await;
        let _ = succeeded(&*ask(&broker, other, "o1", Command::PageGetUrl { tab: None }).await);
        advance(&broker, MINUTE_US).await;
        let restoring = ask_within(
            &broker,
            agent,
            "r2",
            Command::PageGetUrl { tab: None },
            Some(1_000),
        );
        let alongside = async {
            let calm = async {
                settle(&broker).await;
                settle(&broker).await;
            };
            let First::Left(opened) = first(
                ask(
                    &broker,
                    other,
                    "o2",
                    Command::TabNew {
                        private: false,
                        url: None,
                    },
                ),
                calm,
            )
            .await
            else {
                panic!("a new tab waited for another session's restore");
            };
            assert_eq!("tab-3", text(succeeded(&opened), "tab_id"));
            advance(&broker, 1_000_000).await;
            settle(&broker).await;
        };
        let (cut_off, ()) = tokio::join!(restoring, alongside);
        assert_eq!("wait_timeout", failed(&cut_off).0);
        let tabs = ask(&broker, agent, "r3", Command::TabList).await;
        assert_eq!(
            vec![("tab-1".to_owned(), true, false, false)],
            listed(succeeded(&tabs))
        );
        let _ = succeeded(&*ask(&broker, agent, "r4", Command::PageGetUrl { tab: None }).await);
    });
    let asked = script.asked();
    let navigations: Vec<&Value> = asked
        .iter()
        .filter(|request| request[0] == "navigate")
        .collect();
    assert_eq!(
        vec![
            &json!(["navigate", {"tab_id": "tab-1", "url": "https://example.com/Path",
                                 "wait_until": "domcontentloaded"}]);
            2
        ],
        navigations
    );
    let reopened = |from: usize| {
        asked
            .iter()
            .skip(from)
            .position(|request| {
                *request == json!(["create_tab", {"url": null, "tab_id": "tab-1", "jar": null}])
            })
            .map(|index| index + from)
    };
    let first_reopen = reopened(0).expect("the tab reopened");
    let closed = asked
        .iter()
        .skip(first_reopen)
        .position(|request| *request == json!(["close_tab", {"tab_id": "tab-1"}]))
        .expect("the cut-off restore closed its page")
        + first_reopen;
    assert!(reopened(closed).is_some());
}

#[test]
fn a_stop_during_the_first_launch_lets_it_finish_and_then_stops_the_browser() {
    let script = Scripted::new(
        "stop-while-starting",
        &json!([
            {"operation": "start", "result": null, "await_sync": true},
            {"operation": "stop", "result": null},
        ]),
    );
    scenario_starting(&script, true, |broker| async move {
        for _ in 0..1_000 {
            if matches!(
                broker.lifecycle.borrow().browser(),
                Browser::Starting { .. }
            ) {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(matches!(
            broker.lifecycle.borrow().browser(),
            Browser::Starting { .. }
        ));
        tokio::join!(broker.stop(), settle(&broker));
        assert!(matches!(
            broker.lifecycle.borrow().browser(),
            Browser::Stopped { .. }
        ));
    });
    assert_eq!(
        vec![json!(["start", {}]), json!(["stop", {}])],
        script.asked()
    );
}

#[test]
fn any_command_holds_off_the_browser_idle_stop_for_another_half_hour() {
    let agent = session("agent");
    let script = Scripted::new(
        "activity",
        &json!([
            {"operation": "start", "result": null},
            created("tab-1"),
            {"operation": "get_url", "result": "about:blank"},
            {"operation": "check_health", "result": null, "repeat": true},
            {"operation": "close_tab", "result": null, "repeat": true},
            {"operation": "stop", "result": null},
        ]),
    );
    scenario(&script, |broker| async move {
        let _ = succeeded(&*ask(&broker, agent, "r1", Command::PageGetUrl { tab: None }).await);
        advance(&broker, 29 * MINUTE_US).await;
        let _ = succeeded(&*ask(&broker, agent, "v1", Command::ViewStatus).await);
        advance(&broker, 2 * MINUTE_US).await;
        assert!(matches!(
            broker.lifecycle.borrow().browser(),
            Browser::Running { .. }
        ));
        advance(&broker, 29 * MINUTE_US).await;
        assert!(matches!(
            broker.lifecycle.borrow().browser(),
            Browser::Stopped { .. }
        ));
    });
}
