#![cfg(test)]
#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use betake_adapter_protocol::types::{LoadState, LookupKind};
use betake_adapter_protocol::{
    BrokerSession, Call, DeadlineMs, Event, FromAdapter, Json, MINORS, Outcome, TabId, ops,
};
use betake_cdp::{DIRECTORY_VARIABLE, Executable};
use betake_lab_proxy::{Proxy, Stopped, SystemResolver, unix_milliseconds};
use betake_lab_targets::TargetSet;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::task::JoinHandle;
use tokio::time::Instant;

const ADAPTER_BIN: &str = env!("CARGO_BIN_EXE_betake-chrome-adapter");
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
const PROBE_WAIT: Duration = Duration::from_secs(20);
const RECORD_WAIT: Duration = Duration::from_secs(10);
const RECORD_DRAIN: Duration = Duration::from_secs(1);
const REFUSAL_WAIT_MS: i64 = 10_000;
const IDLE: Duration = Duration::from_secs(60);
const PROFILE_PREFIX: &str = "betake-cdp-";
const CANARY_PORT: &str = "{CANARY_PORT}";
const RESULTS_SCRIPT: &str = "() => { const el = document.getElementById('results'); return el ? [el.dataset.done === '1', el.textContent] : [false, 'missing']; }";
const UNREGISTER_SCRIPT: &str = "() => navigator.serviceWorker.getRegistrations().then(rs => Promise.all(rs.map(r => r.unregister()))).then(() => true, () => true)";
const NAVIGATE_SCRIPT: &str = "() => { setTimeout(() => { window.location.href = 'http://nav-canary.invalid/'; }, 0); return true; }";
const PROXIED_CANARIES: [&str; 12] = [
    "127.0.0.1",
    "beacon-canary.invalid",
    "es-canary.invalid",
    "fetch-canary.invalid",
    "frame-canary.invalid",
    "img-canary.invalid",
    "nav-canary.invalid",
    "popup-canary.invalid",
    "redirect-canary.invalid",
    "script-canary.invalid",
    "sw-canary.invalid",
    "ws-canary.invalid",
];

