use std::path::Path;

use serde_json::{Map, Value};

use super::python::python_repr;
use super::server::FixtureServer;
use super::zip::write_probe_xpi;
use crate::clock;
use crate::registry::{CaseError, CaseOutcome, PrefValue};
use crate::suites::slice6a_firefox_launch::{
    LAUNCH_TIMEOUT, PROBE_ID, launch_environment, launch_prefs, log_tail, os_error, read_log,
    spawn_headless, stop_process_group, user_js,
};
use crate::tempdir::TempDir;

#[derive(Debug, Clone, PartialEq)]
pub struct BrowserRun {
    pub reports: Map<String, Value>,
    pub origin: String,
    pub log_text: String,
    pub ready_seconds: f64,
}

pub struct BrowserRequest<'a> {
    pub variables: &'a [(String, String)],
    pub page: &'a str,
    pub wait_for: &'a str,
    pub steps: Option<&'a [Value]>,
    pub capture: bool,
    pub prefs: &'a [(String, Option<PrefValue>)],
    pub probe: Option<&'a Map<String, Value>>,
}

impl<'a> BrowserRequest<'a> {
    pub fn new(page: &'a str, wait_for: &'a str) -> Self {
        Self {
            variables: &[],
            page,
            wait_for,
            steps: None,
            capture: false,
            prefs: &[],
            probe: None,
        }
    }
}

pub fn overrides(prefs: &[(String, PrefValue)]) -> Vec<(String, Option<PrefValue>)> {
    prefs
        .iter()
        .map(|(name, value)| (name.clone(), Some(value.clone())))
        .collect()
}

fn timeout_message(name: &str, server: &FixtureServer, exit: &str, log: &Path) -> String {
    let received: Vec<Value> = server
        .received_names()
        .into_iter()
        .map(Value::from)
        .collect();
    format!(
        "no {name} report within {:.0} s; received {}; exit {exit}; log tail:\n{}",
        LAUNCH_TIMEOUT.as_secs_f64(),
        python_repr(&Value::Array(received)),
        log_tail(log)
    )
}

pub fn run_browser(app: &Path, request: &BrowserRequest<'_>) -> CaseOutcome<BrowserRun> {
    let scratch = TempDir::new("betake-firefox-", None).map_err(os_error)?;
    let mut server = FixtureServer::start()?;
    let outcome = launch(app, request, scratch.path(), &server);
    server.close();
    outcome
}

fn launch(
    app: &Path,
    request: &BrowserRequest<'_>,
    scratch: &Path,
    server: &FixtureServer,
) -> CaseOutcome<BrowserRun> {
    let profile = scratch.join("profile");
    std::fs::create_dir_all(&profile).map_err(os_error)?;
    let base_url = server.base_url();
    let url = format!("{base_url}/{}", request.page);
    let prefs = launch_prefs(
        &base_url,
        &url,
        request.steps,
        request.capture,
        request.probe.unwrap_or(&Map::new()),
        request.prefs,
    );
    if request.steps.is_some() {
        write_probe_xpi(&profile.join("extensions").join(format!("{PROBE_ID}.xpi")))?;
    }
    std::fs::write(profile.join("user.js"), user_js(&prefs)).map_err(os_error)?;
    let log_path = scratch.join("browser.log");
    let environment = launch_environment(scratch, request.variables)?;
    let started = clock::now();
    let mut process = spawn_headless(
        app,
        &profile,
        request.steps.is_none().then_some(url.as_str()),
        &environment,
        &log_path,
    )?;
    let waited = server.wait_for(request.wait_for, LAUNCH_TIMEOUT);
    let ready_seconds = clock::seconds_since(started);
    let failure = waited.is_none().then(|| {
        let exit = match process.try_wait() {
            Ok(Some(status)) => status
                .code()
                .map_or_else(|| "None".into(), |code| code.to_string()),
            Ok(None) | Err(_) => "None".into(),
        };
        timeout_message(request.wait_for, server, &exit, &log_path)
    });
    stop_process_group(&mut process)?;
    if let Some(message) = failure {
        return Err(CaseError::error("TimeoutError", message));
    }
    Ok(BrowserRun {
        reports: server.first_reports(),
        origin: base_url,
        log_text: read_log(&log_path),
        ready_seconds,
    })
}
