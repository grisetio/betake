#![cfg(test)]
#![cfg(target_os = "macos")]

use std::collections::HashSet;
use std::io::{self, Write};
use std::net::SocketAddrV4;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use betake_adapter_protocol::types::LoadState;
use betake_adapter_protocol::{
    BrokerSession, Call, DeadlineMs, Event, FromAdapter, MINORS, Outcome, TabId, ops,
};
use betake_cdp::{DIRECTORY_VARIABLE, Executable, LAB_PROXY_VARIABLE};
use betake_image::decode_rgb;
use betake_lab_proxy::{Listener, Proxy, SystemResolver, unix_milliseconds};
use betake_lab_targets::TargetSet;
use betake_sandbox::macos::{LabSandbox, LoopbackProxy, SandboxPath};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

const CALL_TIMEOUT: Duration = Duration::from_secs(30);
const FIXTURE_HTML: &str = r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<title>Lab Sandbox Fixture</title>
<style>
  body { margin: 0; background: #1e3a8a; color: #f8fafc; font-family: -apple-system, sans-serif; padding: 32px; }
  .box { width: 240px; height: 120px; background: #ef4444; border: 8px solid #22c55e; display: flex; align-items: center; justify-content: center; font-size: 28px; font-weight: bold; }
</style>
</head>
<body>
  <h1>Lab Sandbox Check</h1>
  <div class="box">OK 661</div>
</body>
</html>
"#;

const BLOCKED_HTML: &str = r#"<!doctype html>
<html>
<head><meta charset="utf-8"><title>Blocked Embed</title></head>
<body><img src="http://blocked.example/pixel.png" alt="blocked"></body>
</html>
"#;

static DIRECTORIES: AtomicUsize = AtomicUsize::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "betake-chrome-sandbox-{}-{}",
            std::process::id(),
            DIRECTORIES.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Default)]
struct RefusalLog(Arc<Mutex<Vec<u8>>>);

impl RefusalLog {
    fn lines(&self) -> Vec<serde_json::Value> {
        let bytes = self.0.lock().unwrap().clone();
        String::from_utf8_lossy(&bytes)
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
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

struct FixtureServer {
    origin: String,
    paths: Arc<Mutex<Vec<String>>>,
}

impl FixtureServer {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let paths = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&paths);
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let seen = Arc::clone(&seen);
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
                    let (status, content_type, body) = match path.as_str() {
                        "/" => ("200 OK", "text/html; charset=utf-8", FIXTURE_HTML),
                        "/blocked" => ("200 OK", "text/html; charset=utf-8", BLOCKED_HTML),
                        _ => ("404 Not Found", "text/plain", ""),
                    };
                    seen.lock().unwrap().push(path);
                    let response = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                });
            }
        });
        Self { origin, paths }
    }
}

struct SandboxedAdapter {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: ChildStdout,
    session: BrokerSession,
}

