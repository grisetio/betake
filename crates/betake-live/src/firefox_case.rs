use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use betake_adapter_protocol::ops;
use betake_adapter_protocol::types::{AdapterError, LaunchFailureCause};
use serde_json::{Map, Value};

use crate::adapter::{LiveAdapter, LiveAdapterError};
use crate::clock;
use crate::engine::{
    BrowsingSettings, EngineError, Environ, LiveEngine, Prefs, adapter_config_path, find_app,
    read_release,
};
use crate::fixtures::{HttpServer, Response};
use crate::gate::MOZILLA_APP_ENV;
use crate::harness::{LiveHarness, left_commands};
use crate::process_table::{kill_browsers_launched_under, release_tree_acls};
use crate::registry::{CaseError, CaseOutcome, Engine, Platform, PlatformScope, shown};
use crate::tempdir::{TempDir, harness_temporary_directory};

pub const FIREFOX_ENGINES: &[Engine] = &[Engine::FirefoxPatched, Engine::FirefoxSigned];
pub const REPORT_TIMEOUT: Duration = Duration::from_secs(30);
pub const SHARED_DRIVER_RESET_TIMEOUT: Duration = Duration::from_secs(10);
pub const INDEX: &str = "<!doctype html><title>Firefox driver</title><p>ready</p>";
pub const DEFAULT_PROBE: &str = "async () => ({})";
pub const MOZILLA_BUILD: &str = "Mozilla's signed build of the patched release";
pub const NEEDS_MOZILLA_BUILD: PlatformScope = PlatformScope {
    platforms: &[Platform::Darwin],
    needs: MOZILLA_BUILD,
};
pub const OPTIONAL_CONFIG_FIELDS: &[&str] = &[
    "channel_parent",
    "patch_gates",
    "launch_timeout_ms",
    "handshake_timeout_ms",
    "shutdown_policy",
];

pub fn probe_page(probe_script: &str) -> String {
    format!(
        "<!doctype html><title>probe</title><script>\nPromise.resolve(({probe_script})()).then(\n  (value) => value,\n  (error) => ({{ error: String(error) }})\n).then((value) => fetch(\"/report\", {{ method: \"POST\", body: JSON.stringify(value) }}));\n</script>"
    )
}

fn release_series(version: &str) -> Option<(&str, &str, bool)> {
    let (digits, esr) = match version.strip_suffix("esr") {
        Some(prefix) => (prefix, true),
        None => (version, false),
    };
    let mut parts = digits.split('.');
    let major = parts
        .next()
        .filter(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))?;
    let minor = parts
        .next()
        .filter(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))?;
    if parts.any(|part| part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit())) {
        return None;
    }
    Some((major, minor, esr))
}

