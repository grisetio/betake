#[cfg(test)]
mod live {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use betake_cdp::protocol::accessibility::{AxNode, GetFullAxTree};
    use betake_cdp::protocol::dom::{BackendNodeId, GetBoxModel};
    use betake_cdp::protocol::input::{
        DispatchKeyEvent, DispatchMouseEvent, InsertText, KeyEventType, MouseButton, MouseEventType,
    };
    use betake_cdp::protocol::page::{CaptureScreenshot, GetLayoutMetrics, ImageFormat, Navigate};
    use betake_cdp::protocol::runtime::RemoteObjectType;
    use betake_cdp::protocol::target::{CloseTarget, SetDiscoverTargets};
    use betake_cdp::protocol::{browser, network, page, runtime, target};
    use betake_cdp::{Browser, DIRECTORY_VARIABLE, Disconnect, Error, Event, Executable, Page};
    use betake_pipe::test_support::{reaped, running, wait_until_gone};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    const LAB_PAGE: &str = include_str!("lab.html");
    const WAIT: Duration = Duration::from_secs(60);
    const BLOCKED: [&str; 2] = [
        "http://192.0.2.1/pixel.png",
        "http://blocked.example/pixel.png",
    ];

    struct Site {
        origin: String,
        paths: Arc<Mutex<Vec<String>>>,
    }

    impl Site {
        async fn start(address: &str) -> Self {
            let listener = TcpListener::bind(address).await.unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            let paths = Arc::new(Mutex::new(Vec::new()));
            let seen = Arc::clone(&paths);
            tokio::spawn(async move {
                loop {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let seen = Arc::clone(&seen);
                    tokio::spawn(async move {
                        let mut head = Vec::new();
                        let mut byte = [0; 1];
                        while !head.ends_with(b"\r\n\r\n")
                            && stream.read(&mut byte).await.unwrap() == 1
                        {
                            head.push(byte[0]);
                        }
                        let head = String::from_utf8(head).unwrap();
                        let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
                        let (status, kind, body) = match path.split('?').next().unwrap() {
                            "/" => ("200 OK", "text/html", LAB_PAGE),
                            "/style.css" => ("200 OK", "text/css", "button { font-size: 20px; }"),
                            "/count.json" => ("200 OK", "application/json", "{}"),
                            _ => ("404 Not Found", "text/plain", ""),
                        };
                        seen.lock().unwrap().push(path);
                        let response = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        stream.write_all(response.as_bytes()).await.unwrap();
                    });
                }
            });
            Self { origin, paths }
        }
    }

    async fn until<T>(
        page: &mut Page,
        seen: &mut Vec<Event>,
        mut wanted: impl FnMut(&Event) -> Option<T>,
    ) -> T {
        tokio::time::timeout(WAIT, async {
            loop {
                let event = page.next_event().await.unwrap();
                let found = wanted(&event);
                seen.push(event);
                if let Some(found) = found {
                    return found;
                }
            }
        })
        .await
        .unwrap()
    }

    async fn tree(page: &Page) -> Vec<AxNode> {
        page.call(GetFullAxTree {}).await.unwrap().nodes
    }

