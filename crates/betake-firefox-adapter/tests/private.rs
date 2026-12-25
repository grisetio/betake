#![cfg(test)]

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use betake_adapter_protocol::types::{
    AdapterError, Dialog, DialogKind, DownloadWait, DownloadedFile, ErrorCode, LoadState,
    PageOpened, PlainFailure, Point, Tab, Unexpected, UploadFile,
};
use betake_adapter_protocol::{
    BrokerSession, Bytes, Call, DeadlineMs, Event, FromAdapter, Json, MINORS, Outcome, TabId,
    Ticket, ops,
};
use betake_firefox::launch::Platform;
use betake_firefox::page::Target as PageTarget;
use betake_protocol::FiniteF64;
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

struct PrivateScene {
    directory: PathBuf,
    extra_config: Map<String, Value>,
}

impl PrivateScene {
    fn new(name: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let directory =
            PathBuf::from("/tmp").join(format!("bt-priv-it-{name}-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
        let scene = Self {
            directory,
            extra_config: Map::new(),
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
        std::fs::write(
            platform.patch_manifest(&app),
            json!({
                "format": 1,
                "tag": RELEASE_TAG,
                "patches": [{"name": "serial", "gates": ["MOZ_HEADLESS_SERIAL_BLOCKED"]}],
            })
            .to_string(),
        )
        .unwrap();
    }

    fn set_config(&mut self, key: &str, value: Value) {
        self.extra_config.insert(key.to_owned(), value);
    }

    fn main_profile(&self) -> PathBuf {
        self.path("data").join("firefox-profile")
    }

    fn command(&self, main_script: &Value, private_script: &Value) -> Command {
        let main_script_path = self.path("main-script.json");
        let private_script_path = self.path("private-script.json");
        std::fs::write(&main_script_path, main_script.to_string()).unwrap();
        std::fs::write(&private_script_path, private_script.to_string()).unwrap();

        let config_path = self.path("adapter-firefox.json");
        let mut config = Map::new();
        config.insert("data_dir".into(), json!(self.path("data")));
        config.insert("runtime_dir".into(), json!(self.path("runtime")));
        config.insert("browser_dir".into(), json!(self.path("browser")));
        config.insert("addon_paths".into(), json!([]));
        config.insert("disable_addons".into(), json!(true));
        config.insert("phishing_list".into(), Value::Null);
        config.insert("engine".into(), json!("firefox-patched"));
        config.insert("release_line".into(), json!("rapid"));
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
            .env("BETAKE_FAKE_BROWSER_SCRIPT", main_script_path)
            .env("BETAKE_FAKE_BROWSER_PRIVATE_SCRIPT", private_script_path)
            .env("BETAKE_FAKE_BROWSER_MAIN_PROFILE", self.main_profile())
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

    fn started_entries(&self) -> Vec<(i32, Option<PathBuf>)> {
        self.record()
            .iter()
            .filter_map(|line| line.get("started"))
            .map(|entry| {
                let pid = i32::try_from(entry["pid"].as_u64().unwrap()).unwrap();
                let profile = entry
                    .get("profile")
                    .and_then(Value::as_str)
                    .map(PathBuf::from);
                (pid, profile)
            })
            .collect()
    }

    fn private_launches(&self) -> Vec<(i32, PathBuf)> {
        let main = self.main_profile();
        self.started_entries()
            .into_iter()
            .filter_map(|(pid, profile)| {
                let profile = profile?;
                (profile != main).then_some((pid, profile))
            })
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
}

impl Drop for PrivateScene {
    fn drop(&mut self) {
        for (pid, _) in self.started_entries() {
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
    events: Vec<Event>,
}

impl Driven {
    fn start(scene: &PrivateScene, main_script: &Value, private_script: &Value) -> Self {
        let mut child = scene.command(main_script, private_script).spawn().unwrap();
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
        let ticket = self
            .session
            .send(call, Some(DeadlineMs::new(30_000).unwrap()))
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

fn base_replies() -> Vec<Value> {
    vec![
        json!({"method": "startup_report", "repeat": true, "result": valid_startup_report()}),
        json!({"method": "download_limit", "repeat": true, "result": {}}),
        json!({"method": "data_watch", "repeat": true, "result": {}}),
        json!({"method": "ping", "repeat": true, "result": {}}),
    ]
}

fn process_is_gone(pid: i32) -> bool {
    let Some(raw) = Pid::from_raw(pid) else {
        return true;
    };
    if matches!(test_kill_process(raw), Err(Errno::SRCH)) {
        return true;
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

fn wait_until(limit: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        runtime.block_on(async { tokio::time::sleep(Duration::from_millis(20)).await });
    }
    condition()
}

#[test]
fn private_browser_starts_on_demand_isolates_jars_and_stops_when_idle_removing_scratch() {
    let mut scene = PrivateScene::new("idle");
    scene.set_config("private_idle_stop_seconds", json!(0.3));

    let mut main_replies = base_replies();
    main_replies.extend([
        json!({"method": "open_tab", "result": {"tab": "1", "url": "about:blank", "title": ""}}),
        json!({"method": "describe_tab", "params": {"tab": "1"}, "result": {"tab": "1", "url": "https://main.test/", "title": "Main"}}),
    ]);

    let mut private_replies = base_replies();
    private_replies.extend([
        json!({"method": "open_jar", "result": {"jar": 6}}),
        json!({"method": "open_jar_tab", "params": {"jar": 6}, "result": {"tab": "1", "url": "about:blank", "title": "", "jar": 6}}),
        json!({"method": "open_jar", "result": {"jar": 7}}),
        json!({"method": "open_jar_tab", "params": {"jar": 7}, "result": {"tab": "2", "url": "about:blank", "title": "", "jar": 7}}),
        json!({"method": "navigate", "params": {"tab": "1", "url": "https://jar-a.test/"}, "result": {"tab": "1", "url": "https://jar-a.test/", "title": "A"}}),
        json!({"method": "close_tab", "params": {"tab": "1"}, "result": {}}),
        json!({"method": "close_jar", "params": {"jar": 6}, "result": {}}),
        json!({"method": "close_tab", "params": {"tab": "2"}, "result": {}}),
        json!({"method": "close_jar", "params": {"jar": 7}, "result": {}}),
    ]);

    let mut adapter = Driven::start(
        &scene,
        &json!({"replies": main_replies}),
        &json!({"replies": private_replies}),
    );

    let main_tab = adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: None,
            jar: None,
        })
        .unwrap();
    assert!(
        scene.private_launches().is_empty(),
        "private browser must not start for persistent tabs"
    );

    let jar_a = adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: None,
            jar: Some("jar-a".into()),
        })
        .unwrap();
    let jar_b = adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: None,
            jar: Some("jar-b".into()),
        })
        .unwrap();
    assert_eq!(
        [
            main_tab.tab_id.clone(),
            jar_a.tab_id.clone(),
            jar_b.tab_id.clone()
        ],
        [
            TabId::new("tab-1"),
            TabId::new("tab-2"),
            TabId::new("tab-3")
        ]
    );
    let launches = scene.private_launches();
    assert_eq!(launches.len(), 1);
    let (private_pid, private_profile) = launches[0].clone();
    let scratch_dir = private_profile.parent().unwrap().to_path_buf();
    assert!(scratch_dir.is_dir());
    assert!(!scratch_dir.starts_with(&scene.directory));
    assert!(
        !adapter.events.iter().any(|event| matches!(
            event,
            Event::LaunchConfiguration { .. } | Event::MachineReport { .. }
        )),
        "private start must not emit launch_configuration or machine_report: {:?}",
        adapter.events
    );
    assert!(
        !scene
            .requests()
            .iter()
            .any(|(method, _)| method == "webgl_renderer"),
        "private start must not query webgl_renderer"
    );

    assert_eq!(
        adapter.call(ops::Navigate {
            tab_id: jar_a.tab_id.clone(),
            url: "https://jar-a.test/".into(),
            wait_until: LoadState::Domcontentloaded,
        }),
        Ok(Tab {
            tab_id: jar_a.tab_id.clone(),
            url: "https://jar-a.test/".into(),
            title: "A".into(),
        })
    );

    assert_eq!(
        adapter.call(ops::CloseTab {
            tab_id: jar_a.tab_id,
        }),
        Ok(())
    );
    assert_eq!(
        adapter.call(ops::CloseTab {
            tab_id: jar_b.tab_id,
        }),
        Ok(())
    );

    assert!(
        wait_until(Duration::from_secs(5), || {
            process_is_gone(private_pid) && !scratch_dir.exists()
        }),
        "private browser pid={private_pid} or scratch {} stayed after idle stop",
        scratch_dir.display()
    );

    assert_eq!(adapter.call(ops::CheckHealth {}), Ok(()));
    assert_eq!(
        adapter.call(ops::GetUrl {
            tab_id: main_tab.tab_id,
        }),
        Ok("https://main.test/".into())
    );
    assert_eq!(adapter.call(ops::Stop {}), Ok(()));
    assert!(adapter.close().success());
}

#[test]
fn killed_private_browser_closes_its_tabs_with_page_closed_and_leaves_main_working() {
    let scene = PrivateScene::new("sigkill");

    let mut main_replies = base_replies();
    main_replies.extend([
        json!({"method": "open_tab", "result": {"tab": "1", "url": "about:blank", "title": ""}}),
        json!({"method": "describe_tab", "repeat": true, "params": {"tab": "1"}, "result": {"tab": "1", "url": "https://main.test/", "title": "Main"}}),
    ]);

    let mut private_replies = base_replies();
    private_replies.extend([
        json!({"method": "open_jar", "repeat": true, "result": {"jar": 6}}),
        json!({"method": "open_jar_tab", "repeat": true, "result": {"tab": "1", "url": "about:blank", "title": "", "jar": 6}}),
    ]);

    let mut adapter = Driven::start(
        &scene,
        &json!({"replies": main_replies}),
        &json!({"replies": private_replies}),
    );

    let main_tab = adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: None,
            jar: None,
        })
        .unwrap();
    let priv_tab = adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: None,
            jar: Some("session".into()),
        })
        .unwrap();
    let (private_pid, private_profile) = scene.private_launches()[0].clone();
    let scratch_dir = private_profile.parent().unwrap().to_path_buf();