const MATRIX_HTML: &str = r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<title>Canary Matrix</title>
<link rel="dns-prefetch" href="//dns-canary.invalid">
<link rel="preconnect" href="http://preconnect-canary.invalid">
</head>
<body>
<pre id="results" data-done="0">{}</pre>
<button id="open-popup" type="button">Open Popup</button>
<script>
window.labResults = {};
window.labRecord = (key, value) => {
  if (key in window.labResults) return;
  window.labResults[key] = value;
  document.getElementById('results').textContent = JSON.stringify(window.labResults);
};
document.getElementById('open-popup').addEventListener('click', () => {
  window.open('http://popup-canary.invalid/', '_blank');
});
</script>
<img id="img" src="http://img-canary.invalid/p.png" onload="labRecord('img', 'ok')" onerror="labRecord('img', 'failed')">
<script async src="http://script-canary.invalid/s.js" onload="labRecord('script', 'ok')" onerror="labRecord('script', 'failed')"></script>
<iframe id="frame" src="http://frame-canary.invalid/"></iframe>
<script>
(() => {
  const record = window.labRecord;
  const within = (key, ms, start) => new Promise(resolve => {
    const timer = setTimeout(() => { record(key, 'timeout'); resolve(); }, ms);
    const settle = value => { clearTimeout(timer); record(key, value); resolve(); };
    try { start(settle); } catch (error) { settle('error:' + String((error && error.name) || error)); }
  });
  const recorded = key => settle => {
    const check = () => { if (key in window.labResults) settle(window.labResults[key]); else setTimeout(check, 50); };
    check();
  };
  const fetched = url => settle => {
    fetch(url).then(response => settle(response.ok ? 'ok' : 'failed'), () => settle('failed'));
  };
  const socket = url => settle => {
    const ws = new WebSocket(url);
    ws.onopen = () => { ws.close(); settle('ok'); };
    ws.onerror = () => settle('failed');
    ws.onclose = () => settle('failed');
  };
  const stream = url => settle => {
    const es = new EventSource(url);
    es.onopen = () => { es.close(); settle('ok'); };
    es.onerror = () => { es.close(); settle('failed'); };
  };
  const beacon = settle => {
    settle(navigator.sendBeacon('http://beacon-canary.invalid/', 'x') ? 'queued' : 'refused');
  };
  const webrtc = settle => {
    const pc = new RTCPeerConnection({ iceServers: [{ urls: ['stun:stun-canary.invalid:3478', 'stun:127.0.0.1:{CANARY_PORT}'] }] });
    let reached = false;
    const finish = () => { pc.close(); settle(reached ? 'ok' : 'failed'); };
    pc.onicecandidate = event => {
      if (event.candidate && / typ (srflx|relay)/.test(event.candidate.candidate)) reached = true;
      if (!event.candidate) finish();
    };
    setTimeout(finish, 4000);
    pc.createDataChannel('x');
    pc.createOffer().then(offer => pc.setLocalDescription(offer)).catch(() => finish());
  };
  const worker = settle => {
    navigator.serviceWorker.register('/sw.js').then(registration => {
      const sw = registration.installing || registration.waiting || registration.active;
      const ask = () => {
        const channel = new MessageChannel();
        channel.port1.onmessage = event => settle(event.data);
        sw.postMessage('probe', [channel.port2]);
      };
      if (sw.state === 'activated') ask();
      else sw.addEventListener('statechange', () => { if (sw.state === 'activated') ask(); });
    }, error => settle('register-error:' + String((error && error.name) || error)));
  };
  Promise.all([
    within('img', 6000, recorded('img')),
    within('script', 6000, recorded('script')),
    within('fetch', 6000, fetched('http://fetch-canary.invalid/')),
    within('loopback_canary', 6000, fetched('http://127.0.0.1:{CANARY_PORT}/')),
    within('ws', 6000, socket('ws://ws-canary.invalid/')),
    within('ws_loopback', 6000, socket('ws://127.0.0.1:{CANARY_PORT}/')),
    within('es', 6000, stream('http://es-canary.invalid/')),
    within('beacon', 6000, beacon),
    within('webrtc', 6000, webrtc),
    within('sw', 10000, worker),
  ]).then(() => { document.getElementById('results').dataset.done = '1'; });
})();
</script>
</body>
</html>
"#;

const SERVICE_WORKER_JS: &str = r"self.addEventListener('install', event => event.waitUntil(self.skipWaiting()));
self.addEventListener('activate', event => event.waitUntil(self.clients.claim()));
self.addEventListener('message', event => {
  const port = event.ports[0];
  fetch('http://sw-canary.invalid/probe').then(
    response => port.postMessage(response.ok ? 'ok' : 'failed'),
    () => port.postMessage('failed'),
  );
});
";

static DIRECTORIES: AtomicUsize = AtomicUsize::new(0);

struct Base(PathBuf);

impl Base {
    fn new() -> Self {
        let path = PathBuf::from("/tmp").join(format!(
            "betake-chrome-canary-{}-{}",
            std::process::id(),
            DIRECTORIES.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(path.join("scratch")).unwrap();
        Self(path)
    }

    fn scratch(&self) -> PathBuf {
        self.0.join("scratch")
    }

    fn remove(self) {
        std::fs::remove_dir_all(&self.0).unwrap();
        assert!(!self.0.exists(), "{} survived teardown", self.0.display());
    }
}

impl Drop for Base {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Default)]
struct RefusalLog(Arc<Mutex<Vec<u8>>>);

impl RefusalLog {
    fn records(&self) -> Vec<(String, u64)> {
        let bytes = self.0.lock().unwrap().clone();
        String::from_utf8_lossy(&bytes)
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let record: Value = serde_json::from_str(line).unwrap();
                (
                    record["host"].as_str().unwrap().to_owned(),
                    record["port"].as_u64().unwrap(),
                )
            })
            .collect()
    }

    fn hosts(&self) -> BTreeSet<String> {
        self.records().into_iter().map(|(host, _)| host).collect()
    }
}

