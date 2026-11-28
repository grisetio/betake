use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use betake_adapter_protocol::types::{self, SnapshotEntry};
use betake_adapter_protocol::{Event, EventName, TabId, ops};
use serde_json::{Map, Value, json};

use super::slice4_helpers::{create_tab, get_url, locked, pump_for, stored_zip};
use crate::adapter::LiveAdapter;
use crate::clock;
use crate::firefox_case::{Driver, adapter_for};
use crate::fixtures::{HttpServer, Response};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, Platform,
    Quarantine, python_equal,
};

const PERSON_FILES: &[(&str, &[u8])] = &[
    (
        "background.js",
        include_bytes!("../../../../fixtures/firefox_person/background.js"),
    ),
    (
        "manifest.json",
        include_bytes!("../../../../fixtures/firefox_person/manifest.json"),
    ),
    (
        "parent.js",
        include_bytes!("../../../../fixtures/firefox_person/parent.js"),
    ),
    (
        "schema.json",
        include_bytes!("../../../../fixtures/firefox_person/schema.json"),
    ),
];
const PERSON_ID: &str = "person@betake.invalid";
const PERSON_SERVER_PREF: &str = "betake.person.server";
const COMMAND_POLL: Duration = Duration::from_secs(1);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);
const COMMAND_PUMP: Duration = Duration::from_millis(20);
const TAB_OPENED_TIMEOUT: Duration = Duration::from_secs(10);
const LOAD_POLL: Duration = Duration::from_millis(50);
const LOAD_TIMEOUT: Duration = Duration::from_secs(10);
const LINK_NAME: &str = "next page";
const ALWAYS_SENT_HEADERS: &[&str] = &[
    "sec-fetch-site",
    "sec-fetch-user",
    "sec-fetch-dest",
    "sec-fetch-mode",
    "upgrade-insecure-requests",
    "accept",
];
const UNCOMPARED_HEADERS: &[&str] = &["host"];
const NEW_TAB_PAGE: &str = "about:newtab";
const NAVIGATION_STATE_SCRIPT: &str = r#"() => {
  const described = (item) => item ? { url: item.url, index: item.index } : null;
  const activation = typeof navigation === "object" && navigation
    ? navigation.activation : undefined;
  const [timing] = performance.getEntriesByType("navigation");
  return {
    readyState: document.readyState,
    url: location.href,
    historyLength: history.length,
    activation: activation === undefined ? "unsupported" : activation === null ? null : {
      navigationType: activation.navigationType,
      from: described(activation.from),
      entry: described(activation.entry),
    },
    referrer: document.referrer,
    userActivation: [navigator.userActivation.isActive, navigator.userActivation.hasBeenActive],
    timingType: timing ? timing.type : null,
  };
}"#;
const BUDGET_PATH: &str = "/budget";
const BUDGET_START_PATH: &str = "/before-budget";
const BUDGET_ATTEMPTS: i64 = 300;
const BUDGET_SCRIPT: &str = "() => document.documentElement.dataset.budget ?? null";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepKind {
    Open,
    Navigate,
    Reload,
    Back,
    Forward,
    Ref,
}

impl StepKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Navigate => "navigate",
            Self::Reload => "reload",
            Self::Back => "back",
            Self::Forward => "forward",
            Self::Ref => "ref",
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Step {
    kind: StepKind,
    path: &'static str,
}

const STEPS: &[Step] = &[
    Step {
        kind: StepKind::Open,
        path: "/a",
    },
    Step {
        kind: StepKind::Navigate,
        path: "/b",
    },
    Step {
        kind: StepKind::Reload,
        path: "/b",
    },
    Step {
        kind: StepKind::Back,
        path: "/a",
    },
    Step {
        kind: StepKind::Forward,
        path: "/b",
    },
    Step {
        kind: StepKind::Ref,
        path: "/c",
    },
];

fn url_steps() -> Vec<Step> {
    STEPS
        .iter()
        .copied()
        .filter(|step| {
            matches!(
                step.kind,
                StepKind::Open | StepKind::Navigate | StepKind::Ref
            )
        })
        .collect()
}