    kill_process(Pid::from_raw(private_pid).unwrap(), Signal::KILL).unwrap();
    assert!(wait_until(Duration::from_secs(5), || process_is_gone(
        private_pid
    )));

    let failed = adapter.call(ops::GetTitle {
        tab_id: priv_tab.tab_id.clone(),
    });
    assert!(
        matches!(
            failed,
            Err(AdapterError::Failed(PlainFailure {
                code: ErrorCode::BrowserCrashed,
                ..
            })) | Err(AdapterError::DriverFailure(
                betake_adapter_protocol::types::DriverFailure {
                    code: ErrorCode::BrowserCrashed,
                    ..
                }
            ))
        ),
        "expected browser_crashed, got {failed:?}"
    );

    assert!(wait_until(Duration::from_secs(5), || !scratch_dir.exists()));
    let got_closed = wait_until(Duration::from_secs(5), || {
        let _ = adapter.call(ops::Sync {});
        adapter.events.contains(&Event::PageClosed {
            tab_id: priv_tab.tab_id.clone(),
        })
    });
    assert!(
        got_closed,
        "expected PageClosed for {:?}, events={:?}",
        priv_tab.tab_id, adapter.events
    );

    assert_eq!(adapter.call(ops::CheckHealth {}), Ok(()));
    assert_eq!(
        adapter.call(ops::GetUrl {
            tab_id: main_tab.tab_id,
        }),
        Ok("https://main.test/".into())
    );
    assert_eq!(adapter.call(ops::Stop {}), Ok(()));
    assert!(adapter.close().success());
}

