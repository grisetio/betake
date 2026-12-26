use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{Map, Value};

use crate::broker::{
    BrokerError, BrokerProcess, CHECK_BROWSER_OPERATION, END_SESSION_OPERATION, HANG_GUARD,
    START_BROWSER_ENV, browser_events, client_environment, isolated_environment, project_cli,
    tell_clock, tell_harness, write_private_json,
};
use crate::clock;
use crate::engine::{
    ADAPTER_COMMAND_ENV, BrowsingSettings, EngineError, Environ, LiveEngine, Prefs,
    RELEASE_LINE_ENV, browser_output_dir, launch_prefs, process_environ, shared_app_copy_for,
    synthetic_identity,
};
use crate::firefox_case::SharedDriverSlot;
use crate::fixtures::{FixtureError, FixturePages};
use crate::process_table::{ProcessTableError, kill_browsers_launched_under, release_tree_acls};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, Engine, HarnessConfig, LiveSuiteSpec, SearchEngineRecords,
    search_engine_records, shown,
};
use crate::run::{Completed, RunError, run_captured};
use crate::tempdir::{TempDir, harness_temporary_directory};

pub const PROCESS_TIMEOUT: Duration = Duration::from_secs(180);
pub const BROKER_ENGINE_ENV: &str = "BETAKE_BROKER_ENGINE";
pub const ISOLATED_TEST_ROOT_ENV: &str = "BETAKE_ISOLATED_TEST_ROOT";
pub const JOURNAL_NAME: &str = "journal/operational-journal.sqlite3";

impl From<BrokerError> for CaseError {
    fn from(error: BrokerError) -> Self {
        if error.is_assertion() {
            Self::Failed(error.to_string())
        } else {
            Self::error("BrokerError", error)
        }
    }
}

impl From<EngineError> for CaseError {
    fn from(error: EngineError) -> Self {
        Self::error("LiveEngineSetupError", error)
    }
}

impl From<FixtureError> for CaseError {
    fn from(error: FixtureError) -> Self {
        Self::error("FixtureError", error)
    }
}

impl From<RunError> for CaseError {
    fn from(error: RunError) -> Self {
        Self::error("SubprocessError", error)
    }
}

impl From<ProcessTableError> for CaseError {
    fn from(error: ProcessTableError) -> Self {
        Self::error("ProcessTableError", error)
    }
}

impl From<crate::adapter::LiveAdapterError> for CaseError {
    fn from(error: crate::adapter::LiveAdapterError) -> Self {
        Self::error("AdapterError", error)
    }
}

fn copy_kept_logs(kept_output_dir: Option<&Path>, logs: &[(PathBuf, &str)], name: &str) {
    let Some(directory) = kept_output_dir else {
        return;
    };
    let stamp = clock::stamp();
    for (kept, suffix) in logs {
        if kept.is_file() {
            let _ = std::fs::copy(kept, directory.join(format!("{name}{suffix}-{stamp}.log")));
        }
    }
}

fn clear_directory_contents(directory: &Path) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_directory = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if is_directory {
            let _ = std::fs::remove_dir_all(&path);
        } else {
            let _ = std::fs::remove_file(&path);
        }
    }
}

fn clear_shared_files(root: &Path, data_dir: &Path) {
    let _ = std::fs::remove_dir_all(root.join("fixture-pages"));
    let _ = std::fs::remove_dir_all(root.join("uploads"));
    clear_directory_contents(&data_dir.join("downloads"));
}

pub(crate) fn left_commands(root: &Path) -> Result<Vec<String>, ProcessTableError> {
    Ok(kill_browsers_launched_under(root)?
        .into_iter()
        .map(|record| record.command)
        .collect())
}

pub struct SuiteState {
    pub spec: &'static LiveSuiteSpec,
    pub engine: LiveEngine,
    pub shared_driver: SharedDriverSlot,
    shared_temporary: Option<TempDir>,
    shared_root: Option<PathBuf>,
    shared_process: Option<BrokerProcess>,
    shared_counter: u32,
}

