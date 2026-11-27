#![cfg(test)]

use std::fs::{self, DirBuilder};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use betake_cdp::EXECUTABLE_IN_DIRECTORY;
use betake_chrome_adapter::pinned_version;
use rustix::process::{Pid, Signal, kill_process, test_kill_process};
use serde_json::{Value, json};

const BROKER: &str = env!("CARGO_BIN_EXE_betake-broker");
const SEARCH_PATH: &str = "/usr/bin:/bin";
const STUB_RELEASE: &str = "[App]\nVersion=1.0\nBuildID=1\n";
const POLL: Duration = Duration::from_millis(50);
const ATTEMPTS: u32 = 1200;
const TITLE: &str = "Lab fixture";
const BLOCKED: &str = "blocked.example:80";
const NOT_A_TARGET: &str = "http://example.com/";
const SLOW: &str = "/slow";
const STOPPED: &str = "not_found: the lab engine has stopped, which closed its tabs; \
                       run betake lab open URL for a new lab tab\n";
#[cfg(not(target_os = "macos"))]
const LIVE_VARIABLE: &str = "BETAKE_LAB_LIVE";
const QUIET_US: u64 = 15 * 60 * 1_000_000;
#[cfg(target_os = "linux")]
const STAGED: [&str; 5] = [
    "betake",
    "betake-broker",
    "betake-lab-proxy",
    "betake-chrome-adapter",
    "betake-lab-init",
];
#[cfg(not(target_os = "linux"))]
const STAGED: [&str; 4] = [
    "betake",
    "betake-broker",
    "betake-lab-proxy",
    "betake-chrome-adapter",
];

static ROOTS: AtomicUsize = AtomicUsize::new(0);

fn program(name: &str) -> PathBuf {
    let path = Path::new(BROKER).with_file_name(name);
    assert!(
        path.is_file(),
        "{name} is not built beside betake-broker; run the whole workspace's tests, or cargo build --locked --bins first"
    );
    path
}

#[expect(
    clippy::disallowed_methods,
    reason = "the test waits on other processes, which the broker's clock does not drive"
)]
fn pause() {
    std::thread::sleep(POLL);
}

#[expect(
    clippy::disallowed_methods,
    reason = "the fixture site answers late on real time, so a navigation is in flight when the test acts"
)]
fn linger() {
    std::thread::sleep(Duration::from_secs(5));
}

fn page() -> String {
    format!(
        "<!doctype html><html><head><title>{TITLE}</title></head>\
         <body><img src=\"http://{BLOCKED}/pixel.png\"></body></html>"
    )
}

fn serve(mut stream: TcpStream) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request = String::new();
    reader.read_line(&mut request).unwrap();
    let mut header = String::new();
    while reader.read_line(&mut header).unwrap() > 2 {
        header.clear();
    }
    let path = request.split_whitespace().nth(1).unwrap_or("");
    if path.ends_with(SLOW) {
        linger();
    }
    let (status, body) = if path.ends_with('/') || path.ends_with(SLOW) {
        ("200 OK", page())
    } else {
        ("404 Not Found", String::new())
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    drop(stream.write_all(response.as_bytes()));
    drop(stream.shutdown(Shutdown::Both));
}

fn fixture_site() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || serve(stream));
        }
    });
    port
}

struct Root(PathBuf);

impl Root {
    fn new() -> Self {
        Self::with("proxied")
    }

    fn with(scenario: &str) -> Self {
        let number = ROOTS.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("bbl-{}-{number}", std::process::id()));
        drop(fs::remove_dir_all(&path));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        let root = Self(path);
        root.stage();
        root.place_firefox();
        root.place_chrome(scenario);
        DirBuilder::new()
            .mode(0o700)
            .create(root.path("tmp"))
            .unwrap();
        root
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn text(&self, name: &str) -> String {
        self.path(name).to_str().unwrap().to_owned()
    }

    fn stage(&self) {
        DirBuilder::new()
            .mode(0o700)
            .create(self.path("bin"))
            .unwrap();
        for name in STAGED {
            fs::copy(program(name), self.path("bin").join(name)).unwrap();
        }
    }