fn budget_page() -> String {
    format!(
        r#"<!doctype html><title>budget</title><script>
let kept = 0;
for (let entry = 1; entry <= {BUDGET_ATTEMPTS}; entry++) {{
  history.replaceState(entry, "");
  if (history.state !== entry) break;
  kept = entry;
}}
document.documentElement.dataset.budget = String(kept);
</script>"#
    )
}

fn page(path: &str) -> String {
    if path.ends_with(BUDGET_PATH) {
        return budget_page();
    }
    format!("<!doctype html><title>{path}</title><p>{path}</p><a href=\"c\">{LINK_NAME}</a>")
}

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_typed_navigation",
    "FirefoxTypedNavigationTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_driver_navigations_leave_a_page_the_budget_of_a_typed_url",
            driver_navigations_leave_a_page_the_budget_of_a_typed_url,
        ),
        LiveCaseSpec::new(
            "test_driver_navigations_match_the_address_bar",
            driver_navigations_match_the_address_bar,
        )
        .quarantined(&[Quarantine {
            issue: 622,
            platforms: &[Platform::Linux],
        }]),
        LiveCaseSpec::new(
            "test_tabs_update_navigations_differ_from_the_address_bar",
            tabs_update_navigations_differ_from_the_address_bar,
        ),
    ],
);

type Headers = BTreeMap<String, String>;

struct NavigationPages {
    server: HttpServer,
    requests: Arc<Mutex<BTreeMap<String, Vec<Headers>>>>,
}

impl NavigationPages {
    fn start() -> CaseOutcome<Self> {
        let requests: Arc<Mutex<BTreeMap<String, Vec<Headers>>>> = Arc::default();
        let recorded = Arc::clone(&requests);
        let server = HttpServer::start(
            move |request| {
                if request.target == "/favicon.ico" {
                    return Some(Response::bytes("text/plain", Vec::new()).with_status(404));
                }
                let headers: Headers = request
                    .headers
                    .iter()
                    .map(|(name, value)| (name.to_lowercase(), value.clone()))
                    .collect();
                locked(&recorded)
                    .entry(request.target.clone())
                    .or_default()
                    .push(headers);
                Some(Response::html(page(&request.target)).with_header("Cache-Control", "no-store"))
            },
            None,
        )
        .map_err(|error| CaseError::error("OSError", error))?;
        Ok(Self { server, requests })
    }

    fn origin(&self) -> String {
        self.server.base_url()
    }

    fn request_count(&self, path: &str) -> usize {
        locked(&self.requests).get(path).map_or(0, Vec::len)
    }

    fn requests_since(&self, path: &str, count: usize) -> Vec<Headers> {
        locked(&self.requests)
            .get(path)
            .map(|requests| requests.iter().skip(count).cloned().collect())
            .unwrap_or_default()
    }
}

impl Drop for NavigationPages {
    fn drop(&mut self) {
        self.server.close();
    }
}

#[derive(Default)]
struct Commands {
    pending: Option<Value>,
    outcomes: BTreeMap<i64, Value>,
    next_id: i64,
}

#[derive(Default)]
struct Shared {
    commands: Mutex<Commands>,
    changed: Condvar,
}

struct Person {
    server: HttpServer,
    shared: Arc<Shared>,
}

fn next_command(shared: &Shared) -> Option<Value> {
    let commands = locked(&shared.commands);
    let (commands, _) = shared
        .changed
        .wait_timeout_while(commands, COMMAND_POLL, |commands| {
            commands.pending.is_none()
        })
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    commands.pending.clone()
}

fn finished(shared: &Shared, outcome: Value) {
    let mut commands = locked(&shared.commands);
    let Some(id) = outcome["id"].as_i64() else {
        return;
    };
    if commands
        .pending
        .as_ref()
        .is_some_and(|pending| pending["id"].as_i64() == Some(id))
    {
        commands.pending = None;
        commands.outcomes.insert(id, outcome);
        drop(commands);
        shared.changed.notify_all();
    }
}