#[test]
fn failed_private_start_removes_scratch_and_second_failure_backs_off() {
    let scene = PrivateScene::new("backoff");
    let main_script = json!({"replies": base_replies()});
    let private_script = json!({"exit_before_connect": 1});

    let mut adapter = Driven::start(&scene, &main_script, &private_script);

    let first = adapter.call(ops::CreateTab {
        url: None,
        tab_id: None,
        jar: Some("session".into()),
    });
    assert_eq!(
        first,
        Err(AdapterError::Failed(PlainFailure {
            code: ErrorCode::BrowserCrashed,
            detail: "the browser exited while starting".into(),
        }))
    );

    let second = adapter.call(ops::CreateTab {
        url: None,
        tab_id: None,
        jar: Some("session".into()),
    });
    assert_eq!(
        second,
        Err(AdapterError::Failed(PlainFailure {
            code: ErrorCode::BrowserCrashed,
            detail: "the browser exited while starting".into(),
        }))
    );

    let third = adapter.call(ops::CreateTab {
        url: None,
        tab_id: None,
        jar: Some("session".into()),
    });
    assert_eq!(
        third,
        Err(AdapterError::Unexpected(Unexpected {
            detail: "browser_unavailable".into(),
        }))
    );

    for (_, profile) in scene.private_launches() {
        let scratch = profile.parent().unwrap();
        assert!(!scratch.exists(), "scratch remained: {}", scratch.display());
    }
    assert_eq!(adapter.call(ops::CheckHealth {}), Ok(()));
    assert_eq!(adapter.call(ops::Stop {}), Ok(()));
    assert!(adapter.close().success());
}

