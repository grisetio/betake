#![cfg(test)]

mod support;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use betake_adapter_protocol::types::{
    AdapterError, BrowserMode, Capabilities, Capability, HistoryDirection, LaunchConfiguration,
    LoadState, NavigationFailed, NavigationFailureReason,
};
use betake_adapter_protocol::{Event, FromAdapter, TabId, ops};
use betake_cdp::{DIRECTORY_VARIABLE, Executable};
use betake_chrome_adapter::{EMPTY_IDENTITY_DIGEST, pinned_version};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Notify, Semaphore};
use tokio::time::Instant;

use crate::support::{AdapterProcess, assert_no_browser_running, running_for_adapter};

const FLOOD_REQUESTS: usize = 2_000;
const FLOODED_ENOUGH: usize = 500;

struct FixtureServer {
    origin: String,
    reloads: Arc<AtomicUsize>,
    flooded: Arc<AtomicUsize>,
    held_arrived: Arc<Notify>,
    held_release: Arc<Semaphore>,
}

impl FixtureServer {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let cross_site = format!("http://localhost:{}", listener.local_addr().unwrap().port());
        let reloads = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&reloads);
        let flooded = Arc::new(AtomicUsize::new(0));
        let flood_counter = Arc::clone(&flooded);
        let held_arrived = Arc::new(Notify::new());
        let held_release = Arc::new(Semaphore::new(0));
        let arrived = Arc::clone(&held_arrived);
        let release = Arc::clone(&held_release);
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let counter = Arc::clone(&counter);
                let flood_counter = Arc::clone(&flood_counter);
                let arrived = Arc::clone(&arrived);
                let release = Arc::clone(&release);
                let cross_site = cross_site.clone();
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
                    let cookie = text
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("cookie")
                                .then(|| value.trim().to_owned())
                        })
                        .unwrap_or_else(|| "none".to_owned());

                    let (status, extra_header, content_type, body) = match path.split('?').next().unwrap_or("/") {
                        "/first" => (
                            "200 OK",
                            "",
                            "text/html",
                            "<!doctype html><html><head><title>First Page</title><link rel=\"stylesheet\" href=\"/style.css\"></head><body><h1>First</h1></body></html>".to_owned(),
                        ),
                        "/second" => (
                            "200 OK",
                            "",
                            "text/html",
                            "<!doctype html><html><head><title>Second Page</title></head><body><h1>Second</h1></body></html>".to_owned(),
                        ),
                        "/style.css" => (
                            "200 OK",
                            "",
                            "text/css",
                            "body { color: black; }".to_owned(),
                        ),
                        "/cookie-set" => (
                            "200 OK",
                            "Set-Cookie: lab=isolated; Path=/\r\n",
                            "text/html",
                            "<!doctype html><html><head><title>Cookie Set</title></head><body>set</body></html>".to_owned(),
                        ),
                        "/cookie-check" => (
                            "200 OK",
                            "",
                            "text/html",
                            format!(
                                "<!doctype html><html><head><title>Cookie:{cookie}</title></head><body>{cookie}</body></html>"
                            ),
                        ),
                        "/counter" => {
                            let visit = counter.fetch_add(1, Ordering::Relaxed) + 1;
                            (
                                "200 OK",
                                "Cache-Control: no-store\r\n",
                                "text/html",
                                format!(
                                    "<!doctype html><html><head><title>Visit {visit}</title></head><body>visit {visit}</body></html>"
                                ),
                            )
                        }
                        "/opener" => (
                            "200 OK",
                            "",
                            "text/html",
                            "<!doctype html><html><head><title>Opener Page</title></head><body><script>window.open('/popup', '_blank');</script></body></html>".to_owned(),
                        ),
                        "/popup" => (
                            "200 OK",
                            "",
                            "text/html",
                            "<!doctype html><html><head><title>Popup Page</title></head><body>popup</body></html>".to_owned(),
                        ),
                        "/self-closing-opener" => (
                            "200 OK",
                            "",
                            "text/html",
                            "<!doctype html><html><head><title>Self Closing Opener</title></head><body><script>window.open('/self-closing-popup', '_blank');</script></body></html>".to_owned(),
                        ),
                        "/self-closing-popup" => (
                            "200 OK",
                            "",
                            "text/html",
                            "<!doctype html><html><head><title>Closing Soon</title></head><body><script>setTimeout(() => window.close(), 100);</script></body></html>".to_owned(),
                        ),
                        "/cross-site-parent" => (
                            "200 OK",
                            "",
                            "text/html",
                            format!(
                                "<!doctype html><html><head><title>Cross Site Parent</title></head><body><iframe src=\"{cross_site}/cross-site-child\"></iframe></body></html>"
                            ),
                        ),
                        "/cross-site-child" => (
                            "200 OK",
                            "",
                            "text/html",
                            "<!doctype html><html><head><title>Cross Site Child</title></head><body><script>fetch('/held');</script></body></html>".to_owned(),
                        ),
                        "/drawing-parent" => (
                            "200 OK",
                            "",
                            "text/html",
                            format!(
                                "<!doctype html><html><head><title>Drawing Parent</title></head><body><iframe src=\"{cross_site}/drawing-child\"></iframe></body></html>"
                            ),
                        ),
                        "/drawing-child" => (
                            "200 OK",
                            "",
                            "text/html",
                            "<!doctype html><html><head><title>Drawing Child</title></head><body><p id=\"line\"></p><script>const ends = performance.now() + 1500; const drawing = setInterval(() => { const drawn = performance.now() >= ends; if (drawn) clearInterval(drawing); document.getElementById('line').textContent = drawn ? 'Drawn' : performance.now(); }, 50);</script></body></html>".to_owned(),
                        ),
                        "/flood" => (
                            "200 OK",
                            "",
                            "text/html",
                            format!(
                                "<!doctype html><html><head><title>Flood</title></head><body><script>for (let i = 0; i < {FLOOD_REQUESTS}; i++) fetch('/flooded?' + i);</script></body></html>"
                            ),
                        ),
                        "/flooded" => {
                            flood_counter.fetch_add(1, Ordering::Relaxed);
                            ("200 OK", "", "text/plain", "flooded".to_owned())
                        }
                        "/held" => {
                            arrived.notify_one();
                            release.acquire().await.unwrap().forget();
                            (
                                "200 OK",
                                "Access-Control-Allow-Origin: *\r\n",
                                "text/plain",
                                "released".to_owned(),
                            )
                        }
                        _ => (
                            "404 Not Found",
                            "",
                            "text/plain",
                            "not found".to_owned(),
                        ),
                    };
                    let response = format!(
                        "HTTP/1.1 {status}\r\n{extra_header}Content-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    drop(stream.write_all(response.as_bytes()).await);
                });
            }
        });
        Self {
            origin,
            reloads,
            flooded,
            held_arrived,
            held_release,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.origin)
    }
}