impl Person {
    fn start() -> CaseOutcome<Self> {
        let shared = Arc::new(Shared::default());
        let serving = Arc::clone(&shared);
        let server = HttpServer::start(
            move |request| {
                if request.method == "POST" {
                    if let Ok(outcome) = serde_json::from_slice::<Value>(&request.body) {
                        finished(&serving, outcome);
                    }
                    return Some(Response::bytes("text/plain", Vec::new()).with_status(204));
                }
                match next_command(&serving) {
                    None => Some(Response::bytes("text/plain", Vec::new()).with_status(204)),
                    Some(command) => Some(Response::json(&command)),
                }
            },
            None,
        )
        .map_err(|error| CaseError::error("OSError", error))?;
        Ok(Self { server, shared })
    }

    fn url(&self) -> String {
        self.server.base_url()
    }

    fn perform(&self, driver: &mut LiveAdapter, command: Value) -> CaseOutcome<Value> {
        let id = {
            let mut commands = locked(&self.shared.commands);
            commands.next_id += 1;
            let id = commands.next_id;
            let mut pending = Map::new();
            pending.insert("id".into(), Value::from(id));
            if let Value::Object(fields) = &command {
                pending.extend(fields.clone());
            }
            commands.pending = Some(Value::Object(pending));
            id
        };
        self.shared.changed.notify_all();
        let deadline = clock::now() + COMMAND_TIMEOUT;
        let outcome = loop {
            if let Some(outcome) = locked(&self.shared.commands).outcomes.remove(&id) {
                break outcome;
            }
            let left = deadline.saturating_duration_since(clock::now());
            if left.is_zero() {
                return Err(CaseError::Failed(format!(
                    "the person never finished {command}"
                )));
            }
            driver.pump_once(left.min(COMMAND_PUMP))?;
        };
        if let Some(error) = outcome.get("error") {
            return Err(CaseError::Failed(format!("{command} failed: {error}")));
        }
        Ok(outcome.get("value").cloned().unwrap_or(Value::Null))
    }
}

impl Drop for Person {
    fn drop(&mut self) {
        self.server.close();
    }
}

fn private_directory(path: &Path) -> CaseOutcome {
    let failed = |error: std::io::Error| CaseError::error("OSError", error);
    std::fs::create_dir_all(path).map_err(failed)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).map_err(failed)
}

fn write_person_xpi(profile_dir: &Path) -> CaseOutcome {
    let extensions = profile_dir.join("extensions");
    private_directory(profile_dir)?;
    private_directory(&extensions)?;
    std::fs::write(
        extensions.join(format!("{PERSON_ID}.xpi")),
        stored_zip(PERSON_FILES),
    )
    .map_err(|error| CaseError::error("OSError", error))
}

fn links(entries: &[SnapshotEntry]) -> Vec<Option<betake_adapter_protocol::ElementTarget>> {
    entries
        .iter()
        .filter_map(|entry| match entry {
            SnapshotEntry::Node(node)
                if node.role == "link" && node.name.as_deref() == Some(LINK_NAME) =>
            {
                Some(node.target.clone())
            }
            SnapshotEntry::Node(_) | SnapshotEntry::Frame(_) => None,
        })
        .collect()
}

#[derive(Debug, Clone)]
struct Observed {
    headers: Vec<Headers>,
    state: Map<String, Value>,
}

type Difference = Value;

struct Navigation {
    pages: NavigationPages,
    person: Person,
    driver: Driver,
    opened: Rc<RefCell<VecDeque<TabId>>>,
    navigations: Rc<RefCell<Vec<(TabId, String)>>>,
}

struct Run {
    origin: String,
    label: &'static str,
    tab_id: Option<TabId>,
}

impl Run {
    fn url(&self, path: &str) -> String {
        format!("{}/{}{path}", self.origin, self.label)
    }

