#[cfg(test)]
mod live {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use base64::Engine as _;
    use betake_pipe::test_support::{reaped, wait_until_gone};
    use betake_webkit::protocol::emulation::{SetActiveAndFocused, SetDeviceMetricsOverride};
    use betake_webkit::protocol::input::{
        DispatchMouseEvent, DispatchMouseEventButton, DispatchMouseEventType,
    };
    use betake_webkit::protocol::page::{self, CoordinateSystem, ImageFormat, SnapshotRect};
    use betake_webkit::protocol::runtime;
    use betake_webkit::protocol::target;
    use betake_webkit::{
        Browser, DIRECTORY_VARIABLE, Event, Executable, Page, PageEvent, TargetId,
    };
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    const LAB_PAGE: &str = include_str!("lab.html");
    const WAIT: Duration = Duration::from_secs(60);

    struct Site {
        origin: String,
    }

    impl Site {
        async fn start(host: &str, html: &'static str) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let origin = format!("http://{host}:{port}");
            Self::serve(listener, html);
            if host == "localhost"
                && let Ok(v6) = TcpListener::bind(("::1", port)).await
            {
                Self::serve(v6, html);
            }
            Self { origin }
        }

        fn serve(listener: TcpListener, html: &'static str) {
            tokio::spawn(async move {
                loop {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    tokio::spawn(async move {
                        let mut head = Vec::new();
                        let mut byte = [0; 1];
                        while !head.ends_with(b"\r\n\r\n")
                            && stream.read(&mut byte).await.unwrap() == 1
                        {
                            head.push(byte[0]);
                        }
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                            html.len()
                        );
                        stream.write_all(response.as_bytes()).await.unwrap();
                    });
                }
            });
        }
    }

    fn png_size(png: &[u8]) -> (u32, u32) {
        assert_eq!(b"\x89PNG\r\n\x1a\n", &png[..8]);
        let word = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
        (word(16), word(20))
    }

    async fn navigate_and_wait_load(browser: &Browser, page: &mut Page, url: &str) -> bool {
        browser.navigate(page, url).await.unwrap();
        tokio::time::timeout(WAIT, async {
            let mut saw_provisional = false;
            let mut committed = false;
            let mut loaded = false;
            loop {
                match page.next_event().await.unwrap() {
                    PageEvent::Proxy(Event::Target(target::Event::TargetCreated(created)))
                        if created.target_info.is_provisional == Some(true) =>
                    {
                        saw_provisional = true;
                        let provisional = TargetId::new(created.target_info.target_id.clone());
                        page.call_on_target(&provisional, page::Enable {})
                            .await
                            .unwrap();
                        page.call_on_target(&provisional, runtime::Enable {})
                            .await
                            .unwrap();
                        if created.target_info.is_paused == Some(true) {
                            page.call_proxy(target::Resume {
                                target_id: created.target_info.target_id.clone(),
                            })
                            .await
                            .unwrap();
                        }
                    }
                    PageEvent::Proxy(Event::Target(target::Event::DidCommitProvisionalTarget(
                        _,
                    ))) => {
                        committed = true;
                    }
                    PageEvent::Target {
                        event: Event::Page(page::Event::LoadEventFired(_)),
                        ..
                    } => {
                        loaded = true;
                    }
                    PageEvent::Proxy(_) | PageEvent::Target { .. } => {}
                }
                if loaded && (!saw_provisional || committed) {
                    return saw_provisional;
                }
            }
        })
        .await
        .unwrap()
    }

    async fn eval_string(page: &Page, expression: &str) -> String {
        let mut command = runtime::Evaluate::new(expression.to_owned());
        command.return_by_value = Some(true);
        page.call(command)
            .await
            .unwrap()
            .result
            .value
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_loopback_fixture_is_opened_read_clicked_and_captured() {
        let Some(executable) = Executable::from_environment().unwrap() else {
            eprintln!("skipped: {DIRECTORY_VARIABLE} names no WebKit");
            return;
        };
        let webkit_dir = std::env::var_os(DIRECTORY_VARIABLE)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let first_site = Site::start("127.0.0.1", LAB_PAGE).await;
        let second_site = Site::start(
            "localhost",
            "<!doctype html><title>Second origin</title><p>Swapped</p>",
        )
        .await;

        let browser = tokio::time::timeout(WAIT, Browser::launch(&executable))
            .await
            .unwrap()
            .unwrap();
        assert!(!browser.info().os.is_empty());
        let group = browser.process_group();
        let profile = browser.profile().to_owned();

        let mut page = tokio::time::timeout(WAIT, browser.open_page())
            .await
            .unwrap()
            .unwrap();
        let mut metrics = SetDeviceMetricsOverride::new(800, 600, false);
        metrics.device_scale_factor = Some(1.0);
        page.call_proxy(metrics).await.unwrap();
        page.call_proxy(SetActiveAndFocused { active: Some(true) })
            .await
            .unwrap();
        page.call(page::Enable {}).await.unwrap();
        page.call(runtime::Enable {}).await.unwrap();

        navigate_and_wait_load(&browser, &mut page, &format!("{}/", first_site.origin)).await;
        assert_eq!(
            "WebKit lab fixture",
            eval_string(&page, "document.title").await
        );
        let first_target = page.target_id().unwrap();

        let center = eval_string(
            &page,
            "(() => { const r = document.getElementById('count').getBoundingClientRect(); return JSON.stringify([Math.round(r.left + r.width / 2), Math.round(r.top + r.height / 2)]); })()",
        )
        .await;
        let coords: [i64; 2] = serde_json::from_str(&center).unwrap();
        let (x, y) = (coords[0], coords[1]);

        let mut move_event = DispatchMouseEvent::new(DispatchMouseEventType::Move, x, y);
        move_event.button = Some(DispatchMouseEventButton::None);
        move_event.buttons = Some(0);
        page.call_proxy(move_event).await.unwrap();

        let mut down_event = DispatchMouseEvent::new(DispatchMouseEventType::Down, x, y);
        down_event.button = Some(DispatchMouseEventButton::Left);
        down_event.buttons = Some(1);
        down_event.click_count = Some(1);
        page.call_proxy(down_event).await.unwrap();

        let mut up_event = DispatchMouseEvent::new(DispatchMouseEventType::Up, x, y);
        up_event.button = Some(DispatchMouseEventButton::Left);
        up_event.buttons = Some(0);
        up_event.click_count = Some(1);
        page.call_proxy(up_event).await.unwrap();

        assert_eq!("Clicked 1", eval_string(&page, "document.title").await);

        let mut shot = SnapshotRect::new(0, 0, 800, 600, CoordinateSystem::Viewport);
        shot.omit_device_scale_factor = Some(true);
        shot.format = Some(ImageFormat::Png);
        let data_url = page.call(shot).await.unwrap().data_url;
        let (_, encoded) = data_url.split_once(',').unwrap();
        let png = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap();
        assert_eq!((800, 600), png_size(&png));

        let swapped =
            navigate_and_wait_load(&browser, &mut page, &format!("{}/", second_site.origin)).await;
        assert!(swapped);
        let second_target = page.target_id().unwrap();
        assert_ne!(first_target, second_target);
        assert_eq!("Second origin", eval_string(&page, "document.title").await);

        tokio::time::timeout(WAIT, page.close())
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(WAIT, browser.close()).await.unwrap();
        assert!(reaped(group).await.unwrap());
        let extra: Vec<&Path> = webkit_dir.iter().map(PathBuf::as_path).collect();
        wait_until_gone(group, &profile, &extra).await.unwrap();
    }
}