impl SuiteState {
    pub fn new(spec: &'static LiveSuiteSpec, engine: LiveEngine) -> Self {
        Self {
            spec,
            engine,
            shared_driver: SharedDriverSlot::default(),
            shared_temporary: None,
            shared_root: None,
            shared_process: None,
            shared_counter: 0,
        }
    }

    fn ensure_shared_root(&mut self) -> CaseOutcome<PathBuf> {
        if let Some(root) = &self.shared_root {
            return Ok(root.clone());
        }
        let temporary = harness_temporary_directory(&process_environ())
            .map_err(|error| CaseError::error("RuntimeError", error))?;
        let root = temporary.resolved();
        self.shared_temporary = Some(temporary);
        self.shared_root = Some(root.clone());
        Ok(root)
    }

    pub fn teardown_shared_broker(&mut self) -> CaseOutcome {
        let root = self.shared_root.take();
        let mut temporary = self.shared_temporary.take();
        let stopped = match self.shared_process.take() {
            Some(mut process) => process.stop().map_err(CaseError::from),
            None => Ok(()),
        };
        let Some(root) = root else {
            return stopped;
        };
        let kept = browser_output_dir(&process_environ()).ok().flatten();
        copy_kept_logs(
            kept.as_deref(),
            &[
                (root.join("browser-output.log"), ""),
                (root.join("broker.log"), "-broker"),
            ],
            self.spec.class,
        );
        let left = left_commands(&root);
        release_tree_acls(&root);
        if let Some(temporary) = temporary.as_mut() {
            temporary.cleanup();
        }
        match left {
            Ok(left) if !left.is_empty() => Err(CaseError::Failed(format!(
                "{} left shared browsers running: {}",
                self.spec.class,
                shown(&left)
            ))),
            Ok(_) => stopped,
            Err(error) => Err(error.into()),
        }
    }
}

pub struct LiveHarness {
    pub config: HarnessConfig,
    pub engine: LiveEngine,
    pub outside_network: bool,
    pub root: PathBuf,
    pub data_dir: PathBuf,
    pub runtime_dir: PathBuf,
    pub profile_dir: PathBuf,
    pub journal_path: PathBuf,
    pub browser_output: PathBuf,
    pub kept_output_dir: Option<PathBuf>,
    pub pages: FixturePages,
    pub firefox_prefs: Prefs,
    pub search_engines: Option<SearchEngineRecords>,
    pub addon_paths: Vec<PathBuf>,
    pub phishing_list: Option<PathBuf>,
    pub(crate) firefox_runs: u32,
    pub(crate) shared_driver: Option<SharedDriverSlot>,
    test_id: String,
    shared: bool,
    shared_index: u32,
    created_sessions: Vec<String>,
    temporary: Option<TempDir>,
    current_broker: Option<BrokerProcess>,
}

impl LiveHarness {
    pub fn set_up(suite: &mut SuiteState, test_id: &str) -> CaseOutcome<Self> {
        let spec = suite.spec;
        let shared = spec.shared_broker;
        let environ = process_environ();
        let (temporary, root, shared_index) = if shared {
            let root = suite.ensure_shared_root()?;
            suite.shared_counter += 1;
            (None, root, suite.shared_counter)
        } else {
            let temporary = harness_temporary_directory(&environ)
                .map_err(|error| CaseError::error("RuntimeError", error))?;
            let root = temporary.resolved();
            (Some(temporary), root, 0)
        };
        let data_dir = root.join("broker-data");
        let runtime_dir = root.join("broker-runtime");
        let profile_dir = data_dir.join("firefox-profile");
        let journal_path = data_dir.join(JOURNAL_NAME);
        if shared {
            clear_shared_files(&root, &data_dir);
        }
        let pages = FixturePages::new(&root)?;
        let kept_output_dir = browser_output_dir(&environ)?;
        let current_broker = if shared {
            suite.shared_process.take()
        } else {
            None
        };
        Ok(Self {
            config: spec.harness,
            engine: suite.engine.clone(),
            outside_network: spec.is_public_target(),
            browser_output: root.join("browser-output.log"),
            root,
            data_dir,
            runtime_dir,
            profile_dir,
            journal_path,
            kept_output_dir,
            pages,
            firefox_prefs: Prefs::of(spec.harness.firefox_prefs),
            search_engines: spec.harness.search_engines.map(search_engine_records),
            addon_paths: Vec::new(),
            phishing_list: None,
            firefox_runs: 0,
            shared_driver: spec.shared_driver.then(|| suite.shared_driver.clone()),
            test_id: test_id.to_owned(),
            shared,
            shared_index,
            created_sessions: Vec::new(),
            temporary,
            current_broker,
        })
    }

