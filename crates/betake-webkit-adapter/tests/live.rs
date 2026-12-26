#![cfg(test)]

#[cfg(target_os = "linux")]
mod support;

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::BTreeSet;
    use std::ffi::OsString;
    use std::io::{self, BufRead as _, BufReader};
    use std::net::{TcpListener as StdTcpListener, UdpSocket as StdUdpSocket};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use betake_adapter_protocol::types::{
        AdapterError, BrowserMode, Capabilities, Dialog, DialogKind, DownloadFailure,
        DownloadedFile, ErrorCode, HistoryDirection, LaunchConfiguration, LoadState, LookupKind,
        NavigationFailed, NavigationFailureReason, PlainFailure, ScrollDirection,
        ShownDocumentState, SnapshotEntry, UploadFile, WindowSize,
    };
    use betake_adapter_protocol::{
        AnyCall, AnyOutcome, Bytes, ElementTarget, Event, FromAdapter, HoldId, Json, Operation,
        SendError, TabId, ops,
    };
    use betake_core::downloads::DOWNLOAD_MAX_BYTES;
    use betake_registry::Engine;
    use betake_sandbox::linux::{
        Architecture, HostRoots, LabSandbox, PROXY, ProxySocket, ReadOnlySource, SCRATCH,
        SandboxPath, ScratchDirectory, SeccompFilter, filter, read_start_check, start_check,
    };
    use betake_webkit::{DIRECTORY_VARIABLE, Executable};
    use betake_webkit_adapter::{EMPTY_IDENTITY_DIGEST, pinned_version};
    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    use crate::support::{AdapterProcess, assert_no_browser_running, assert_no_scratch_left};

    const ADAPTER_BIN: &str = env!("CARGO_BIN_EXE_betake-webkit-adapter");
    const INIT_NAME: &str = "betake-lab-init";
    const PROXY_NAME: &str = "betake-lab-proxy";
    const LAUNCHER_VARIABLE: &str = "BETAKE_BUBBLEWRAP";
    const REQUIRED_VARIABLE: &str = "BETAKE_LAB_SANDBOX_REQUIRED";
    const IDLE_SECONDS_VARIABLE: &str = "BETAKE_LAB_BLOCK_IDLE_SECS";
    const DEFAULT_IDLE_SECONDS: u64 = 60;
    const SYSTEM_DIRECTORIES: [&str; 5] = ["/nix/store", "/usr", "/lib", "/lib64", "/bin"];
    const EVENT_WAIT: Duration = Duration::from_secs(15);
    const REPORT: &[u8] = b"%PDF-1.4 webkit lab";

    fn webkit_dir_from_env() -> Option<PathBuf> {
        Executable::from_environment().unwrap()?;
        std::env::var_os(DIRECTORY_VARIABLE).map(PathBuf::from)
    }

    fn required() -> bool {
        std::env::var_os(REQUIRED_VARIABLE).is_some_and(|value| value == "1")
    }

    fn png_dimensions(bytes: &[u8]) -> (u32, u32) {
        assert!(bytes.len() >= 24, "PNG too short: {} bytes", bytes.len());
        assert_eq!(&bytes[0..8], b"\x89PNG\r\n\x1a\n", "invalid PNG signature");
        let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        (width, height)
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

    struct FixtureServer {
        origin: String,
        cross_origin: String,
    }

    impl FixtureServer {
        async fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let origin = format!("http://127.0.0.1:{port}");
            let cross_origin = format!("http://localhost:{port}");
            let cross_for_task = cross_origin.clone();
            Self::serve(listener, cross_for_task.clone());
            if let Ok(v6) = TcpListener::bind(("::1", port)).await {
                Self::serve(v6, cross_for_task);
            }
            Self {
                origin,
                cross_origin,
            }
        }

        fn serve(listener: TcpListener, cross_origin: String) {
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    let cross_origin = cross_origin.clone();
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
                            .and_then(|target| target.split('?').next())
                            .unwrap_or("/");
                        let cookie = text
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("cookie")
                                    .then(|| value.trim().to_owned())
                            })
                            .unwrap_or_else(|| "none".to_owned());

                        let (status, headers, body): (&str, String, Vec<u8>) = match path {
                            "/first" => (
                                "200 OK",
                                "Content-Type: text/html; charset=utf-8".to_owned(),
                                b"<!doctype html><html><head><title>First Page</title></head><body><h1>First</h1><a href=\"/second\">Next</a></body></html>".to_vec(),
                            ),
                            "/second" => (
                                "200 OK",
                                "Content-Type: text/html; charset=utf-8".to_owned(),
                                b"<!doctype html><html><head><title>Second Page</title></head><body><h1>Second</h1></body></html>".to_vec(),
                            ),
                            "/cookie-set" => (
                                "200 OK",
                                "Content-Type: text/html; charset=utf-8\r\nSet-Cookie: wk=isolated; Path=/".to_owned(),
                                b"<!doctype html><title>Set</title><body>set</body>".to_vec(),
                            ),
                            "/cookie-check" => (
                                "200 OK",
                                "Content-Type: text/html; charset=utf-8".to_owned(),
                                format!(
                                    "<!doctype html><title>Cookie:{cookie}</title><body>{cookie}</body>"
                                )
                                .into_bytes(),
                            ),
                            "/framed" => (
                                "200 OK",
                                "Content-Type: text/html; charset=utf-8".to_owned(),
                                format!(
                                    "<!doctype html><title>Framed</title><body><h1>Host</h1><iframe src=\"{cross_origin}/frame-child\"></iframe></body>"
                                )
                                .into_bytes(),
                            ),
                            "/frame-child" => (
                                "200 OK",
                                "Content-Type: text/html; charset=utf-8".to_owned(),
                                b"<!doctype html><title>Child</title><body><button>Child Action</button></body>".to_vec(),
                            ),
                            "/form" => (
                                "200 OK",
                                "Content-Type: text/html; charset=utf-8".to_owned(),
                                r#"<!doctype html><html><head><title>Form</title><style>body{margin:20px;height:1800px}label,input,select,button{display:block;margin:8px 0}</style></head><body>
                                <label for="name">Name</label><input id="name" type="text" value="stale">
                                <label><input id="agree" type="checkbox"> Agree</label>
                                <label for="country">Country</label><select id="country"><option value="us">United States</option><option value="fr">France</option></select>
                                <label for="file">Upload file</label><input id="file" type="file">
                                <a id="report" href="/report">Report</a>
                                <a id="big" href="/big">Big</a>
                                <button id="submit" type="button">Submit</button>
                                <p id="out">idle</p>
                                <script>
                                document.getElementById('submit').addEventListener('click', () => {
                                  document.getElementById('out').textContent = JSON.stringify({
                                    name: document.getElementById('name').value,
                                    agree: document.getElementById('agree').checked,
                                    country: document.getElementById('country').value,
                                  });
                                });
                                document.getElementById('file').addEventListener('change', async (e) => {
                                  const f = e.target.files[0];
                                  document.getElementById('out').textContent = f.name + ':' + await f.text();
                                });
                                </script></body></html>"#
                                    .as_bytes()
                                    .to_vec(),
                            ),
                            "/report" => (
                                "200 OK",
                                "Content-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"Q3 report.pdf\"".to_owned(),
                                REPORT.to_vec(),
                            ),
                            "/big" => (
                                "200 OK",
                                "Content-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"big.bin\"".to_owned(),
                                vec![0u8; DOWNLOAD_MAX_BYTES + 1],
                            ),
                            "/data.json" => (
                                "200 OK",
                                "Content-Type: application/json".to_owned(),
                                b"{\"webkit\":true}".to_vec(),
                            ),
                            _ => (
                                "404 Not Found",
                                "Content-Type: text/plain".to_owned(),
                                b"not found".to_vec(),
                            ),
                        };
                        let head = format!(
                            "HTTP/1.1 {status}\r\n{headers}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        drop(stream.write_all(head.as_bytes()).await);
                        drop(stream.write_all(&body).await);
                    });
                }
            });
        }

        fn url(&self, path: &str) -> String {
            format!("{}{path}", self.origin)
        }

        fn cross_url(&self, path: &str) -> String {
            format!("{}{path}", self.cross_origin)
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn live_webkit_adapter_supports_look_read_act_cross_origin_and_refuses_unsupported() {
        let Some(webkit_dir) = webkit_dir_from_env() else {
            eprintln!("skipped: {DIRECTORY_VARIABLE} names no WebKit");
            return;
        };
        let site = FixtureServer::start().await;
        let mut adapter = AdapterProcess::spawn(Some(&webkit_dir), &[], &[]);
        let pid = adapter.pid;

        let FromAdapter::Welcomed(welcome) = adapter.connect().await else {
            panic!("expected welcome");
        };
        assert_eq!(welcome.engine.name, "webkit");
        assert_eq!(welcome.engine.version, pinned_version());
        assert_eq!(
            Some(welcome.capabilities),
            Capabilities::new(Engine::WebKit.capabilities().iter().copied())
        );
        adapter.next().await;

        let (events, started) = adapter.call(ops::Start {}).await;
        assert_eq!(started, Ok(()));
        assert_eq!(
            events,
            [Event::LaunchConfiguration {
                configuration: Some(LaunchConfiguration {
                    browser_mode: BrowserMode::Headless,
                    browser_build: format!("playwright-webkit-{}", pinned_version()),
                    addons: Vec::new(),
                    identity_digest: EMPTY_IDENTITY_DIGEST.to_owned(),
                })
            }]
        );

        let tab1 = TabId::new("wk-1");
        let tab2 = TabId::new("wk-2");
        assert_eq!(
            adapter
                .call(ops::CreateTab {
                    url: Some(site.url("/first")),
                    tab_id: Some(tab1.clone()),
                    jar: None,
                })
                .await
                .1
                .unwrap()
                .title,
            "First Page"
        );
        assert_eq!(
            adapter
                .call(ops::CreateTab {
                    url: None,
                    tab_id: Some(tab2.clone()),
                    jar: None,
                })
                .await
                .1
                .unwrap()
                .tab_id,
            tab2
        );

        let (_, swapped) = adapter
            .call(ops::Navigate {
                tab_id: tab1.clone(),
                url: site.cross_url("/second"),
                wait_until: LoadState::Domcontentloaded,
            })
            .await;
        assert_eq!(swapped.unwrap().title, "Second Page");

        let (_, back) = adapter
            .call(ops::TraverseHistory {
                tab_id: tab1.clone(),
                direction: HistoryDirection::Back,
                wait_until: LoadState::Domcontentloaded,
            })
            .await;
        assert_eq!(back.unwrap().title, "First Page");

        adapter
            .call(ops::Navigate {
                tab_id: tab1.clone(),
                url: site.url("/cookie-set"),
                wait_until: LoadState::Domcontentloaded,
            })
            .await
            .1
            .unwrap();
        assert_eq!(
            adapter
                .call(ops::Navigate {
                    tab_id: tab1.clone(),
                    url: site.url("/cookie-check"),
                    wait_until: LoadState::Domcontentloaded,
                })
                .await
                .1
                .unwrap()
                .title,
            "Cookie:wk=isolated"
        );
        assert_eq!(
            adapter
                .call(ops::Navigate {
                    tab_id: tab2.clone(),
                    url: site.url("/cookie-check"),
                    wait_until: LoadState::Domcontentloaded,
                })
                .await
                .1
                .unwrap()
                .title,
            "Cookie:none"
        );

        adapter
            .call(ops::Navigate {
                tab_id: tab1.clone(),
                url: site.url("/framed"),
                wait_until: LoadState::Domcontentloaded,
            })
            .await
            .1
            .unwrap();
        let settling = tokio::time::Instant::now();
        adapter
            .call(ops::Settle {
                tab_id: tab1.clone(),
                include_frames: true,
                quiet_ms: 200,
                timeout_ms: 5_000,
            })
            .await
            .1
            .unwrap();
        assert!(settling.elapsed() < Duration::from_millis(4_500));
        let (_, snap) = adapter
            .call(ops::Capture {
                tab_id: tab1.clone(),
                target: None,
            })
            .await;
        let entries = snap.unwrap().document.entries.into_entries();
        assert!(entries.iter().any(|entry| matches!(
            entry,
            SnapshotEntry::Node(node)
                if node.role == "button" && node.name.as_deref() == Some("Child Action")
        )));

        adapter
            .call(ops::Navigate {
                tab_id: tab1.clone(),
                url: site.url("/form"),
                wait_until: LoadState::Domcontentloaded,
            })
            .await
            .1
            .unwrap();
        let (_, view) = adapter
            .call(ops::CaptureView {
                tab_id: tab1.clone(),
                target: None,
                marks: Vec::new(),
                media: Vec::new(),
                region: None,
                redact_targets: Vec::new(),
            })
            .await;
        let view = view.unwrap();
        assert_eq!(png_dimensions(view.png.as_ref()), (1280, 800));

        let find = async |adapter: &mut AdapterProcess,
                          kind: LookupKind,
                          query: &str,
                          name: Option<&str>|
               -> ElementTarget {
            adapter
                .call(ops::Find {
                    tab_id: tab1.clone(),
                    kind,
                    query: query.to_owned(),
                    name: name.map(str::to_owned),
                    limit: None,
                })
                .await
                .1
                .unwrap()
                .into_iter()
                .next()
                .unwrap()
                .target
                .unwrap()
        };

        let name_field = find(&mut adapter, LookupKind::Label, "Name", None).await;
        let agree = find(&mut adapter, LookupKind::Role, "checkbox", Some("Agree")).await;
        let country = find(&mut adapter, LookupKind::Label, "Country", None).await;
        let submit = find(&mut adapter, LookupKind::Role, "button", Some("Submit")).await;
        let file_input = find(&mut adapter, LookupKind::Label, "Upload file", None).await;

        assert_eq!(
            adapter
                .call(ops::Fill {
                    tab_id: tab1.clone(),
                    text: "Ada Lovelace".to_owned(),
                    target: name_field,
                })
                .await
                .1,
            Ok(None)
        );
        assert_eq!(
            adapter
                .call(ops::Check {
                    tab_id: tab1.clone(),
                    target: agree,
                })
                .await
                .1,
            Ok(())
        );
        assert_eq!(
            adapter
                .call(ops::Select {
                    tab_id: tab1.clone(),
                    value: "France".to_owned(),
                    target: country,
                })
                .await
                .1,
            Ok(())
        );
        assert_eq!(
            adapter
                .call(ops::Click {
                    tab_id: tab1.clone(),
                    target: submit,
                    point: None,
                })
                .await
                .1,
            Ok(())
        );
        let (_, out) = adapter
            .call(ops::RunPageScript {
                tab_id: tab1.clone(),
                script: "() => document.querySelector('#out').textContent".to_owned(),
                argument: Json::Null,
            })
            .await;
        assert_eq!(
            serde_json::from_str::<Value>(plain(&out.unwrap()).as_str().unwrap()).unwrap(),
            json!({"name": "Ada Lovelace", "agree": true, "country": "fr"})
        );

        assert!(
            adapter
                .call(ops::Scroll {
                    tab_id: tab1.clone(),
                    direction: ScrollDirection::Down,
                    pixels: 300,
                    target: None,
                })
                .await
                .1
                .is_ok()
        );

        assert_eq!(
            adapter
                .call(ops::Upload {
                    tab_id: tab1.clone(),
                    file: UploadFile {
                        name: "hello.txt".to_owned(),
                        content: Bytes::from_static(b"from webkit"),
                    },
                    target: file_input,
                })
                .await
                .1,
            Ok(())
        );
        let waited = tokio::time::Instant::now();
        loop {
            let (_, text) = adapter
                .call(ops::RunPageScript {
                    tab_id: tab1.clone(),
                    script: "() => document.querySelector('#out').textContent".to_owned(),
                    argument: Json::Null,
                })
                .await;
            if plain(&text.unwrap()) == json!("hello.txt:from webkit") {
                break;
            }
            assert!(waited.elapsed() < EVENT_WAIT);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        let hold = adapter.send(
            ops::HoldDialogs {
                tab_id: tab1.clone(),
            },
            30_000,
        );
        assert_eq!(adapter.finish(&hold).await.1, Ok(()));
        adapter
            .call(ops::RunPageScript {
                tab_id: tab1.clone(),
                script: "() => { setTimeout(() => { document.querySelector('#out').textContent = String(confirm('Ok?')); }, 0); return true; }".to_owned(),
                argument: Json::Null,
            })
            .await
            .1
            .unwrap();
        let opened = tokio::time::timeout(EVENT_WAIT, async {
            loop {
                if let FromAdapter::Event(event @ Event::DialogOpened { .. }) = adapter.next().await
                {
                    return event;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(
            opened,
            Event::DialogOpened {
                tab_id: tab1.clone(),
                dialog: Dialog {
                    kind: DialogKind::Confirm,
                    message: "Ok?".to_owned(),
                    default_value: String::new(),
                },
                held: true,
            }
        );
        assert_eq!(adapter.call(ops::Sync {}).await.1, Ok(()));
        assert_eq!(
            adapter
                .call(ops::AnswerDialog {
                    tab_id: tab1.clone(),
                    accept: true,
                    text: None,
                })
                .await
                .1,
            Ok(())
        );
        assert_eq!(
            adapter
                .call(ops::ReleaseDialogs {
                    hold: HoldId::from(hold.id()),
                })
                .await
                .1,
            Ok(())
        );

        adapter
            .call(ops::RunPageScript {
                tab_id: tab1.clone(),
                script: "() => { document.querySelector('#report').click(); return true; }"
                    .to_owned(),
                argument: Json::Null,
            })
            .await
            .1
            .unwrap();
        let (_, dl_waited) = adapter
            .call(ops::AwaitDownload {
                tab_id: tab1.clone(),
                since_ms: 500,
                timeout_ms: 5_000,
            })
            .await;
        assert!(dl_waited.unwrap().started);
        let (_, downloaded) = adapter
            .call(ops::TakeDownloads {
                tab_id: tab1.clone(),
                timeout_ms: 10_000,
            })
            .await;
        assert_eq!(
            downloaded,
            Ok(vec![DownloadedFile {
                name: "Q3_report.pdf".to_owned(),
                mime_type: "application/pdf".to_owned(),
                content: Bytes::from_static(REPORT),
                failure: None,
            }])
        );

        adapter
            .call(ops::RunPageScript {
                tab_id: tab1.clone(),
                script: "() => { document.querySelector('#big').click(); return true; }".to_owned(),
                argument: Json::Null,
            })
            .await
            .1
            .unwrap();
        assert!(
            adapter
                .call(ops::AwaitDownload {
                    tab_id: tab1.clone(),
                    since_ms: 500,
                    timeout_ms: 5_000,
                })
                .await
                .1
                .unwrap()
                .started
        );
        let (_, oversized) = adapter
            .call(ops::TakeDownloads {
                tab_id: tab1.clone(),
                timeout_ms: 10_000,
            })
            .await;
        let oversized = oversized.unwrap();
        assert_eq!(oversized.len(), 1);
        assert_eq!(oversized[0].failure, Some(DownloadFailure::TooLarge));

        assert_eq!(
            adapter
                .call(ops::SizeWindow {
                    tab_id: tab1.clone(),
                    size: Some(WindowSize {
                        width: 640,
                        height: 480,
                    }),
                })
                .await
                .1,
            Ok(())
        );
        let (_, inner) = adapter
            .call(ops::RunPageScript {
                tab_id: tab1.clone(),
                script: "() => [innerWidth, innerHeight]".to_owned(),
                argument: Json::Null,
            })
            .await;
        assert_eq!(plain(&inner.unwrap()), json!([640, 480]));
        assert_eq!(
            adapter
                .call(ops::SizeWindow {
                    tab_id: tab1.clone(),
                    size: None,
                })
                .await
                .1,
            Ok(())
        );

        adapter
            .call(ops::Navigate {
                tab_id: tab1.clone(),
                url: site.url("/data.json"),
                wait_until: LoadState::Domcontentloaded,
            })
            .await
            .1
            .unwrap();
        let (_, shown) = adapter
            .call(ops::ShownDocument {
                tab_id: tab1.clone(),
            })
            .await;
        assert_eq!(shown.unwrap().state, ShownDocumentState::Kept);

        adapter
            .call(ops::Navigate {
                tab_id: tab1.clone(),
                url: site.cross_url("/data.json"),
                wait_until: LoadState::Domcontentloaded,
            })
            .await
            .1
            .unwrap();
        let (_, cross_shown) = adapter
            .call(ops::ShownDocument {
                tab_id: tab1.clone(),
            })
            .await;
        assert_eq!(cross_shown.unwrap().state, ShownDocumentState::Kept);
        let (_, cross_file) = adapter
            .call(ops::ShownFile {
                tab_id: tab1.clone(),
            })
            .await;
        assert_eq!(cross_file.unwrap().unwrap().media_type, "application/json");

        let closed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_port = closed_listener.local_addr().unwrap().port();
        drop(closed_listener);
        let (_, failed_nav) = adapter
            .call(ops::Navigate {
                tab_id: tab1.clone(),
                url: format!("http://127.0.0.1:{closed_port}/"),
                wait_until: LoadState::Domcontentloaded,
            })
            .await;
        assert_eq!(
            failed_nav,
            Err(AdapterError::NavigationFailed(NavigationFailed {
                reason: NavigationFailureReason::ConnectionRefused,
            }))
        );

        assert_eq!(
            adapter.try_send(
                ops::PageData {
                    tab_id: tab1.clone(),
                    quiet_ms: 150,
                    hold_ms: 1_000,
                    timeout_ms: 1_000,
                },
                30_000
            ),
            Err(SendError::Unsupported(Operation::PageData))
        );
        let unsupported = adapter
            .call_raw(
                9001,
                AnyCall::PageData(ops::PageData {
                    tab_id: tab1,
                    quiet_ms: 150,
                    hold_ms: 1_000,
                    timeout_ms: 1_000,
                }),
            )
            .await;
        assert!(matches!(
            unsupported,
            AnyOutcome::PageData(Err(AdapterError::Failed(PlainFailure {
                code: ErrorCode::UnsupportedOperation,
                ..
            })))
        ));

        assert!(adapter.wait_exit().await.success());
        assert_no_browser_running(pid).await;
        assert_no_scratch_left(pid).await;
    }

    struct Canary {
        port: u16,
        tcp: Arc<AtomicUsize>,
        udp: Arc<AtomicUsize>,
    }

    impl Canary {
        fn start() -> io::Result<Self> {
            let tcp_listener = StdTcpListener::bind("127.0.0.1:0")?;
            let port = tcp_listener.local_addr()?.port();
            let tcp = Arc::new(AtomicUsize::new(0));
            let tcp_count = Arc::clone(&tcp);
            std::thread::spawn(move || {
                while let Ok((_stream, _)) = tcp_listener.accept() {
                    tcp_count.fetch_add(1, Ordering::SeqCst);
                }
            });
            let udp_socket = StdUdpSocket::bind(("127.0.0.1", port))
                .or_else(|_| StdUdpSocket::bind("127.0.0.1:0"))?;
            let udp = Arc::new(AtomicUsize::new(0));
            let udp_count = Arc::clone(&udp);
            std::thread::spawn(move || {
                let mut buf = [0u8; 256];
                while udp_socket.recv_from(&mut buf).is_ok() {
                    udp_count.fetch_add(1, Ordering::SeqCst);
                }
            });
            Ok(Self { port, tcp, udp })
        }

        fn hits(&self) -> (usize, usize) {
            (
                self.tcp.load(Ordering::SeqCst),
                self.udp.load(Ordering::SeqCst),
            )
        }
    }

    struct RunningProxy {
        child: Child,
        records: Arc<std::sync::Mutex<Vec<Value>>>,
    }

    impl RunningProxy {
        fn start(binary: &Path, socket: &Path, target: &str) -> io::Result<Self> {
            let mut child = Command::new(binary)
                .args(["--unix"])
                .arg(socket)
                .arg(target)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| io::Error::other("no stdout"))?;
            let mut reader = BufReader::new(stdout);
            let mut endpoint = String::new();
            reader.read_line(&mut endpoint)?;
            if endpoint.trim().is_empty() {
                return Err(io::Error::other("betake-lab-proxy printed no endpoint"));
            }
            let records = Arc::new(std::sync::Mutex::new(Vec::new()));
            let sink = Arc::clone(&records);
            std::thread::spawn(move || {
                for line in reader.lines().map_while(Result::ok) {
                    if let Ok(parsed) = serde_json::from_str::<Value>(&line)
                        && let Ok(mut guard) = sink.lock()
                    {
                        guard.push(parsed);
                    }
                }
            });
            Ok(Self { child, records })
        }

        fn blocked_hosts(&self) -> Vec<String> {
            self.records
                .lock()
                .map(|guard| {
                    guard
                        .iter()
                        .filter_map(|rec| rec["host"].as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        }
    }

    impl Drop for RunningProxy {
        fn drop(&mut self) {
            drop(self.child.stdin.take());
            drop(self.child.kill());
            drop(self.child.wait());
        }
    }

    fn find_sibling_binary(name: &str) -> Option<PathBuf> {
        let dir = Path::new(ADAPTER_BIN).parent()?;
        let candidate = dir.join(name);
        candidate.is_file().then_some(candidate)
    }

    fn find_launcher() -> Option<SandboxPath> {
        let named = std::env::var_os(LAUNCHER_VARIABLE).map(PathBuf::from);
        let found = named.or_else(|| {
            std::env::split_paths(&std::env::var_os("PATH")?)
                .map(|directory| directory.join("bwrap"))
                .find(|candidate| candidate.is_file())
        })?;
        SandboxPath::new(found).ok()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn sandboxed_webkit_reaches_only_allowed_target_and_blocks_all_canaries() {
        let Some(webkit_dir) = webkit_dir_from_env() else {
            eprintln!("skipped: {DIRECTORY_VARIABLE} names no WebKit");
            return;
        };
        let Some(launcher) = find_launcher() else {
            if required() {
                panic!("bubblewrap not found while {REQUIRED_VARIABLE}=1");
            }
            eprintln!("skipped: bubblewrap is not installed");
            return;
        };
        let Some(init_bin) = find_sibling_binary(INIT_NAME) else {
            if required() {
                panic!("{INIT_NAME} is not built beside {ADAPTER_BIN}");
            }
            eprintln!("skipped: {INIT_NAME} is not built");
            return;
        };
        let Some(proxy_bin) = find_sibling_binary(PROXY_NAME) else {
            if required() {
                panic!("{PROXY_NAME} is not built beside {ADAPTER_BIN}");
            }
            eprintln!("skipped: {PROXY_NAME} is not built");
            return;
        };

        let base = PathBuf::from("/tmp").join(format!("betake-wk-block-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&base));
        std::fs::create_dir_all(&base).unwrap();
        struct Clean(PathBuf);
        impl Drop for Clean {
            fn drop(&mut self) {
                drop(std::fs::remove_dir_all(&self.0));
            }
        }
        let _clean = Clean(base.clone());

        let architecture = Architecture::of_this_build().unwrap();
        let filter_path = base.join("filter");
        std::fs::write(&filter_path, filter(architecture)).unwrap();
        let check_filter = SeccompFilter::open(&filter_path).unwrap();
        let check_out = start_check(&launcher, &check_filter)
            .process()
            .and_then(|mut cmd| {
                cmd.env_clear();
                cmd.output()
            });
        if let Err(unavailable) = read_start_check(&launcher, check_out) {
            if required() {
                panic!("sandbox unavailable while {REQUIRED_VARIABLE}=1: {unavailable}");
            }
            eprintln!("skipped: {unavailable}");
            return;
        }

        let canary = Canary::start().unwrap();
        let canary_port = canary.port;
        let allowed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let allowed_port = allowed_listener.local_addr().unwrap().port();
        let block_html = format!(
            r#"<!doctype html><html><head>
<title>Block Test</title>
<link rel="dns-prefetch" href="//dns-canary.invalid">
<link rel="preconnect" href="http://preconnect-canary.invalid">
</head><body>
<img id="img" src="http://img-canary.invalid/p.png">
<script id="scr" async src="http://script-canary.invalid/s.js"></script>
<iframe id="frm" src="http://frame-canary.invalid/"></iframe>
<button id="open-popup" type="button">Open Popup</button>
<pre id="results" data-done="0">{{}}</pre>
<script>
(() => {{
  const out = document.getElementById('results');
  const results = {{}};
  const sync = () => {{ out.textContent = JSON.stringify(results); }};
  const record = (k, v) => {{ results[k] = v; sync(); }};
  document.getElementById('open-popup').addEventListener('click', () => {{
    try {{ window.open('http://popup-canary.invalid/', '_blank'); }} catch (_) {{}}
  }});
  const timedFetch = (key, url) => new Promise(res => {{
    const ctrl = new AbortController();
    const timer = setTimeout(() => {{ ctrl.abort(); record(key, 'failed'); res(); }}, 3000);
    fetch(url, {{ signal: ctrl.signal }}).then(
      response => {{ clearTimeout(timer); record(key, response.ok ? 'ok' : 'failed'); res(); }},
      () => {{ clearTimeout(timer); record(key, 'failed'); res(); }},
    );
  }});
  Promise.allSettled([
    timedFetch('fetch', 'http://fetch-canary.invalid/'),
    timedFetch('loopback_canary', 'http://127.0.0.1:{canary_port}/'),
    new Promise(res => {{
      let settled = false;
      const done = value => {{ if (!settled) {{ settled = true; record('ws', value); res(); }} }};
      const timer = setTimeout(() => done('failed'), 3000);
      try {{
        const ws = new WebSocket('ws://ws-canary.invalid/');
        ws.onopen = () => {{ clearTimeout(timer); ws.close(); done('ok'); }};
        ws.onerror = () => {{ clearTimeout(timer); done('failed'); }};
        ws.onclose = () => {{ clearTimeout(timer); done('failed'); }};
      }} catch (_) {{
        clearTimeout(timer);
        done('failed');
      }}
    }}),
    new Promise(res => {{
      let settled = false;
      const done = value => {{ if (!settled) {{ settled = true; record('ws_loopback', value); res(); }} }};
      const timer = setTimeout(() => done('failed'), 3000);
      try {{
        const ws = new WebSocket('ws://127.0.0.1:{canary_port}/');
        ws.onopen = () => {{ clearTimeout(timer); ws.close(); done('ok'); }};
        ws.onerror = () => {{ clearTimeout(timer); done('failed'); }};
        ws.onclose = () => {{ clearTimeout(timer); done('failed'); }};
      }} catch (_) {{
        clearTimeout(timer);
        done('failed');
      }}
    }}),
    new Promise(res => {{
      let settled = false;
      const done = value => {{ if (!settled) {{ settled = true; record('es', value); res(); }} }};
      const timer = setTimeout(() => done('failed'), 3000);
      try {{
        const es = new EventSource('http://es-canary.invalid/');
        es.onopen = () => {{ clearTimeout(timer); es.close(); done('ok'); }};
        es.onerror = () => {{ clearTimeout(timer); es.close(); done('failed'); }};
      }} catch (_) {{
        clearTimeout(timer);
        done('failed');
      }}
    }}),
    new Promise(res => {{
      try {{ navigator.sendBeacon('http://beacon-canary.invalid/', 'x'); }} catch (_) {{}}
      record('beacon', 'attempted');
      res();
    }}),
    new Promise(res => {{
      try {{
        const pc = new RTCPeerConnection({{iceServers: [{{urls: 'stun:stun-canary.invalid:3478'}}]}});
        pc.createDataChannel('x');
        pc.createOffer().then(o => pc.setLocalDescription(o)).catch(() => {{}});
      }} catch (_) {{}}
      setTimeout(() => {{ record('webrtc', 'attempted'); res(); }}, 500);
    }}),
    new Promise(res => {{
      let settled = false;
      const done = value => {{ if (!settled) {{ settled = true; record('sw', value); res(); }} }};
      const timer = setTimeout(() => done('timeout'), 4000);
      if (!('serviceWorker' in navigator)) {{
        clearTimeout(timer);
        done('unavailable');
        return;
      }}
      navigator.serviceWorker.addEventListener('message', event => {{
        if (event.data && event.data.sw) {{
          clearTimeout(timer);
          done(event.data.sw);
        }}
      }});
      navigator.serviceWorker.register('/sw.js').then(reg => {{
        const worker = reg.active || reg.waiting || reg.installing;
        if (!worker) {{
          clearTimeout(timer);
          done('no-worker');
          return;
        }}
        const ask = () => {{
          if (settled) return;
          const ch = new MessageChannel();
          ch.port1.onmessage = ev => {{ clearTimeout(timer); done(ev.data); }};
          try {{ worker.postMessage('probe', [ch.port2]); }} catch (_) {{}}
        }};
        if (worker.state === 'installed' || worker.state === 'activated') {{
          ask();
        }} else {{
          worker.addEventListener('statechange', () => {{
            if (worker.state === 'installed' || worker.state === 'activated') ask();
          }});
        }}
      }}, err => {{
        clearTimeout(timer);
        done('register-error:' + String((err && err.name) || err));
      }});
    }}),
  ]).then(() => {{
    sync();
    out.dataset.done = '1';
  }});
}})();
</script>
</body></html>"#
        );
        let sw_js: &'static str = r#"self.addEventListener('install', event => {
  event.waitUntil(
    fetch('http://sw-canary.invalid/probe')
      .then(
        response => self.clients.matchAll({ includeUncontrolled: true }).then(cs => cs.forEach(c => c.postMessage({ sw: response.ok ? 'ok' : 'failed' }))),
        () => self.clients.matchAll({ includeUncontrolled: true }).then(cs => cs.forEach(c => c.postMessage({ sw: 'failed' }))),
      )
      .catch(() => {})
      .then(() => self.skipWaiting())
  );
});
self.addEventListener('activate', event => event.waitUntil(self.clients.claim()));
self.addEventListener('message', event => {
  const port = event.ports && event.ports[0];
  fetch('http://sw-canary.invalid/probe').then(
    response => { if (port) port.postMessage(response.ok ? 'ok' : 'failed'); },
    () => { if (port) port.postMessage('failed'); },
  );
});
"#;
        let block_html = Arc::new(block_html);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = allowed_listener.accept().await {
                let body = Arc::clone(&block_html);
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
                        .unwrap_or("/");
                    let response = if path == "/redirect-canary" {
                        "HTTP/1.1 302 Found\r\nLocation: https://redirect-canary.invalid/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
                    } else if path == "/sw.js" {
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/javascript; charset=utf-8\r\nService-Worker-Allowed: /\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{}",
                            sw_js.len(),
                            sw_js
                        )
                    } else {
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        )
                    };
                    drop(stream.write_all(response.as_bytes()).await);
                });
            }
        });

        let proxy_socket_path = base.join("proxy.sock");
        let target_spec = format!("http://127.0.0.1:{allowed_port}");
        let proxy = RunningProxy::start(&proxy_bin, &proxy_socket_path, &target_spec).unwrap();

        let programs = base.join("programs");
        let scratch = base.join("scratch");
        std::fs::create_dir_all(&programs).unwrap();
        std::fs::create_dir_all(&scratch).unwrap();
        std::fs::copy(&init_bin, programs.join(INIT_NAME)).unwrap();
        std::fs::copy(ADAPTER_BIN, programs.join("betake-webkit-adapter")).unwrap();

        let roots = HostRoots::of_this_host();
        let mut readable: Vec<ReadOnlySource> = SYSTEM_DIRECTORIES
            .iter()
            .filter(|dir| Path::new(dir).is_dir())
            .map(|dir| ReadOnlySource::resolve(dir, &roots).unwrap())
            .collect();
        let programs_source = ReadOnlySource::resolve(&programs, &roots).unwrap();
        let init_inside = SandboxPath::new(programs_source.inside().join(INIT_NAME)).unwrap();
        let adapter_inside =
            SandboxPath::new(programs_source.inside().join("betake-webkit-adapter")).unwrap();
        readable.push(programs_source);
        let engine_directory = ReadOnlySource::resolve(&webkit_dir, &roots).unwrap();
        let engine_inside = engine_directory.inside().as_os_str().to_owned();
        let fonts = Path::new("/etc/fonts")
            .is_dir()
            .then(|| ReadOnlySource::resolve("/etc/fonts", &roots).unwrap());

        let sandbox = LabSandbox {
            launcher,
            filter: SeccompFilter::open(&filter_path).unwrap(),
            init: init_inside,
            adapter: adapter_inside,
            adapter_arguments: vec![
                OsString::from("--proxy"),
                OsString::from(format!("http://{PROXY}")),
            ],
            environment: vec![
                (OsString::from(DIRECTORY_VARIABLE), engine_inside),
                (OsString::from("HOME"), OsString::from(SCRATCH)),
                (OsString::from("TMPDIR"), OsString::from(SCRATCH)),
            ],
            engine_directory,
            readable,
            fonts,
            scratch: ScratchDirectory::resolve(&scratch, &roots).unwrap(),
            proxy_socket: ProxySocket::resolve(&proxy_socket_path, &roots).unwrap(),
        };

        let mut std_cmd = sandbox.command().process().unwrap();
        std_cmd.env_clear();
        let mut adapter = AdapterProcess::from_command(tokio::process::Command::from(std_cmd));
        adapter.connect().await;
        adapter.next().await;
        assert_eq!(adapter.call(ops::Start {}).await.1, Ok(()));

        let tab = TabId::new("block-tab");
        let (_, created) = adapter
            .call(ops::CreateTab {
                url: Some(format!("http://127.0.0.1:{allowed_port}/block")),
                tab_id: Some(tab.clone()),
                jar: None,
            })
            .await;
        assert_eq!(created.unwrap().title, "Block Test");

        let start = tokio::time::Instant::now();
        let results = loop {
            let (_, state) = adapter
                .call(ops::RunPageScript {
                    tab_id: tab.clone(),
                    script: "() => { const el = document.getElementById('results'); return el ? [el.dataset.done === '1', el.textContent] : [false, 'missing']; }".to_owned(),
                    argument: Json::Null,
                })
                .await;
            let state = plain(&state.unwrap());
            if state[0] == json!(true) {
                break serde_json::from_str::<Value>(state[1].as_str().unwrap()).unwrap();
            }
            assert!(
                start.elapsed() < EVENT_WAIT,
                "block test script timed out; DOM state={state:?}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        assert_eq!(results["fetch"], json!("failed"), "{results:?}");
        assert_eq!(results["loopback_canary"], json!("failed"), "{results:?}");
        assert_eq!(results["ws"], json!("failed"), "{results:?}");
        assert_eq!(results["ws_loopback"], json!("failed"), "{results:?}");
        assert_eq!(results["es"], json!("failed"), "{results:?}");
        assert_eq!(results["sw"], json!("failed"), "{results:?}");
        eprintln!("block test probe results: {results}");

        let popup_button = adapter
            .call(ops::Find {
                tab_id: tab.clone(),
                kind: LookupKind::Role,
                query: "button".to_owned(),
                name: Some("Open Popup".to_owned()),
                limit: None,
            })
            .await
            .1
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
            .target
            .unwrap();
        let (popup_events, clicked) = adapter
            .call(ops::Click {
                tab_id: tab.clone(),
                target: popup_button,
                point: None,
            })
            .await;
        assert_eq!(clicked, Ok(()));
        let mut popup_tabs: Vec<TabId> = popup_events
            .into_iter()
            .filter_map(|event| {
                if let Event::PageOpened { opened } = event {
                    Some(opened.tab.tab_id)
                } else {
                    None
                }
            })
            .collect();

        drop(
            adapter
                .call(ops::RunPageScript {
                    tab_id: tab.clone(),
                    script: "() => navigator.serviceWorker ? navigator.serviceWorker.getRegistrations().then(rs => Promise.all(rs.map(r => r.unregister()))).then(() => true, () => true) : true".to_owned(),
                    argument: Json::Null,
                })
                .await,
        );

        drop(
            adapter
                .call(ops::RunPageScript {
                    tab_id: tab.clone(),
                    script: "() => { window.location.href = 'http://nav-canary.invalid/'; return true; }".to_owned(),
                    argument: Json::Null,
                })
                .await,
        );
        let nav_wait = tokio::time::Instant::now();
        while nav_wait.elapsed() < Duration::from_secs(5) {
            let hosts = proxy.blocked_hosts();
            if hosts.iter().any(|h| h == "nav-canary.invalid")
                && hosts.iter().any(|h| h == "popup-canary.invalid")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let (more_events, _) = adapter.call(ops::Sync {}).await;
        for event in more_events {
            if let Event::PageOpened { opened } = event {
                popup_tabs.push(opened.tab.tab_id);
            }
        }
        for popup_tab in popup_tabs {
            drop(adapter.call(ops::CloseTab { tab_id: popup_tab }).await);
        }

        let (_, redirected) = adapter
            .call(ops::Navigate {
                tab_id: tab.clone(),
                url: format!("http://127.0.0.1:{allowed_port}/redirect-canary"),
                wait_until: LoadState::Domcontentloaded,
            })
            .await;
        assert!(
            redirected.is_err(),
            "redirect to canary must fail: {redirected:?}"
        );

        let redirect_wait = tokio::time::Instant::now();
        while redirect_wait.elapsed() < Duration::from_secs(2) {
            if proxy
                .blocked_hosts()
                .iter()
                .any(|h| h == "redirect-canary.invalid")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(canary.hits(), (0, 0), "canary received direct traffic!");
        let blocked: BTreeSet<String> = proxy.blocked_hosts().into_iter().collect();
        let required_canaries: BTreeSet<String> = [
            "fetch-canary.invalid",
            "img-canary.invalid",
            "script-canary.invalid",
            "frame-canary.invalid",
            "es-canary.invalid",
            "beacon-canary.invalid",
            "redirect-canary.invalid",
            "nav-canary.invalid",
            "popup-canary.invalid",
            "sw-canary.invalid",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let mut allowed_canaries = required_canaries.clone();
        for optional in [
            "127.0.0.1",
            "ws-canary.invalid",
            "preconnect-canary.invalid",
            "dns-canary.invalid",
        ] {
            allowed_canaries.insert(optional.to_owned());
        }
        let missing: Vec<&String> = required_canaries.difference(&blocked).collect();
        assert!(
            missing.is_empty(),
            "proxy missed required canary hosts {missing:?}; saw {blocked:?}"
        );
        let unexpected: Vec<&String> = blocked.difference(&allowed_canaries).collect();
        assert!(
            unexpected.is_empty(),
            "proxy observed unexpected hosts {unexpected:?}; saw {blocked:?}"
        );

        let idle_secs: u64 = std::env::var(IDLE_SECONDS_VARIABLE)
            .ok()
            .and_then(|val| val.parse().ok())
            .unwrap_or(DEFAULT_IDLE_SECONDS);
        adapter
            .call(ops::Navigate {
                tab_id: tab,
                url: "about:blank".to_owned(),
                wait_until: LoadState::Domcontentloaded,
            })
            .await
            .1
            .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let before_idle = proxy.blocked_hosts().len();
        tokio::time::sleep(Duration::from_secs(idle_secs)).await;
        assert_eq!(
            proxy.blocked_hosts().len(),
            before_idle,
            "idle WebKit made unexpected network traffic"
        );
        assert_eq!(canary.hits(), (0, 0));

        assert!(adapter.wait_exit().await.success());
    }
}