fn same_release_series(mozilla: &str, patched: &str) -> bool {
    match (release_series(mozilla), release_series(patched)) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

pub fn mozilla_app(patched: &Path, environ: &Environ) -> Result<PathBuf, EngineError> {
    let Some(mozilla) = environ
        .get(MOZILLA_APP_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
    else {
        return Err(EngineError::Setup(format!(
            "set {MOZILLA_APP_ENV} to {MOZILLA_BUILD}"
        )));
    };
    if !same_release_series(
        &read_release(&mozilla)?.version,
        &read_release(patched)?.version,
    ) {
        return Err(EngineError::Setup(format!(
            "{MOZILLA_APP_ENV} is not Mozilla's build of the patched release"
        )));
    }
    Ok(mozilla)
}

pub fn patched_app(harness: &LiveHarness) -> Result<PathBuf, EngineError> {
    find_app(&harness.engine.browser_dir)
}

#[derive(Default)]
struct Received {
    reports: Vec<Value>,
    reported: bool,
}

#[derive(Default)]
struct Reports {
    received: Mutex<Received>,
    arrived: Condvar,
}

pub struct FixtureServer {
    server: HttpServer,
    reports: Arc<Reports>,
}

impl FixtureServer {
    pub fn new(probe_script: &str, pages: &[(&str, &str)]) -> CaseOutcome<Self> {
        let mut bodies: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        bodies.insert("/probe".into(), probe_page(probe_script).into_bytes());
        for (path, page) in pages {
            bodies.insert((*path).to_owned(), page.as_bytes().to_vec());
        }
        let reports = Arc::new(Reports::default());
        let recorded = Arc::clone(&reports);
        let server = HttpServer::start(
            move |request| {
                if request.method == "POST" {
                    let Ok(report) = serde_json::from_slice::<Value>(&request.body) else {
                        return Some(Response::status(400));
                    };
                    let mut received = recorded
                        .received
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    received.reports.push(report);
                    received.reported = true;
                    drop(received);
                    recorded.arrived.notify_all();
                    return Some(Response {
                        status: 204,
                        headers: Vec::new(),
                        body: Vec::new(),
                    });
                }
                let body = bodies
                    .get(&request.target)
                    .cloned()
                    .unwrap_or_else(|| INDEX.as_bytes().to_vec());
                Some(Response::new(200, "text/html; charset=utf-8", body))
            },
            None,
        )
        .map_err(|error| CaseError::error("OSError", error))?;
        Ok(Self { server, reports })
    }

    pub fn url(&self) -> String {
        format!("{}/", self.server.base_url())
    }

    pub fn probe_url(&self) -> String {
        format!("{}probe", self.url())
    }

    pub fn reports(&self) -> Vec<Value> {
        self.reports
            .received
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .reports
            .clone()
    }

    pub fn clear_reported(&self) {
        self.reports
            .received
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .reported = false;
    }

    pub fn report(&self) -> CaseOutcome<Value> {
        let deadline = clock::now() + REPORT_TIMEOUT;
        let mut received = self
            .reports
            .received
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        loop {
            if received.reported
                && let Some(last) = received.reports.last()
            {
                return Ok(last.clone());
            }
            let left = deadline.saturating_duration_since(clock::now());
            if left.is_zero() {
                return Err(CaseError::Failed("the page sent no report".into()));
            }
            received = self
                .reports
                .arrived
                .wait_timeout(received, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    pub fn close(&mut self) {
        self.server.close();
    }
}

#[derive(Default)]
pub struct SharedDriver {
    temporary: Option<TempDir>,
    root: Option<PathBuf>,
    driver: Option<LiveAdapter>,
    runs: u32,
    lent: bool,
    used: bool,
}

impl SharedDriver {
    fn ensure_root(&mut self) -> CaseOutcome<PathBuf> {
        if let Some(root) = &self.root {
            return Ok(root.clone());
        }
        let temporary = harness_temporary_directory(&crate::engine::process_environ())
            .map_err(|error| CaseError::error("RuntimeError", error))?;
        let root = temporary.resolved();
        self.temporary = Some(temporary);
        self.root = Some(root.clone());
        Ok(root)
    }
}

#[derive(Clone, Default)]
pub struct SharedDriverSlot(Rc<RefCell<SharedDriver>>);

impl SharedDriverSlot {
    fn shared(&self) -> CaseOutcome<std::cell::RefMut<'_, SharedDriver>> {
        self.0
            .try_borrow_mut()
            .map_err(|error| CaseError::error("RuntimeError", error))
    }

    pub fn teardown(&self, class: &str) -> CaseOutcome {
        let (driver, root, temporary) = {
            let mut shared = self.shared()?;
            shared.runs = 0;
            shared.lent = false;
            shared.used = false;
            (
                shared.driver.take(),
                shared.root.take(),
                shared.temporary.take(),
            )
        };
        if let Some(mut driver) = driver {
            driver.stop_within(SHARED_DRIVER_RESET_TIMEOUT);
        }
        let Some(root) = root else {
            return Ok(());
        };
        let left = left_commands(&root);
        release_tree_acls(&root);
        if let Some(mut temporary) = temporary {
            temporary.cleanup();
        }
        match left {
            Ok(left) if !left.is_empty() => Err(CaseError::Failed(format!(
                "{class} left shared browsers running: {}",
                shown(&left)
            ))),
            Ok(_) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    fn root(&self) -> Option<PathBuf> {
        self.0
            .try_borrow()
            .ok()
            .and_then(|shared| shared.root.clone())
    }
}

fn discard(mut adapter: LiveAdapter, root: Option<&Path>) -> bool {
    let stopped = adapter.stop_within(SHARED_DRIVER_RESET_TIMEOUT);
    if !stopped && let Some(root) = root {
        let _ = kill_browsers_launched_under(root);
    }
    stopped
}

fn reset(driver: &mut LiveAdapter) -> Result<(), LiveAdapterError> {
    let deadline = clock::now() + SHARED_DRIVER_RESET_TIMEOUT;
    for tab_id in driver.tab_ids.clone() {
        let ticket = driver.send(ops::CloseTab { tab_id }, None)?;
        driver.await_ticket(ticket, deadline.saturating_duration_since(clock::now()))?;
    }
    let ticket = driver.send(ops::CheckHealth {}, None)?;
    driver.await_ticket(ticket, deadline.saturating_duration_since(clock::now()))
}

pub struct Driver {
    adapter: LiveAdapter,
    home: Option<SharedDriverSlot>,
}

impl Driver {
    pub fn discard(mut self) -> bool {
        let adapter = std::mem::replace(&mut self.adapter, LiveAdapter::dormant());
        let home = self.home.take();
        let root = home.as_ref().and_then(SharedDriverSlot::root);
        if let Some(home) = &home
            && let Ok(mut shared) = home.0.try_borrow_mut()
        {
            shared.lent = false;
            shared.used = false;
        }
        discard(adapter, root.as_deref())
    }
}

impl Deref for Driver {
    type Target = LiveAdapter;

    fn deref(&self) -> &LiveAdapter {
        &self.adapter
    }
}

impl DerefMut for Driver {
    fn deref_mut(&mut self) -> &mut LiveAdapter {
        &mut self.adapter
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        let mut adapter = std::mem::replace(&mut self.adapter, LiveAdapter::dormant());
        match self.home.take() {
            Some(home) => {
                if let Ok(mut shared) = home.0.try_borrow_mut() {
                    shared.lent = false;
                    shared.driver = Some(adapter);
                }
            }
            None => {
                let _ = adapter.stop();
            }
        }
    }
}

fn config_changes(changes: Value) -> CaseOutcome<Map<String, Value>> {
    match changes {
        Value::Object(changes) => Ok(changes),
        Value::Null => Ok(Map::new()),
        Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) => Err(
            CaseError::error("TypeError", "the adapter config changes are not an object"),
        ),
    }
}

pub fn changed_config(mut config: Value, changes: Value) -> CaseOutcome<Value> {
    let changes = config_changes(changes)?;
    let Value::Object(fields) = &mut config else {
        return Err(CaseError::error(
            "TypeError",
            "the adapter config is not an object",
        ));
    };
    if let Some(unknown) = changes
        .keys()
        .find(|key| !fields.contains_key(*key) && !OPTIONAL_CONFIG_FIELDS.contains(&key.as_str()))
    {
        return Err(CaseError::error(
            "TypeError",
            format!("the adapter config has no field {unknown}"),
        ));
    }
    for (key, value) in changes {
        if key == "firefox_prefs"
            && let (Some(Value::Object(prefs)), Value::Object(extra)) =
                (fields.get_mut("firefox_prefs"), &value)
        {
            prefs.extend(extra.clone());
            continue;
        }
        fields.insert(key, value);
    }
    Ok(config)
}

pub fn adapter_for(config: Value) -> CaseOutcome<LiveAdapter> {
    let profile = config
        .get("profile_dir")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_default();
    let authority = profile
        .parent()
        .map(|parent| parent.join("profile-authority.json"))
        .unwrap_or_default();
    let settings = BrowsingSettings {
        disable_addons: true,
        idle_stop_seconds: 0.0,
        ..BrowsingSettings::new(profile, authority)
    };
    Ok(LiveAdapter::new(
        config,
        adapter_config_path(&settings),
        None,
        None,
    )?)
}

pub fn run_config(
    engine: &LiveEngine,
    prefs: &Prefs,
    base: &Path,
    run: u32,
    changes: Value,
) -> CaseOutcome<Value> {
    let root = base.join(format!("run-{run}"));
    let settings = BrowsingSettings {
        ignore_https_errors: false,
        disable_addons: true,
        idle_stop_seconds: 0.0,
        firefox_prefs: prefs.clone(),
        ..BrowsingSettings::new(root.join("profile"), root.join("profile-authority.json"))
    };
    changed_config(engine.adapter_config(&settings)?, changes)
}

impl LiveHarness {
    fn config_under(&self, base: &Path, run: u32, changes: Value) -> CaseOutcome<Value> {
        run_config(&self.engine, &self.firefox_prefs, base, run, changes)
    }

    pub fn config(&mut self) -> CaseOutcome<Value> {
        self.config_with(Value::Null)
    }

    pub fn config_with(&mut self, changes: Value) -> CaseOutcome<Value> {
        self.firefox_runs += 1;
        self.config_under(&self.root.clone(), self.firefox_runs, changes)
    }

    pub fn adapter(&mut self, config: Option<Value>) -> CaseOutcome<LiveAdapter> {
        match config {
            Some(config) => adapter_for(config),
            None => adapter_for(self.config()?),
        }
    }

    pub fn started(&mut self, driver: Option<LiveAdapter>) -> CaseOutcome<Driver> {
        if driver.is_none()
            && let Some(slot) = self.shared_driver.clone()
        {
            return self.lend_shared(slot);
        }
        let adapter = match driver {
            Some(driver) => driver,
            None => self.adapter(None)?,
        };
        let mut driver = Driver {
            adapter,
            home: None,
        };
        driver.start()?;
        Ok(driver)
    }

    fn lend_shared(&self, slot: SharedDriverSlot) -> CaseOutcome<Driver> {
        let mut shared = slot.shared()?;
        if shared.lent {
            return Err(CaseError::error(
                "RuntimeError",
                "the shared driver is already lent to this test",
            ));
        }
        let mut driver = match shared.driver.take() {
            Some(adapter) => Driver {
                adapter,
                home: None,
            },
            None => {
                shared.runs += 1;
                let root = shared.ensure_root()?;
                let mut driver = Driver {
                    adapter: adapter_for(self.config_under(&root, shared.runs, Value::Null)?)?,
                    home: None,
                };
                driver.start()?;
                driver
            }
        };
        shared.lent = true;
        shared.used = true;
        drop(shared);
        driver.home = Some(slot);
        Ok(driver)
    }

    pub(crate) fn reset_shared_driver(&mut self) {
        let Some(slot) = &self.shared_driver else {
            return;
        };
        let Ok(mut shared) = slot.0.try_borrow_mut() else {
            return;
        };
        if !shared.used {
            return;
        }
        shared.used = false;
        let Some(mut driver) = shared.driver.take() else {
            return;
        };
        let root = shared.root.clone();
        drop(shared);
        if reset(&mut driver).is_ok() {
            if let Ok(mut shared) = slot.0.try_borrow_mut() {
                shared.driver = Some(driver);
            }
            return;
        }
        discard(driver, root.as_deref());
    }

    pub fn refused_cause(&mut self, driver: LiveAdapter) -> CaseOutcome<LaunchFailureCause> {
        let mut driver = Driver {
            adapter: driver,
            home: None,
        };
        match driver.start() {
            Ok(()) => Err(CaseError::Failed("AdapterError not raised".into())),
            Err(LiveAdapterError::Failed {
                error: AdapterError::LaunchFailed(failed),
                ..
            }) => {
                if let Some(pid) = driver.browser_pid() {
                    return Err(CaseError::Failed(format!("{pid} is not None")));
                }
                Ok(failed.cause)
            }
            Err(LiveAdapterError::Failed { operation, error }) => Err(CaseError::Failed(format!(
                "{} != {} : {operation} failed: {error:?}",
                shown(&"launch_failed"),
                shown(&error.tag())
            ))),
            Err(other) => Err(other.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpStream;

    use serde_json::json;

    use super::{
        Driver, FixtureServer, INDEX, SharedDriverSlot, changed_config, config_changes, probe_page,
    };
    use crate::adapter::LiveAdapter;
    use crate::registry::CaseError;

    #[test]
    fn config_changes_replace_fields_and_extend_the_prefs() {
        let config = json!({
            "profile_dir": "/r/run-1/profile",
            "disable_addons": true,
            "firefox_prefs": {"a": 1, "b": 2},
        });
        assert_eq!(
            Ok(json!({
                "profile_dir": "/r/run-1/profile",
                "disable_addons": false,
                "firefox_prefs": {"a": 1, "b": 3, "c": "http://127.0.0.1:4100/"},
                "channel_parent": "/r/channels",
            })),
            changed_config(
                config.clone(),
                json!({
                    "disable_addons": false,
                    "firefox_prefs": {"b": 3, "c": "http://127.0.0.1:4100/"},
                    "channel_parent": "/r/channels",
                })
            )
        );
        assert_eq!(
            Err(CaseError::Error(
                "TypeError: the adapter config has no field profile".into()
            )),
            changed_config(config, json!({"zoom": 1, "profile": "x"}))
        );
    }

    #[test]
    fn a_shared_driver_returns_to_its_slot_unless_discarded() {
        let slot = SharedDriverSlot::default();
        slot.0.borrow_mut().lent = true;
        drop(Driver {
            adapter: LiveAdapter::dormant(),
            home: Some(slot.clone()),
        });
        assert!(!slot.0.borrow().lent);
        let returned = slot.0.borrow_mut().driver.take();
        assert!(returned.is_some());
        slot.0.borrow_mut().lent = true;
        let discarded = Driver {
            adapter: returned.unwrap(),
            home: Some(slot.clone()),
        };
        assert!(discarded.discard());
        assert!(!slot.0.borrow().lent);
        assert!(slot.0.borrow().driver.is_none());
        assert_eq!(Ok(()), slot.teardown("LiveSharedTests"));
    }

    fn exchange(url_port: u16, request: &str) -> String {
        let mut connection = TcpStream::connect(("127.0.0.1", url_port)).unwrap();
        connection.write_all(request.as_bytes()).unwrap();
        let mut answer = String::new();
        connection.read_to_string(&mut answer).unwrap();
        answer
    }

    fn port(server: &FixtureServer) -> u16 {
        server
            .url()
            .trim_end_matches('/')
            .rsplit(':')
            .next()
            .unwrap()
            .parse()
            .unwrap()
    }

    #[test]
    fn the_fixture_server_serves_its_probe_and_pages_and_records_reports() {
        let mut server =
            FixtureServer::new("async () => 7", &[("/login", "<p>login</p>")]).unwrap();
        let port = port(&server);
        assert!(server.probe_url().ends_with("/probe"));
        let probe = exchange(port, "GET /probe HTTP/1.0\r\n\r\n");
        assert!(probe.starts_with("HTTP/1.0 200 OK\r\n"), "{probe}");
        assert!(probe.ends_with(&probe_page("async () => 7")), "{probe}");
        assert!(exchange(port, "GET /login HTTP/1.0\r\n\r\n").ends_with("<p>login</p>"));
        assert!(exchange(port, "GET /login?x=1 HTTP/1.0\r\n\r\n").ends_with(INDEX));
        let body = "{\"width\": 3}";
        let posted = exchange(
            port,
            &format!(
                "POST /report HTTP/1.0\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        );
        assert!(
            posted.starts_with("HTTP/1.0 204 No Content\r\n"),
            "{posted}"
        );
        assert_eq!(Ok(json!({"width": 3})), server.report());
        assert_eq!(vec![json!({"width": 3})], server.reports());
        server.clear_reported();
        exchange(
            port,
            "POST /report HTTP/1.0\r\nContent-Length: 12\r\n\r\n{\"width\": 4}",
        );
        assert_eq!(Ok(json!({"width": 4})), server.report());
        server.close();
    }

    #[test]
    fn a_probe_page_reports_its_value_or_its_error() {
        let page = probe_page("async () => document.title");
        assert!(page.contains("Promise.resolve((async () => document.title)())"));
        assert!(page.contains("(error) => ({ error: String(error) })"));
        assert!(
            page.contains("fetch(\"/report\", { method: \"POST\", body: JSON.stringify(value) })")
        );
    }

    #[test]
    fn config_changes_are_an_object_or_nothing() {
        assert_eq!(
            Ok(serde_json::Map::new()),
            config_changes(serde_json::Value::Null)
        );
        assert!(matches!(
            config_changes(json!([1])),
            Err(CaseError::Error(_))
        ));
    }
    #[test]
    fn a_run_config_carries_the_suite_prefs_and_lets_changes_override_them() {
        let root = crate::tempdir::TempDir::new("betake-live-test-", None).unwrap();
        let browser = root.resolved().join("browser");
        let executable = browser.join(crate::engine::executable_in_app());
        std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
        std::fs::write(&executable, "").unwrap();
        let engine = crate::engine::LiveEngine {
            name: crate::registry::Engine::FirefoxPatched,
            browser_dir: browser,
        };
        let prefs = crate::engine::Prefs::of(&[
            ("suite.kept", crate::registry::PrefValue::Bool(true)),
            ("suite.changed", crate::registry::PrefValue::from(1_u16)),
        ]);
        let base = root.resolved().join("runs");
        let config = super::run_config(
            &engine,
            &prefs,
            &base,
            2,
            json!({"firefox_prefs": {"suite.changed": 5, "caller.added": "x"}}),
        )
        .unwrap();
        let firefox_prefs = &config["firefox_prefs"];
        assert_eq!(
            (json!(true), json!(5), json!("x")),
            (
                firefox_prefs["suite.kept"].clone(),
                firefox_prefs["suite.changed"].clone(),
                firefox_prefs["caller.added"].clone()
            )
        );
        assert_eq!(
            json!(base.join("run-2").join("profile").display().to_string()),
            config["profile_dir"]
        );
    }

    #[test]
    fn mozilla_comparison_matches_same_major_minor_release_line() {
        assert!(super::same_release_series("161.0", "161.0"));
        assert!(super::same_release_series("161.0", "161.0.1"));
        assert!(super::same_release_series("161.0.1", "161.0.2"));
        assert!(super::same_release_series("153.8.0esr", "153.8.1esr"));
        assert!(!super::same_release_series("160.0", "161.0.1"));
        assert!(!super::same_release_series("161.1", "161.0.1"));
        assert!(!super::same_release_series("161.0esr", "161.0.1"));
        assert!(!super::same_release_series("161", "161.0"));
        assert!(!super::same_release_series("", "161.0"));
    }
}