#[test]
fn private_popup_marks_private_true_and_holds_jar_open_until_closed() {
    let scene = PrivateScene::new("popup");
    let main_script = json!({"replies": base_replies()});

    let mut private_replies = vec![json!({
        "method": "ping",
        "send": [
            {"event": {"name": "tab_opened", "tab": "9", "opener": "1", "url": "https://popup.test/", "title": "Popup", "jar": 6}}
        ],
        "result": {}
    })];
    private_replies.extend(base_replies());
    private_replies.extend([
        json!({"method": "open_jar", "result": {"jar": 6}}),
        json!({
            "method": "open_jar_tab",
            "params": {"jar": 6},
            "result": {"tab": "1", "url": "about:blank", "title": "", "jar": 6}
        }),
        json!({"method": "close_tab", "params": {"tab": "1"}, "result": {}}),
        json!({"method": "close_tab", "params": {"tab": "9"}, "result": {}}),
        json!({"method": "close_jar", "params": {"jar": 6}, "result": {}}),
    ]);

    let mut adapter = Driven::start(&scene, &main_script, &json!({"replies": private_replies}));

    let opener = adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: None,
            jar: Some("session".into()),
        })
        .unwrap();
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));

    let popup = adapter
        .events
        .iter()
        .find_map(|event| {
            if let Event::PageOpened { opened } = event {
                Some(opened.clone())
            } else {
                None
            }
        })
        .expect("expected PageOpened for private popup");
    assert_eq!(
        popup,
        PageOpened {
            tab: Tab {
                tab_id: TabId::new("tab-2"),
                url: "https://popup.test/".into(),
                title: "Popup".into(),
            },
            opener_tab_id: Some(opener.tab_id.clone()),
            private: true,
        }
    );

    assert_eq!(
        adapter.call(ops::CloseTab {
            tab_id: opener.tab_id,
        }),
        Ok(())
    );
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert!(
        !scene
            .requests()
            .iter()
            .any(|(method, _)| method == "close_jar"),
        "jar must stay open while popup is alive"
    );

    assert_eq!(
        adapter.call(ops::CloseTab {
            tab_id: popup.tab.tab_id,
        }),
        Ok(())
    );
    assert!(wait_until(Duration::from_secs(5), || {
        scene
            .requests()
            .iter()
            .any(|(method, params)| method == "close_jar" && params["jar"] == json!(6))
    }));

    assert_eq!(adapter.call(ops::Stop {}), Ok(()));
    assert!(adapter.close().success());
}

