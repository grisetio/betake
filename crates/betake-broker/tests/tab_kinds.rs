#![cfg(test)]

use std::cell::Cell;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use betake_adapter_protocol::{Event, StreamId};
use betake_broker::adapter_client::{AdapterCommand, EngineEvents, EngineLink, LinkEnd, connect};
use betake_broker::tabs::commands::{LabOpen, TabNew};
use betake_broker::tabs::{
    Adapter, Aimed, AttachError, Gated, Kind, Lab, OpensTab, Refusal, ReserveError, SignedIn,
    TabTable, admission, get_title, get_url,
};
use betake_core::{
    Deadline, ErrorCode, Monotonic, MonotonicSource, SessionId, SessionValue, TabError, TabId,
    TabLimit,
};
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

fn fake_adapter() -> PathBuf {
    let path = Path::new(env!("CARGO_BIN_EXE_betake-broker")).with_file_name("betake-fake-adapter");
    assert!(
        path.is_file(),
        "betake-fake-adapter is not built beside betake-broker; run the whole workspace's tests, or cargo build --locked --bins first"
    );
    path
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
            fake_adapter(),
            [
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

#[expect(
    clippy::disallowed_methods,
    reason = "a test outside the broker bounds its scenario on real time"
)]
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
        "repeat": true,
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

async fn open_for<C: OpensTab>(
    table: &mut TabTable,
    owner: SessionId,
    adapter: &Rc<Adapter<C::Kind>>,
) -> TabId {
    let reservation = table.reserve(owner).unwrap();
    let opened = adapter
        .open::<C>(reservation, None, &deadline())
        .await
        .unwrap();
    table.insert(opened).unwrap()
}

async fn open<C: OpensTab>(table: &mut TabTable, adapter: &Rc<Adapter<C::Kind>>) -> TabId {
    open_for::<C>(table, AGENT, adapter).await
}

fn other() -> SessionId {
    SessionId::for_session(Some(&SessionValue::new("other").unwrap()))
}