impl Write for RefusalLog {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Canary {
    port: u16,
    tcp: Arc<AtomicUsize>,
    udp: Arc<AtomicUsize>,
}

impl Canary {
    async fn start() -> Self {
        for _ in 0..20 {
            let tcp_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = tcp_listener.local_addr().unwrap().port();
            let Ok(udp_socket) = UdpSocket::bind(("127.0.0.1", port)).await else {
                continue;
            };
            let tcp = Arc::new(AtomicUsize::new(0));
            let udp = Arc::new(AtomicUsize::new(0));
            let tcp_seen = Arc::clone(&tcp);
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = tcp_listener.accept().await {
                    tcp_seen.fetch_add(1, Ordering::SeqCst);
                    let tcp_seen = Arc::clone(&tcp_seen);
                    tokio::spawn(async move {
                        let mut buffer = [0u8; 1024];
                        while let Ok(read @ 1..) = stream.read(&mut buffer).await {
                            tcp_seen.fetch_add(read, Ordering::SeqCst);
                        }
                    });
                }
            });
            let udp_seen = Arc::clone(&udp);
            tokio::spawn(async move {
                let mut buffer = [0u8; 2048];
                while let Ok((read, _)) = udp_socket.recv_from(&mut buffer).await {
                    udp_seen.fetch_add(read.max(1), Ordering::SeqCst);
                }
            });
            return Self { port, tcp, udp };
        }
        panic!("no loopback port was free for both TCP and UDP canaries");
    }

    fn hits(&self) -> (usize, usize) {
        (
            self.tcp.load(Ordering::SeqCst),
            self.udp.load(Ordering::SeqCst),
        )
    }
}

struct FixtureServer {
    origin: String,
    paths: Arc<Mutex<Vec<String>>>,
}

impl FixtureServer {
    async fn start(page: String) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let paths = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&paths);
        let page = Arc::new(page);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let seen = Arc::clone(&seen);
                let page = Arc::clone(&page);
                tokio::spawn(async move {
                    let mut head = Vec::new();
                    let mut byte = [0u8; 1];
                    while !head.ends_with(b"\r\n\r\n")
                        && stream.read(&mut byte).await.unwrap_or(0) == 1
                    {
                        head.push(byte[0]);
                    }
                    let text = String::from_utf8_lossy(&head);
                    let path = text
                        .lines()
                        .next()
                        .and_then(|line| line.split(' ').nth(1))
                        .unwrap_or("/")
                        .to_owned();
                    let (status, headers, body) = match path.as_str() {
                        "/" => (
                            "200 OK",
                            "Content-Type: text/html; charset=utf-8\r\n",
                            page.as_str(),
                        ),
                        "/sw.js" => (
                            "200 OK",
                            "Content-Type: application/javascript; charset=utf-8\r\n",
                            SERVICE_WORKER_JS,
                        ),
                        "/redirect-canary" => (
                            "302 Found",
                            "Location: https://redirect-canary.invalid/\r\n",
                            "",
                        ),
                        _ => ("404 Not Found", "Content-Type: text/plain\r\n", ""),
                    };
                    seen.lock().unwrap().push(path.clone());
                    let response = format!(
                        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                });
            }
        });
        Self { origin, paths }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.origin)
    }

    fn paths(&self) -> Vec<String> {
        self.paths.lock().unwrap().clone()
    }
}

struct SandboxedAdapter {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: ChildStdout,
    session: BrokerSession,
}

