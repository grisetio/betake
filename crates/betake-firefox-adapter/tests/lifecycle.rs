#![cfg(test)]

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use betake_adapter_protocol::types::{
    AdapterError, BrowserMode, ErrorCode, LaunchFailed, LaunchFailureCause, PlainFailure,
};
use betake_adapter_protocol::{
    BrokerSession, Call, DeadlineMs, Event, FromAdapter, MINORS, Outcome, Ticket, ops,
};
use betake_firefox::launch::Platform;
use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process, test_kill_process};
use serde_json::{Map, Value, json};
use tokio::time::Instant;

const ADAPTER: &str = env!("CARGO_BIN_EXE_betake-firefox-adapter");
const FAKE_BROWSER: &str = env!("CARGO_BIN_EXE_betake-fake-browser");
const READ_BYTES: usize = 1 << 16;
const VERSION: &str = "160.0";
const BUILD_ID: &str = "20261101000000";
const RELEASE_TAG: &str = "FIREFOX_160_0_RELEASE";

struct RealScene {
    directory: PathBuf,
    engine: String,
    release_line: String,
    extra_config: Map<String, Value>,
    manifest: Option<String>,
}

impl RealScene {
    fn new(name: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let directory =
            PathBuf::from("/tmp").join(format!("bt-{name}-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
        let scene = Self {
            directory,
            engine: "firefox-patched".into(),
            release_line: "rapid".into(),
            extra_config: Map::new(),
            manifest: Some(default_manifest_text()),
        };
        scene.install_fake_app();
        scene
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.join(name)
    }

    fn app_dir(&self) -> PathBuf {
        let browser_dir = self.path("browser");
        match Platform::current() {
            Platform::MacOs => browser_dir.join("Firefox.app"),
            Platform::Linux => browser_dir,
        }
    }

    fn install_fake_app(&self) {
        let platform = Platform::current();
        let app = self.app_dir();
        let executable = platform.executable(&app);
        std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
        std::fs::copy(FAKE_BROWSER, &executable).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        let ini = platform.application_ini(&app);
        std::fs::create_dir_all(ini.parent().unwrap()).unwrap();
        std::fs::write(
            &ini,
            format!("[App]\nVersion={VERSION}\nBuildID={BUILD_ID}\n"),
        )
        .unwrap();
        let manifest = platform.patch_manifest(&app);
        match &self.manifest {
            Some(content) => std::fs::write(&manifest, content).unwrap(),
            None => {
                let _ = std::fs::remove_file(&manifest);
            }
        }
    }

    fn write_manifest(&mut self, content: Option<&str>) {
        self.manifest = content.map(str::to_owned);
        let manifest = Platform::current().patch_manifest(&self.app_dir());
        match content {
            Some(text) => std::fs::write(manifest, text).unwrap(),
            None => {
                let _ = std::fs::remove_file(manifest);
            }
        }
    }

    fn set_config(&mut self, key: &str, value: Value) {
        self.extra_config.insert(key.to_owned(), value);
    }

    fn authority_path(&self) -> PathBuf {
        self.path("runtime").join("firefox-profile-authority.json")
    }

    fn write_script(&self, script: &Value) -> PathBuf {
        let path = self.path("script.json");
        std::fs::write(&path, script.to_string()).unwrap();
        path
    }

    fn command(&self, script: &Value) -> Command {
        let script_path = self.write_script(script);
        let config_path = self.path("adapter-firefox.json");
        let mut config = Map::new();
        config.insert("data_dir".into(), json!(self.path("data")));
        config.insert("runtime_dir".into(), json!(self.path("runtime")));
        config.insert("browser_dir".into(), json!(self.path("browser")));
        config.insert("addon_paths".into(), json!([]));
        config.insert("disable_addons".into(), json!(true));
        config.insert("phishing_list".into(), Value::Null);
        config.insert("engine".into(), json!(self.engine));
        config.insert("release_line".into(), json!(self.release_line));
        config.insert("machine_identity".into(), sample_identity_json());
        config.insert(
            "shutdown_policy".into(),
            json!({
                "graceful_ms": 250,
                "terminate_ms": 250,
                "kill_ms": 500,
                "poll_ms": 10,
            }),
        );
        for (key, value) in &self.extra_config {
            config.insert(key.clone(), value.clone());
        }
        std::fs::write(&config_path, Value::Object(config).to_string()).unwrap();
        let zoneinfo =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/machine/zoneinfo");
        let mut command = Command::new(ADAPTER);
        command
            .arg("--config")
            .arg(config_path)
            .env("BETAKE_TZPATH", zoneinfo)
            .env("BETAKE_FAKE_BROWSER_SCRIPT", script_path)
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

    fn started_pids(&self) -> Vec<i32> {
        self.record()
            .iter()
            .filter_map(|line| line.get("started").or_else(|| line.get("connected")))
            .filter_map(|entry| entry["pid"].as_u64())
            .map(|pid| i32::try_from(pid).unwrap())
            .collect()
    }

    fn all_browsers_gone(&self) -> bool {
        self.started_pids().into_iter().all(process_is_gone)
    }

    fn wait_all_browsers_gone(&self, limit: Duration) -> bool {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let deadline = Instant::now() + limit;
        while Instant::now() < deadline {
            if self.all_browsers_gone() {
                return true;
            }
            runtime.block_on(async { tokio::time::sleep(Duration::from_millis(20)).await });
        }
        self.all_browsers_gone()
    }
}

impl Drop for RealScene {
    fn drop(&mut self) {
        for pid in self.started_pids() {
            if let Some(pid) = Pid::from_raw(pid) {
                let _ = kill_process(pid, Signal::KILL);
            }
        }
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

struct Driven {
    child: Child,
    input: Option<ChildStdin>,
    output: Option<ChildStdout>,
    session: BrokerSession,
    engine_version: String,
    events: Vec<Event>,
}

impl Driven {
    fn start(scene: &RealScene, script: &Value) -> Self {
        let mut child = scene.command(script).spawn().unwrap();
        let mut driven = Self {
            input: child.stdin.take(),
            output: child.stdout.take(),
            child,
            session: BrokerSession::new(MINORS.to_vec()).unwrap(),
            engine_version: String::new(),
            events: Vec::new(),
        };
        driven.flush();
        let Some(FromAdapter::Welcomed(welcome)) = driven.next() else {
            panic!("the adapter sent no welcome");
        };
        driven.engine_version = welcome.engine.version;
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

    fn send_within<C: Call>(&mut self, call: C, deadline_ms: i64) -> Ticket<C> {
        let ticket = self
            .session
            .send(call, Some(DeadlineMs::new(deadline_ms).unwrap()))
            .unwrap();
        self.flush();
        ticket
    }

    fn send<C: Call>(&mut self, call: C) -> Ticket<C> {
        self.send_within(call, 30_000)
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

fn default_manifest_text() -> String {
    json!({
        "format": 1,
        "tag": RELEASE_TAG,
        "patches": [{"name": "serial", "gates": ["MOZ_HEADLESS_SERIAL_BLOCKED"]}],
    })
    .to_string()
}

fn sample_identity_json() -> Value {
    json!({
        "version": 4,
        "screen": {"width": 1440, "height": 900},
        "available": {"left": 0, "top": 25, "width": 1440, "height": 875},
        "pixel_ratio": 2,
        "colour_depth": 24,
        "hdr": false,
        "refresh_rate": 60,
        "graphics": null,
        "fonts": ["Helvetica"],
        "logical_cores": 8,
        "time_zone": "UTC",
        "languages": ["en-US"],
    })
}

fn valid_startup_report() -> Value {
    json!({
        "pid": "$pid",
        "experimentsEnabled": true,
        "updaterDisabled": true,
        "updatesCheckable": false,
        "marionetteRunning": false,
        "remoteAgentRunning": false,
        "inAutomation": false,
        "headless": true,
        "version": VERSION,
        "buildId": BUILD_ID,
        "patches": {
            "format": 1,
            "tag": RELEASE_TAG,
            "patches": [{"name": "serial", "gates": ["MOZ_HEADLESS_SERIAL_BLOCKED"]}],
        },
    })
}

fn healthy_script() -> Value {
    json!({
        "replies": [
            {"method": "startup_report", "repeat": true, "result": valid_startup_report()},
            {"method": "download_limit", "repeat": true, "result": {}},
            {"method": "data_watch", "repeat": true, "result": {}},
            {"method": "ping", "repeat": true, "result": {}},
        ],
    })
}

fn process_is_gone(pid: i32) -> bool {
    let Some(raw) = Pid::from_raw(pid) else {
        return true;
    };
    if matches!(test_kill_process(raw), Err(Errno::SRCH)) {
        return true;
    }
    if cfg!(target_os = "linux") {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return true;
        };
        return stat
            .rsplit_once(") ")
            .and_then(|(_, rest)| rest.chars().next())
            .is_none_or(|state| state == 'Z');
    }
    match Command::new("/bin/ps")
        .args(["-p", &pid.to_string(), "-o", "stat="])
        .output()
    {
        Ok(output) if output.status.success() => {
            let stat = String::from_utf8_lossy(&output.stdout);
            let trimmed = stat.trim();
            trimmed.is_empty() || trimmed.starts_with('Z')
        }
        Ok(_) => true,
        Err(_) => false,
    }
}

fn failed(code: ErrorCode, detail: &str) -> AdapterError {
    AdapterError::Failed(PlainFailure {
        code,
        detail: detail.into(),
    })
}

#[test]
fn real_lifecycle_start_health_stop_emits_launch_configuration_and_cleans_authority() {
    let scene = RealScene::new("happy");
    let mut script = healthy_script();
    script["after_welcome"] = json!([
        {"event": {"name": "tab_opened", "tab": "early", "url": "https://early.test/", "title": "Early"}}
    ]);
    let mut adapter = Driven::start(&scene, &script);
    assert_eq!(adapter.engine_version, VERSION);

    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    assert!(scene.authority_path().is_file());
    assert_eq!(adapter.call(ops::CheckHealth {}), Ok(()));
    assert!(
        !adapter
            .events
            .iter()
            .any(|event| matches!(event, Event::PageOpened { .. })),
        "extension events during launch must be dropped: {:?}",
        adapter.events
    );

    let launch_configs: Vec<_> = adapter
        .events
        .iter()
        .filter_map(|event| {
            if let Event::LaunchConfiguration { configuration } = event {
                Some(configuration.clone())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(launch_configs.len(), 2, "{launch_configs:?}");
    let stopped_cfg = launch_configs[0].as_ref().unwrap();
    let running_cfg = launch_configs[1].as_ref().unwrap();
    assert_eq!(stopped_cfg.browser_mode, BrowserMode::Headless);
    assert_eq!(
        running_cfg.browser_build,
        format!("firefox-patched-{VERSION}-{BUILD_ID}")
    );
    assert_ne!(stopped_cfg.identity_digest, running_cfg.identity_digest);

    let methods: Vec<String> = scene
        .requests()
        .into_iter()
        .map(|(method, _)| method)
        .collect();
    assert_eq!(
        methods,
        ["startup_report", "download_limit", "data_watch", "ping"]
    );

    adapter.events.clear();
    assert_eq!(adapter.call(ops::Stop {}), Ok(()));
    assert!(!scene.authority_path().exists());
    assert!(scene.all_browsers_gone());
    assert_eq!(
        adapter.events,
        [Event::LaunchConfiguration {
            configuration: Some(stopped_cfg.clone())
        }]
    );
    assert_eq!(
        adapter.call(ops::CheckHealth {}),
        Err(failed(
            ErrorCode::BrowserCrashed,
            "the browser is not running"
        ))
    );
    assert!(adapter.close().success());
}

#[test]
fn killed_browser_enters_lost_and_recover_replaces_it() {
    let scene = RealScene::new("lost-recover");
    let mut adapter = Driven::start(&scene, &healthy_script());
    assert_eq!(adapter.call(ops::Start {}), Ok(()));

    adapter.events.clear();
    let first_pid = *scene.started_pids().last().unwrap();
    kill_process(Pid::from_raw(first_pid).unwrap(), Signal::KILL).unwrap();

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut crashed = false;
    while Instant::now() < deadline {
        if matches!(
            adapter.call(ops::CheckHealth {}),
            Err(AdapterError::Failed(PlainFailure {
                code: ErrorCode::BrowserCrashed,
                ..
            }))
        ) {
            crashed = true;
            break;
        }
        runtime.block_on(async { tokio::time::sleep(Duration::from_millis(20)).await });
    }
    assert!(
        crashed,
        "check_health never reported browser_crashed after SIGKILL"
    );
    assert!(
        adapter.events.is_empty(),
        "browser crash must not emit an extra launch_configuration event: {:?}",
        adapter.events
    );

    assert_eq!(adapter.call(ops::Recover {}), Ok(()));
    assert_eq!(adapter.call(ops::CheckHealth {}), Ok(()));
    let second_pid = *scene.started_pids().last().unwrap();
    assert_ne!(first_pid, second_pid);

    assert_eq!(adapter.call(ops::Stop {}), Ok(()));
    assert!(!scene.authority_path().exists());
    assert!(scene.all_browsers_gone());
    assert!(adapter.close().success());
}

#[test]
fn starting_twice_on_one_profile_fails_with_profile_in_use() {
    let scene = RealScene::new("profile-in-use");
    let script = healthy_script();
    let mut first = Driven::start(&scene, &script);
    assert_eq!(first.call(ops::Start {}), Ok(()));

    let mut second = Driven::start(&scene, &script);
    let collision = second.call(ops::Start {});
    assert!(
        matches!(
            collision,
            Err(AdapterError::Failed(PlainFailure {
                code: ErrorCode::ProfileInUse,
                ..
            }))
        ),
        "{collision:?}"
    );
    assert!(second.close().success());

    assert_eq!(first.call(ops::CheckHealth {}), Ok(()));
    assert_eq!(first.call(ops::Stop {}), Ok(()));
    assert!(!scene.authority_path().exists());
    assert!(first.close().success());
}

#[test]
fn launch_failure_causes_cover_connection_peer_handshake_experiment_and_exit() {
    let cases: &[(&str, Value, LaunchFailureCause, bool)] = &[
        (
            "no-connect",
            json!({"never_connect": true, "trap_sigterm": "exit"}),
            LaunchFailureCause::ExperimentUnavailable,
            true,
        ),
        (
            "wrong-peer",
            json!({"wrong_peer": true, "trap_sigterm": "exit"}),
            LaunchFailureCause::ChannelRefused,
            true,
        ),
        (
            "refused-version",
            json!({"hello": {"type": "hello", "protocol": "betake-firefox", "versions": [2]}}),
            LaunchFailureCause::DriverProtocolIncompatible,
            false,
        ),
        (
            "invalid-hello",
            json!({"hello": {"type": "hello", "versions": [1]}}),
            LaunchFailureCause::ChannelRefused,
            false,
        ),
        (
            "binary-hello",
            json!({"raw_hello_hex": "0000000602000000027b7d"}),
            LaunchFailureCause::ChannelRefused,
            false,
        ),
        (
            "malformed-hello",
            json!({"raw_hello_hex": "00000004016e6f7065"}),
            LaunchFailureCause::ChannelRefused,
            false,
        ),
        (
            "handshake-timeout",
            json!({"hello": null}),
            LaunchFailureCause::Timeout,
            false,
        ),
        (
            "extension-removed",
            json!({"remove_extension": true, "trap_sigterm": "exit"}),
            LaunchFailureCause::ExperimentsDisabled,
            true,
        ),
    ];

    for (name, script, expected_cause, expect_sigterm) in cases {
        let mut scene = RealScene::new(name);
        scene.set_config("launch_timeout_ms", json!(3_000));
        scene.set_config("handshake_timeout_ms", json!(1_000));
        let mut adapter = Driven::start(&scene, script);
        let outcome = adapter.call(ops::Start {});
        assert!(
            matches!(
                outcome,
                Err(AdapterError::LaunchFailed(LaunchFailed { cause, .. }))
                    if cause == *expected_cause
            ),
            "{name}: expected {expected_cause:?}, got {outcome:?}"
        );
        assert!(
            !scene.authority_path().exists(),
            "{name}: authority file must be released"
        );
        assert!(scene.all_browsers_gone(), "{name}: browser still running");
        if *expect_sigterm {
            let got_sigterm = scene
                .record()
                .iter()
                .any(|entry| entry.get("signal") == Some(&json!("SIGTERM")));
            assert!(
                got_sigterm,
                "{name}: expected SIGTERM before returning error; record={:?}",
                scene.record()
            );
        }
        assert!(adapter.close().success());
    }

    let scene = RealScene::new("exit-during-start");
    let mut adapter = Driven::start(&scene, &json!({"exit_before_connect": 1}));
    assert_eq!(
        adapter.call(ops::Start {}),
        Err(failed(
            ErrorCode::BrowserCrashed,
            "the browser exited while starting"
        ))
    );
    assert!(!scene.authority_path().exists());
    assert!(adapter.close().success());
}

#[test]
fn every_failed_startup_report_check_sends_quit_and_returns_its_launch_cause() {
    let mut bad_pid = valid_startup_report();
    bad_pid["pid"] = json!(1);
    let mut no_experiments = valid_startup_report();
    no_experiments["experimentsEnabled"] = json!(false);
    let mut updater_enabled = valid_startup_report();
    updater_enabled["updaterDisabled"] = json!(false);
    let mut updates_checkable = valid_startup_report();
    updates_checkable["updatesCheckable"] = json!(true);
    let mut marionette = valid_startup_report();
    marionette["marionetteRunning"] = json!(true);
    let mut remote_agent = valid_startup_report();
    remote_agent["remoteAgentRunning"] = json!(true);
    let mut automation = valid_startup_report();
    automation["inAutomation"] = json!(true);
    let mut not_headless = valid_startup_report();
    not_headless["headless"] = json!(false);
    let mut wrong_version = valid_startup_report();
    wrong_version["version"] = json!("159.0");
    let mut wrong_build = valid_startup_report();
    wrong_build["buildId"] = json!("20260101000000");
    let mut missing_patches = valid_startup_report();
    missing_patches["patches"] = Value::Null;
    let mut wrong_patch_format = valid_startup_report();
    wrong_patch_format["patches"] = json!({"format": 2, "patches": []});
    let mut unblocked_serial = valid_startup_report();
    unblocked_serial["patches"] = json!({"format": 1, "tag": RELEASE_TAG, "patches": []});

    let cases: &[(&str, &str, Value, LaunchFailureCause)] = &[
        (
            "null-report",
            "firefox-patched",
            Value::Null,
            LaunchFailureCause::ChannelRefused,
        ),
        (
            "wrong-pid",
            "firefox-patched",
            bad_pid,
            LaunchFailureCause::ChannelRefused,
        ),
        (
            "experiments-disabled",
            "firefox-patched",
            no_experiments,
            LaunchFailureCause::ExperimentsDisabled,
        ),
        (
            "updater-disabled-false",
            "firefox-patched",
            updater_enabled,
            LaunchFailureCause::UpdaterEnabled,
        ),
        (
            "updates-checkable-true",
            "firefox-patched",
            updates_checkable,
            LaunchFailureCause::UpdaterEnabled,
        ),
        (
            "marionette-running",
            "firefox-patched",
            marionette,
            LaunchFailureCause::RemoteProtocolActive,
        ),
        (
            "remote-agent-running",
            "firefox-patched",
            remote_agent,
            LaunchFailureCause::RemoteProtocolActive,
        ),
        (
            "in-automation",
            "firefox-patched",
            automation,
            LaunchFailureCause::AutomationFlagged,
        ),
        (
            "not-headless",
            "firefox-patched",
            not_headless,
            LaunchFailureCause::NotHeadless,
        ),
        (
            "wrong-version",
            "firefox-patched",
            wrong_version,
            LaunchFailureCause::BrowserVersionMismatch,
        ),
        (
            "wrong-build-id",
            "firefox-patched",
            wrong_build,
            LaunchFailureCause::BrowserVersionMismatch,
        ),
        (
            "signed-with-patches",
            "firefox-signed",
            valid_startup_report(),
            LaunchFailureCause::PatchManifestMismatch,
        ),
        (
            "patched-missing-patches",
            "firefox-patched",
            missing_patches,
            LaunchFailureCause::PatchManifestMismatch,
        ),
        (
            "patched-bad-format",
            "firefox-patched",
            wrong_patch_format,
            LaunchFailureCause::PatchManifestMismatch,
        ),
        (
            "web-serial-unblocked",
            "firefox-patched",
            unblocked_serial,
            LaunchFailureCause::PatchManifestMismatch,
        ),
    ];

    for (name, engine, report, expected_cause) in cases {
        let mut scene = RealScene::new(name);
        scene.engine = (*engine).to_owned();
        if *engine == "firefox-signed" {
            scene.set_config("machine_identity", Value::Null);
            scene.set_config("isolated_test_root", json!(scene.directory));
        }
        let script = json!({
            "trap_sigterm": "exit",
            "replies": [
                {"method": "startup_report", "result": report},
            ],
        });
        let mut adapter = Driven::start(&scene, &script);
        let outcome = adapter.call(ops::Start {});
        assert!(
            matches!(
                outcome,
                Err(AdapterError::LaunchFailed(LaunchFailed { cause, .. }))
                    if cause == *expected_cause
            ),
            "{name}: expected {expected_cause:?}, got {outcome:?}"
        );
        let methods: Vec<String> = scene
            .requests()
            .into_iter()
            .map(|(method, _)| method)
            .collect();
        assert_eq!(
            methods,
            ["startup_report", "quit"],
            "{name}: connected check failure must send quit before failing"
        );
        assert!(
            !scene
                .record()
                .iter()
                .any(|entry| entry.get("signal") == Some(&json!("SIGTERM"))),
            "{name}: connected check failure should quit cleanly without SIGTERM; record={:?}",
            scene.record()
        );
        assert!(!scene.authority_path().exists(), "{name}: authority kept");
        assert!(scene.all_browsers_gone(), "{name}: browser still running");
        assert!(adapter.close().success());
    }
}

#[test]
fn disk_manifest_and_expected_release_mismatches_refuse_start() {
    let mut bad_manifest = RealScene::new("bad-manifest");
    bad_manifest.write_manifest(Some("{not json"));
    let mut adapter = Driven::start(&bad_manifest, &healthy_script());
    assert!(matches!(
        adapter.call(ops::Start {}),
        Err(AdapterError::LaunchFailed(LaunchFailed {
            cause: LaunchFailureCause::PatchManifestMismatch,
            ..
        }))
    ));
    assert!(adapter.close().success());

    let mut wrong_expected = RealScene::new("wrong-expected-release");
    wrong_expected.set_config(
        "expected_release",
        json!({"version": "159.0", "build_id": BUILD_ID}),
    );
    let mut adapter = Driven::start(&wrong_expected, &healthy_script());
    assert_eq!(
        adapter.call(ops::Start {}),
        Err(AdapterError::LaunchFailed(LaunchFailed {
            cause: LaunchFailureCause::BrowserVersionMismatch,
            detail: format!(
                "the browser on disk is Firefox {VERSION} build {BUILD_ID}, \
                 not the 159.0 build {BUILD_ID} the broker started with; restart the broker"
            ),
        }))
    );
    assert!(adapter.close().success());

    let missing_dir = RealScene::new("missing-browser-dir");
    let missing_browser = missing_dir.path("browser");
    std::fs::remove_dir_all(&missing_browser).unwrap();
    let mut adapter = Driven::start(&missing_dir, &healthy_script());
    let missing_outcome = adapter.call(ops::Start {});
    assert!(
        matches!(
            &missing_outcome,
            Err(AdapterError::LaunchFailed(LaunchFailed {
                cause: LaunchFailureCause::FileMissing,
                detail,
            })) if detail.contains(&missing_browser.display().to_string())
        ),
        "{missing_outcome:?}"
    );
    assert!(adapter.close().success());
}

#[test]
fn close_escalates_from_ignored_quit_to_sigterm_and_sigkill_within_policy_times() {
    let scene_term = RealScene::new("escalate-sigterm");
    let script_term = json!({
        "trap_sigterm": "exit",
        "replies": [
            {"method": "startup_report", "result": valid_startup_report()},
            {"method": "download_limit", "result": {}},
            {"method": "data_watch", "result": {}},
            {"method": "quit", "silent": true},
        ],
    });
    let mut adapter = Driven::start(&scene_term, &script_term);
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    let started_stop = Instant::now();
    assert_eq!(adapter.call(ops::Stop {}), Ok(()));
    assert!(
        started_stop.elapsed() < Duration::from_secs(3),
        "SIGTERM escalation took {:?}",
        started_stop.elapsed()
    );
    assert!(!scene_term.authority_path().exists());
    assert!(scene_term.all_browsers_gone());
    assert!(
        scene_term
            .record()
            .iter()
            .any(|entry| entry.get("signal") == Some(&json!("SIGTERM")))
    );
    assert!(adapter.close().success());

    let scene_kill = RealScene::new("escalate-sigkill");
    let script_kill = json!({
        "trap_sigterm": "ignore",
        "replies": [
            {"method": "startup_report", "result": valid_startup_report()},
            {"method": "download_limit", "result": {}},
            {"method": "data_watch", "result": {}},
            {"method": "quit", "silent": true},
        ],
    });
    let mut adapter = Driven::start(&scene_kill, &script_kill);
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    let started_stop = Instant::now();
    assert_eq!(adapter.call(ops::Stop {}), Ok(()));
    assert!(
        started_stop.elapsed() < Duration::from_secs(4),
        "SIGKILL escalation took {:?}",
        started_stop.elapsed()
    );
    assert!(!scene_kill.authority_path().exists());
    assert!(scene_kill.all_browsers_gone());
    assert!(
        scene_kill
            .record()
            .iter()
            .any(|entry| entry.get("signal") == Some(&json!("SIGTERM")))
    );
    assert!(adapter.close().success());
}

#[test]
fn killing_the_adapter_leaves_no_browser_process_within_fifteen_seconds() {
    let scene = RealScene::new("kill-adapter");
    let mut adapter = Driven::start(&scene, &healthy_script());
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    assert!(!scene.started_pids().is_empty());

    let adapter_pid = Pid::from_raw(i32::try_from(adapter.child.id()).unwrap()).unwrap();
    kill_process(adapter_pid, Signal::KILL).unwrap();
    let _ = adapter.child.wait();

    assert!(
        scene.wait_all_browsers_gone(Duration::from_secs(15)),
        "browser survived adapter SIGKILL"
    );
}

#[test]
fn browser_output_stays_off_protocol_stdout_and_appends_privately_when_configured() {
    let no_file = RealScene::new("no-output-file");
    let noisy = json!({
        "print_stdout": "noisy stdout line\n",
        "print_stderr": "noisy stderr line\n",
        "replies": [
            {"method": "startup_report", "repeat": true, "result": valid_startup_report()},
            {"method": "download_limit", "repeat": true, "result": {}},
            {"method": "data_watch", "repeat": true, "result": {}},
            {"method": "ping", "repeat": true, "result": {}},
        ],
    });
    let mut adapter = Driven::start(&no_file, &noisy);
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    assert_eq!(adapter.call(ops::CheckHealth {}), Ok(()));
    assert_eq!(adapter.call(ops::Stop {}), Ok(()));
    assert!(adapter.close().success());

    let mut with_file = RealScene::new("with-output-file");
    let output_path = with_file.path("browser-output.log");
    with_file.set_config("browser_output", json!(output_path));
    let mut adapter = Driven::start(&with_file, &noisy);
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    assert_eq!(adapter.call(ops::Stop {}), Ok(()));
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    assert_eq!(adapter.call(ops::Stop {}), Ok(()));
    assert!(adapter.close().success());

    let content = std::fs::read_to_string(&output_path).unwrap();
    assert_eq!(content.matches("noisy stdout line").count(), 2, "{content}");
    assert_eq!(content.matches("noisy stderr line").count(), 2, "{content}");
    let mode = std::fs::metadata(&output_path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
}

#[test]
fn cancelling_a_launch_finishes_teardown_and_allows_the_next_start() {
    let scene = RealScene::new("cancel-start");
    let slow_script = json!({
        "connect_after_ms": 5_000,
        "trap_sigterm": "exit",
    });
    let mut adapter = Driven::start(&scene, &slow_script);
    let ticket = adapter.send(ops::Start {});
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while scene.started_pids().is_empty() {
        assert!(Instant::now() < deadline, "browser never started");
        runtime.block_on(async { tokio::time::sleep(Duration::from_millis(10)).await });
    }
    assert!(adapter.session.cancel(&ticket).unwrap());
    adapter.flush();
    assert_eq!(adapter.result(&ticket), Err(AdapterError::Cancelled));
    assert!(
        !scene.authority_path().exists(),
        "authority file must already be gone when cancelled start returns"
    );
    assert!(
        scene.all_browsers_gone(),
        "browser process must already be gone when cancelled start returns"
    );

    scene.write_script(&healthy_script());
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    assert_eq!(adapter.call(ops::CheckHealth {}), Ok(()));
    assert_eq!(adapter.call(ops::Stop {}), Ok(()));
    assert!(!scene.authority_path().exists());
    assert!(scene.all_browsers_gone());
    assert!(adapter.close().success());
}

#[test]
fn hung_browser_fails_check_health_with_browser_crashed() {
    let scene = RealScene::new("hung-health");
    let script = json!({
        "replies": [
            {"method": "startup_report", "result": valid_startup_report()},
            {"method": "download_limit", "result": {}},
            {"method": "data_watch", "result": {}},
            {"method": "ping", "silent": true},
        ],
    });
    let mut adapter = Driven::start(&scene, &script);
    assert_eq!(adapter.call(ops::Start {}), Ok(()));
    let ticket = adapter.send_within(ops::CheckHealth {}, 150);
    assert_eq!(
        adapter.result(&ticket),
        Err(failed(
            ErrorCode::BrowserCrashed,
            "the browser failed its liveness probe"
        ))
    );
    assert_eq!(adapter.call(ops::Stop {}), Ok(()));
    assert!(adapter.close().success());
}