    pub fn tear_down(mut self, suite: &mut SuiteState) -> CaseOutcome {
        self.pages.close();
        self.reset_shared_driver();
        if self.shared {
            let healthy = match self.current_broker.take() {
                Some(mut process) => {
                    let healthy = self.reset_shared_sessions(&mut process).unwrap_or(false);
                    suite.shared_process = Some(process);
                    healthy
                }
                None => true,
            };
            clear_shared_files(&self.root, &self.data_dir);
            if !healthy {
                return suite.teardown_shared_broker();
            }
            return Ok(());
        }
        if let Some(mut broker) = self.current_broker.take()
            && !broker.kept
            && broker.running()
        {
            let _ = broker.stop();
        }
        copy_kept_logs(
            self.kept_output_dir.as_deref(),
            &[
                (self.browser_output.clone(), ""),
                (self.broker_log(), "-broker"),
            ],
            &self.test_id,
        );
        let left = self.assert_no_browser_left();
        if let Some(temporary) = self.temporary.as_mut() {
            temporary.cleanup();
        }
        left
    }

    fn reset_shared_sessions(&self, process: &mut BrokerProcess) -> CaseOutcome<bool> {
        if !process.alive() {
            return Ok(false);
        }
        let mut ended: Vec<&str> = Vec::new();
        for session in &self.created_sessions {
            if !ended.contains(&session.as_str()) {
                ended.push(session);
                self.tell_harness(END_SESSION_OPERATION, Some(session), Map::new())?;
            }
        }
        let report = self.cli(None, &["detection", "report", "--json"])?;
        if report.status != Some(0) {
            return Ok(false);
        }
        let payload: Value = serde_json::from_str(&report.stdout)
            .map_err(|error| CaseError::error("JSONDecodeError", error))?;
        let cooldowns = &payload["result"]["cooldowns"];
        let cooling = match cooldowns {
            Value::Array(items) => !items.is_empty(),
            Value::Object(items) => !items.is_empty(),
            Value::Null => false,
            Value::Bool(flag) => *flag,
            Value::Number(_) | Value::String(_) => true,
        };
        if cooling {
            return Ok(false);
        }
        let check = self.tell_harness(CHECK_BROWSER_OPERATION, None, Map::new())?;
        Ok(check == serde_json::json!({"healthy": true}))
    }

    pub fn assert_no_browser_left(&self) -> CaseOutcome {
        let left = left_commands(&self.root)?;
        if left.is_empty() {
            return Ok(());
        }
        Err(CaseError::Failed(format!(
            "[] != {} : the test left browsers from its own launch running",
            shown(&left)
        )))
    }

    pub fn test_id(&self) -> &str {
        &self.test_id
    }

    pub fn socket_path(&self) -> PathBuf {
        self.root.join("broker.sock")
    }

    pub fn broker_log(&self) -> PathBuf {
        self.root.join("broker.log")
    }

    pub fn cli(&self, session: Option<&str>, arguments: &[&str]) -> CaseOutcome<Completed> {
        let mut command = Command::new(project_cli(&process_environ())?);
        command
            .args(arguments)
            .env_clear()
            .envs(client_environment(&self.socket_path(), session))
            .stdin(Stdio::null());
        Ok(run_captured(command, PROCESS_TIMEOUT)?)
    }