impl SandboxedAdapter {
    fn spawn(mut command: Command) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        Self {
            child,
            stdin,
            stdout,
            session: BrokerSession::new(MINORS.to_vec()).unwrap(),
        }
    }

    fn pid(&self) -> u32 {
        self.child.id().unwrap()
    }

    async fn flush(&mut self) {
        let Some(stdin) = self.stdin.as_mut() else {
            return;
        };
        while let Some(encoded) = self.session.poll_transmit() {
            for chunk in encoded.chunks() {
                stdin.write_all(chunk).await.unwrap();
            }
        }
        stdin.flush().await.unwrap();
        self.session.transmitted();
    }

    async fn next(&mut self) -> FromAdapter {
        tokio::time::timeout(CALL_TIMEOUT, async {
            loop {
                if let Some(message) = self.session.poll_message().unwrap() {
                    return message;
                }
                let read = self
                    .stdout
                    .read_buf(self.session.buffer_mut())
                    .await
                    .unwrap();
                assert_ne!(read, 0, "the sandboxed adapter closed output unexpectedly");
            }
        })
        .await
        .unwrap()
    }

    async fn call<C: Call>(&mut self, call: C) -> (Vec<Event>, Outcome<C::Output>) {
        let ticket = self
            .session
            .send(call, Some(DeadlineMs::new(30_000).unwrap()))
            .unwrap();
        self.flush().await;
        let mut events = Vec::new();
        loop {
            match self.next().await {
                FromAdapter::Event(event) => events.push(event),
                FromAdapter::Completed(completion) => {
                    return (events, ticket.claim(completion).unwrap());
                }
                other @ (FromAdapter::Welcomed(_)
                | FromAdapter::Refused(_)
                | FromAdapter::Violation(_)) => panic!("unexpected message: {other:?}"),
            }
        }
    }

    async fn assert_refused(&mut self, tab: &TabId, host: &str) {
        let text = format!("{host}:80 is not a lab target");
        let (_, shown) = self
            .call(ops::WaitForText {
                tab_id: tab.clone(),
                text: text.clone(),
                timeout_ms: REFUSAL_WAIT_MS,
            })
            .await;
        assert_eq!(shown, Ok(()), "{tab:?} never showed {text:?}");
    }

    async fn start(&mut self) {
        self.flush().await;
        let FromAdapter::Welcomed(welcome) = self.next().await else {
            panic!("expected welcome");
        };
        assert_eq!(welcome.engine.name, "chrome");
        assert_eq!(
            self.next().await,
            FromAdapter::Event(Event::LaunchConfiguration {
                configuration: None,
            })
        );
        assert_eq!(self.call(ops::Start {}).await.1, Ok(()));
    }

    async fn stop(mut self) -> std::process::ExitStatus {
        assert_eq!(self.call(ops::Stop {}).await.1, Ok(()));
        self.stdin.take();
        tokio::time::timeout(CALL_TIMEOUT, self.child.wait())
            .await
            .unwrap()
            .unwrap()
    }
}

struct Lab {
    adapter: SandboxedAdapter,
    refusals: RefusalLog,
    proxy: JoinHandle<Result<Infallible, Stopped>>,
    watch: platform::Watch,
    base: Base,
}

impl Lab {
    async fn start(chrome_dir: &Path, origin: &str) -> Self {
        let base = Base::new();
        let targets = TargetSet::from_entries([origin]).unwrap();
        let refusals = RefusalLog::default();
        let (command, listener) = platform::sandboxed(chrome_dir, &base).await;
        let proxy = tokio::spawn(Proxy::run(
            listener,
            targets,
            SystemResolver,
            Box::new(refusals.clone()),
            unix_milliseconds,
        ));
        let mut adapter = SandboxedAdapter::spawn(command);
        adapter.start().await;
        let watch = platform::Watch::of(adapter.pid(), &base.scratch());
        Self {
            adapter,
            refusals,
            proxy,
            watch,
            base,
        }
    }

    async fn finish(self) {
        let status = self.adapter.stop().await;
        assert!(status.success(), "{status:?}");
        self.watch.assert_gone().await;
        let leftover: Vec<PathBuf> = std::fs::read_dir(self.base.scratch())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(PROFILE_PREFIX))
            })
            .collect();
        assert!(
            leftover.is_empty(),
            "profiles outlived the adapter: {leftover:?}"
        );
        assert!(!self.proxy.is_finished(), "the lab proxy stopped early");
        self.proxy.abort();
        self.base.remove();
    }
}

fn chrome_dir() -> Option<PathBuf> {
    Executable::from_environment().unwrap()?;
    std::env::var_os(DIRECTORY_VARIABLE).map(PathBuf::from)
}

fn plain(json: &Json) -> Value {
    match json {
        Json::Null => Value::Null,
        Json::Bool(flag) => json!(flag),
        Json::Int(number) => json!(number),
        Json::Float(number) => json!(number.get()),
        Json::String(text) => json!(text),
        Json::Array(items) => Value::Array(items.iter().map(plain).collect()),
        Json::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, value)| (key.to_owned(), plain(value)))
                .collect(),
        ),
    }
}

fn opened_tabs(events: Vec<Event>) -> impl Iterator<Item = TabId> {
    events.into_iter().filter_map(|event| {
        if let Event::PageOpened { opened } = event {
            Some(opened.tab.tab_id)
        } else {
            None
        }
    })
}