fn chrome_dir_from_env() -> Option<PathBuf> {
    Executable::from_environment().unwrap()?;
    std::env::var_os(DIRECTORY_VARIABLE).map(PathBuf::from)
}

#[tokio::test(flavor = "current_thread")]
async fn chrome_adapter_drives_two_tabs_navigation_history_reload_settle_popup_and_errors() {
    let Some(chrome_dir) = chrome_dir_from_env() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let site = FixtureServer::start().await;
    let mut adapter = AdapterProcess::spawn(Some(&chrome_dir));
    let adapter_pid = adapter.pid;

    let FromAdapter::Welcomed(welcome) = adapter.connect().await else {
        panic!("expected welcome");
    };
    assert_eq!(welcome.engine.name, "chrome");
    assert_eq!(welcome.engine.version, pinned_version());
    assert_eq!(
        Some(welcome.capabilities),
        Capabilities::new([
            Capability::Core,
            Capability::Observe,
            Capability::PageScript,
            Capability::View,
            Capability::Input,
            Capability::PageData,
            Capability::PageActivity,
            Capability::Uploads,
            Capability::Dialogs,
            Capability::Downloads,
            Capability::FrameStream,
            Capability::Window,
            Capability::Credentials,
            Capability::Cookies,
        ])
    );
    assert_eq!(
        adapter.next().await,
        FromAdapter::Event(Event::LaunchConfiguration {
            configuration: None
        })
    );

    let (events, started) = adapter.call(ops::Start {}).await;
    assert_eq!(started, Ok(()));
    assert_eq!(
        events,
        [Event::LaunchConfiguration {
            configuration: Some(LaunchConfiguration {
                browser_mode: BrowserMode::Headless,
                browser_build: format!("chrome-for-testing-{}", pinned_version()),
                addons: Vec::new(),
                identity_digest: EMPTY_IDENTITY_DIGEST.to_owned(),
            })
        }]
    );
    assert_eq!(adapter.call(ops::CheckHealth {}).await.1, Ok(()));

    let tab1 = TabId::new("tab-1");
    let tab2 = TabId::new("tab-2");
    let (create1_events, created1) = adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: Some(tab1.clone()),
            jar: None,
        })
        .await;
    assert_eq!(create1_events, []);
    assert_eq!(created1.unwrap().tab_id, tab1);
    let (create2_events, created2) = adapter
        .call(ops::CreateTab {
            url: Some(site.url("/second")),
            tab_id: Some(tab2.clone()),
            jar: None,
        })
        .await;
    let created2 = created2.unwrap();
    assert_eq!(created2.tab_id, tab2);
    assert_eq!(created2.url, site.url("/second"));
    assert_eq!(created2.title, "Second Page");
    assert!(
        create2_events.iter().any(|event| matches!(
            event,
            Event::TabNavigated { tab_id, url } if tab_id == &tab2 && url == &site.url("/second")
        )),
        "missing TabNavigated on create_tab(url): {create2_events:?}"
    );

    let (mut all_first_events, nav1) = adapter
        .call(ops::Navigate {
            tab_id: tab1.clone(),
            url: site.url("/first"),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    let nav1 = nav1.unwrap();
    assert_eq!(nav1.url, site.url("/first"));
    assert_eq!(nav1.title, "First Page");
    let (url_events, url_result) = adapter
        .call(ops::GetUrl {
            tab_id: tab1.clone(),
        })
        .await;
    all_first_events.extend(url_events);
    assert_eq!(url_result, Ok(site.url("/first")));
    let (title_events, title_result) = adapter
        .call(ops::GetTitle {
            tab_id: tab1.clone(),
        })
        .await;
    all_first_events.extend(title_events);
    assert_eq!(title_result, Ok("First Page".to_owned()));
    let (settle_events, settled) = adapter
        .call(ops::Settle {
            tab_id: tab1.clone(),
            include_frames: false,
            quiet_ms: 50,
            timeout_ms: 5_000,
        })
        .await;
    all_first_events.extend(settle_events);
    assert_eq!(settled, Ok(()));
    let (sync_events, synced) = adapter.call(ops::Sync {}).await;
    all_first_events.extend(sync_events);
    assert_eq!(synced, Ok(()));
    assert!(
        all_first_events.iter().any(|event| matches!(
            event,
            Event::TabNavigated { tab_id, url } if tab_id == &tab1 && url == &site.url("/first")
        )),
        "missing TabNavigated in {all_first_events:?}"
    );
    assert!(
        all_first_events.iter().any(|event| matches!(
            event,
            Event::PageLoaded { tab_id, load }
                if tab_id == &tab1 && load.url == site.url("/first") && load.status == Some(200)
        )),
        "missing PageLoaded in {all_first_events:?}"
    );
    assert!(
        all_first_events.iter().any(|event| matches!(
            event,
            Event::NetworkRequestStarted { tab_id, .. } if tab_id == &tab1
        )),
        "missing NetworkRequestStarted in {all_first_events:?}"
    );
    assert!(
        all_first_events.iter().any(|event| matches!(
            event,
            Event::NetworkRequestEnded { tab_id, .. } if tab_id == &tab1
        )),
        "missing NetworkRequestEnded in {all_first_events:?}"
    );

    let (_, nav2) = adapter
        .call(ops::Navigate {
            tab_id: tab1.clone(),
            url: site.url("/second"),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    let nav2 = nav2.unwrap();
    assert_eq!(nav2.url, site.url("/second"));
    assert_eq!(nav2.title, "Second Page");

    let (_, went_back) = adapter
        .call(ops::TraverseHistory {
            tab_id: tab1.clone(),
            direction: HistoryDirection::Back,
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    let went_back = went_back.unwrap();
    assert_eq!(went_back.url, site.url("/first"));
    assert_eq!(went_back.title, "First Page");

    let (_, went_forward) = adapter
        .call(ops::TraverseHistory {
            tab_id: tab1.clone(),
            direction: HistoryDirection::Forward,
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    let went_forward = went_forward.unwrap();
    assert_eq!(went_forward.url, site.url("/second"));
    assert_eq!(went_forward.title, "Second Page");

    let (_, at_end) = adapter
        .call(ops::TraverseHistory {
            tab_id: tab1.clone(),
            direction: HistoryDirection::Forward,
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert_eq!(at_end.unwrap().url, site.url("/second"));

    let (_, hash_nav) = adapter
        .call(ops::Navigate {
            tab_id: tab1.clone(),
            url: site.url("/second#part"),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert_eq!(hash_nav.unwrap().url, site.url("/second#part"));
    let (_, hash_back) = adapter
        .call(ops::TraverseHistory {
            tab_id: tab1.clone(),
            direction: HistoryDirection::Back,
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert_eq!(hash_back.unwrap().url, site.url("/second"));

    let (_, visited1) = adapter
        .call(ops::Navigate {
            tab_id: tab1.clone(),
            url: site.url("/counter"),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert_eq!(visited1.unwrap().title, "Visit 1");
    let (_, reloaded) = adapter
        .call(ops::Reload {
            tab_id: tab1.clone(),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert_eq!(reloaded.unwrap().title, "Visit 2");
    assert_eq!(site.reloads.load(Ordering::Relaxed), 2);

    let (_, settled) = adapter
        .call(ops::Settle {
            tab_id: tab1.clone(),
            include_frames: false,
            quiet_ms: 50,
            timeout_ms: 5_000,
        })
        .await;
    assert_eq!(settled, Ok(()));

    adapter
        .call(ops::Navigate {
            tab_id: tab1.clone(),
            url: site.url("/cookie-set"),
            wait_until: LoadState::Domcontentloaded,
        })
        .await
        .1
        .unwrap();
    let tab1_cookie = adapter
        .call(ops::Navigate {
            tab_id: tab1.clone(),
            url: site.url("/cookie-check"),
            wait_until: LoadState::Domcontentloaded,
        })
        .await
        .1
        .unwrap();
    assert_eq!(tab1_cookie.title, "Cookie:lab=isolated");
    let tab2_cookie = adapter
        .call(ops::Navigate {
            tab_id: tab2.clone(),
            url: site.url("/cookie-check"),
            wait_until: LoadState::Domcontentloaded,
        })
        .await
        .1
        .unwrap();
    assert_eq!(tab2_cookie.title, "Cookie:none");

    let (mut opener_events, opener_tab) = adapter
        .call(ops::Navigate {
            tab_id: tab2.clone(),
            url: site.url("/opener"),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    assert_eq!(opener_tab.unwrap().title, "Opener Page");
    let mut popup_tab_id = None;
    for _ in 0..40 {
        if let Some(tab_id) = opener_events.iter().find_map(|event| {
            if let Event::PageOpened { opened } = event
                && opened.opener_tab_id.as_ref() == Some(&tab2)
            {
                Some(opened.tab.tab_id.clone())
            } else {
                None
            }
        }) {
            popup_tab_id = Some(tab_id);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        let (more, _) = adapter.call(ops::Sync {}).await;
        opener_events.extend(more);
    }
    let popup_tab_id = popup_tab_id.unwrap_or_else(|| {
        panic!("popup never opened; events={opener_events:?}");
    });
    let mut popup_loaded = opener_events.iter().any(|event| {
        matches!(
            event,
            Event::PageLoaded { tab_id, load }
                if tab_id == &popup_tab_id && load.url == site.url("/popup") && load.status == Some(200)
        )
    });
    for _ in 0..40 {
        if popup_loaded {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        let (more, _) = adapter.call(ops::Sync {}).await;
        if more.iter().any(|event| {
            matches!(
                event,
                Event::PageLoaded { tab_id, load }
                    if tab_id == &popup_tab_id
                        && load.url == site.url("/popup")
                        && load.status == Some(200)
            )
        }) {
            popup_loaded = true;
            break;
        }
    }
    assert!(popup_loaded, "popup never reported PageLoaded");
    assert_eq!(
        adapter
            .call(ops::GetUrl {
                tab_id: popup_tab_id.clone()
            })
            .await
            .1,
        Ok(site.url("/popup"))
    );
    assert_eq!(
        adapter
            .call(ops::GetTitle {
                tab_id: popup_tab_id.clone()
            })
            .await
            .1,
        Ok("Popup Page".to_owned())
    );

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
        adapter
            .call(ops::CloseTab {
                tab_id: popup_tab_id
            })
            .await
            .1,
        Ok(())
    );
    assert_eq!(
        adapter
            .call(ops::GetTitle {
                tab_id: tab2.clone()
            })
            .await
            .1,
        Ok("Opener Page".to_owned())
    );

    let (mut closing_events, _) = adapter
        .call(ops::Navigate {
            tab_id: tab2.clone(),
            url: site.url("/self-closing-opener"),
            wait_until: LoadState::Domcontentloaded,
        })
        .await;
    let mut closing_popup_id = None;
    let mut popup_closed = false;
    for _ in 0..60 {
        if closing_popup_id.is_none() {
            closing_popup_id = closing_events.iter().find_map(|event| {
                if let Event::PageOpened { opened } = event
                    && opened.opener_tab_id.as_ref() == Some(&tab2)
                {
                    Some(opened.tab.tab_id.clone())
                } else {
                    None
                }
            });
        }
        if let Some(ref popup_id) = closing_popup_id
            && closing_events
                .iter()
                .any(|event| matches!(event, Event::PageClosed { tab_id } if tab_id == popup_id))
        {
            popup_closed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        let (more, _) = adapter.call(ops::Sync {}).await;
        closing_events.extend(more);
    }
    assert!(
        closing_popup_id.is_some() && popup_closed,
        "self-closing popup did not open and report PageClosed: {closing_events:?}"
    );

    assert_eq!(adapter.call(ops::CloseTab { tab_id: tab2 }).await.1, Ok(()));
    assert_eq!(adapter.call(ops::CloseTab { tab_id: tab1 }).await.1, Ok(()));

    let (stop_events, stopped) = adapter.call(ops::Stop {}).await;
    assert_eq!(stopped, Ok(()));
    assert!(stop_events.contains(&Event::LaunchConfiguration {
        configuration: None
    }));
    assert_no_browser_running(adapter_pid).await;

    let (recover_events, recovered) = adapter.call(ops::Recover {}).await;
    assert_eq!(recovered, Ok(()));
    assert!(recover_events.iter().any(|event| matches!(
        event,
        Event::LaunchConfiguration {
            configuration: Some(_)
        }
    )));
    assert!(!running_for_adapter(adapter_pid).await.is_empty());

    let status = adapter.wait_exit().await;
    assert!(status.success(), "{status:?}");
    assert_no_browser_running(adapter_pid).await;
}

fn unfinished_requests(events: &[Event], tab: &TabId) -> HashSet<String> {
    let mut open = HashSet::new();
    for event in events {
        if let Event::NetworkRequestStarted { tab_id, request } = event
            && tab_id == tab
        {
            open.insert(request.clone());
        } else if let Event::NetworkRequestEnded { tab_id, request } = event
            && tab_id == tab
        {
            open.remove(request);
        }
    }
    open
}

#[tokio::test(flavor = "current_thread")]
async fn a_request_inside_a_cross_site_frame_reaches_network_events_and_holds_settle() {
    let Some(chrome_dir) = chrome_dir_from_env() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let site = FixtureServer::start().await;
    let mut adapter = AdapterProcess::spawn(Some(&chrome_dir));
    let adapter_pid = adapter.pid;
    adapter.connect().await;
    adapter.next().await;
    assert_eq!(adapter.call(ops::Start {}).await.1, Ok(()));
    let tab = TabId::new("tab-1");
    let (mut events, created) = adapter
        .call(ops::CreateTab {
            url: Some(site.url("/cross-site-parent")),
            tab_id: Some(tab.clone()),
            jar: None,
        })
        .await;
    assert_eq!(created.unwrap().title, "Cross Site Parent");
    tokio::time::timeout(Duration::from_secs(10), site.held_arrived.notified())
        .await
        .expect("the cross-site frame never requested /held");

    let mut held = HashSet::new();
    for _ in 0..40 {
        let (more, _) = adapter.call(ops::Sync {}).await;
        events.extend(more);
        held = unfinished_requests(&events, &tab);
        if held.len() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(held.len(), 1, "the held request is not open in {events:?}");

    let began = Instant::now();
    let (more, settled) = adapter
        .call(ops::Settle {
            tab_id: tab.clone(),
            include_frames: false,
            quiet_ms: 50,
            timeout_ms: 1_000,
        })
        .await;
    events.extend(more);
    assert_eq!(settled, Ok(()));
    assert!(
        began.elapsed() >= Duration::from_millis(900),
        "settle returned after {:?} while the frame's request was open",
        began.elapsed()
    );

    site.held_release.add_permits(1);
    for _ in 0..40 {
        if unfinished_requests(&events, &tab).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        let (more, _) = adapter.call(ops::Sync {}).await;
        events.extend(more);
    }
    assert!(
        unfinished_requests(&events, &tab).is_empty(),
        "the released request never ended in {events:?}"
    );
    let began = Instant::now();
    let (_, settled) = adapter
        .call(ops::Settle {
            tab_id: tab,
            include_frames: false,
            quiet_ms: 50,
            timeout_ms: 5_000,
        })
        .await;
    assert_eq!(settled, Ok(()));
    assert!(began.elapsed() < Duration::from_secs(4));

    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(adapter_pid).await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_settle_that_includes_frames_outlasts_a_cross_site_frame_that_draws_itself() {
    let Some(chrome_dir) = chrome_dir_from_env() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let site = FixtureServer::start().await;
    let mut adapter = AdapterProcess::spawn(Some(&chrome_dir));
    let adapter_pid = adapter.pid;
    adapter.connect().await;
    adapter.next().await;
    assert_eq!(adapter.call(ops::Start {}).await.1, Ok(()));
    let tab = TabId::new("tab-1");
    adapter
        .call(ops::CreateTab {
            url: Some(site.url("/drawing-parent")),
            tab_id: Some(tab.clone()),
            jar: None,
        })
        .await
        .1
        .unwrap();

    let began = Instant::now();
    let (_, settled) = adapter
        .call(ops::Settle {
            tab_id: tab.clone(),
            include_frames: true,
            quiet_ms: 300,
            timeout_ms: 10_000,
        })
        .await;
    assert_eq!(settled, Ok(()));
    assert!(began.elapsed() < Duration::from_secs(9));
    let (_, shown) = adapter
        .call(ops::WaitForText {
            tab_id: tab,
            text: "Drawn".to_owned(),
            timeout_ms: 0,
        })
        .await;
    assert_eq!(shown, Ok(()), "settle returned while the frame was drawing");

    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(adapter_pid).await;
}

#[tokio::test(flavor = "current_thread")]
async fn closing_input_while_output_is_full_and_unread_stops_chrome() {
    let Some(chrome_dir) = chrome_dir_from_env() else {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
        return;
    };
    let site = FixtureServer::start().await;
    let mut adapter = AdapterProcess::spawn(Some(&chrome_dir));
    let adapter_pid = adapter.pid;
    adapter.connect().await;
    adapter.next().await;
    assert_eq!(adapter.call(ops::Start {}).await.1, Ok(()));
    let tab = TabId::new("tab-1");
    adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: Some(tab.clone()),
            jar: None,
        })
        .await
        .1
        .unwrap();

    let _navigating = adapter.send(
        ops::Navigate {
            tab_id: tab,
            url: site.url("/flood"),
            wait_until: LoadState::Domcontentloaded,
        },
        30_000,
    );
    adapter.flush().await;
    for _ in 0..300 {
        if site.flooded.load(Ordering::Relaxed) >= FLOODED_ENOUGH {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(site.flooded.load(Ordering::Relaxed) >= FLOODED_ENOUGH);
    assert!(!running_for_adapter(adapter_pid).await.is_empty());

    let status = adapter.wait_exit().await;
    assert!(status.success(), "{status:?}");
    assert_no_browser_running(adapter_pid).await;
}