#[test]
fn restart_after_sigkill_before_watchdog_retires_old_tabs_and_preserves_new_scratch() {
    let scene = PrivateScene::new("restart-sigkill");
    let main_script = json!({"replies": base_replies()});

    let mut private_replies = base_replies();
    private_replies.extend([
        json!({"method": "open_jar", "repeat": true, "result": {"jar": 6}}),
        json!({"method": "open_jar_tab", "repeat": true, "result": {"tab": "1", "url": "about:blank", "title": "", "jar": 6}}),
        json!({"method": "describe_tab", "repeat": true, "params": {"tab": "1"}, "result": {"tab": "1", "url": "https://fresh.test/", "title": "Fresh"}}),
    ]);

    let mut adapter = Driven::start(&scene, &main_script, &json!({"replies": private_replies}));

    let old_tab = adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: None,
            jar: Some("jar-1".into()),
        })
        .unwrap();
    let (first_pid, first_profile) = scene.private_launches()[0].clone();
    let first_scratch = first_profile.parent().unwrap().to_path_buf();

    kill_process(Pid::from_raw(first_pid).unwrap(), Signal::KILL).unwrap();
    assert!(wait_until(Duration::from_secs(5), || process_is_gone(
        first_pid
    )));
    assert!(wait_until(Duration::from_secs(5), || !first_scratch.exists()));

    let fresh_tab = adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: None,
            jar: Some("jar-2".into()),
        })
        .unwrap();
    assert_ne!(old_tab.tab_id, fresh_tab.tab_id);
    assert!(
        adapter.events.contains(&Event::PageClosed {
            tab_id: old_tab.tab_id.clone(),
        }),
        "expected PageClosed for {:?}, events={:?}",
        old_tab.tab_id,
        adapter.events
    );

    let launches = scene.private_launches();
    assert_eq!(launches.len(), 2);
    let (_, second_profile) = launches[1].clone();
    let second_scratch = second_profile.parent().unwrap().to_path_buf();
    assert!(second_scratch.is_dir());
    assert_eq!(
        adapter.call(ops::GetTitle {
            tab_id: fresh_tab.tab_id,
        }),
        Ok("Fresh".into())
    );
    assert_eq!(
        adapter.call(ops::GetTitle {
            tab_id: old_tab.tab_id,
        }),
        Err(AdapterError::Failed(PlainFailure {
            code: ErrorCode::NotFound,
            detail: "tab was not found".into(),
        }))
    );

    assert_eq!(adapter.call(ops::Stop {}), Ok(()));
    assert!(adapter.close().success());
}