    fn normalized(&self, value: &Value) -> Value {
        match value {
            Value::String(text) => Value::String(text.replace(&self.url(""), "")),
            Value::Object(fields) => Value::Object(
                fields
                    .iter()
                    .map(|(key, item)| (key.clone(), self.normalized(item)))
                    .collect(),
            ),
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::Array(_) => value.clone(),
        }
    }
}

fn with_step<T>(kind: StepKind, outcome: CaseOutcome<T>) -> CaseOutcome<T> {
    outcome.map_err(|error| {
        let note = format!("at the {} step", kind.as_str());
        match error {
            CaseError::Failed(detail) => CaseError::Failed(format!("{detail}\n{note}")),
            CaseError::Error(detail) => CaseError::Error(format!("{detail}\n{note}")),
            CaseError::Skipped(reason) => CaseError::Skipped(reason),
        }
    })
}

impl Navigation {
    fn set_up(ctx: &mut CaseContext<'_>) -> CaseOutcome<Self> {
        let pages = NavigationPages::start()?;
        let person = Person::start()?;
        let config =
            ctx.config_with(json!({"firefox_prefs": {PERSON_SERVER_PREF: person.url()}}))?;
        write_person_xpi(&PathBuf::from(
            config["profile_dir"].as_str().unwrap_or_default(),
        ))?;
        let mut driver = adapter_for(config)?;
        let opened: Rc<RefCell<VecDeque<TabId>>> = Rc::default();
        let navigations: Rc<RefCell<Vec<(TabId, String)>>> = Rc::default();
        let queued = Rc::clone(&opened);
        driver.set_handler(EventName::PageOpened, move |event| {
            if let Event::PageOpened { opened } = event {
                queued.borrow_mut().push_back(opened.tab.tab_id.clone());
            }
        });
        let recorded = Rc::clone(&navigations);
        driver.set_handler(EventName::TabNavigated, move |event| {
            if let Event::TabNavigated { tab_id, url } = event {
                recorded.borrow_mut().push((tab_id.clone(), url.clone()));
            }
        });
        let driver = ctx.started(Some(driver))?;
        Ok(Self {
            pages,
            person,
            driver,
            opened,
            navigations,
        })
    }

    fn run_of(&self, label: &'static str) -> Run {
        Run {
            origin: self.pages.origin(),
            label,
            tab_id: None,
        }
    }

    fn next_opened(&mut self) -> CaseOutcome<TabId> {
        let opened = Rc::clone(&self.opened);
        self.driver
            .pump_until(TAB_OPENED_TIMEOUT, |_| !opened.borrow().is_empty())
            .map_err(|error| CaseError::error("TimeoutError", error))?;
        self.opened
            .borrow_mut()
            .pop_front()
            .ok_or_else(|| CaseError::error("TimeoutError", "no tab opened"))
    }

    fn page_script(&mut self, tab: &TabId, script: &str) -> CaseOutcome<Value> {
        super::slice4_helpers::run_script(&mut self.driver, tab, script)
    }

    fn state(&mut self, run: &Run, tab: &TabId, url: &str) -> CaseOutcome<Map<String, Value>> {
        let deadline = clock::now() + LOAD_TIMEOUT;
        loop {
            let state = self.page_script(tab, NAVIGATION_STATE_SCRIPT)?;
            if state["url"] == url && state["readyState"] == "complete" {
                return match run.normalized(&state) {
                    Value::Object(fields) => Ok(fields),
                    Value::Null
                    | Value::Bool(_)
                    | Value::Number(_)
                    | Value::String(_)
                    | Value::Array(_) => Ok(Map::new()),
                };
            }
            if clock::now() >= deadline {
                return Err(CaseError::Failed(format!(
                    "{url} never finished loading: {state}"
                )));
            }
            pump_for(&mut self.driver, LOAD_POLL)?;
        }
    }