    fn json_arguments<'a>(arguments: &[&'a str]) -> Vec<&'a str> {
        let mut arguments = arguments.to_vec();
        if !arguments.contains(&"--json") {
            arguments.push("--json");
        }
        arguments
    }

    fn payload(completed: &Completed) -> CaseOutcome<Value> {
        serde_json::from_str(&completed.stdout).map_err(|error| {
            CaseError::error(
                "JSONDecodeError",
                format!("{error}: {}{}", completed.stdout, completed.stderr),
            )
        })
    }

    pub fn session_result(&self, session: &str, arguments: &[&str]) -> CaseOutcome<Value> {
        let completed = self.cli(Some(session), &Self::json_arguments(arguments))?;
        expect_equal(
            Some(0),
            completed.status,
            &format!(
                "betake {}: {}{}",
                arguments.join(" "),
                completed.stdout,
                completed.stderr
            ),
        )?;
        let payload = Self::payload(&completed)?;
        expect_equal("succeeded", &payload["status"], &payload.to_string())?;
        Ok(payload["result"].clone())
    }

    pub fn session_error(&self, session: &str, arguments: &[&str]) -> CaseOutcome<Value> {
        let completed = self.cli(Some(session), &Self::json_arguments(arguments))?;
        expect_equal(
            Some(1),
            completed.status,
            &format!(
                "betake {}: {}{}",
                arguments.join(" "),
                completed.stdout,
                completed.stderr
            ),
        )?;
        let payload = Self::payload(&completed)?;
        expect_equal("failed", &payload["status"], &payload.to_string())?;
        Ok(payload["error"].clone())
    }

    pub fn tell_harness(
        &self,
        operation: &str,
        session: Option<&str>,
        arguments: Map<String, Value>,
    ) -> CaseOutcome<Value> {
        Ok(tell_harness(
            &self.socket_path(),
            operation,
            session,
            arguments,
            HANG_GUARD,
        )?)
    }

    pub fn tell_clock(&self, operation: &str, arguments: Map<String, Value>) -> CaseOutcome<Value> {
        Ok(tell_clock(
            &self.socket_path(),
            operation,
            arguments,
            HANG_GUARD,
        )?)
    }

    pub fn browsing_settings(&self) -> BrowsingSettings {
        BrowsingSettings {
            ignore_https_errors: self.config.ignore_https_errors,
            disable_addons: self.config.disable_addons,
            idle_stop_seconds: self.config.private_idle_seconds,
            firefox_prefs: self.firefox_prefs.clone(),
            addon_paths: self.addon_paths.clone(),
            phishing_list: self.phishing_list.clone(),
            outside_network: self.outside_network,
            browser_output: self
                .kept_output_dir
                .as_ref()
                .map(|_| self.browser_output.clone()),
            ..BrowsingSettings::new(
                self.profile_dir.clone(),
                self.root.join("profile-authority.json"),
            )
        }
    }

    pub fn launch_environment(&self) -> CaseOutcome<Environ> {
        let environ = process_environ();
        let engine = self.engine.name;
        let settings = self.browsing_settings();
        let launch = self.root.join("launch");
        let prefs = write_private_json(
            &launch.join("firefox-prefs.json"),
            &launch_prefs(&settings)?,
        )?;
        let app_copy = shared_app_copy_for(&self.engine.browser_dir, &environ)?;
        let mut launched = isolated_environment(&environ);
        let mut set = |name: &str, value: String| {
            launched.insert(name.to_owned(), value);
        };
        set(ISOLATED_TEST_ROOT_ENV, self.root.display().to_string());
        set("BETAKE_DATA_DIR", self.data_dir.display().to_string());
        set("BETAKE_RUNTIME_DIR", self.runtime_dir.display().to_string());
        set(
            "BETAKE_SOCKET_PATH",
            self.socket_path().display().to_string(),
        );
        set(BROKER_ENGINE_ENV, engine.as_str().to_owned());
        set(
            engine.browser_dir_env(),
            self.engine.browser_dir.display().to_string(),
        );
        set("BETAKE_SERVE_VIEW_ON_LOOPBACK", "1".into());
        set(
            "BETAKE_DISABLE_ADDONS",
            if settings.disable_addons { "1" } else { "0" }.into(),
        );
        set("BETAKE_FIREFOX_PREFS", prefs.display().to_string());
        set(
            "BETAKE_REFUSE_NONLOCAL_CONNECTIONS",
            if settings.outside_network { "0" } else { "1" }.into(),
        );
        match engine {
            Engine::FirefoxPatched => {
                let identity = write_private_json(
                    &launch.join("machine-identity.json"),
                    &synthetic_identity(),
                )?;
                set("BETAKE_MACHINE_IDENTITY", identity.display().to_string());
            }
            Engine::FirefoxSigned => {}
        }
        set(
            "BETAKE_PRIVATE_IDLE_STOP_SECONDS",
            settings.idle_stop_seconds.to_string(),
        );
        for variable in [ADAPTER_COMMAND_ENV, RELEASE_LINE_ENV] {
            if let Some(value) = environ.get(variable).filter(|value| !value.is_empty()) {
                set(variable, value.clone());
            }
        }
        if let Some(app_copy) = app_copy {
            set(
                "BETAKE_FIREFOX_APP_COPY_DIR",
                app_copy.display().to_string(),
            );
        }
        if !settings.addon_paths.is_empty() {
            let paths = std::env::join_paths(&settings.addon_paths)
                .map_err(|error| CaseError::error("ValueError", error))?;
            set("BETAKE_ADDON_PATHS", paths.to_string_lossy().into_owned());
        }
        if let Some(list) = &settings.phishing_list {
            set("BETAKE_UBLOCK_PHISHING_LIST", list.display().to_string());
        }
        if let Some(output) = &settings.browser_output {
            set("BETAKE_BROWSER_OUTPUT", output.display().to_string());
        }
        if let Some(engines) = &self.search_engines {
            let path = write_private_json(&launch.join("search-engines.json"), engines)?;
            set("BETAKE_SEARCH_ENGINES", path.display().to_string());
        }
        Ok(launched)
    }

    pub fn broker(&mut self, start_browser: bool) -> CaseOutcome {
        self.broker_with(start_browser, false)
    }

    pub fn broker_with(&mut self, start_browser: bool, controllable_clock: bool) -> CaseOutcome {
        if self.shared && self.current_broker.is_some() {
            return Ok(());
        }
        let mut environ = self.launch_environment()?;
        environ.insert(
            START_BROWSER_ENV.into(),
            if start_browser { "1" } else { "0" }.into(),
        );
        let mut process = BrokerProcess::new(
            self.socket_path(),
            self.broker_log(),
            self.journal_path.clone(),
            environ,
            self.shared,
        );
        process.controllable_clock = controllable_clock;
        self.current_broker = Some(process);
        Ok(())
    }

    pub fn running_broker(&mut self) -> CaseOutcome<&mut BrokerProcess> {
        self.current_broker
            .as_mut()
            .ok_or_else(|| CaseError::Failed("the test started no broker".into()))
    }

    pub fn start_broker(&mut self) -> CaseOutcome {
        Ok(self.running_broker()?.start()?)
    }

    pub fn stop_broker(&mut self) -> CaseOutcome {
        let broker = self.running_broker()?;
        if !broker.kept {
            broker.stop()?;
        }
        Ok(())
    }

    fn exit_broker(&mut self, succeeded: bool) -> CaseOutcome {
        let Some(broker) = self.current_broker.as_mut() else {
            return Ok(());
        };
        if broker.kept {
            return Ok(());
        }
        let stopped = broker.stop();
        if succeeded { Ok(stopped?) } else { Ok(()) }
    }

    pub fn browser_state(&self) -> CaseOutcome<String> {
        Ok(browser_events(&self.journal_path, 0)?
            .pop()
            .map_or_else(|| "stopped".to_owned(), |event| event.state))
    }

    pub fn browser_generation(&self) -> CaseOutcome<i64> {
        Ok(browser_events(&self.journal_path, 0)?
            .pop()
            .map_or(0, |event| event.generation))
    }

    pub fn stored_files(&self, store: &str) -> CaseOutcome<Vec<PathBuf>> {
        let mut directories = vec![self.data_dir.join(store)];
        let mut found = Vec::new();
        while let Some(directory) = directories.pop() {
            let unread = |error: std::io::Error| {
                CaseError::error("OSError", format!("{}: {error}", directory.display()))
            };
            let entries = match std::fs::read_dir(&directory) {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(unread(error)),
            };
            for entry in entries {
                let entry = entry.map_err(unread)?;
                if entry.file_type().map_err(unread)?.is_dir() {
                    directories.push(entry.path());
                } else {
                    found.push(entry.path());
                }
            }
        }
        found.sort();
        Ok(found)
    }

    pub fn session_name(&mut self, label: &str) -> String {
        if self.shared {
            let name = format!("live-{}-{label}", self.shared_index);
            self.created_sessions.push(name.clone());
            return name;
        }
        format!("live-{label}")
    }
}