#[test]
fn private_tab_routes_observation_input_dialogs_downloads_and_upload_to_private_browser() {
    let scene = PrivateScene::new("unified-routing");
    let main_script = json!({"replies": base_replies()});

    let view = json!({
        "clientWidth": 800,
        "clientHeight": 600,
        "scrollX": 0,
        "scrollY": 0,
        "screenX": 0,
        "screenY": 0,
    });

    let mut private_replies = vec![
        json!({
            "method": "ping",
            "send": [
                {"event": {"name": "dialog_opened", "tab": "1", "dialog": "d-auto", "kind": "confirm", "message": "Auto?", "default": ""}}
            ],
            "result": {}
        }),
        json!({
            "method": "ping",
            "send": [
                {"event": {"name": "dialog_opened", "tab": "1", "dialog": "d-held", "kind": "confirm", "message": "Hold?", "default": ""}}
            ],
            "result": {}
        }),
    ];
    private_replies.extend(base_replies());
    private_replies.extend([
        json!({"method": "open_jar", "result": {"jar": 6}}),
        json!({
            "method": "open_jar_tab",
            "params": {"jar": 6},
            "result": {"tab": "1", "url": "about:blank", "title": "", "jar": 6}
        }),
        json!({
            "method": "page_run",
            "params": {"tab": "1"},
            "result": {"value": "private-ok"}
        }),
        json!({
            "method": "input_read",
            "repeat": true,
            "params": {"tab": "1", "name": "viewport"},
            "result": {"value": view}
        }),
        json!({
            "method": "input_read",
            "repeat": true,
            "params": {"tab": "1", "name": "choice"},
            "result": {"value": {"checkable": false, "hidden": null, "labelled": false}}
        }),
        json!({
            "method": "input_read",
            "repeat": true,
            "params": {"tab": "1", "name": "inputAllowed"},
            "result": {"value": true}
        }),
        json!({
            "method": "input_read",
            "repeat": true,
            "params": {"tab": "1", "name": "actionable"},
            "result": {"value": {"ready": true, "box": [10, 10, 40, 20], "view": view}}
        }),
        json!({
            "method": "input_read",
            "repeat": true,
            "params": {"tab": "1", "name": "revealRoute"},
            "result": {"value": null}
        }),
        json!({"method": "input_activate", "repeat": true, "params": {"tab": "1"}, "result": {}}),
        json!({"method": "input_covered", "repeat": true, "params": {"tab": "1"}, "result": null}),
        json!({"method": "input_run", "repeat": true, "params": {"tab": "1"}, "result": {}}),
        json!({"method": "dialog_answer", "params": {"dialog": "d-auto", "accept": false}, "result": {}}),
        json!({"method": "dialog_answer", "params": {"dialog": "d-held", "accept": true}, "result": {}}),
        json!({"method": "download_await", "params": {"tab": "1"}, "result": {"loading": "https://priv.test/a.bin"}}),
        json!({"method": "upload_arm", "params": {"tab": "1"}, "result": {"window": 1}}),
        json!({"method": "input_close_choosers_on_press", "params": {"tab": "1"}, "result": {}}),
        json!({"method": "upload_answered", "params": {"tab": "1"}, "result": "answered"}),
        json!({"method": "input_keep_choosers", "params": {"tab": "1"}, "result": {}}),
        json!({"method": "upload_disarm", "params": {"tab": "1"}, "result": {}}),
        json!({"method": "close_tab", "params": {"tab": "1"}, "result": {}}),
        json!({"method": "close_jar", "params": {"jar": 6}, "result": {}}),
    ]);

    let mut adapter = Driven::start(&scene, &main_script, &json!({"replies": private_replies}));

    let tab = adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: None,
            jar: Some("unified".into()),
        })
        .unwrap();

    assert_eq!(
        adapter.call(ops::RunPageScript {
            tab_id: tab.tab_id.clone(),
            script: "return 'private-ok'".into(),
            argument: Json::Null,
        }),
        Ok(Json::String("private-ok".into()))
    );

    let point = |x: f64, y: f64| Point {
        x: FiniteF64::new(x).unwrap(),
        y: FiniteF64::new(y).unwrap(),
    };
    assert_eq!(
        adapter.call(ops::ClickAt {
            tab_id: tab.tab_id.clone(),
            point: point(20.0, 20.0),
            scroll: point(0.0, 0.0),
            watch: None,
        }),
        Ok(None)
    );

    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert!(adapter.events.contains(&Event::DialogOpened {
        tab_id: tab.tab_id.clone(),
        dialog: Dialog {
            kind: DialogKind::Confirm,
            message: "Auto?".into(),
            default_value: String::new(),
        },
        held: false,
    }));
    assert!(wait_until(Duration::from_secs(5), || {
        scene.requests().iter().any(|(method, params)| {
            method == "dialog_answer"
                && params["dialog"] == json!("d-auto")
                && params["accept"] == json!(false)
        })
    }));

    assert_eq!(
        adapter.call(ops::HoldDialogs {
            tab_id: tab.tab_id.clone(),
        }),
        Ok(())
    );
    assert_eq!(adapter.call(ops::Sync {}), Ok(()));
    assert!(adapter.events.contains(&Event::DialogOpened {
        tab_id: tab.tab_id.clone(),
        dialog: Dialog {
            kind: DialogKind::Confirm,
            message: "Hold?".into(),
            default_value: String::new(),
        },
        held: true,
    }));
    assert_eq!(
        adapter.call(ops::AnswerDialog {
            tab_id: tab.tab_id.clone(),
            accept: true,
            text: None,
        }),
        Ok(())
    );

    assert_eq!(
        adapter.call(ops::AwaitDownload {
            tab_id: tab.tab_id.clone(),
            since_ms: 0,
            timeout_ms: 500,
        }),
        Ok(DownloadWait {
            started: false,
            loading: Some("https://priv.test/a.bin".into()),
        })
    );
    assert_eq!(
        adapter.call(ops::TakeDownloads {
            tab_id: tab.tab_id.clone(),
            timeout_ms: 500,
        }),
        Ok(Vec::<DownloadedFile>::new())
    );

    assert_eq!(
        adapter.call(ops::Upload {
            tab_id: tab.tab_id.clone(),
            target: PageTarget::new(0, "doc-1", "el-1").token().unwrap(),
            file: UploadFile {
                name: "a.txt".into(),
                content: Bytes::from(b"hi".to_vec()),
            },
        }),
        Ok(())
    );

    assert_eq!(adapter.call(ops::CloseTab { tab_id: tab.tab_id }), Ok(()));
    assert_eq!(adapter.call(ops::CheckHealth {}), Ok(()));
    assert_eq!(adapter.call(ops::Stop {}), Ok(()));
    assert!(adapter.close().success());
}
