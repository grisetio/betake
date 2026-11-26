#![cfg(test)]

use std::cell::Cell;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use betake_adapter_protocol::{Event, StreamId};
use betake_broker::adapter_client::{AdapterCommand, EngineEvents, EngineLink, LinkEnd, connect};
use betake_broker::tabs::{
    Adapter, Aimed, AttachError, Gated, Kind, Lab, LabOpen, OpensTab, Refusal, SignedIn, TabNew,
    TabTable, admission, get_title, get_url,
};
use betake_core::{Deadline, ErrorCode, Monotonic, MonotonicSource, SessionId, TabError, TabId};
use betake_protocol::{Object, Value as Wire};
use betake_registry::{Component, Engine, Installed, Operation, RunsOn, TabKind, TabUse};
use serde_json::{Value, json};
use tokio::task::{JoinHandle, LocalSet};

const WATCHDOG: Duration = Duration::from_secs(60);

struct TestClock(Cell<Monotonic>);

impl MonotonicSource for TestClock {
    fn now(&self) -> Monotonic {
        self.0.get()
    }
}

struct Ignored;

impl EngineEvents for Ignored {
    fn event(&mut self, _: Event) {}

    fn stream_lost(&mut self, _: StreamId) {}
}

struct Fake {
    directory: PathBuf,
}