    fn observe(
        &mut self,
        run: &mut Run,
        steps: &[Step],
        mut navigate: impl FnMut(&mut Self, &Run, Step, &str, Option<TabId>) -> CaseOutcome<TabId>,
    ) -> CaseOutcome<BTreeMap<&'static str, Observed>> {
        let mut observed = BTreeMap::new();
        for step in steps {
            let url = run.url(step.path);
            let path = format!("/{}{}", run.label, step.path);
            let before = self.pages.request_count(&path);
            let state = with_step(
                step.kind,
                (|| {
                    let tab = navigate(self, run, *step, &url, run.tab_id.clone())?;
                    run.tab_id = Some(tab.clone());
                    self.state(run, &tab, &url)
                })(),
            )?;
            let headers = self
                .pages
                .requests_since(&path, before)
                .into_iter()
                .map(|request| {
                    request
                        .into_iter()
                        .filter(|(name, _)| !UNCOMPARED_HEADERS.contains(&name.as_str()))
                        .map(|(name, value)| {
                            let normalized = run.normalized(&Value::String(value));
                            (name, super::slice4_helpers::text(&normalized))
                        })
                        .collect()
                })
                .collect();
            observed.insert(step.kind.as_str(), Observed { headers, state });
        }
        Ok(observed)
    }

    fn baseline(&mut self, steps: &[Step]) -> CaseOutcome<BTreeMap<&'static str, Observed>> {
        let mut run = self.run_of("person");
        self.observe(&mut run, steps, |this, _, step, url, at| {
            if step.kind == StepKind::Open {
                this.person
                    .perform(&mut this.driver, json!({"action": "open", "url": url}))?;
                return this.next_opened();
            }
            let Some(at) = at else {
                return Err(CaseError::Failed("the step has no tab".into()));
            };
            let current = get_url(&mut this.driver, &at)?;
            let action = match step.kind {
                StepKind::Navigate | StepKind::Ref => "type",
                StepKind::Open | StepKind::Reload | StepKind::Back | StepKind::Forward => {
                    step.kind.as_str()
                }
            };
            this.person.perform(
                &mut this.driver,
                json!({"action": action, "at": current, "url": url}),
            )?;
            Ok(at)
        })
    }

    fn driven(
        &mut self,
        ctx: &CaseContext<'_>,
    ) -> CaseOutcome<(Option<TabId>, BTreeMap<&'static str, Observed>)> {
        let mut run = self.run_of("driver");
        let observed = self.observe(&mut run, STEPS, |this, _, step, url, at| {
            if step.kind == StepKind::Open {
                return Ok(create_tab(&mut this.driver, Some(url))?.tab_id);
            }
            let Some(at) = at else {
                return Err(CaseError::Failed("the step has no tab".into()));
            };
            let driver = &mut this.driver;
            let loaded = types::LoadState::Domcontentloaded;
            match step.kind {
                StepKind::Navigate => {
                    driver.call(
                        ops::Navigate {
                            tab_id: at.clone(),
                            url: url.to_owned(),
                            wait_until: loaded,
                        },
                        None,
                    )?;
                }
                StepKind::Reload => {
                    driver.call(
                        ops::Reload {
                            tab_id: at.clone(),
                            wait_until: loaded,
                        },
                        None,
                    )?;
                }
                StepKind::Back | StepKind::Forward => {
                    let direction = if step.kind == StepKind::Back {
                        types::HistoryDirection::Back
                    } else {
                        types::HistoryDirection::Forward
                    };
                    driver.call(
                        ops::TraverseHistory {
                            tab_id: at.clone(),
                            direction,
                            wait_until: loaded,
                        },
                        None,
                    )?;
                }
                StepKind::Ref | StepKind::Open => {
                    let captured = driver.call(
                        ops::Capture {
                            tab_id: at.clone(),
                            target: None,
                        },
                        None,
                    )?;
                    let found = links(captured.document.entries.entries());
                    let [Some(target)] = found.as_slice() else {
                        return Err(CaseError::error(
                            "ValueError",
                            format!("expected one link target, found {}", found.len()),
                        ));
                    };
                    let resolved = driver.call(
                        ops::ResolveUrl {
                            tab_id: at.clone(),
                            target: target.clone(),
                        },
                        None,
                    )?;
                    ctx.assert_eq(url, &resolved)?;
                    driver.call(
                        ops::Navigate {
                            tab_id: at.clone(),
                            url: resolved.unwrap_or_default(),
                            wait_until: loaded,
                        },
                        None,
                    )?;
                }
            }
            Ok(at)
        })?;
        Ok((run.tab_id, observed))
    }

    fn updated(&mut self) -> CaseOutcome<BTreeMap<&'static str, Observed>> {
        let mut run = self.run_of("update");
        self.observe(&mut run, &url_steps(), |this, _, _, url, at| {
            let tab = match at {
                Some(at) => at,
                None => create_tab(&mut this.driver, None)?.tab_id,
            };
            let current = get_url(&mut this.driver, &tab)?;
            this.person.perform(
                &mut this.driver,
                json!({"action": "update", "at": current, "url": url}),
            )?;
            Ok(tab)
        })
    }

    fn navigation_budget(
        &mut self,
        label: &'static str,
        navigate: fn(&mut Self, &str) -> CaseOutcome<TabId>,
    ) -> CaseOutcome<i64> {
        let run = self.run_of(label);
        let url = run.url(BUDGET_PATH);
        let tab = navigate(self, &url)?;
        self.state(&run, &tab, &url)?;
        let budget = self.page_script(&tab, BUDGET_SCRIPT)?;
        super::slice4_helpers::text(&budget)
            .parse()
            .map_err(|error| CaseError::error("ValueError", error))
    }

    fn typed_in_a_new_tab(&mut self, url: &str) -> CaseOutcome<TabId> {
        self.person
            .perform(&mut self.driver, json!({"action": "open", "url": url}))?;
        self.next_opened()
    }

    fn created_by_the_driver(&mut self, url: &str) -> CaseOutcome<TabId> {
        Ok(create_tab(&mut self.driver, Some(url))?.tab_id)
    }

    fn navigated_by_the_driver(&mut self, url: &str) -> CaseOutcome<TabId> {
        let tab = create_tab(&mut self.driver, None)?.tab_id;
        self.driver.call(
            ops::Navigate {
                tab_id: tab.clone(),
                url: url.to_owned(),
                wait_until: types::LoadState::Domcontentloaded,
            },
            None,
        )?;
        Ok(tab)
    }

    fn updated_by_an_extension(&mut self, url: &str) -> CaseOutcome<TabId> {
        let start = format!(
            "{}{BUDGET_START_PATH}",
            url.strip_suffix(BUDGET_PATH).unwrap_or(url)
        );
        let tab = create_tab(&mut self.driver, Some(&start))?.tab_id;
        self.person.perform(
            &mut self.driver,
            json!({"action": "update", "at": start, "url": url}),
        )?;
        Ok(tab)
    }
}