    fn place_firefox(&self) {
        let browser = self.path("browser");
        for (executable, resources) in [
            ("Contents/MacOS/firefox", "Contents/Resources"),
            ("firefox", ""),
        ] {
            let executable = browser.join(executable);
            fs::create_dir_all(executable.parent().unwrap()).unwrap();
            fs::write(executable, "").unwrap();
            fs::create_dir_all(browser.join(resources)).unwrap();
            fs::write(
                browser.join(resources).join("application.ini"),
                STUB_RELEASE,
            )
            .unwrap();
        }
    }

    fn place_chrome(&self, scenario: &str) {
        let executable = self.path("chrome").join(EXECUTABLE_IN_DIRECTORY);
        fs::create_dir_all(executable.parent().unwrap()).unwrap();
        let scripted = self.path("chrome").join("betake-scripted-chrome");
        fs::copy(program("betake-scripted-chrome"), &scripted).unwrap();
        fs::write(
            &executable,
            format!(
                "#!/bin/sh\nexec '{}' '{}' {scenario} \"$HOME/log\" \"$@\" <&3 >&4 3<&- 4>&-\n",
                scripted.display(),
                pinned_version()
            ),
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn use_chrome(&self, chrome: &Path) {
        fs::remove_dir_all(self.path("chrome")).unwrap();
        std::os::unix::fs::symlink(chrome, self.path("chrome")).unwrap();
    }

    fn variables(&self) -> Vec<(String, String)> {
        let mut variables = vec![
            ("PATH".into(), SEARCH_PATH.into()),
            ("HOME".into(), self.text("home")),
            ("TMPDIR".into(), self.text("tmp")),
            ("BETAKE_SOCKET_PATH".into(), self.text("run/broker.sock")),
            ("BETAKE_DATA_DIR".into(), self.text("data")),
            ("BETAKE_RUNTIME_DIR".into(), self.text("runtime")),
            (
                "BETAKE_FIREFOX_PATCHED_BROWSER_DIR".into(),
                self.text("browser"),
            ),
            ("BETAKE_CHROME_FOR_TESTING_DIR".into(), self.text("chrome")),
        ];
        variables.extend(
            std::env::var("BETAKE_BUBBLEWRAP")
                .ok()
                .map(|bubblewrap| ("BETAKE_BUBBLEWRAP".to_owned(), bubblewrap)),
        );
        variables
    }

    fn broker(&self, arguments: &[&str]) -> Broker {
        let mut child = Command::new(self.path("bin/betake-broker"))
            .args(arguments)
            .env_clear()
            .envs(self.variables())
            .current_dir(&self.0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let socket = self.path("run/broker.sock");
        for _ in 0..ATTEMPTS {
            assert!(
                child.try_wait().unwrap().is_none(),
                "the broker exited before it was ready"
            );
            if UnixStream::connect(&socket).is_ok() {
                return Broker(child);
            }
            pause();
        }
        panic!("the broker never listened");
    }

    fn betake(&self, arguments: &[&str], extra: &[(&str, &str)]) -> (i32, String, String) {
        let Output {
            status,
            stdout,
            stderr,
        } = Command::new(self.path("bin/betake"))
            .args(arguments)
            .env_clear()
            .envs(self.variables())
            .envs(extra.iter().copied())
            .current_dir(&self.0)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        (
            status.code().unwrap_or(-1),
            String::from_utf8(stdout).unwrap(),
            String::from_utf8(stderr).unwrap(),
        )
    }

    fn betake_in_background(&self, arguments: &[&str]) -> Child {
        Command::new(self.path("bin/betake"))
            .args(arguments)
            .env_clear()
            .envs(self.variables())
            .current_dir(&self.0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn scratch(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.path("tmp"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn cleared(&self) -> Vec<String> {
        for _ in 0..ATTEMPTS {
            if self.scratch().is_empty() {
                break;
            }
            pause();
        }
        self.scratch()
    }

    fn frames(&self, frames: &[Value]) -> Vec<Value> {
        let mut stream = UnixStream::connect(self.path("run/broker.sock")).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        for frame in frames {
            let payload = serde_json::to_vec(frame).unwrap();
            stream
                .write_all(&u32::try_from(payload.len()).unwrap().to_be_bytes())
                .unwrap();
            stream.write_all(&payload).unwrap();
        }
        let mut received = Vec::new();
        loop {
            let mut length = [0_u8; 4];
            match stream.read_exact(&mut length) {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::UnexpectedEof => return received,
                Err(error) => panic!("reading a frame: {error}"),
            }
            let mut payload = vec![0_u8; usize::try_from(u32::from_be_bytes(length)).unwrap()];
            stream.read_exact(&mut payload).unwrap();
            let frame: Value = serde_json::from_slice(&payload).unwrap();
            let last = frame["type"] == "result" || frame["type"] == "error";
            received.push(frame);
            if last {
                return received;
            }
        }
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

struct Broker(Child);

impl Broker {
    fn pid(&self) -> i32 {
        i32::try_from(self.0.id()).unwrap()
    }

    fn stop(&mut self) -> ExitStatus {
        kill_process(Pid::from_raw(self.pid()).unwrap(), Signal::TERM).unwrap();
        for _ in 0..ATTEMPTS {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status;
            }
            pause();
        }
        panic!("the broker did not stop after SIGTERM");
    }
}

impl Drop for Broker {
    fn drop(&mut self) {
        drop(self.0.kill());
        drop(self.0.wait());
    }
}

#[cfg(target_os = "linux")]
fn parents() -> Vec<(i32, i32)> {
    fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| {
            let pid: i32 = entry.ok()?.file_name().to_str()?.parse().ok()?;
            let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            let (_, after_name) = stat.rsplit_once(')')?;
            let parent = after_name.split_whitespace().nth(1)?.parse().ok()?;
            Some((pid, parent))
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn name_of(pid: i32) -> String {
    fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default()
}

#[cfg(not(target_os = "linux"))]
fn name_of(pid: i32) -> String {
    let listed = Command::new("/bin/ps")
        .args(["-o", "comm=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    String::from_utf8(listed.stdout).unwrap()
}

#[cfg(not(target_os = "linux"))]
fn parents() -> Vec<(i32, i32)> {
    let listed = Command::new("/bin/ps")
        .args(["-axo", "pid=,ppid="])
        .output()
        .unwrap();
    String::from_utf8(listed.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            Some((fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
        })
        .collect()
}

fn descendants(ancestor: i32) -> Vec<i32> {
    let parents = parents();
    let mut found = vec![ancestor];
    let mut index = 0;
    while let Some(&parent) = found.get(index) {
        found.extend(
            parents
                .iter()
                .filter(|(_, of)| *of == parent)
                .map(|(pid, _)| *pid),
        );
        index += 1;
    }
    found.retain(|pid| *pid != ancestor);
    found.sort_unstable();
    found
}

fn alive(pid: i32) -> bool {
    Pid::from_raw(pid).is_some_and(|pid| test_kill_process(pid).is_ok())
}

fn hello(role: &str) -> Value {
    json!({
        "type": "hello",
        "protocol": {"major": 1, "minors": [0]},
        "role": role,
        "session": role,
    })
}

fn wait_until_gone(started: &[i32]) -> Vec<i32> {
    for _ in 0..ATTEMPTS {
        if !started.iter().copied().any(alive) {
            break;
        }
        pause();
    }
    started.iter().copied().filter(|pid| alive(*pid)).collect()
}

fn sandbox_available() -> bool {
    !cfg!(target_os = "linux") || std::env::var_os("BETAKE_BUBBLEWRAP").is_some()
}

#[test]
fn a_lab_tab_reaches_only_its_targets_names_its_engine_and_lists_what_was_blocked() {
    let root = Root::new();
    let port = fixture_site();
    let site = format!("http://127.0.0.1:{port}/");
    let mut broker = root.broker(&[]);

    let (code, out, err) = root.betake(&["lab", "open", NOT_A_TARGET], &[]);
    assert_eq!((1, ""), (code, out.as_str()), "{err}");
    assert_eq!(
        "site_blocked: http://example.com/ is not a lab target; lab tabs reach only \
         loopback, and only the user can add a target, in BETAKE_LAB_TARGETS\n",
        err
    );
    assert_eq!(
        Vec::<String>::new(),
        root.scratch(),
        "a refused address starts no engine"
    );

    let (code, out, err) = root.betake(
        &["lab", "open", NOT_A_TARGET],
        &[("BETAKE_LAB_TARGETS", "http://example.com")],
    );
    assert_eq!(
        (1, true),
        (code, err.contains("is not a lab target")),
        "{out}{err}"
    );

    let frames = root.frames(&[
        hello("command"),
        json!({
            "type": "request",
            "request_id": "r-target",
            "operation": "lab.open",
            "arguments": {"url": NOT_A_TARGET, "engine": "chrome", "targets": "http://example.com"},
        }),
    ]);
    assert_eq!(
        Some(&json!({
            "type": "error",
            "error": {
                "code": "protocol_violation",
                "detail": "invalid_request: unknown arguments: targets",
            },
        })),
        frames.last(),
        "{frames:?}"
    );
    assert_eq!(Vec::<String>::new(), root.scratch());

    if !sandbox_available() {
        let (code, out, err) = root.betake(&["lab", "open", &site], &[]);
        assert_eq!((1, ""), (code, out.as_str()));
        assert!(
            err.starts_with("browser_cannot_start: ") && err.lines().count() == 1,
            "{err}"
        );
        assert!(broker.stop().success());
        assert_eq!(Vec::<String>::new(), root.scratch());
        return;
    }

    let (code, out, err) = root.betake(&["lab", "open", &site], &[]);
    assert_eq!(0, code, "{out}{err}");
    assert_eq!(
        format!(
            "tab_id: lab-1\nfinal_url: {site}\ntitle: {TITLE}\nengine: chrome {}\nblocked: {BLOCKED}\n",
            pinned_version()
        ),
        out
    );
    assert_eq!("", err);
    assert_eq!(1, root.scratch().len(), "{:?}", root.scratch());

    let (code, out, err) = root.betake(&["get", "url"], &[]);
    assert_eq!(
        (0, format!("{site}\nengine: chrome {}\n", pinned_version())),
        (code, out),
        "{err}"
    );

    let (code, out, err) = root.betake(&["open", NOT_A_TARGET], &[]);
    assert_eq!((1, ""), (code, out.as_str()));
    assert!(
        err.contains("is not a lab target") && err.lines().count() == 1,
        "{err}"
    );

    let started = descendants(broker.pid());
    assert!(started.len() >= 3, "{started:?}");
    assert!(broker.stop().success());
    assert_eq!(
        Vec::<i32>::new(),
        wait_until_gone(&started),
        "processes outlived the broker"
    );
    assert_eq!(Vec::<String>::new(), root.scratch());
}

#[test]
fn a_quiet_lab_engine_stops_and_the_next_lab_open_starts_it_again() {
    if !sandbox_available() {
        return;
    }
    let (root, site) = site_root();
    let mut broker = root.broker(&["--controllable-clock"]);
    let opened = |tab: &str| {
        let (code, out, err) = root.betake(&["lab", "open", &site], &[]);
        assert_eq!(0, code, "{out}{err}");
        assert!(out.starts_with(&format!("tab_id: {tab}\n")), "{out}");
    };
    let advance = |us: u64| {
        let frames = root.frames(&[
            hello("clock"),
            json!({
                "type": "request",
                "request_id": "c1",
                "operation": "clock.advance",
                "arguments": {"us": us},
            }),
        ]);
        assert_eq!(
            Some("succeeded"),
            frames.last().unwrap()["status"].as_str(),
            "{frames:?}"
        );
    };

    opened("lab-1");
    let started = descendants(broker.pid());
    assert!(started.len() >= 3, "{started:?}");
    advance(QUIET_US - 1);
    assert_eq!(
        started,
        descendants(broker.pid()),
        "stopped before the quiet period ended"
    );
    advance(1);
    assert_eq!(
        Vec::<i32>::new(),
        wait_until_gone(&started),
        "a quiet engine kept running"
    );
    assert_eq!(Vec::<String>::new(), root.cleared());

    let (code, out, err) = root.betake(&["open", NOT_A_TARGET], &[]);
    assert_eq!(
        (1, String::new(), true),
        (code, out, err.starts_with("site_blocked: ")),
        "the gate answers before it looks for an engine: {err}"
    );
    assert_eq!(1, err.lines().count(), "{err}");

    for arguments in [&["get", "url"][..], &["get", "url", "--tab", "lab-1"]] {
        let (code, out, err) = root.betake(arguments, &[]);
        assert_eq!(
            (
                1,
                String::new(),
                "not_found: the lab engine has stopped, which closed its tabs; \
                 run betake lab open URL for a new lab tab\n"
                    .to_owned()
            ),
            (code, out, err),
            "{arguments:?}"
        );
    }

    opened("lab-2");
    assert_eq!(1, root.scratch().len());
    let restarted = descendants(broker.pid());
    assert!(broker.stop().success());
    assert_eq!(Vec::<i32>::new(), wait_until_gone(&restarted));
    assert_eq!(Vec::<String>::new(), root.scratch());
}

fn site_root() -> (Root, String) {
    let root = Root::new();
    let site = format!("http://127.0.0.1:{}/", fixture_site());
    (root, site)
}

#[test]
fn a_lab_open_that_times_out_while_the_engine_starts_leaves_nothing_running() {
    if !sandbox_available() {
        return;
    }
    let root = Root::with("silent");
    let mut broker = root.broker(&[]);
    let frames = root.frames(&[
        hello("command"),
        json!({
            "type": "request",
            "request_id": "r-slow",
            "operation": "lab.open",
            "arguments": {"url": "http://127.0.0.1:9/", "timeout_ms": 1500},
        }),
    ]);
    let result = frames.last().unwrap();
    assert_eq!("failed", result["status"], "{frames:?}");
    let mut gone = false;
    for _ in 0..ATTEMPTS {
        if descendants(broker.pid()).is_empty() && root.scratch().is_empty() {
            gone = true;
            break;
        }
        pause();
    }
    assert!(
        gone,
        "left {:?} and {:?}",
        descendants(broker.pid()),
        root.scratch()
    );
    assert!(broker.stop().success());
}

#[test]
fn a_lab_engine_whose_adapter_dies_is_stopped_and_its_tab_says_so() {
    if !sandbox_available() {
        return;
    }
    let (root, site) = site_root();
    let mut broker = root.broker(&[]);
    let (code, out, err) = root.betake(&["lab", "open", &site], &[]);
    assert_eq!(0, code, "{out}{err}");
    let started = descendants(broker.pid());
    let adapter = adapter_of(&started);
    kill_process(Pid::from_raw(adapter).unwrap(), Signal::KILL).unwrap();
    assert_eq!(Vec::<i32>::new(), wait_until_gone(&[adapter]));

    let (code, out, err) = root.betake(&["get", "url"], &[]);
    assert_eq!(
        (
            1,
            String::new(),
            "not_found: the lab engine has stopped, which closed its tabs; \
             run betake lab open URL for a new lab tab\n"
                .to_owned()
        ),
        (code, out, err)
    );
    assert_eq!(
        Vec::<i32>::new(),
        wait_until_gone(&started),
        "the proxy or the engine outlived the adapter"
    );
    assert_eq!(Vec::<String>::new(), root.cleared());

    let (code, out, err) = root.betake(&["lab", "open", &site], &[]);
    assert_eq!(0, code, "{out}{err}");
    let restarted = descendants(broker.pid());
    assert!(broker.stop().success());
    assert_eq!(Vec::<i32>::new(), wait_until_gone(&restarted));
    assert_eq!(Vec::<String>::new(), root.scratch());
}

fn adapter_of(started: &[i32]) -> i32 {
    started
        .iter()
        .copied()
        .find(|pid| name_of(*pid).contains("betake-chrome-a"))
        .unwrap_or_else(|| panic!("no adapter among {started:?}"))
}

#[test]
fn an_adapter_that_dies_mid_command_stops_the_lab_and_leaves_the_signed_in_browser_alone() {
    if !sandbox_available() {
        return;
    }
    let (root, site) = site_root();
    let mut broker = root.broker(&[]);
    let (code, out, err) = root.betake(&["lab", "open", &site], &[]);
    assert_eq!(0, code, "{out}{err}");
    let started = descendants(broker.pid());
    let slow = format!("{site}{}", SLOW.trim_start_matches('/'));
    let navigating = root.betake_in_background(&["open", &slow]);
    for _ in 0..20 {
        pause();
    }
    kill_process(Pid::from_raw(adapter_of(&started)).unwrap(), Signal::KILL).unwrap();
    let Output {
        status,
        stdout,
        stderr,
    } = navigating.wait_with_output().unwrap();
    assert_eq!(
        (Some(1), String::new(), STOPPED.to_owned()),
        (
            status.code(),
            String::from_utf8(stdout).unwrap(),
            String::from_utf8(stderr).unwrap()
        )
    );
    assert_eq!(
        Vec::<i32>::new(),
        wait_until_gone(&started),
        "the proxy or the engine outlived the adapter"
    );
    assert_eq!(Vec::<String>::new(), root.cleared());
    let (code, out, err) = root.betake(&["logs", "--json"], &[]);
    assert_eq!(0, code, "{err}");
    for signed_in in [
        "\"event_type\":\"browser.",
        "\"event_type\":\"driver.failure\"",
    ] {
        assert!(!out.contains(signed_in), "{signed_in} in {out}");
    }
    assert!(broker.stop().success());
}

#[test]
fn a_live_chrome_lab_tab_loads_loopback_names_chrome_and_lists_a_blocked_embed() {
    #[cfg(target_os = "macos")]
    let Some(chrome) = std::env::var_os("BETAKE_CHROME_FOR_TESTING_DIR") else {
        eprintln!("skipped: set BETAKE_CHROME_FOR_TESTING_DIR to run");
        return;
    };
    #[cfg(not(target_os = "macos"))]
    let (Some("1"), Some(chrome)) = (
        std::env::var(LIVE_VARIABLE).ok().as_deref(),
        std::env::var_os("BETAKE_CHROME_FOR_TESTING_DIR"),
    ) else {
        eprintln!("skipped: set {LIVE_VARIABLE}=1 and BETAKE_CHROME_FOR_TESTING_DIR to run");
        return;
    };
    let root = Root::new();
    root.use_chrome(Path::new(&chrome));
    let site = format!("http://127.0.0.1:{}/", fixture_site());
    let mut broker = root.broker(&[]);
    let (code, out, err) = root.betake(&["lab", "open", &site], &[]);
    let started = descendants(broker.pid());
    assert_eq!(0, code, "{out}{err}");
    let version = out
        .lines()
        .find_map(|line| line.strip_prefix("engine: chrome "))
        .unwrap_or_default()
        .to_owned();
    assert_eq!(
        format!("tab_id: lab-1\nfinal_url: {site}\ntitle: {TITLE}\nengine: chrome {version}\n"),
        out.lines()
            .filter(|line| !line.starts_with("blocked: "))
            .map(|line| format!("{line}\n"))
            .collect::<String>()
    );
    assert!(!version.is_empty(), "{out}");
    let blocked = out
        .lines()
        .find_map(|line| line.strip_prefix("blocked: "))
        .unwrap_or_default();
    assert!(blocked.split(", ").any(|host| host == BLOCKED), "{out}");
    assert!(broker.stop().success());
    assert_eq!(Vec::<i32>::new(), wait_until_gone(&started));
    assert_eq!(Vec::<String>::new(), root.scratch());
}