impl Fake {
    fn new(name: &str, engine: Engine, replies: &Value) -> Self {
        let directory = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("tab-kinds-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let capabilities: Vec<&str> = engine
            .capabilities()
            .iter()
            .map(|capability| capability.as_str())
            .collect();
        let script = json!({
            "welcome": {
                "engine": {"name": engine.name(), "version": "fake-1"},
                "capabilities": capabilities,
            },
            "replies": replies,
        });
        std::fs::write(directory.join("script.json"), script.to_string()).unwrap();
        Self { directory }
    }

    fn command(&self) -> AdapterCommand {
        AdapterCommand::new(
            std::env::var_os("PYTHON").map_or_else(|| "python3".into(), PathBuf::from),
            [
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../boundary/fake_adapter.py"),
                self.directory.join("script.json"),
                "--record".into(),
                self.directory.join("record.jsonl"),
            ],
        )
    }

    fn asked(&self) -> Vec<Value> {
        std::fs::read_to_string(self.directory.join("record.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap()["received"].take())
            .filter(|message| message["type"] == "request")
            .map(|request| json!([request["operation"], request["arguments"]]))
            .collect()
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "each test joins its driver, which needs the task's own handle"
)]
fn spawn_joinable<F>(task: F) -> JoinHandle<F::Output>
where
    F: Future + 'static,
    F::Output: 'static,
{
    tokio::task::spawn_local(task)
}

struct Running {
    link: EngineLink,
    driver: JoinHandle<LinkEnd>,
}

impl Running {
    async fn start(fake: &Fake) -> Self {
        let clock = Rc::new(TestClock(Cell::new(Monotonic::from_micros(1_000_000))));
        let (link, driver) = connect(
            &fake.command(),
            clock as Rc<dyn MonotonicSource>,
            Box::new(Ignored),
        )
        .await
        .unwrap();
        Self {
            link,
            driver: spawn_joinable(async { driver.run().await.unwrap() }),
        }
    }

    async fn stop(link: &EngineLink, driver: JoinHandle<LinkEnd>) {
        link.close();
        driver.await.unwrap();
    }
}

fn run<F: Future>(scenario: F) -> F::Output {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(LocalSet::new().run_until(async {
        tokio::time::timeout(WATCHDOG, scenario)
            .await
            .expect("the scenario did not finish")
    }))
}

fn deadline() -> Deadline {
    Deadline::new(Monotonic::from_micros(0), 5_000)
}

fn created(url: &str, title: &str) -> Value {
    json!({
        "operation": "create_tab",
        "result": {"tab_id": "tab-1", "url": url, "title": title},
    })
}

fn create_tab() -> Value {
    json!(["create_tab", {"url": null, "tab_id": null, "jar": null}])
}

fn tab(number: u64) -> TabId {
    TabId::parse(&format!("tab-{number}")).unwrap()
}

fn installed() -> Installed {
    Installed::SIGNED_IN
        .with(Component::Engine(Engine::ChromeForTesting))
        .with(Component::Engine(Engine::WebKit))
}

const AGENT: SessionId = SessionId::DEFAULT;

async fn open<C: OpensTab>(table: &mut TabTable, adapter: &Rc<Adapter<C::Kind>>) -> TabId {
    let minted = table.mint(AGENT).unwrap();
    let opened = adapter.open::<C>(minted, None, &deadline()).await.unwrap();
    table.insert(AGENT, opened)
}

struct Engines {
    firefox: Fake,
    chrome: Fake,
}

impl Engines {
    fn new(name: &str, firefox: &[Value], chrome: &[Value]) -> Self {
        let mut firefox_replies = vec![created("https://example.com/", "Example Domain")];
        firefox_replies.extend_from_slice(firefox);
        let mut chrome_replies = vec![created("http://localhost:8000/", "Home")];
        chrome_replies.extend_from_slice(chrome);
        Self {
            firefox: Fake::new(
                &format!("{name}-firefox"),
                Engine::FirefoxPatched,
                &Value::from(firefox_replies),
            ),
            chrome: Fake::new(
                &format!("{name}-chrome"),
                Engine::ChromeForTesting,
                &Value::from(chrome_replies),
            ),
        }
    }

    async fn scenario<F, Done>(&self, body: F)
    where
        F: FnOnce(TabTable) -> Done,
        Done: Future<Output = ()>,
    {
        let firefox = Running::start(&self.firefox).await;
        let chrome = Running::start(&self.chrome).await;
        let signed_in =
            Adapter::<SignedIn>::attach(Engine::FirefoxPatched, firefox.link.clone()).unwrap();
        let lab = Adapter::<Lab>::attach(Engine::ChromeForTesting, chrome.link.clone()).unwrap();
        let mut table = TabTable::new(installed());
        assert_eq!(tab(1), open::<TabNew>(&mut table, &signed_in).await);
        assert_eq!(tab(2), open::<LabOpen>(&mut table, &lab).await);
        body(table).await;
        Running::stop(&firefox.link, firefox.driver).await;
        Running::stop(&chrome.link, chrome.driver).await;
    }
}

fn refusal(gated: Result<Option<Aimed>, Gated>) -> (ErrorCode, String) {
    match gated {
        Err(Gated::Refused(refusal)) => (refusal.code(), refusal.to_string()),
        Err(Gated::Tab(error)) => panic!("refused as {error}"),
        Ok(Some(aimed)) => panic!("{} was admitted", aimed.operation().name()),
        Ok(None) => panic!("the operation takes no tab"),
    }
}

#[test]
fn a_signed_in_only_command_on_a_lab_tab_is_refused_before_any_adapter_hears_of_it() {
    let engines = Engines::new("signed-in-only", &[], &[]);
    run(engines.scenario(|table| async move {
        let refused = refusal(table.gate(AGENT, Operation::TabHandoff, Some(tab(2))));
        assert_eq!(
            (
                ErrorCode::WrongTabKind,
                "tab-2 is a lab tab, and betake handoff runs only on signed-in tabs; give it a \
                 signed-in tab, or open one with betake tab new"
                    .to_owned()
            ),
            refused
        );
        let current = refusal(table.gate(AGENT, Operation::TabTakeBack, None));
        assert_eq!(
            "tab-2 is a lab tab, and betake takeback runs only on signed-in tabs; give it a \
             signed-in tab, or open one with betake tab new",
            current.1
        );
    }));
    assert_eq!(vec![create_tab()], engines.firefox.asked());
    assert_eq!(vec![create_tab()], engines.chrome.asked());
}

#[test]
fn a_lab_only_command_on_a_signed_in_tab_is_refused_before_any_adapter_hears_of_it() {
    let engines = Engines::new("lab-only", &[], &[]);
    run(engines.scenario(|table| async move {
        let lab_only = RunsOn {
            tab: TabUse::Existing(&[TabKind::Lab]),
            ..Operation::PageGetUrl.runs_on()
        };
        let signed_in = table.find(AGENT, Some(tab(1))).unwrap();
        let refused = admission(Operation::PageGetUrl, lab_only, signed_in, installed())
            .expect_err("a lab-only command is refused on a signed-in tab");
        assert_eq!(ErrorCode::WrongTabKind, refused.code());
        assert_eq!(
            "tab-1 is a signed-in tab, and betake get url runs only on lab tabs; give it a lab \
             tab, or open one with betake lab open",
            refused.to_string()
        );
        let elsewhere = RunsOn {
            elsewhere: Some(Operation::LabOpen),
            ..lab_only
        };
        assert_eq!(
            "tab-1 is a signed-in tab, and betake get url runs only on lab tabs; run betake lab \
             open instead",
            admission(Operation::PageGetUrl, elsewhere, signed_in, installed())
                .expect_err("refused")
                .to_string()
        );
    }));
    assert_eq!(vec![create_tab()], engines.firefox.asked());
    assert_eq!(vec![create_tab()], engines.chrome.asked());
}

fn field(result: &Object, name: &str) -> String {
    match result.get(name) {
        Some(Wire::String(text)) => text.to_utf8().unwrap(),
        other => panic!("{name} is {other:?}"),
    }
}

#[test]
fn a_shared_command_reaches_the_adapter_its_tab_belongs_to() {
    let engines = Engines::new(
        "shared",
        &[json!({"operation": "get_url", "result": "https://example.com/"})],
        &[
            json!({"operation": "get_url", "result": "http://localhost:8000/"}),
            json!({"operation": "get_title", "result": "Home"}),
        ],
    );
    run(engines.scenario(|table| async move {
        let mut urls = Vec::new();
        for requested in [Some(tab(2)), Some(tab(1))] {
            let Ok(Some(Aimed::PageGetUrl(admitted))) =
                table.gate(AGENT, Operation::PageGetUrl, requested)
            else {
                panic!("page.get_url is admitted on either kind");
            };
            urls.push(field(
                &get_url(&admitted, &deadline()).await.unwrap(),
                "url",
            ));
        }
        assert_eq!(vec!["http://localhost:8000/", "https://example.com/"], urls);
        let Ok(Some(Aimed::PageGetTitle(admitted))) =
            table.gate(AGENT, Operation::PageGetTitle, None)
        else {
            panic!("page.get_title is admitted on the current tab");
        };
        let title = get_title(&admitted, &deadline()).await.unwrap();
        assert_eq!("Home", field(&title, "title"));
    }));
    let get = |operation: &str| json!([operation, {"tab_id": "tab-1"}]);
    assert_eq!(vec![create_tab(), get("get_url")], engines.firefox.asked());
    assert_eq!(
        vec![create_tab(), get("get_url"), get("get_title")],
        engines.chrome.asked()
    );
}

#[test]
fn tab_list_shows_each_tab_with_its_kind_and_engine() {
    let engines = Engines::new("list", &[], &[]);
    run(engines.scenario(|table| async move {
        let listed = betake_protocol::encode_frame(&table.list(AGENT)).unwrap();
        let listed: Value = serde_json::from_slice(listed.get(4..).unwrap()).unwrap();
        assert_eq!(
            json!({
                "tabs": [
                    {
                        "tab_id": "tab-1",
                        "url": "https://example.com/",
                        "title": "Example Domain",
                        "current": false,
                        "kind": "signed-in",
                        "engine": "firefox",
                    },
                    {
                        "tab_id": "tab-2",
                        "url": "http://localhost:8000/",
                        "title": "Home",
                        "current": true,
                        "kind": "lab",
                        "engine": "chrome",
                    },
                ],
                "count": 2,
                "limit": 8,
            }),
            listed
        );
    }));
}

#[test]
fn a_tab_of_another_session_is_not_found() {
    let engines = Engines::new("sessions", &[], &[]);
    run(engines.scenario(|table| async move {
        let other = SessionId::for_session(Some(&betake_core::SessionValue::new("other").unwrap()));
        assert!(matches!(
            table.gate(other, Operation::PageGetUrl, Some(tab(1))),
            Err(Gated::Tab(TabError::NotFound))
        ));
        assert!(matches!(
            table.gate(other, Operation::PageGetUrl, None),
            Err(Gated::Tab(TabError::NotFound))
        ));
    }));
    assert_eq!(vec![create_tab()], engines.firefox.asked());
}

#[test]
fn a_command_whose_capability_the_engine_lacks_is_refused_naming_one_that_has_it() {
    let webkit = Fake::new(
        "unequipped-webkit",
        Engine::WebKit,
        &json!([created("http://localhost:8000/", "Home")]),
    );
    run(async {
        let running = Running::start(&webkit).await;
        let adapter = Adapter::<Lab>::attach(Engine::WebKit, running.link.clone()).unwrap();
        let mut table = TabTable::new(installed());
        let id = open::<LabOpen>(&mut table, &adapter).await;
        let refused = match table.gate(AGENT, Operation::PageSave, Some(id)) {
            Err(Gated::Refused(refused @ Refusal::Unequipped(_))) => refused,
            Err(other) => panic!("refused as {other}"),
            Ok(_) => panic!("page.save was admitted on webkit"),
        };
        assert_eq!(ErrorCode::UnsupportedOperation, refused.code());
        assert_eq!(
            "tab-1 is a webkit tab, and betake save needs page_data, which webkit lacks; give \
             it a chrome tab",
            refused.to_string()
        );
        Running::stop(&running.link, running.driver).await;
    });
    assert_eq!(vec![create_tab()], webkit.asked());
}

#[test]
fn an_adapter_serves_only_its_engine_kind_with_the_capabilities_the_registry_gives_it() {
    let chrome = Fake::new("attach-chrome", Engine::ChromeForTesting, &json!([]));
    run(async {
        let running = Running::start(&chrome).await;
        assert_eq!(
            Some(AttachError::OtherKind {
                engine: Engine::ChromeForTesting,
                wanted: TabKind::SignedIn,
            }),
            Adapter::<SignedIn>::attach(Engine::ChromeForTesting, running.link.clone()).err()
        );
        let refused = Adapter::<Lab>::attach(Engine::WebKit, running.link.clone())
            .err()
            .expect("chrome's declaration is not webkit's");
        assert!(matches!(
            refused,
            AttachError::Capabilities {
                engine: Engine::WebKit,
                ..
            }
        ));
        assert_eq!(
            "the webkit adapter declared core, observe, page_script, page_data, page_activity, \
             view, input, uploads, dialogs, downloads, frame_stream, window, not the \
             capabilities the registry gives webkit",
            refused.to_string()
        );
        assert_eq!(TabKind::Lab, <Lab as Kind>::KIND);
        Running::stop(&running.link, running.driver).await;
    });
    assert_eq!(Vec::<Value>::new(), chrome.asked());
}