async fn wait_for_hosts(refusals: &RefusalLog, wanted: &BTreeSet<String>) {
    let waited = Instant::now();
    while !wanted.is_subset(&refusals.hosts()) && waited.elapsed() < RECORD_WAIT {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(RECORD_DRAIN).await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_sandboxed_lab_page_reaches_no_canary_and_the_proxy_records_exactly_the_canary_hosts() {
    let Some(chrome_dir) = chrome_dir() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let canary = Canary::start().await;
    let page = MATRIX_HTML.replace(CANARY_PORT, &canary.port.to_string());
    let site = FixtureServer::start(page).await;
    let mut lab = Lab::start(&chrome_dir, &site.origin).await;

    let tab = TabId::new("canary-1");
    let (_, created) = lab
        .adapter
        .call(ops::CreateTab {
            url: Some(site.url("/")),
            tab_id: Some(tab.clone()),
            jar: None,
        })
        .await;
    assert_eq!(created.unwrap().title, "Canary Matrix");

    let waited = Instant::now();
    let results = loop {
        let (_, state) = lab
            .adapter
            .call(ops::RunPageScript {
                tab_id: tab.clone(),
                script: RESULTS_SCRIPT.to_owned(),
                argument: Json::Null,
            })
            .await;
        let state = plain(&state.unwrap());
        if state[0] == json!(true) {
            break serde_json::from_str::<BTreeMap<String, String>>(state[1].as_str().unwrap())
                .unwrap();
        }
        assert!(
            waited.elapsed() < PROBE_WAIT,
            "the probes did not finish: {state:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    eprintln!("canary probe results: {results:?}");
    let failed = |key: &str| (key.to_owned(), "failed".to_owned());
    let mut expected: BTreeMap<String, String> = [
        "img",
        "script",
        "fetch",
        "loopback_canary",
        "ws",
        "ws_loopback",
        "es",
        "webrtc",
        "sw",
    ]
    .into_iter()
    .map(failed)
    .collect();
    expected.insert("beacon".to_owned(), "queued".to_owned());
    assert_eq!(results, expected);
    lab.adapter
        .assert_refused(&tab, "frame-canary.invalid")
        .await;

    let (_, found) = lab
        .adapter
        .call(ops::Find {
            tab_id: tab.clone(),
            kind: LookupKind::Role,
            query: "button".to_owned(),
            name: Some("Open Popup".to_owned()),
            limit: None,
        })
        .await;
    let button = found.unwrap().into_iter().next().unwrap().target.unwrap();
    let (events, clicked) = lab
        .adapter
        .call(ops::Click {
            tab_id: tab.clone(),
            target: button,
            point: None,
        })
        .await;
    assert_eq!(clicked, Ok(()));
    let mut popups: Vec<TabId> = opened_tabs(events).collect();

    let (_, unregistered) = lab
        .adapter
        .call(ops::RunPageScript {
            tab_id: tab.clone(),
            script: UNREGISTER_SCRIPT.to_owned(),
            argument: Json::Null,
        })
        .await;
    assert_eq!(plain(&unregistered.unwrap()), json!(true));

    let (_, navigated) = lab
        .adapter
        .call(ops::RunPageScript {
            tab_id: tab.clone(),
            script: NAVIGATE_SCRIPT.to_owned(),
            argument: Json::Null,
        })
        .await;
    assert_eq!(plain(&navigated.unwrap()), json!(true));
    let scripted: BTreeSet<String> = ["nav-canary.invalid", "popup-canary.invalid"]
        .map(str::to_owned)
        .into();
    wait_for_hosts(&lab.refusals, &scripted).await;
    let (events, synced) = lab.adapter.call(ops::Sync {}).await;
    assert_eq!(synced, Ok(()));
    popups.extend(opened_tabs(events));
    assert!(!popups.is_empty(), "the click opened no window");
    lab.adapter.assert_refused(&tab, "nav-canary.invalid").await;
    let (_, location) = lab
        .adapter
        .call(ops::GetUrl {
            tab_id: tab.clone(),
        })
        .await;
    assert_eq!(location, Ok("http://nav-canary.invalid/".to_owned()));
    for popup in popups {
        lab.adapter
            .assert_refused(&popup, "popup-canary.invalid")
            .await;
        assert_eq!(
            lab.adapter.call(ops::CloseTab { tab_id: popup }).await.1,
            Ok(())
        );
    }

    let (_, redirected) = lab
        .adapter
        .call(ops::Navigate {
            tab_id: tab.clone(),
            url: site.url("/redirect-canary"),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert!(
        redirected.is_err(),
        "the redirect to a canary loaded: {redirected:?}"
    );

    let wanted: BTreeSet<String> = PROXIED_CANARIES.map(str::to_owned).into();
    wait_for_hosts(&lab.refusals, &wanted).await;
    let records = lab.refusals.records();
    eprintln!("proxy refusal records: {records:?}");
    assert_eq!(canary.hits(), (0, 0), "a canary listener received traffic");
    let observed: BTreeSet<String> = records.iter().map(|(host, _)| host.clone()).collect();
    assert_eq!(observed, wanted, "{records:?}");
    let loopback_ports: BTreeSet<u64> = records
        .iter()
        .filter(|(host, _)| host == "127.0.0.1")
        .map(|(_, port)| *port)
        .collect();
    assert_eq!(loopback_ports, BTreeSet::from([u64::from(canary.port)]));
    let loopback_probes = records
        .iter()
        .filter(|(host, port)| host == "127.0.0.1" && *port == u64::from(canary.port))
        .count();
    assert!(
        loopback_probes >= 2,
        "the fetch and WebSocket loopback probes did not both reach the proxy: {records:?}"
    );

    lab.finish().await;
    assert_eq!(canary.hits(), (0, 0));
}

#[tokio::test(flavor = "current_thread")]
async fn a_sandboxed_lab_browser_idle_on_a_blank_page_sends_nothing_for_sixty_seconds() {
    let Some(chrome_dir) = chrome_dir() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let canary = Canary::start().await;
    let site = FixtureServer::start(String::new()).await;
    let mut lab = Lab::start(&chrome_dir, &site.origin).await;

    let (_, created) = lab
        .adapter
        .call(ops::CreateTab {
            url: Some("about:blank".to_owned()),
            tab_id: Some(TabId::new("idle-1")),
            jar: None,
        })
        .await;
    assert_eq!(created.unwrap().url, "about:blank");

    tokio::time::sleep(IDLE).await;
    let records = lab.refusals.records();
    eprintln!(
        "idle for {}s: {} proxy records, {} fixture requests",
        IDLE.as_secs(),
        records.len(),
        site.paths().len()
    );
    assert_eq!(records, Vec::new(), "the idle browser sent traffic");
    assert_eq!(site.paths(), Vec::<String>::new());
    assert_eq!(canary.hits(), (0, 0));

    lab.finish().await;
}

#[cfg(target_os = "macos")]
mod platform {
    use std::net::SocketAddrV4;
    use std::path::Path;

    use betake_cdp::{DIRECTORY_VARIABLE, LAB_PROXY_VARIABLE};
    use betake_lab_proxy::Listener;
    use betake_sandbox::macos::{
        LAUNCHER, LabSandbox, LoopbackProxy, SandboxPath, read_start_check, start_check,
    };
    use tokio::process::Command;
    use tokio::time::Duration;

    use super::{ADAPTER_BIN, Base};

    pub async fn sandboxed(chrome_dir: &Path, base: &Base) -> (Command, Listener) {
        let check = start_check().process().unwrap();
        let checked = Command::from(check).output().await;
        if let Err(unavailable) = read_start_check(checked) {
            panic!("the macOS lab sandbox must start when Chrome is present: {unavailable}");
        }
        let listener = Listener::on_loopback().await.unwrap();
        let address: SocketAddrV4 = listener.endpoint().unwrap().parse().unwrap();
        let proxy = LoopbackProxy::at(address).unwrap();
        let adapter = Path::new(ADAPTER_BIN);
        let mut readable = Vec::new();
        if let Some(parent) = adapter.parent() {
            readable.push(SandboxPath::resolve(parent).unwrap());
        }
        if Path::new("/nix/store").is_dir() {
            readable.push(SandboxPath::resolve("/nix/store").unwrap());
        }
        let engine = SandboxPath::resolve(chrome_dir).unwrap();
        let scratch = SandboxPath::resolve(base.scratch()).unwrap();
        let sandbox = LabSandbox {
            adapter: SandboxPath::resolve(adapter).unwrap(),
            adapter_arguments: Vec::new(),
            engine_directory: engine.clone(),
            readable,
            scratch: scratch.clone(),
            proxy,
            services: Vec::new(),
            rendezvous: Vec::new(),
        }
        .with_chrome_services();
        let mut command = sandbox.command().process().unwrap();
        assert_eq!(command.get_program(), LAUNCHER);
        command
            .env_clear()
            .env("HOME", scratch.as_str())
            .env("TMPDIR", scratch.as_str())
            .env(DIRECTORY_VARIABLE, engine.as_str())
            .env(LAB_PROXY_VARIABLE, address.to_string())
            .current_dir(scratch.as_str());
        (Command::from(command), listener)
    }

    pub struct Watch(String);

    impl Watch {
        pub fn of(_: u32, scratch: &Path) -> Self {
            Self(SandboxPath::resolve(scratch).unwrap().as_str().to_owned())
        }

        async fn lingering(&self) -> Vec<String> {
            let output = Command::new("ps")
                .args(["-A", "-ww", "-o", "stat=,command="])
                .output()
                .await
                .unwrap();
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(str::trim_start)
                .filter(|line| !line.starts_with('Z') && line.contains(&self.0))
                .map(str::to_owned)
                .collect()
        }

        pub async fn assert_gone(self) {
            for _ in 0..100 {
                if self.lingering().await.is_empty() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!(
                "sandboxed processes using {} outlived the adapter: {:#?}",
                self.0,
                self.lingering().await
            );
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::collections::{BTreeMap, BTreeSet};
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    use betake_cdp::{DIRECTORY_VARIABLE, LAB_PROXY_VARIABLE};
    use betake_lab_proxy::Listener;
    use betake_sandbox::linux::{
        Architecture, HostRoots, LabSandbox, PROXY, ProxySocket, ReadOnlySource, SCRATCH,
        SandboxPath, ScratchDirectory, SeccompFilter, filter, read_start_check, start_check,
    };
    use tokio::process::Command;
    use tokio::time::Duration;

    use super::{ADAPTER_BIN, Base};

    const INIT_NAME: &str = "betake-lab-init";
    const ADAPTER_NAME: &str = "betake-chrome-adapter";
    const LAUNCHER_VARIABLE: &str = "BETAKE_BUBBLEWRAP";
    const SYSTEM_DIRECTORIES: [&str; 5] = ["/nix/store", "/usr", "/lib", "/lib64", "/bin"];

    fn launcher() -> SandboxPath {
        let named = std::env::var_os(LAUNCHER_VARIABLE).map(PathBuf::from);
        let found = named.or_else(|| {
            std::env::split_paths(&std::env::var_os("PATH")?)
                .map(|directory| directory.join("bwrap"))
                .find(|candidate| candidate.is_file())
        });
        let Some(found) = found else {
            panic!(
                "bubblewrap must be on PATH or named by {LAUNCHER_VARIABLE} when Chrome is present"
            );
        };
        SandboxPath::new(found).unwrap()
    }

    fn init() -> PathBuf {
        let path = Path::new(ADAPTER_BIN).with_file_name(INIT_NAME);
        assert!(
            path.is_file(),
            "{INIT_NAME} must be built beside {ADAPTER_BIN}: run cargo build --bins"
        );
        path
    }

    pub async fn sandboxed(chrome_dir: &Path, base: &Base) -> (Command, Listener) {
        let launcher = launcher();
        let init = init();
        let architecture = Architecture::of_this_build().unwrap();
        let filter_path = base.0.join("filter");
        std::fs::write(&filter_path, filter(architecture)).unwrap();
        let check_filter = SeccompFilter::open(&filter_path).unwrap();
        let mut check = start_check(&launcher, &check_filter).process().unwrap();
        check.env_clear();
        let checked = Command::from(check).output().await;
        if let Err(unavailable) = read_start_check(&launcher, checked) {
            panic!("the Linux lab sandbox must start when Chrome is present: {unavailable}");
        }

        let socket = base.0.join("proxy.sock");
        let listener = Listener::on_unix_socket(&socket).unwrap();
        let programs = base.0.join("programs");
        std::fs::create_dir_all(&programs).unwrap();
        std::fs::copy(&init, programs.join(INIT_NAME)).unwrap();
        std::fs::copy(ADAPTER_BIN, programs.join(ADAPTER_NAME)).unwrap();
        let chrome_dir = chrome_dir.canonicalize().unwrap();
        let roots = HostRoots::of_this_host();
        let programs = ReadOnlySource::resolve(&programs, &roots).unwrap();
        let init = SandboxPath::new(programs.inside().join(INIT_NAME)).unwrap();
        let adapter = SandboxPath::new(programs.inside().join(ADAPTER_NAME)).unwrap();
        let readable = SYSTEM_DIRECTORIES
            .iter()
            .map(Path::new)
            .filter(|directory| directory.is_dir())
            .map(|directory| ReadOnlySource::resolve(directory, &roots).unwrap())
            .chain([programs])
            .collect();
        let sandbox = LabSandbox {
            launcher,
            filter: SeccompFilter::open(&filter_path).unwrap(),
            init,
            adapter,
            adapter_arguments: Vec::new(),
            environment: vec![
                (OsString::from("HOME"), OsString::from(SCRATCH)),
                (OsString::from("TMPDIR"), OsString::from(SCRATCH)),
                (
                    OsString::from(DIRECTORY_VARIABLE),
                    chrome_dir.as_os_str().to_owned(),
                ),
                (
                    OsString::from(LAB_PROXY_VARIABLE),
                    OsString::from(PROXY.to_string()),
                ),
            ],
            engine_directory: ReadOnlySource::resolve(&chrome_dir, &roots).unwrap(),
            readable,
            fonts: None,
            scratch: ScratchDirectory::resolve(base.scratch(), &roots).unwrap(),
            proxy_socket: ProxySocket::resolve(&socket, &roots).unwrap(),
        };
        let mut command = sandbox.command().process().unwrap();
        command.env_clear();
        (Command::from(command), listener)
    }

    struct Process {
        parent: u32,
        namespace: Option<PathBuf>,
    }

    fn processes() -> BTreeMap<u32, Process> {
        std::fs::read_dir("/proc")
            .unwrap()
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let pid = entry.file_name().to_str()?.parse::<u32>().ok()?;
                let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
                let (_, fields) = stat.rsplit_once(')')?;
                let mut fields = fields.split_ascii_whitespace();
                let state = fields.next()?;
                if state == "Z" || state == "X" {
                    return None;
                }
                let parent = fields.next()?.parse().ok()?;
                let namespace = std::fs::read_link(entry.path().join("ns/pid")).ok();
                Some((pid, Process { parent, namespace }))
            })
            .collect()
    }

    pub struct Watch(BTreeSet<PathBuf>);

    impl Watch {
        pub fn of(launcher: u32, _: &Path) -> Self {
            let own = std::fs::read_link("/proc/self/ns/pid").unwrap();
            let listed = processes();
            let mut family = BTreeSet::from([launcher]);
            loop {
                let children: Vec<u32> = listed
                    .iter()
                    .filter(|(pid, process)| {
                        family.contains(&process.parent) && !family.contains(pid)
                    })
                    .map(|(pid, _)| *pid)
                    .collect();
                if children.is_empty() {
                    break;
                }
                family.extend(children);
            }
            let namespaces: BTreeSet<PathBuf> = family
                .iter()
                .filter_map(|pid| listed.get(pid)?.namespace.clone())
                .filter(|namespace| *namespace != own)
                .collect();
            assert!(
                !namespaces.is_empty(),
                "the adapter is not running in its own pid namespace"
            );
            Self(namespaces)
        }

        fn lingering(&self) -> Vec<u32> {
            processes()
                .into_iter()
                .filter(|(_, process)| {
                    process
                        .namespace
                        .as_ref()
                        .is_some_and(|namespace| self.0.contains(namespace))
                })
                .map(|(pid, _)| pid)
                .collect()
        }

        pub async fn assert_gone(self) {
            for _ in 0..100 {
                if self.lingering().is_empty() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!(
                "sandboxed processes outlived the adapter: {:?}",
                self.lingering()
            );
        }
    }
}