struct World {
    table: TabTable,
    signed_in: Rc<Adapter<SignedIn>>,
    lab: Rc<Adapter<Lab>>,
    chrome: EngineLink,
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
        F: FnOnce(World) -> Done,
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
        body(World {
            table,
            signed_in,
            lab,
            chrome: chrome.link.clone(),
        })
        .await;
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
    run(engines.scenario(|world| async move {
        let table = world.table;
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
    run(engines.scenario(|world| async move {
        let table = world.table;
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
        let no_tab = RunsOn {
            tab: TabUse::NoTab,
            ..lab_only
        };
        assert_eq!(
            "betake get url takes no tab; run it without tab-1",
            admission(Operation::PageGetUrl, no_tab, signed_in, installed())
                .expect_err("refused")
                .to_string()
        );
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
    run(engines.scenario(|world| async move {
        let table = world.table;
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
    run(engines.scenario(|world| async move {
        let table = world.table;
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
    run(engines.scenario(|world| async move {
        let table = world.table;
        let other = other();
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
             view, input, uploads, dialogs, downloads, frame_stream, window, credentials, \
             passkeys, cookies, not the capabilities the registry gives webkit",
            refused.to_string()
        );
        assert_eq!(TabKind::Lab, <Lab as Kind>::KIND);
        Running::stop(&running.link, running.driver).await;
    });
    assert_eq!(Vec::<Value>::new(), chrome.asked());
}

fn listed(table: &TabTable, owner: SessionId) -> Vec<(String, bool, String)> {
    let listed = betake_protocol::encode_frame(&table.list(owner)).unwrap();
    let listed: Value = serde_json::from_slice(listed.get(4..).unwrap()).unwrap();
    listed["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tab| {
            (
                tab["tab_id"].as_str().unwrap().to_owned(),
                tab["current"].as_bool().unwrap(),
                tab["engine"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

fn row(id: &str, current: bool, engine: &str) -> (String, bool, String) {
    (id.to_owned(), current, engine.to_owned())
}

#[test]
fn an_adapter_that_ends_takes_its_tabs_and_their_slots_with_it() {
    let engines = Engines::new("ended", &[], &[]);
    run(engines.scenario(|world| async move {
        let mut table = world.table;
        assert_eq!(tab(3), open::<LabOpen>(&mut table, &world.lab).await);
        world.chrome.close();
        assert!(matches!(
            table.find(AGENT, Some(tab(2))),
            Err(TabError::NotFound)
        ));
        assert_eq!(vec![row("tab-1", true, "firefox")], listed(&table, AGENT));
        assert!(matches!(
            table.gate(AGENT, Operation::PageGetUrl, None),
            Ok(Some(Aimed::PageGetUrl(_)))
        ));
        assert_eq!(vec![tab(2), tab(3)], table.prune_ended());
        assert_eq!(Vec::<TabId>::new(), table.prune_ended());
        let fresh = table.reserve(AGENT).unwrap();
        assert_eq!(tab(4), fresh.id());
    }));
}

#[test]
fn a_dropped_adapter_leaves_the_tabs_of_the_other_engine_current() {
    let engines = Engines::new("dropped", &[], &[]);
    run(engines.scenario(|world| async move {
        let mut table = world.table;
        table.select(AGENT, tab(1)).unwrap();
        assert_eq!(vec![tab(1)], table.drop_adapter(&world.signed_in));
        assert_eq!(vec![row("tab-2", true, "chrome")], listed(&table, AGENT));
        assert_eq!(
            tab(3),
            open::<TabNew>(&mut table, &world.signed_in).await,
            "a dropped tab's id is never issued again"
        );
    }));
}

#[test]
fn reservations_count_against_the_tab_limit_until_they_end() {
    let engines = Engines::new("limit", &[], &[]);
    run(engines.scenario(|world| async move {
        let two = TabLimit::new(std::num::NonZeroUsize::new(2).unwrap());
        let mut table = TabTable::limited(installed(), two);
        let first = table.reserve(AGENT).unwrap();
        let second = table.reserve(AGENT).unwrap();
        let refused = table.reserve(AGENT).unwrap_err();
        assert_eq!(
            ReserveError::Tab(TabError::LimitReached { limit: two }),
            refused
        );
        assert_eq!(ErrorCode::TabLimitReached, refused.code());
        assert_eq!(
            "session already owns the maximum of 2 tabs",
            refused.to_string()
        );
        assert_eq!(tab(3), table.reserve(other()).unwrap().id());
        drop(first);
        let opened = world
            .signed_in
            .open::<TabNew>(second, None, &deadline())
            .await
            .unwrap();
        assert_eq!(tab(2), table.insert(opened).unwrap());
        let third = table.reserve(AGENT).unwrap();
        assert_eq!(tab(4), third.id());
        assert!(table.reserve(AGENT).is_err());
        drop(third);
        assert_eq!(tab(5), table.reserve(AGENT).unwrap().id());
    }));
}

#[test]
fn a_failed_open_frees_its_reservation() {
    let refusing = Fake::new("failed-open", Engine::FirefoxPatched, &json!([]));
    run(async {
        let running = Running::start(&refusing).await;
        let adapter =
            Adapter::<SignedIn>::attach(Engine::FirefoxPatched, running.link.clone()).unwrap();
        let one = TabLimit::new(std::num::NonZeroUsize::MIN);
        let mut table = TabTable::limited(installed(), one);
        let reservation = table.reserve(AGENT).unwrap();
        assert!(table.reserve(AGENT).is_err());
        assert!(
            adapter
                .open::<TabNew>(reservation, None, &deadline())
                .await
                .is_err()
        );
        assert_eq!(tab(2), table.reserve(AGENT).unwrap().id());
        Running::stop(&running.link, running.driver).await;
    });
    assert_eq!(vec![create_tab()], refusing.asked());
}

#[test]
fn closing_a_tab_falls_back_to_the_latest_left_and_only_its_owner_closes_or_selects_it() {
    let engines = Engines::new("close", &[], &[]);
    run(engines.scenario(|world| async move {
        let mut table = world.table;
        assert!(matches!(
            table.close(other(), tab(2)),
            Err(TabError::NotFound)
        ));
        assert!(matches!(
            table.select(other(), tab(1)),
            Err(TabError::NotFound)
        ));
        assert!(matches!(
            table.select(AGENT, tab(9)),
            Err(TabError::NotFound)
        ));
        table.select(AGENT, tab(1)).unwrap();
        assert_eq!(
            vec![row("tab-1", true, "firefox"), row("tab-2", false, "chrome")],
            listed(&table, AGENT)
        );
        let closed = table.close(AGENT, tab(1)).unwrap();
        assert_eq!(
            Engine::FirefoxPatched,
            betake_broker::tabs::OnEngine::engine(&closed)
        );
        assert_eq!(vec![row("tab-2", true, "chrome")], listed(&table, AGENT));
        table.shown(
            tab(2),
            "http://localhost:8000/next".to_owned(),
            "Next".to_owned(),
        );
        let shown = betake_protocol::encode_frame(&table.list(AGENT)).unwrap();
        let shown: Value = serde_json::from_slice(shown.get(4..).unwrap()).unwrap();
        assert_eq!(
            json!(["http://localhost:8000/next", "Next"]),
            json!([shown["tabs"][0]["url"], shown["tabs"][0]["title"]])
        );
        table.close(AGENT, tab(2)).unwrap();
        assert!(matches!(
            table.gate(AGENT, Operation::PageGetUrl, None),
            Err(Gated::Tab(TabError::NotFound))
        ));
    }));
}

#[test]
fn a_lab_installation_without_the_capability_says_no_lab_engine_has_it() {
    let webkit = Fake::new(
        "webkit-only",
        Engine::WebKit,
        &json!([created("http://localhost:8000/", "Home")]),
    );
    run(async {
        let running = Running::start(&webkit).await;
        let adapter = Adapter::<Lab>::attach(Engine::WebKit, running.link.clone()).unwrap();
        let mut table = TabTable::new(Installed::SIGNED_IN.with(Component::Engine(Engine::WebKit)));
        let id = open::<LabOpen>(&mut table, &adapter).await;
        let Err(Gated::Refused(refused)) = table.gate(AGENT, Operation::PageSave, Some(id)) else {
            panic!("page.save was not refused on webkit");
        };
        assert_eq!(
            "tab-1 is a webkit tab, and betake save needs page_data, which webkit lacks; no \
             installed lab engine has it",
            refused.to_string()
        );
        Running::stop(&running.link, running.driver).await;
    });
    assert_eq!(vec![create_tab()], webkit.asked());
}

#[test]
fn a_reservation_from_another_table_is_refused_by_insert() {
    let firefox = Fake::new(
        "cross-table",
        Engine::FirefoxPatched,
        &json!([
            created("http://localhost:8000/one", "One"),
            created("http://localhost:8000/two", "Two"),
        ]),
    );
    run(async {
        let running = Running::start(&firefox).await;
        let adapter =
            Adapter::<SignedIn>::attach(Engine::FirefoxPatched, running.link.clone()).unwrap();
        let one = TabLimit::new(std::num::NonZeroUsize::new(1).unwrap());
        let mut table_a = TabTable::limited(installed(), one);
        let mut table_b = TabTable::limited(installed(), one);
        let existing = open::<TabNew>(&mut table_b, &adapter).await;
        assert_eq!(tab(1), existing);

        let reservation = table_a.reserve(AGENT).unwrap();
        let opened = adapter
            .open::<TabNew>(reservation, None, &deadline())
            .await
            .unwrap();
        assert_eq!(Err(TabError::ContextChanged), table_b.insert(opened));
        assert_eq!(vec![row("tab-1", true, "firefox")], listed(&table_b, AGENT));
        assert!(table_a.reserve(AGENT).is_ok());

        Running::stop(&running.link, running.driver).await;
    });
}