impl Drop for LiveHarness {
    fn drop(&mut self) {
        if let Some(temporary) = self.temporary.as_mut() {
            release_tree_acls(temporary.path());
        }
    }
}

fn expect_equal<A, B>(expected: A, actual: B, message: &str) -> CaseOutcome
where
    A: PartialEq<B> + serde::Serialize,
    B: serde::Serialize,
{
    if expected == actual {
        return Ok(());
    }
    Err(CaseError::Failed(format!(
        "{} != {} : {message}",
        shown(&expected),
        shown(&actual)
    )))
}

impl CaseContext<'_> {
    pub fn with_broker<T>(
        &mut self,
        start_browser: bool,
        body: impl FnOnce(&mut Self) -> CaseOutcome<T>,
    ) -> CaseOutcome<T> {
        self.broker(start_browser)?;
        self.start_broker()?;
        let result = body(self);
        let exit = self.exit_broker(result.is_ok());
        let value = result?;
        exit.map(|()| value)
    }
}

pub fn snapshot_ref(snapshot_content: &str, needle: &str) -> CaseOutcome<String> {
    for line in snapshot_content.lines() {
        if !line.contains(needle) {
            continue;
        }
        let found = line.split("[ref=").skip(1).find_map(|rest| {
            let (reference, _) = rest.split_once(']')?;
            let digits = reference.strip_prefix('e')?;
            (!digits.is_empty() && digits.chars().all(|digit| digit.is_ascii_digit()))
                .then(|| reference.to_owned())
        });
        if let Some(reference) = found {
            return Ok(reference);
        }
    }
    Err(CaseError::Failed(format!(
        "no ref found for {} in {}",
        shown(&needle),
        shown(&snapshot_content)
    )))
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct LookedRef {
    pub r#ref: String,
    pub role: String,
    pub name: Option<String>,
    pub r#box: Vec<i64>,
}

pub fn looked_refs(looked: &Value) -> CaseOutcome<Vec<LookedRef>> {
    serde_json::from_value(looked["refs"].clone())
        .map_err(|error| CaseError::error("TypeError", error))
}

#[cfg(test)]
mod tests {
    use super::snapshot_ref;
    use crate::registry::CaseError;

    #[test]
    fn a_snapshot_ref_is_the_first_ref_on_the_first_line_naming_the_needle() {
        let content = "- document\n  - button \"Save\" [ref=e6]\n  - link \"Save me\" [ref=e7]";
        assert_eq!(Ok("e6".to_owned()), snapshot_ref(content, "Save"));
        assert_eq!(Ok("e7".to_owned()), snapshot_ref(content, "Save me"));
        assert!(matches!(
            snapshot_ref(content, "Absent"),
            Err(CaseError::Failed(_))
        ));
    }
}