fn differences(baseline: &Observed, observed: &Observed) -> Vec<Difference> {
    let mut found = Vec::new();
    if baseline.headers.len() != observed.headers.len() {
        found.push(json!([
            "requests",
            baseline.headers.len(),
            observed.headers.len()
        ]));
    }
    for (expected, actual) in baseline.headers.iter().zip(&observed.headers) {
        let names: BTreeSet<&String> = expected.keys().chain(actual.keys()).collect();
        for name in names {
            if expected.get(name) != actual.get(name) {
                found.push(json!([name, expected.get(name), actual.get(name)]));
            }
        }
    }
    let names: BTreeSet<&String> = baseline.state.keys().chain(observed.state.keys()).collect();
    for name in names {
        let expected = baseline.state.get(name).cloned().unwrap_or(Value::Null);
        let actual = observed.state.get(name).cloned().unwrap_or(Value::Null);
        if !python_equal(&expected, &actual) {
            found.push(json!([name, expected, actual]));
        }
    }
    found
}

fn driver_navigations_leave_a_page_the_budget_of_a_typed_url(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let mut navigation = Navigation::set_up(ctx)?;
    let typed = navigation.navigation_budget("person", Navigation::typed_in_a_new_tab)?;
    let created = navigation.navigation_budget("open", Navigation::created_by_the_driver)?;
    let navigated =
        navigation.navigation_budget("navigate", Navigation::navigated_by_the_driver)?;
    let updated = navigation.navigation_budget("update", Navigation::updated_by_an_extension)?;

    ctx.assert_true(
        typed < BUDGET_ATTEMPTS,
        &format!("{typed} >= {BUDGET_ATTEMPTS}"),
    )?;
    ctx.assert_eq(typed, created)?;
    ctx.assert_eq(typed, navigated)?;
    ctx.assert_eq(typed - 1, updated)
}