impl SandboxedAdapter {
    fn spawn(chrome_dir: &Path, scratch: &Path, proxy: LoopbackProxy) -> Self {
        let adapter_path = Path::new(env!("CARGO_BIN_EXE_betake-chrome-adapter"));
        let mut readable = Vec::new();
        if let Some(parent) = adapter_path.parent() {
            readable.push(SandboxPath::resolve(parent).unwrap());
        }
        let nix_store = Path::new("/nix/store");
        if nix_store.is_dir() {
            readable.push(SandboxPath::resolve(nix_store).unwrap());
        }
        let resolved_chrome = SandboxPath::resolve(chrome_dir).unwrap();
        let resolved_scratch = SandboxPath::resolve(scratch).unwrap();
        let sandbox = LabSandbox {
            adapter: SandboxPath::resolve(adapter_path).unwrap(),
            adapter_arguments: Vec::new(),
            engine_directory: resolved_chrome.clone(),
            readable,
            scratch: resolved_scratch.clone(),
            proxy,
            services: Vec::new(),
            rendezvous: Vec::new(),
        }
        .with_chrome_services();

        let boxed = sandbox.command();
        let mut child = Command::new(boxed.program())
            .args(boxed.arguments())
            .env_clear()
            .env("HOME", resolved_scratch.as_str())
            .env("TMPDIR", resolved_scratch.as_str())
            .env(DIRECTORY_VARIABLE, resolved_chrome.as_str())
            .env(LAB_PROXY_VARIABLE, proxy.address().to_string())
            .current_dir(resolved_scratch.as_str())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let session = BrokerSession::new(MINORS.to_vec()).unwrap();
        Self {
            child,
            stdin,
            stdout,
            session,
        }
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

    async fn connect(&mut self) -> FromAdapter {
        self.flush().await;
        self.next().await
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

    async fn wait_exit(mut self) -> std::process::ExitStatus {
        self.stdin.take();
        tokio::time::timeout(CALL_TIMEOUT, self.child.wait())
            .await
            .unwrap()
            .unwrap()
    }
}

async fn assert_no_process_using(scratch: &Path) {
    let resolved = SandboxPath::resolve(scratch).unwrap();
    let marker = resolved.as_str();
    for _ in 0..100 {
        let output = Command::new("ps")
            .args(["-A", "-ww", "-o", "stat=,command="])
            .output()
            .await
            .unwrap();
        let lingering: Vec<String> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::trim_start)
            .filter(|line| !line.starts_with('Z') && line.contains(marker))
            .map(str::to_owned)
            .collect();
        if lingering.is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("sandboxed browser processes using {marker} outlived the adapter");
}

fn pixel(image: &betake_image::RgbBuffer, x: u32, y: u32) -> (u8, u8, u8) {
    let offset = ((y * image.width + x) * 3) as usize;
    (
        image.data[offset],
        image.data[offset + 1],
        image.data[offset + 2],
    )
}

#[tokio::test(flavor = "current_thread")]
async fn chrome_loads_a_loopback_fixture_and_captures_non_blank_pixels_inside_macos_seatbelt() {
    let Some(_) = Executable::from_environment().unwrap() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let chrome_dir = PathBuf::from(std::env::var_os(DIRECTORY_VARIABLE).unwrap());
    let scratch = Scratch::new();
    let site = FixtureServer::start().await;

    let listener = Listener::on_loopback().await.unwrap();
    let proxy_addr: SocketAddrV4 = listener.endpoint().unwrap().parse().unwrap();
    let proxy = LoopbackProxy::at(proxy_addr).unwrap();
    let targets = TargetSet::from_entries([site.origin.as_str()]).unwrap();
    let refusals = RefusalLog::default();
    let proxy_task = tokio::spawn(Proxy::run(
        listener,
        targets,
        SystemResolver,
        Box::new(refusals.clone()),
        unix_milliseconds,
    ));

    let mut adapter = SandboxedAdapter::spawn(&chrome_dir, &scratch.0, proxy);
    let FromAdapter::Welcomed(welcome) = adapter.connect().await else {
        panic!("expected welcome");
    };
    assert_eq!(welcome.engine.name, "chrome");
    assert_eq!(
        adapter.next().await,
        FromAdapter::Event(Event::LaunchConfiguration {
            configuration: None,
        })
    );

    let (_, started) = adapter.call(ops::Start {}).await;
    assert_eq!(started, Ok(()));

    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(
        refusals.lines(),
        Vec::<serde_json::Value>::new(),
        "background traffic reached the proxy during quiet startup"
    );

    let tab = TabId::new("lab-1");
    let (_, created) = adapter
        .call(ops::CreateTab {
            url: Some(format!("{}/", site.origin)),
            tab_id: Some(tab.clone()),
            jar: None,
        })
        .await;
    let created = created.unwrap();
    assert_eq!(created.title, "Lab Sandbox Fixture");
    assert!(site.paths.lock().unwrap().iter().any(|path| path == "/"));

    let (_, view) = adapter
        .call(ops::CaptureView {
            tab_id: tab.clone(),
            target: None,
            marks: Vec::new(),
            media: Vec::new(),
            region: None,
            redact_targets: Vec::new(),
        })
        .await;
    let view = view.unwrap();
    let image = decode_rgb(view.png.as_ref()).unwrap();
    assert!(image.width >= 300 && image.height >= 200);
    let unique: HashSet<(u8, u8, u8)> = image
        .data
        .chunks_exact(3)
        .map(|rgb| (rgb[0], rgb[1], rgb[2]))
        .collect();
    assert!(
        unique.len() > 10,
        "screenshot appears blank ({} unique colours)",
        unique.len()
    );
    assert_eq!(pixel(&image, 10, 10), (30, 58, 138));
    assert!(
        unique.contains(&(239, 68, 68)) && unique.contains(&(34, 197, 94)),
        "expected red box and green border colours in rendered pixels"
    );
    assert_eq!(refusals.lines(), Vec::<serde_json::Value>::new());

    let (_, blocked_nav) = adapter
        .call(ops::Navigate {
            tab_id: tab.clone(),
            url: format!("{}/blocked", site.origin),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert_eq!(blocked_nav.unwrap().title, "Blocked Embed");
    let (_, settled) = adapter
        .call(ops::Settle {
            tab_id: tab,
            include_frames: false,
            quiet_ms: 50,
            timeout_ms: 5_000,
        })
        .await;
    assert_eq!(settled, Ok(()));
    let recorded = refusals.lines();
    assert!(
        recorded
            .iter()
            .any(|entry| entry["host"] == "blocked.example" && entry["port"] == 80),
        "expected blocked.example:80 in proxy refusals, got {recorded:?}"
    );

    assert_eq!(adapter.call(ops::Stop {}).await.1, Ok(()));
    let status = adapter.wait_exit().await;
    assert!(status.success(), "{status:?}");
    assert_no_process_using(&scratch.0).await;
    proxy_task.abort();
}