    fn node<'a>(nodes: &'a [AxNode], role: &str, name: &str) -> &'a AxNode {
        nodes
            .iter()
            .find(|node| !node.ignored && node.role() == Some(role) && node.name() == Some(name))
            .unwrap_or_else(|| panic!("no {role} named {name}"))
    }

    async fn click(page: &Page, element: BackendNodeId) {
        let model = page
            .call(GetBoxModel {
                backend_node_id: element,
            })
            .await
            .unwrap()
            .model;
        for kind in [MouseEventType::Pressed, MouseEventType::Released] {
            page.call(DispatchMouseEvent {
                kind,
                at: model.content.center(),
                button: MouseButton::Left,
                buttons: None,
                click_count: 1,
                modifiers: None,
                force: None,
                delta_x: None,
                delta_y: None,
            })
            .await
            .unwrap();
        }
    }

    async fn type_keys(page: &Page, text: &str) {
        for key in text.chars().map(String::from) {
            page.call(DispatchKeyEvent {
                kind: KeyEventType::Down,
                modifiers: None,
                key: key.clone(),
                text: Some(key.clone()),
                unmodified_text: None,
                code: None,
                windows_virtual_key_code: None,
                native_virtual_key_code: None,
                location: None,
                commands: None,
            })
            .await
            .unwrap();
            page.call(DispatchKeyEvent {
                kind: KeyEventType::Up,
                modifiers: None,
                key,
                text: None,
                unmodified_text: None,
                code: None,
                windows_virtual_key_code: None,
                native_virtual_key_code: None,
                location: None,
                commands: None,
            })
            .await
            .unwrap();
        }
    }

    fn png_size(png: &[u8]) -> (u32, u32) {
        assert_eq!(b"\x89PNG\r\n\x1a\n", &png[..8]);
        let word = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
        (word(16), word(20))
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_lab_page_is_read_clicked_typed_into_captured_and_its_requests_listed() {
        let Some(executable) = Executable::from_environment().unwrap() else {
            eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
            return;
        };
        let site = Site::start("127.0.0.1:0").await;
        let site_v6 = Site::start("[::1]:0").await;
        let mut browser = Browser::launch(&executable).await.unwrap();
        assert!(browser.version().product.starts_with("Chrome/"));
        browser
            .call(SetDiscoverTargets { discover: true })
            .await
            .unwrap();
        let mut page = browser.open_page().await.unwrap();
        tokio::time::timeout(WAIT, async {
            loop {
                if let Event::Target(target::Event::TargetCreated(created)) =
                    browser.next_event().await.unwrap()
                    && &created.target_info.target_id == page.target()
                {
                    return;
                }
            }
        })
        .await
        .unwrap();
        page.call(page::Enable {}).await.unwrap();
        page.call(network::Enable {}).await.unwrap();
        page.call(runtime::Enable {}).await.unwrap();

        let mut seen = Vec::new();
        let navigated = page
            .call(Navigate {
                url: format!("{}/", site.origin),
            })
            .await
            .unwrap();
        assert_eq!(None, navigated.error_text);
        until(&mut page, &mut seen, |event| {
            matches!(event, Event::Page(page::Event::LoadEventFired(_))).then_some(())
        })
        .await;

        let nodes = tree(&page).await;
        let button = node(&nodes, "button", "Count 0")
            .backend_dom_node_id
            .unwrap();
        let field = node(&nodes, "textbox", "Note").backend_dom_node_id.unwrap();

        click(&page, button).await;
        let logged = until(&mut page, &mut seen, |event| {
            if let Event::Runtime(runtime::Event::ConsoleApiCalled(called)) = event {
                Some(called.args.clone())
            } else {
                None
            }
        })
        .await;
        assert_eq!(
            vec![
                (RemoteObjectType::String, Some(serde_json::json!("clicked"))),
                (RemoteObjectType::Number, Some(serde_json::json!(1))),
            ],
            logged
                .into_iter()
                .map(|arg| (arg.kind, arg.value))
                .collect::<Vec<_>>()
        );
        let thrown = until(&mut page, &mut seen, |event| {
            if let Event::Runtime(runtime::Event::ExceptionThrown(thrown)) = event {
                Some(thrown.exception_details.exception.clone())
            } else {
                None
            }
        })
        .await;
        assert!(
            thrown
                .and_then(|exception| exception.description)
                .is_some_and(|description| description.starts_with("Error: after click"))
        );

        click(&page, field).await;
        type_keys(&page, "hi").await;
        page.call(InsertText {
            text: " there".to_owned(),
        })
        .await
        .unwrap();
        let nodes = tree(&page).await;
        assert_eq!(Some("hi there"), node(&nodes, "textbox", "Note").value());
        node(&nodes, "button", "Count 1");

        let screenshot = page
            .call(CaptureScreenshot {
                format: ImageFormat::Png,
                clip: None,
            })
            .await
            .unwrap();
        let viewport = page
            .call(GetLayoutMetrics {})
            .await
            .unwrap()
            .css_layout_viewport;
        assert_eq!(
            (viewport.client_width, viewport.client_height),
            png_size(&screenshot.data)
        );

        let requested: Vec<String> = seen
            .iter()
            .filter_map(|event| {
                if let Event::Network(network::Event::RequestWillBeSent(sent)) = event {
                    Some(sent.request.url.clone())
                } else {
                    None
                }
            })
            .collect();
        for url in [
            format!("{}/", site.origin),
            format!("{}/style.css", site.origin),
            format!("{}/count.json?n=1", site.origin),
        ]
        .iter()
        .map(String::as_str)
        .chain(BLOCKED)
        {
            assert!(
                requested.iter().any(|seen| seen == url),
                "{url} not in {requested:?}"
            );
        }
        let failed: Vec<&str> = seen
            .iter()
            .filter_map(|event| {
                if let Event::Network(network::Event::LoadingFailed(failed)) = event {
                    Some(failed.error_text.as_str())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(vec!["net::ERR_PROXY_CONNECTION_FAILED"; 2], failed);
        let mut served = site.paths.lock().unwrap().clone();
        served.retain(|path| path != "/favicon.ico");
        assert_eq!(vec!["/", "/style.css", "/count.json?n=1"], served);

        let navigated = page
            .call(Navigate {
                url: format!("{}/", site_v6.origin),
            })
            .await
            .unwrap();
        assert_eq!(None, navigated.error_text);
        assert!(site_v6.paths.lock().unwrap().iter().any(|path| path == "/"));

        browser
            .call(CloseTarget {
                target_id: page.target().clone(),
            })
            .await
            .unwrap();
        let detached = tokio::time::timeout(WAIT, async {
            loop {
                if let Err(error) = page.next_event().await {
                    return error;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(Error::Detached, detached);

        let group = browser.process_group();
        let profile = browser.profile().to_owned();
        let crashed = browser.call(browser::Crash {}).await.unwrap_err();
        let Error::Disconnected(Disconnect::Exited(status)) = crashed else {
            panic!("a crash surfaced as {crashed:?}");
        };
        assert!(!status.success());
        assert_eq!(
            Err(crashed),
            browser.call(browser::GetVersion {}).await.map(|_| ())
        );
        wait_until_gone(group, &profile, &[]).await.unwrap();
        drop(browser);

        let browser = Browser::launch(&executable).await.unwrap();
        let page = browser.open_page().await.unwrap();
        let group = browser.process_group();
        let profile = browser.profile().to_owned();
        assert!(
            !running(group, &[profile.as_path()])
                .await
                .unwrap()
                .is_empty()
                && profile.is_dir()
        );
        drop(browser);
        assert!(reaped(group).await.unwrap());
        assert_eq!(
            Err(Error::Disconnected(Disconnect::Closed)),
            page.call(page::Enable {}).await
        );
        wait_until_gone(group, &profile, &[]).await.unwrap();
    }
}