fn driver_navigations_match_the_address_bar(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let mut navigation = Navigation::set_up(ctx)?;
    let baseline = navigation.baseline(STEPS)?;
    let (tab, driven) = navigation.driven(ctx)?;
    for step in STEPS {
        let kind = step.kind.as_str();
        ctx.subtest(kind, |ctx| {
            let (Some(expected), Some(observed)) = (baseline.get(kind), driven.get(kind)) else {
                return ctx.fail(format!("the {kind} step was not observed"));
            };
            let Some(request) = expected.headers.first() else {
                return Err(CaseError::error(
                    "ValueError",
                    "not enough values to unpack (expected at least 1, got 0)",
                ));
            };
            let missing: Vec<&str> = ALWAYS_SENT_HEADERS
                .iter()
                .copied()
                .filter(|name| !request.contains_key(*name))
                .collect();
            ctx.assert_true(
                missing.is_empty(),
                &format!("the request lacks {missing:?}"),
            )?;
            ctx.assert_eq(Vec::<Value>::new(), differences(expected, observed))
        });
    }
    let navigated = navigation.navigations.borrow().clone();
    ctx.assert_false(
        navigated
            .iter()
            .any(|(navigated, url)| Some(navigated) == tab.as_ref() && url == NEW_TAB_PAGE),
        &format!("({tab:?}, {NEW_TAB_PAGE:?}) unexpectedly found in the navigations"),
    )
}

fn tabs_update_navigations_differ_from_the_address_bar(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let mut navigation = Navigation::set_up(ctx)?;
    let steps = url_steps();
    let baseline = navigation.baseline(&steps)?;
    let updated = navigation.updated()?;
    for step in &steps {
        let kind = step.kind.as_str();
        ctx.subtest(kind, |ctx| {
            let (Some(expected), Some(observed)) = (baseline.get(kind), updated.get(kind)) else {
                return ctx.fail(format!("the {kind} step was not observed"));
            };
            let found = differences(expected, observed);
            let wanted = json!(["sec-fetch-site", "none", "same-origin"]);
            ctx.assert_true(
                found.contains(&wanted),
                &format!("{wanted} not found in {}", Value::Array(found.clone())),
            )
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::{Map, json};

    use super::{Observed, differences, page};

    #[test]
    fn differences_name_each_header_and_state_that_changed() {
        let headers = |site: &str| {
            BTreeMap::from([
                ("accept".to_owned(), "text/html".to_owned()),
                ("sec-fetch-site".to_owned(), site.to_owned()),
            ])
        };
        let state = |referrer: &str| {
            let mut state = Map::new();
            state.insert("referrer".into(), json!(referrer));
            state.insert("historyLength".into(), json!(2));
            state
        };
        let baseline = Observed {
            headers: vec![headers("none")],
            state: state(""),
        };
        let observed = Observed {
            headers: vec![headers("same-origin"), headers("none")],
            state: state("/a"),
        };
        assert_eq!(
            vec![
                json!(["requests", 1, 2]),
                json!(["sec-fetch-site", "none", "same-origin"]),
                json!(["referrer", "", "/a"]),
            ],
            differences(&baseline, &observed)
        );
        assert!(page("/driver/budget").contains("history.replaceState"));
        assert!(page("/driver/a").contains("<a href=\"c\">next page</a>"));
    }
}
