#![cfg(test)]

use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use betake_adapter_protocol::types::{
    AdapterError, Bounds, Capabilities, Capability, Cover, CoverControl, CoverScroll, Dialog,
    DialogKind, DownloadFailure, DownloadWait, DownloadedFile, ElementMatch, EmbeddedDataKind,
    EmbeddedScript, ErrorCode, Frame, HistoryDirection, JsonResponse, LaunchConfiguration,
    LaunchFailed, LoadState, LookupKind, Media, MediaBody, MediaKind, MetaTag, ObservationFailed,
    ObservationFailure, PageData, PageLoad, PageOpened, PlainFailure, Point, ScrollDirection,
    ShownDocument, ShownFile, SkippedData, SkippedResponse, SkippedResponses, SkippedScript,
    SkippedScripts, SnapshotEntry, SnapshotFrame, SnapshotNode, StreamEndReason, Tab, UploadFile,
    WindowRoom, WindowSize,
};
use betake_adapter_protocol::{
    AdapterMessage, AnyCall, AnyOutcome, BrokerMessage, BrokerSession, Bytes, Call, DeadlineMs,
    ElementTarget, Encoded, Event, FiniteF64, FrameReader, FromAdapter, HoldId, Json, MINORS,
    Operation, Outcome, Reply, Request, RequestId, StreamId, TabId, Ticket, decode_from_adapter,
    ops,
};
use betake_lab_adapter::fake::{
    CACHED_PICTURE, CONFIRMS, CONFIRMS_TWICE, ECHO_SCRIPT, FRAMED, FakeBackend, INNER, JPEG,
    NEVER_LOADS, NO_CHOOSER, OPENED_PAGE, OPENS_A_PAGE, PICTURE, PNG, PNG_BYTES, PROMPTS, REFUSES,
    SLOW_SCRIPT, THROWING_SCRIPT, TITLE_SCRIPT,
};
use betake_lab_adapter::{
    Backend, CapturedJson, Chosen, DialogKey, DownloadEnd, DownloadKey, EvaluateFailure,
    Evaluation, EventSink, Failure, FrameInfo, FrameKey, JsonWait, KeyEvent, MediaArrival,
    MediaExpectation, MouseEvent, NavigateFailure, PageKey, ScreenshotClip, ServeError, declared,
    serve,
};
use serde_json::{Value, json};
use tokio::io::{
    AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf, ReadHalf, WriteHalf,
};
use tokio::task::JoinHandle;
use tokio::time::Instant;

const PAGE: &str = "https://fake.test/page";

struct Lab {
    session: BrokerSession,
    pipe: DuplexStream,
    backend: FakeBackend,
    served: JoinHandle<Result<(), ServeError>>,
}

fn tab() -> TabId {
    TabId::new("tab-a")
}

fn failed(code: ErrorCode, detail: &str) -> AdapterError {
    AdapterError::Failed(PlainFailure {
        code,
        detail: detail.to_owned(),
    })
}

fn target(token: &str) -> Option<ElementTarget> {
    ElementTarget::new(token)
}

fn node(depth: i64, role: &str, name: Option<&str>, token: Option<&str>) -> SnapshotEntry {
    SnapshotEntry::Node(SnapshotNode {
        depth,
        role: role.to_owned(),
        name: name.map(str::to_owned),
        states: Vec::new(),
        target: token.and_then(target),
        interactive: matches!(role, "link" | "textbox" | "button"),
    })
}

impl Lab {
    async fn connected() -> (Self, FromAdapter) {
        Self::connected_through(1 << 20).await
    }

    async fn connected_through(pipe_bytes: usize) -> (Self, FromAdapter) {
        Self::connected_via(pipe_bytes, |input, output| (input, output)).await
    }

    async fn connected_via<I, O>(
        pipe_bytes: usize,
        wrap: impl FnOnce(ReadHalf<DuplexStream>, WriteHalf<DuplexStream>) -> (I, O),
    ) -> (Self, FromAdapter)
    where
        I: AsyncRead + Unpin + Send + 'static,
        O: AsyncWrite + Unpin + Send + 'static,
    {
        let (pipe, theirs) = tokio::io::duplex(pipe_bytes);
        let (input, output) = tokio::io::split(theirs);
        let (input, output) = wrap(input, output);
        let backend = FakeBackend::default();
        let served = tokio::spawn(serve(backend.clone(), input, output));
        let mut lab = Self {
            session: BrokerSession::new(MINORS.to_vec()).unwrap(),
            pipe,
            backend,
            served,
        };
        lab.flush().await;
        let welcome = lab.next().await;
        (lab, welcome)
    }

    async fn started() -> Self {
        Self::started_through(1 << 20).await
    }

    async fn started_through(pipe_bytes: usize) -> Self {
        Self::connected_through(pipe_bytes).await.0.start().await
    }

    async fn start(mut self) -> Self {
        self.next().await;
        self.call(ops::Start {}).await.1.unwrap();
        let created = self
            .call(ops::CreateTab {
                url: None,
                tab_id: Some(tab()),
                jar: None,
            })
            .await;
        assert_eq!(created.0, []);
        self
    }

    async fn flush(&mut self) {
        while let Some(encoded) = self.session.poll_transmit() {
            for chunk in encoded.chunks() {
                self.pipe.write_all(chunk).await.unwrap();
            }
        }
        self.session.transmitted();
    }

    async fn next(&mut self) -> FromAdapter {
        loop {
            if let Some(message) = self.session.poll_message().unwrap() {
                return message;
            }
            let read = self.pipe.read_buf(self.session.buffer_mut()).await.unwrap();
            assert_ne!(read, 0, "the adapter closed its output");
        }
    }

    fn send<C: Call>(&mut self, call: C, deadline_ms: i64) -> Ticket<C> {
        self.session
            .send(call, Some(DeadlineMs::new(deadline_ms).unwrap()))
            .unwrap()
    }

    async fn finish<C: Call>(&mut self, ticket: &Ticket<C>) -> (Vec<Event>, Outcome<C::Output>) {
        self.flush().await;
        let mut events = Vec::new();
        loop {
            match self.next().await {
                FromAdapter::Event(event) => events.push(event),
                FromAdapter::Completed(completion) => {
                    let outcome = ticket
                        .claim(completion)
                        .unwrap_or_else(|other| panic!("a result for request {}", other.id()));
                    return (events, outcome);
                }
                other @ (FromAdapter::Welcomed(_)
                | FromAdapter::Refused(_)
                | FromAdapter::Violation(_)) => panic!("unexpected {other:?}"),
            }
        }
    }

    async fn call<C: Call>(&mut self, call: C) -> (Vec<Event>, Outcome<C::Output>) {
        let ticket = self.send(call, 30_000);
        self.finish(&ticket).await
    }

    async fn navigate(&mut self, url: &str) -> (Vec<Event>, Outcome<Tab>) {
        self.call(ops::Navigate {
            tab_id: tab(),
            url: url.to_owned(),
            wait_until: LoadState::Domcontentloaded,
        })
        .await
    }

    async fn write(&mut self, encoded: &Encoded) -> bool {
        for chunk in encoded.chunks() {
            if self.pipe.write_all(chunk).await.is_err() {
                return false;
            }
        }
        true
    }

    async fn flood(&mut self) {
        while let Some(encoded) = self.session.poll_transmit() {
            if !self.write(&encoded).await {
                return;
            }
            self.session.transmitted();
        }
    }

    async fn quiet(&mut self) {
        assert_eq!(self.call(ops::Sync {}).await, (Vec::new(), Ok(())));
    }
}

fn loading(url: &str, request: &str) -> Vec<Event> {
    vec![
        Event::NetworkRequestStarted {
            tab_id: tab(),
            request: request.to_owned(),
        },
        Event::TabNavigated {
            tab_id: tab(),
            url: url.to_owned(),
        },
        Event::PageLoaded {
            tab_id: tab(),
            load: PageLoad {
                url: url.to_owned(),
                status: Some(200),
            },
        },
        Event::NetworkRequestEnded {
            tab_id: tab(),
            request: request.to_owned(),
        },
    ]
}

#[tokio::test(start_paused = true)]
async fn the_welcome_names_the_engine_and_declares_exactly_its_static_capabilities() {
    let (mut lab, welcome) = Lab::connected().await;

    let FromAdapter::Welcomed(welcome) = welcome else {
        panic!("no welcome: {welcome:?}");
    };
    assert_eq!(
        (
            welcome.engine.name.as_str(),
            welcome.engine.version.as_str()
        ),
        ("fake", "1.0")
    );
    assert_eq!(
        Some(welcome.capabilities),
        Capabilities::new(FakeBackend::CAPABILITIES.iter().copied())
    );
    assert!(matches!(
        lab.next().await,
        FromAdapter::Event(Event::LaunchConfiguration {
            configuration: None
        })
    ));
    let (events, started) = lab.call(ops::Start {}).await;
    assert!(matches!(
        events.as_slice(),
        [Event::LaunchConfiguration {
            configuration: Some(_)
        }]
    ));
    assert_eq!(started, Ok(()));
}

#[tokio::test(start_paused = true)]
async fn events_the_engine_reported_precede_the_result_and_the_result_reflects_them() {
    let mut lab = Lab::started().await;

    let (events, navigated) = lab.navigate(PAGE).await;
    assert_eq!(events, loading(PAGE, "request-1"));
    assert_eq!(
        navigated,
        Ok(Tab {
            tab_id: tab(),
            url: PAGE.to_owned(),
            title: format!("Fake {PAGE}"),
        })
    );

    let (events, _) = lab.navigate(OPENS_A_PAGE).await;
    let mut expected = loading(OPENS_A_PAGE, "request-2");
    expected.push(Event::PageOpened {
        opened: PageOpened {
            tab: Tab {
                tab_id: TabId::new("tab-1"),
                url: OPENED_PAGE.to_owned(),
                title: String::new(),
            },
            opener_tab_id: Some(tab()),
            private: false,
        },
    });
    assert_eq!(events, expected);

    let (events, refused) = lab.navigate(REFUSES).await;
    assert_eq!(events, []);
    assert!(matches!(refused, Err(AdapterError::NavigationFailed(_))));
}

#[tokio::test(start_paused = true)]
async fn a_cancelled_request_and_an_expired_one_each_end_with_exactly_one_result() {
    let mut lab = Lab::started().await;
    let never = ops::Navigate {
        tab_id: tab(),
        url: NEVER_LOADS.to_owned(),
        wait_until: LoadState::Domcontentloaded,
    };

    let cancelled = lab.send(never.clone(), 30_000);
    lab.flush().await;
    assert!(lab.session.cancel(&cancelled).unwrap());
    assert_eq!(
        lab.finish(&cancelled).await,
        (Vec::new(), Err(AdapterError::Cancelled))
    );
    lab.quiet().await;

    let expired = lab.send(never, 50);
    let sent = Instant::now();
    assert_eq!(
        lab.finish(&expired).await,
        (Vec::new(), Err(AdapterError::DeadlineExpired))
    );
    assert_eq!(sent.elapsed().as_millis(), 50);
    lab.quiet().await;
}

#[tokio::test]
async fn a_request_that_waits_to_run_past_its_deadline_expires_before_it_reaches_the_engine() {
    let mut lab = Lab::started().await;
    lab.backend.hog("window_room", Duration::from_millis(100));

    let hogging = lab.send(ops::WindowRoom { tab_id: tab() }, 30_000);
    let late = lab.send(ops::CheckHealth {}, 20);
    lab.flush().await;

    assert!(lab.finish(&hogging).await.1.is_ok());
    assert_eq!(
        lab.finish(&late).await,
        (Vec::new(), Err(AdapterError::DeadlineExpired))
    );
    assert!(!lab.backend.calls().contains(&"round_trip".to_owned()));
}

#[tokio::test]
async fn a_request_woken_past_its_deadline_by_a_freed_lock_expires_before_it_reaches_the_engine() {
    let mut lab = Lab::started().await;
    let gate = lab.backend.gate("start_frames");
    lab.backend.hog("window_room", Duration::from_millis(200));

    let open = lab.send(ops::StreamFramesOpen { tab_id: tab() }, 30_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    let close = lab.send(ops::CloseTab { tab_id: tab() }, 100);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    let hogging = lab.send(ops::WindowRoom { tab_id: tab() }, 30_000);
    lab.flush().await;
    gate.open();

    assert_eq!(lab.finish(&open).await.1, Ok(()));
    assert!(lab.finish(&hogging).await.1.is_ok());
    assert_eq!(
        lab.finish(&close).await.1,
        Err(AdapterError::DeadlineExpired)
    );
    let calls = lab.backend.calls();
    assert!(
        !calls
            .iter()
            .any(|call| call == "stop_frames" || call == "close_page"),
        "{calls:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_snapshot_reads_the_page_and_its_frames_through_the_injected_code() {
    let mut lab = Lab::started().await;
    lab.navigate(FRAMED).await.1.unwrap();

    let (_, captured) = lab
        .call(ops::Capture {
            tab_id: tab(),
            target: None,
        })
        .await;
    let captured = captured.unwrap();
    assert_eq!(captured.url, FRAMED);
    assert_eq!(
        captured.document.entries.entries(),
        [
            node(0, "document", None, None),
            node(1, "heading", Some("Fake page"), Some("0:main:e1")),
            node(1, "link", Some("More"), Some("0:main:e2")),
            node(1, "textbox", Some("Search"), Some("0:main:e3")),
            node(2, "text", Some("typed"), None),
            node(1, "paragraph", None, None),
            node(2, "text", Some("Plain words"), None),
            SnapshotEntry::Frame(SnapshotFrame {
                depth: 1,
                loaded: true,
                target: target("0:main:e4"),
                url: Some(INNER.to_owned()),
            }),
            node(2, "document", None, None),
            node(3, "button", Some("Inner"), Some("1:inner:e1")),
        ]
    );
    let installs: Vec<String> = lab
        .backend
        .calls()
        .into_iter()
        .filter(|call| call.starts_with("install"))
        .collect();
    assert_eq!(installs, ["install top", "install child"]);

    let (_, link) = lab
        .call(ops::Find {
            tab_id: tab(),
            kind: LookupKind::Role,
            query: " Link ".to_owned(),
            name: Some("more".to_owned()),
            limit: Some(1),
        })
        .await;
    assert_eq!(
        link,
        Ok(vec![ElementMatch {
            role: "link".to_owned(),
            name: Some("More".to_owned()),
            target: target("0:main:e2"),
            text: None,
            name_mismatch: false,
        }])
    );

    let (_, detached) = lab
        .call(ops::Capture {
            tab_id: tab(),
            target: target("0:gone:e9"),
        })
        .await;
    assert_eq!(
        detached.unwrap_err(),
        AdapterError::ObservationFailed(ObservationFailed {
            failure: ObservationFailure::TargetDetached,
        })
    );

    let (_, unknown) = lab
        .call(ops::Capture {
            tab_id: TabId::new("nowhere"),
            target: None,
        })
        .await;
    assert_eq!(
        unknown.unwrap_err(),
        failed(ErrorCode::NotFound, "tab was not found")
    );
}

#[tokio::test(start_paused = true)]
async fn concurrent_first_reads_install_the_page_code_once_and_keep_each_others_refs() {
    let mut lab = Lab::started().await;
    lab.navigate(PAGE).await.1.unwrap();
    let capture = |token: Option<&str>| ops::Capture {
        tab_id: tab(),
        target: token.and_then(target),
    };

    let tickets = [
        lab.send(capture(None), 30_000),
        lab.send(capture(None), 30_000),
    ];
    lab.flush().await;
    let mut captured = Vec::new();
    while captured.len() < tickets.len() {
        if let FromAdapter::Completed(completion) = lab.next().await {
            let claimed = tickets[0]
                .claim(completion)
                .or_else(|completion| tickets[1].claim(completion))
                .unwrap_or_else(|other| panic!("a result for request {}", other.id()));
            captured.push(claimed.unwrap());
        }
    }
    let [first, second] = captured.as_slice() else {
        unreachable!();
    };

    assert_eq!(first.document.entries, second.document.entries);
    assert_eq!(
        first.document.entries.entries()[2],
        node(1, "link", Some("More"), Some("0:main:e2"))
    );
    assert!(lab.call(capture(Some("0:main:e2"))).await.1.is_ok());
    let installs: Vec<String> = lab
        .backend
        .calls()
        .into_iter()
        .filter(|call| call.starts_with("install"))
        .collect();
    assert_eq!(installs, ["install top"]);
}

#[tokio::test(start_paused = true)]
async fn a_first_read_waits_for_the_page_code_install_but_not_for_another_reads_script() {
    let mut lab = Lab::started().await;
    lab.navigate(PAGE).await.1.unwrap();
    let installing = lab.backend.gate("install");
    let gate = lab.backend.gate("slow_script");
    let script = |script: &str| ops::RunPageScript {
        tab_id: tab(),
        script: script.to_owned(),
        argument: Json::Null,
    };

    let slow = lab.send(script(SLOW_SCRIPT), 30_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    let title = lab.send(script(TITLE_SCRIPT), 1_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    installing.open();
    assert_eq!(
        lab.finish(&title).await,
        (Vec::new(), Ok(Json::String(format!("Fake {PAGE}"))))
    );
    gate.open();
    assert_eq!(lab.finish(&slow).await, (Vec::new(), Ok(Json::Null)));
    let installs: Vec<String> = lab
        .backend
        .calls()
        .into_iter()
        .filter(|call| call.starts_with("install"))
        .collect();
    assert_eq!(installs, ["install top"]);
}

#[tokio::test(start_paused = true)]
async fn page_reads_answer_from_the_page_and_waits_keep_their_own_budgets() {
    let mut lab = Lab::started().await;
    lab.navigate(PAGE).await.1.unwrap();
    let script = |script: &str, argument: Json| ops::RunPageScript {
        tab_id: tab(),
        script: script.to_owned(),
        argument,
    };

    let (_, title) = lab.call(script(TITLE_SCRIPT, Json::Null)).await;
    assert_eq!(title, Ok(Json::String(format!("Fake {PAGE}"))));
    let echoed = Json::Array(vec![Json::Int(7), Json::String("é".to_owned()), Json::Null].into());
    let (_, echo) = lab.call(script(ECHO_SCRIPT, echoed.clone())).await;
    assert_eq!(echo, Ok(echoed));
    let (_, thrown) = lab.call(script(THROWING_SCRIPT, Json::Null)).await;
    assert!(matches!(thrown, Err(AdapterError::DriverFailure(_))));

    let wait = |text: &str| ops::WaitForText {
        tab_id: tab(),
        text: text.to_owned(),
        timeout_ms: 300,
    };
    assert_eq!(lab.call(wait("Fake page")).await.1, Ok(()));
    let asked = Instant::now();
    assert_eq!(
        lab.call(wait("absent")).await.1,
        Err(failed(ErrorCode::WaitTimeout, "text wait timed out"))
    );
    assert_eq!(asked.elapsed().as_millis(), 300);

    let (_, url) = lab
        .call(ops::WaitForUrl {
            tab_id: tab(),
            url_glob: "https://*.test/pa?e".to_owned(),
            timeout_ms: 300,
        })
        .await;
    assert_eq!(url, Ok(()));
    let asked = Instant::now();
    let (_, settled) = lab
        .call(ops::Settle {
            tab_id: tab(),
            include_frames: false,
            quiet_ms: 500,
            timeout_ms: 5000,
        })
        .await;
    assert_eq!((settled, asked.elapsed().as_millis()), (Ok(()), 0));
}

#[tokio::test(start_paused = true)]
async fn a_frame_stream_carries_frames_from_its_open_to_its_close_and_no_further() {
    let mut lab = Lab::started().await;
    let frame = |width| Frame {
        jpeg: Bytes::from_static(JPEG),
        width,
        height: 1,
    };

    let open = lab.send(ops::StreamFramesOpen { tab_id: tab() }, 30_000);
    let stream = StreamId::from(open.id());
    assert_eq!(lab.finish(&open).await, (Vec::new(), Ok(())));
    let FromAdapter::Event(first) = lab.next().await else {
        panic!("no frame followed the open");
    };
    assert_eq!(
        first,
        Event::StreamFrame {
            stream,
            frame: frame(1)
        }
    );
    let (events, _) = lab.call(ops::Sync {}).await;
    assert_eq!(
        events,
        [Event::StreamFrame {
            stream,
            frame: frame(2)
        }]
    );
    assert_eq!(
        lab.call(ops::StreamClose { stream }).await,
        (Vec::new(), Ok(()))
    );
    lab.quiet().await;

    let unopened = lab.send(ops::StreamFramesOpen { tab_id: tab() }, 30_000);
    assert!(lab.session.cancel(&unopened).unwrap());
    assert_eq!(
        lab.finish(&unopened).await,
        (Vec::new(), Err(AdapterError::Cancelled))
    );
    lab.quiet().await;

    let open = lab.send(ops::StreamFramesOpen { tab_id: tab() }, 30_000);
    let stream = StreamId::from(open.id());
    lab.finish(&open).await.1.unwrap();
    assert!(matches!(
        lab.next().await,
        FromAdapter::Event(Event::StreamFrame { .. })
    ));
    assert_eq!(
        lab.call(ops::CloseTab { tab_id: tab() }).await,
        (
            vec![Event::StreamEnded {
                stream,
                reason: StreamEndReason::TabClosed,
            }],
            Ok(())
        )
    );
    assert_eq!(
        lab.call(ops::StreamClose { stream }).await,
        (Vec::new(), Ok(()))
    );
    let frames: Vec<String> = lab
        .backend
        .calls()
        .into_iter()
        .filter(|call| call.ends_with("_frames"))
        .collect();
    assert_eq!(
        frames,
        ["start_frames", "stop_frames", "start_frames", "stop_frames"]
    );
}

#[tokio::test(start_paused = true)]
async fn a_pending_open_sends_its_result_before_its_frames_and_later_results_after_them() {
    let mut lab = Lab::started().await;
    let gate = lab.backend.gate("start_frames");

    let open = lab.send(ops::StreamFramesOpen { tab_id: tab() }, 30_000);
    let stream = StreamId::from(open.id());
    let sync = lab.send(ops::Sync {}, 30_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    gate.open();

    let mut seen = Vec::new();
    loop {
        let message = lab.next().await;
        if let FromAdapter::Event(Event::StreamFrame { stream: of, frame }) = &message
            && *of == stream
        {
            seen.push(format!("frame {}", frame.width));
            continue;
        }
        let FromAdapter::Completed(completion) = message else {
            panic!("unexpected {message:?}");
        };
        match open.claim(completion) {
            Ok(opened) => {
                assert_eq!(opened, Ok(()));
                seen.push("open".to_owned());
            }
            Err(completion) => {
                assert_eq!(sync.claim(completion), Ok(Ok(())));
                seen.push("sync".to_owned());
                break;
            }
        }
    }
    assert_eq!(seen, ["open", "frame 1", "frame 2", "sync"]);
}

#[tokio::test(start_paused = true)]
async fn a_frame_flood_is_capped_while_its_stream_is_open_or_still_opening() {
    let mut lab = Lab::started().await;
    let frames = |events: &[Event]| {
        events
            .iter()
            .map(|event| {
                let Event::StreamFrame { frame, .. } = event else {
                    panic!("unexpected {event:?}");
                };
                frame.width
            })
            .collect::<Vec<_>>()
    };

    let open = lab.send(ops::StreamFramesOpen { tab_id: tab() }, 30_000);
    lab.finish(&open).await.1.unwrap();
    lab.backend.flood_frames(1000);
    let (events, synced) = lab.call(ops::Sync {}).await;
    assert_eq!(synced, Ok(()));
    let open_widths = frames(&events);
    assert_eq!(open_widths.len(), 66);
    assert!(open_widths.is_sorted());
    lab.call(ops::StreamClose {
        stream: StreamId::from(open.id()),
    })
    .await
    .1
    .unwrap();

    let gate = lab.backend.gate("start_frames");
    let open = lab.send(ops::StreamFramesOpen { tab_id: tab() }, 30_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    lab.backend.flood_frames(1000);
    gate.open();
    assert_eq!(lab.finish(&open).await, (Vec::new(), Ok(())));
    let (events, synced) = lab.call(ops::Sync {}).await;
    assert_eq!(synced, Ok(()));
    assert_eq!(frames(&events).len(), 65);
}

#[tokio::test(start_paused = true)]
async fn a_broker_that_falls_too_far_behind_is_dropped_and_the_engine_stopped() {
    let mut lab = Lab::started().await;

    lab.backend.flood_requests(20_000);

    let served = tokio::time::timeout(Duration::from_secs(5), &mut lab.served).await;
    assert!(
        matches!(served, Ok(Ok(Err(ServeError::Overwhelmed(_))))),
        "{served:?}"
    );
    assert_eq!(lab.backend.calls().last().map(String::as_str), Some("stop"));
}

#[tokio::test(start_paused = true)]
async fn a_closing_tab_opens_no_stream_and_a_cancelled_close_leaves_its_engine_close_reported() {
    let mut lab = Lab::started().await;
    let gate = lab.backend.gate("close_page");

    let close = lab.send(ops::CloseTab { tab_id: tab() }, 30_000);
    lab.flush().await;
    let open = lab.send(ops::StreamFramesOpen { tab_id: tab() }, 30_000);
    assert_eq!(
        lab.finish(&open).await,
        (
            Vec::new(),
            Err(failed(
                ErrorCode::BrowserStateChanged,
                "the tab closed during the request"
            ))
        )
    );
    assert!(lab.session.cancel(&close).unwrap());
    assert_eq!(
        lab.finish(&close).await,
        (Vec::new(), Err(AdapterError::Cancelled))
    );

    gate.open();
    lab.backend.close_pages();
    assert_eq!(
        lab.call(ops::Sync {}).await,
        (vec![Event::PageClosed { tab_id: tab() }], Ok(()))
    );
    assert!(!lab.backend.calls().contains(&"start_frames".to_owned()));
}

#[tokio::test(start_paused = true)]
async fn a_tab_stays_closing_until_its_last_close_ends_and_its_engine_close_is_reported_once() {
    let mut lab = Lab::started().await;
    let _gate = lab.backend.gate("close_page");

    let first = lab.send(ops::CloseTab { tab_id: tab() }, 30_000);
    let second = lab.send(ops::CloseTab { tab_id: tab() }, 30_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(lab.session.cancel(&first).unwrap());
    assert_eq!(
        lab.finish(&first).await,
        (Vec::new(), Err(AdapterError::Cancelled))
    );
    let open = lab.send(ops::StreamFramesOpen { tab_id: tab() }, 30_000);
    assert_eq!(
        lab.finish(&open).await.1,
        Err(failed(
            ErrorCode::BrowserStateChanged,
            "the tab closed during the request"
        ))
    );

    lab.backend.close_pages();
    lab.quiet().await;
    assert!(lab.session.cancel(&second).unwrap());
    assert_eq!(
        lab.finish(&second).await,
        (
            vec![Event::PageClosed { tab_id: tab() }],
            Err(AdapterError::Cancelled)
        )
    );
    lab.quiet().await;
    assert!(!lab.backend.calls().contains(&"start_frames".to_owned()));
}

#[tokio::test(start_paused = true)]
async fn a_close_cut_short_by_engine_shutdown_adds_no_second_page_closed() {
    let mut lab = Lab::started().await;
    let _gate = lab.backend.gate("close_page");

    let close = lab.send(ops::CloseTab { tab_id: tab() }, 30_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert_eq!(
        lab.call(ops::Stop {}).await,
        (
            vec![
                Event::PageClosed { tab_id: tab() },
                Event::LaunchConfiguration {
                    configuration: None
                },
            ],
            Ok(())
        )
    );
    assert!(lab.session.cancel(&close).unwrap());
    assert_eq!(
        lab.finish(&close).await,
        (Vec::new(), Err(AdapterError::Cancelled))
    );
    assert_eq!(lab.call(ops::Sync {}).await.0, []);
}

#[tokio::test(start_paused = true)]
async fn an_engine_close_during_two_closes_is_reported_once_after_both_end() {
    let mut lab = Lab::started().await;
    let _gate = lab.backend.gate("close_page");

    let first = lab.send(ops::CloseTab { tab_id: tab() }, 30_000);
    let second = lab.send(ops::CloseTab { tab_id: tab() }, 30_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    lab.backend.close_pages();
    lab.quiet().await;

    assert!(lab.session.cancel(&first).unwrap());
    assert_eq!(
        lab.finish(&first).await,
        (Vec::new(), Err(AdapterError::Cancelled))
    );
    lab.quiet().await;
    assert!(lab.session.cancel(&second).unwrap());
    assert_eq!(
        lab.finish(&second).await,
        (
            vec![Event::PageClosed { tab_id: tab() }],
            Err(AdapterError::Cancelled)
        )
    );
    lab.quiet().await;
}

#[tokio::test(start_paused = true)]
async fn an_engine_close_withheld_for_a_closing_tab_is_reported_when_the_engine_stops() {
    let mut lab = Lab::started().await;
    let _gate = lab.backend.gate("close_page");

    let close = lab.send(ops::CloseTab { tab_id: tab() }, 30_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    lab.backend.close_pages();
    lab.quiet().await;
    assert_eq!(
        lab.call(ops::Stop {}).await,
        (
            vec![
                Event::PageClosed { tab_id: tab() },
                Event::LaunchConfiguration {
                    configuration: None
                },
            ],
            Ok(())
        )
    );
    assert!(lab.session.cancel(&close).unwrap());
    assert_eq!(
        lab.finish(&close).await,
        (Vec::new(), Err(AdapterError::Cancelled))
    );
    assert_eq!(lab.call(ops::Sync {}).await.0, []);
}

#[tokio::test(start_paused = true)]
async fn a_close_cancelled_after_it_paused_a_stream_resumes_its_frames() {
    let mut lab = Lab::started().await;
    let open = lab.send(ops::StreamFramesOpen { tab_id: tab() }, 30_000);
    let stream = StreamId::from(open.id());
    lab.finish(&open).await.1.unwrap();
    lab.next().await;
    let _gate = lab.backend.gate("close_page");

    let close = lab.send(ops::CloseTab { tab_id: tab() }, 30_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(lab.session.cancel(&close).unwrap());
    assert_eq!(
        lab.finish(&close).await,
        (Vec::new(), Err(AdapterError::Cancelled))
    );
    let (events, synced) = lab.call(ops::Sync {}).await;

    assert_eq!(synced, Ok(()));
    assert!(!events.is_empty());
    assert!(
        events
            .iter()
            .all(|event| matches!(event, Event::StreamFrame { stream: of, .. } if *of == stream)),
        "{events:?}"
    );
    let frames: Vec<String> = lab
        .backend
        .calls()
        .into_iter()
        .filter(|call| call.ends_with("_frames"))
        .collect();
    assert_eq!(frames, ["start_frames", "stop_frames", "start_frames"]);
}

fn frame_calls(lab: &Lab) -> Vec<String> {
    lab.backend
        .calls()
        .into_iter()
        .filter(|call| call.ends_with("_frames"))
        .collect()
}

async fn streaming(lab: &mut Lab) -> StreamId {
    let open = lab.send(ops::StreamFramesOpen { tab_id: tab() }, 30_000);
    lab.finish(&open).await.1.unwrap();
    lab.next().await;
    StreamId::from(open.id())
}

#[tokio::test(start_paused = true)]
async fn a_second_stream_shares_the_frames_the_first_started() {
    let mut lab = Lab::started().await;
    streaming(&mut lab).await;
    let second = lab.send(ops::StreamFramesOpen { tab_id: tab() }, 30_000);
    lab.finish(&second).await.1.unwrap();
    assert_eq!(frame_calls(&lab), ["start_frames"]);
}

#[tokio::test(start_paused = true)]
async fn a_window_size_that_is_not_positive_is_refused_before_the_engine() {
    let mut lab = Lab::started().await;
    for (width, height) in [(0, 600), (800, -1)] {
        assert_eq!(
            lab.call(ops::SizeWindow {
                tab_id: tab(),
                size: Some(WindowSize { width, height }),
            })
            .await,
            (
                Vec::new(),
                Err(failed(
                    ErrorCode::InvalidTarget,
                    "a window size must be positive"
                ))
            )
        );
    }
    assert!(
        !lab.backend
            .calls()
            .iter()
            .any(|call| call.starts_with("size_window"))
    );
}

#[tokio::test(start_paused = true)]
async fn a_stream_opened_while_a_cancelled_one_is_released_starts_its_own_frames() {
    let mut lab = Lab::started().await;
    let gate = lab.backend.gate("start_frames");
    let first = lab.send(ops::StreamFramesOpen { tab_id: tab() }, 30_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    let second = lab.send(ops::StreamFramesOpen { tab_id: tab() }, 30_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(lab.session.cancel(&first).unwrap());
    assert_eq!(lab.finish(&first).await.1, Err(AdapterError::Cancelled));
    gate.open();
    lab.finish(&second).await.1.unwrap();
    assert_eq!(lab.call(ops::Sync {}).await.1, Ok(()));
    assert_eq!(frame_calls(&lab), ["start_frames", "start_frames"]);

    let (_, closed) = lab
        .call(ops::StreamClose {
            stream: StreamId::from(second.id()),
        })
        .await;
    assert_eq!(closed, Ok(()));
    assert_eq!(
        frame_calls(&lab),
        ["start_frames", "start_frames", "stop_frames"]
    );
}

#[tokio::test(start_paused = true)]
async fn a_stream_whose_frames_cannot_resume_after_a_cancelled_close_ends_as_failed() {
    let mut lab = Lab::started().await;
    let stream = streaming(&mut lab).await;
    let _gate = lab.backend.gate("close_page");

    let close = lab.send(ops::CloseTab { tab_id: tab() }, 30_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    lab.backend.fail("start_frames");
    assert!(lab.session.cancel(&close).unwrap());
    assert_eq!(
        lab.finish(&close).await,
        (Vec::new(), Err(AdapterError::Cancelled))
    );

    assert_eq!(
        lab.call(ops::Sync {}).await,
        (
            vec![Event::StreamEnded {
                stream,
                reason: StreamEndReason::Failed,
            }],
            Ok(())
        )
    );
    assert_eq!(
        frame_calls(&lab),
        ["start_frames", "stop_frames", "start_frames"]
    );
}

#[tokio::test(start_paused = true)]
async fn a_close_the_engine_fails_resumes_its_paused_frames_before_its_result() {
    let mut lab = Lab::started().await;
    let stream = streaming(&mut lab).await;
    lab.backend.fail("close_page");

    let (events, closed) = lab.call(ops::CloseTab { tab_id: tab() }).await;

    assert!(closed.is_err(), "{closed:?}");
    assert!(
        matches!(events.as_slice(), [Event::StreamFrame { stream: of, .. }] if *of == stream),
        "{events:?}"
    );
    assert_eq!(
        frame_calls(&lab),
        ["start_frames", "stop_frames", "start_frames"]
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_close_cancelled_while_its_frames_resume_still_ends_a_stream_they_fail_for() {
    let mut lab = Lab::started().await;
    let stream = streaming(&mut lab).await;
    lab.backend.fail("close_page");
    let gate = lab.backend.gate("start_frames");

    let close = lab.send(ops::CloseTab { tab_id: tab() }, 30_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    lab.backend.fail("start_frames");
    assert!(lab.session.cancel(&close).unwrap());
    assert_eq!(lab.finish(&close).await.1, Err(AdapterError::Cancelled));
    gate.open();

    let (events, synced) = lab.call(ops::Sync {}).await;
    assert_eq!(synced, Ok(()));
    assert_eq!(
        events.last(),
        Some(&Event::StreamEnded {
            stream,
            reason: StreamEndReason::Failed,
        }),
        "{events:?}"
    );
    assert_eq!(
        frame_calls(&lab),
        ["start_frames", "stop_frames", "start_frames"]
    );
}

#[tokio::test(start_paused = true)]
async fn a_stream_close_cancelled_while_its_frames_stop_still_stops_them() {
    let mut lab = Lab::started().await;
    let stream = streaming(&mut lab).await;
    let gate = lab.backend.gate("stop_frames");

    let close = lab.send(ops::StreamClose { stream }, 30_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(lab.session.cancel(&close).unwrap());
    assert_eq!(lab.finish(&close).await.1, Err(AdapterError::Cancelled));
    gate.open();
    lab.call(ops::Sync {}).await.1.unwrap();

    assert!(!lab.backend.capturing());
}

fn engine_stopped(stream: StreamId) -> Vec<Event> {
    vec![
        Event::StreamEnded {
            stream,
            reason: StreamEndReason::EngineStopped,
        },
        Event::PageClosed { tab_id: tab() },
        Event::LaunchConfiguration {
            configuration: None,
        },
    ]
}

#[tokio::test(start_paused = true)]
async fn a_stop_cancelled_while_the_engine_stops_still_ends_its_streams_and_tabs() {
    let mut lab = Lab::started().await;
    let stream = streaming(&mut lab).await;
    let gate = lab.backend.gate("stop");

    let stop = lab.send(ops::Stop {}, 30_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(lab.session.cancel(&stop).unwrap());
    assert_eq!(
        lab.finish(&stop).await,
        (Vec::new(), Err(AdapterError::Cancelled))
    );
    gate.open();
    tokio::time::sleep(Duration::from_millis(1)).await;

    assert_eq!(
        lab.call(ops::Sync {}).await,
        (
            engine_stopped(stream),
            Err(failed(
                ErrorCode::BrowserCrashed,
                "the browser is not running"
            ))
        )
    );
}

#[tokio::test(start_paused = true)]
async fn a_start_after_a_cancelled_stop_launches_once_the_engine_has_stopped() {
    let mut lab = Lab::started().await;
    let stream = streaming(&mut lab).await;
    let gate = lab.backend.gate("stop");

    let stop = lab.send(ops::Stop {}, 30_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(lab.session.cancel(&stop).unwrap());
    assert_eq!(lab.finish(&stop).await.1, Err(AdapterError::Cancelled));
    let start = lab.send(ops::Start {}, 30_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    gate.open();

    let (events, started) = lab.finish(&start).await;
    assert_eq!(started, Ok(()));
    assert_eq!(events[..3], engine_stopped(stream));
    assert!(
        matches!(
            &events[3..],
            [Event::LaunchConfiguration {
                configuration: Some(_)
            }]
        ),
        "{events:?}"
    );
    assert_eq!(lab.call(ops::Sync {}).await, (Vec::new(), Ok(())));
}

fn not_running() -> Outcome<()> {
    Err(failed(
        ErrorCode::BrowserCrashed,
        "the browser is not running",
    ))
}

fn lifecycle_calls(lab: &Lab) -> Vec<String> {
    lab.backend
        .calls()
        .into_iter()
        .filter(|call| call == "start" || call == "stop")
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_recover_cancelled_while_the_engine_stops_finishes_stopping_it_and_does_not_relaunch() {
    let mut lab = Lab::started().await;
    let stream = streaming(&mut lab).await;
    let gate = lab.backend.gate("stop");

    let recover = lab.send(ops::Recover {}, 30_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(lab.session.cancel(&recover).unwrap());
    assert_eq!(
        lab.finish(&recover).await,
        (Vec::new(), Err(AdapterError::Cancelled))
    );
    gate.open();
    tokio::time::sleep(Duration::from_millis(1)).await;

    assert_eq!(
        lab.call(ops::Sync {}).await,
        (engine_stopped(stream), not_running())
    );
    assert_eq!(lifecycle_calls(&lab), ["start", "stop"]);
}

#[tokio::test(start_paused = true)]
async fn a_start_cancelled_or_expired_while_a_stop_holds_the_engine_never_launches() {
    let mut lab = Lab::started().await;
    let gate = lab.backend.gate("stop");

    let stop = lab.send(ops::Stop {}, 30_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    let cancelled = lab.send(ops::Start {}, 30_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(lab.session.cancel(&cancelled).unwrap());
    assert_eq!(
        lab.finish(&cancelled).await,
        (Vec::new(), Err(AdapterError::Cancelled))
    );
    let expired = lab.send(ops::Start {}, 50);
    assert_eq!(
        lab.finish(&expired).await,
        (Vec::new(), Err(AdapterError::DeadlineExpired))
    );
    gate.open();

    assert_eq!(
        lab.finish(&stop).await,
        (
            vec![
                Event::PageClosed { tab_id: tab() },
                Event::LaunchConfiguration {
                    configuration: None
                },
            ],
            Ok(())
        )
    );
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert_eq!(lab.call(ops::Sync {}).await, (Vec::new(), not_running()));
    assert_eq!(lifecycle_calls(&lab), ["start", "stop"]);
}

#[tokio::test(start_paused = true)]
async fn a_start_cancelled_or_expired_while_the_engine_starts_stops_it_and_frees_the_lifecycle() {
    let (mut lab, _) = Lab::connected().await;
    lab.next().await;
    let gate = lab.backend.gate("start");
    let stopped = || Event::LaunchConfiguration {
        configuration: None,
    };

    let cancelled = lab.send(ops::Start {}, 30_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(lab.session.cancel(&cancelled).unwrap());
    assert_eq!(
        lab.finish(&cancelled).await,
        (Vec::new(), Err(AdapterError::Cancelled))
    );
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert_eq!(
        lab.call(ops::Sync {}).await,
        (vec![stopped()], not_running())
    );

    let expired = lab.send(ops::Start {}, 50);
    let sent = Instant::now();
    assert_eq!(
        lab.finish(&expired).await,
        (Vec::new(), Err(AdapterError::DeadlineExpired))
    );
    assert_eq!(sent.elapsed().as_millis(), 50);
    gate.open();

    let (events, started) = lab.call(ops::Start {}).await;
    assert_eq!(started, Ok(()));
    assert!(
        matches!(
            events.as_slice(),
            [
                Event::LaunchConfiguration {
                    configuration: None
                },
                Event::LaunchConfiguration {
                    configuration: Some(_)
                }
            ]
        ),
        "{events:?}"
    );
    assert_eq!(lab.call(ops::Stop {}).await, (vec![stopped()], Ok(())));
    assert_eq!(
        lifecycle_calls(&lab),
        ["start", "stop", "start", "stop", "start", "stop"]
    );
}

#[tokio::test(start_paused = true)]
async fn a_stream_opened_as_a_cancelled_close_ends_starts_its_frames_once() {
    let mut lab = Lab::started().await;
    streaming(&mut lab).await;
    let _gate = lab.backend.gate("close_page");

    let close = lab.send(ops::CloseTab { tab_id: tab() }, 30_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(lab.session.cancel(&close).unwrap());
    let open = lab.send(ops::StreamFramesOpen { tab_id: tab() }, 30_000);
    assert_eq!(lab.finish(&close).await.1, Err(AdapterError::Cancelled));
    lab.finish(&open).await.1.unwrap();
    lab.call(ops::Sync {}).await.1.unwrap();

    assert_eq!(
        frame_calls(&lab),
        ["start_frames", "stop_frames", "start_frames"]
    );
}

#[tokio::test(start_paused = true)]
async fn a_held_dialog_waits_for_its_answer_and_an_unheld_one_is_dismissed() {
    let mut lab = Lab::started().await;
    let confirm = Dialog {
        kind: DialogKind::Confirm,
        message: "Proceed?".to_owned(),
        default_value: String::new(),
    };
    let opened = |held| Event::DialogOpened {
        tab_id: tab(),
        dialog: confirm.clone(),
        held,
    };
    let answer = ops::AnswerDialog {
        tab_id: tab(),
        accept: true,
        text: None,
    };

    let hold = lab.send(ops::HoldDialogs { tab_id: tab() }, 30_000);
    assert_eq!(lab.finish(&hold).await, (Vec::new(), Ok(())));
    let (events, _) = lab.navigate(CONFIRMS).await;
    assert_eq!(events.last(), Some(&opened(true)));
    let asked = Instant::now();
    let (_, settled) = lab
        .call(ops::Settle {
            tab_id: tab(),
            include_frames: false,
            quiet_ms: 500,
            timeout_ms: 5000,
        })
        .await;
    assert_eq!((settled, asked.elapsed().as_millis()), (Ok(()), 0));
    assert_eq!(
        lab.call(answer.clone()).await,
        (vec![Event::DialogClosed { tab_id: tab() }], Ok(()))
    );
    assert_eq!(
        lab.call(answer).await,
        (
            Vec::new(),
            Err(failed(ErrorCode::NotFound, "no dialog is open"))
        )
    );

    let release = ops::ReleaseDialogs {
        hold: HoldId::from(hold.id()),
    };
    assert_eq!(lab.call(release).await, (Vec::new(), Ok(())));
    let (events, _) = lab.navigate(CONFIRMS).await;
    assert_eq!(events.last(), Some(&opened(false)));
    lab.quiet().await;
    let answers: Vec<String> = lab
        .backend
        .calls()
        .into_iter()
        .filter(|call| call.starts_with("answer_dialog"))
        .collect();
    assert_eq!(
        answers,
        ["answer_dialog 1 true None", "answer_dialog 2 false None"]
    );
}

#[tokio::test(start_paused = true)]
async fn a_stopped_engine_takes_its_tabs_and_a_closed_input_stops_the_engine() {
    let mut lab = Lab::started().await;

    lab.backend.crash();
    let (events, synced) = lab.call(ops::Sync {}).await;
    assert_eq!(
        events,
        [
            Event::PageClosed { tab_id: tab() },
            Event::LaunchConfiguration {
                configuration: None
            },
        ]
    );
    assert_eq!(
        synced,
        Err(failed(
            ErrorCode::BrowserCrashed,
            "the browser is not running"
        ))
    );

    lab.pipe.shutdown().await.unwrap();
    lab.served.await.unwrap().unwrap();
    assert_eq!(lab.backend.calls().last().map(String::as_str), Some("stop"));
}

macro_rules! delegate_backend {
    ($name:ident, $engine:literal, $capabilities:expr $(, $scenario:ty)?) => {
        #[derive(Clone, Default)]
        struct $name(FakeBackend $(, $scenario)?);

        impl Backend for $name {
            const ENGINE: &'static str = $engine;
            const CAPABILITIES: &'static [Capability] = $capabilities;

            fn version(&self) -> String {
                self.0.version()
            }

            async fn start(&self, events: EventSink) -> Result<LaunchConfiguration, LaunchFailed> {
                self.0.start(events).await
            }

            async fn stop(&self) {
                self.0.stop().await;
            }

            async fn round_trip(&self) -> Result<(), Failure> {
                self.0.round_trip().await
            }

            async fn open_page(&self, page: PageKey) -> Result<(), Failure> {
                self.0.open_page(page).await
            }

            async fn close_page(&self, page: PageKey) -> Result<(), Failure> {
                self.0.close_page(page).await
            }

            async fn navigate(
                &self,
                page: PageKey,
                url: &str,
                wait_until: LoadState,
            ) -> Result<(), NavigateFailure> {
                self.0.navigate(page, url, wait_until).await
            }

            async fn reload(
                &self,
                page: PageKey,
                wait_until: LoadState,
            ) -> Result<(), NavigateFailure> {
                self.0.reload(page, wait_until).await
            }

            async fn traverse_history(
                &self,
                page: PageKey,
                direction: HistoryDirection,
                wait_until: LoadState,
            ) -> Result<(), NavigateFailure> {
                self.0.traverse_history(page, direction, wait_until).await
            }

            async fn frames(&self, page: PageKey) -> Result<Vec<FrameInfo>, Failure> {
                self.0.frames(page).await
            }

            async fn evaluate(
                &self,
                page: PageKey,
                frame: &FrameKey,
                evaluation: Evaluation,
            ) -> Result<Value, EvaluateFailure> {
                $(
                    if let Some(reply) = <$scenario>::evaluate(&self.1, &self.0, &evaluation) {
                        return reply;
                    }
                )?
                self.0.evaluate(page, frame, evaluation).await
            }

            async fn shown_document(&self, page: PageKey) -> Result<ShownDocument, Failure> {
                self.0.shown_document(page).await
            }

            async fn shown_file(&self, page: PageKey) -> Result<Option<ShownFile>, Failure> {
                self.0.shown_file(page).await
            }

            async fn answer_dialog(
                &self,
                page: PageKey,
                key: DialogKey,
                accept: bool,
                text: Option<String>,
            ) -> Result<(), Failure> {
                self.0.answer_dialog(page, key, accept, text).await
            }

            async fn start_frames(&self, page: PageKey) -> Result<(), Failure> {
                self.0.start_frames(page).await
            }

            async fn stop_frames(&self, page: PageKey) -> Result<(), Failure> {
                self.0.stop_frames(page).await
            }

            async fn window_room(&self, page: PageKey) -> Result<Option<WindowRoom>, Failure> {
                self.0.window_room(page).await
            }

            async fn size_window(
                &self,
                page: PageKey,
                size: Option<WindowSize>,
            ) -> Result<(), Failure> {
                self.0.size_window(page, size).await
            }

            async fn capture_screenshot(
                &self,
                page: PageKey,
                clip: ScreenshotClip,
            ) -> Result<Bytes, Failure> {
                self.0.capture_screenshot(page, clip).await
            }

            async fn dispatch_mouse(
                &self,
                page: PageKey,
                events: Vec<MouseEvent>,
            ) -> Result<(), Failure> {
                self.0.dispatch_mouse(page, events).await
            }

            async fn dispatch_key(&self, page: PageKey, event: KeyEvent) -> Result<(), Failure> {
                self.0.dispatch_key(page, event).await
            }

            async fn insert_text(&self, page: PageKey, text: &str) -> Result<(), Failure> {
                self.0.insert_text(page, text).await
            }

            async fn upload(
                &self,
                page: PageKey,
                frame: &FrameKey,
                click: Evaluation,
                file: UploadFile,
            ) -> Result<Chosen, EvaluateFailure> {
                self.0.upload(page, frame, click, file).await
            }

            async fn await_download(
                &self,
                page: PageKey,
                since: Duration,
                wait: Duration,
            ) -> Result<DownloadWait, Failure> {
                self.0.await_download(page, since, wait).await
            }

            async fn read_download(
                &self,
                download: &DownloadKey,
            ) -> Result<Option<Bytes>, Failure> {
                self.0.read_download(download).await
            }

            async fn discard_download(&self, download: &DownloadKey) {
                self.0.discard_download(download).await;
            }

            async fn json_responses(
                &self,
                page: PageKey,
                wait: JsonWait,
            ) -> Result<CapturedJson, Failure> {
                self.0.json_responses(page, wait).await
            }

            async fn received_media(
                &self,
                page: PageKey,
                url: &str,
                wait: Duration,
            ) -> Result<Option<MediaBody>, Failure> {
                self.0.received_media(page, url, wait).await
            }

            async fn expect_media(
                &self,
                page: PageKey,
                url: &str,
            ) -> Result<MediaExpectation, Failure> {
                self.0.expect_media(page, url).await
            }

            async fn media_arrival(
                &self,
                page: PageKey,
                expected: MediaExpectation,
                drawn: bool,
                wait: Duration,
            ) -> Result<MediaArrival, Failure> {
                self.0.media_arrival(page, expected, drawn, wait).await
            }
        }
    };
}

#[path = "protocol/credentials.rs"]
mod credentials;

delegate_backend!(CoreOnly, "core-only", &[Capability::Core]);
delegate_backend!(
    UnservedBackend,
    "unserved",
    &[Capability::Core, Capability::PageSignals]
);
delegate_backend!(CorelessBackend, "coreless", &[Capability::Observe]);
delegate_backend!(
    ViewAndInputBackend,
    "view-input",
    &[
        Capability::Core,
        Capability::Observe,
        Capability::PageScript,
        Capability::View,
        Capability::Input,
        Capability::Uploads,
    ]
);

#[tokio::test(start_paused = true)]
async fn an_undeclared_capability_gets_unsupported_operation_and_invalid_sets_are_refused() {
    assert!(matches!(
        declared::<UnservedBackend>(),
        Err(ServeError::Unserved(Capability::PageSignals))
    ));
    assert!(matches!(
        declared::<CorelessBackend>(),
        Err(ServeError::CoreUndeclared)
    ));

    let (pipe, theirs) = tokio::io::duplex(1 << 20);
    let (input, output) = tokio::io::split(theirs);
    let backend = CoreOnly::default();
    let served = tokio::spawn(serve(backend.clone(), input, output));
    let mut lab = Lab {
        session: BrokerSession::new(MINORS.to_vec()).unwrap(),
        pipe,
        backend: backend.0,
        served,
    };
    lab.flush().await;
    let FromAdapter::Welcomed(welcome) = lab.next().await else {
        panic!("no welcome");
    };
    assert_eq!(
        Some(welcome.capabilities),
        Capabilities::new(CoreOnly::CAPABILITIES.iter().copied())
    );
    assert!(matches!(
        lab.next().await,
        FromAdapter::Event(Event::LaunchConfiguration {
            configuration: None
        })
    ));

    let request_id = RequestId::new(1).unwrap();
    let encoded = BrokerMessage::Request(Request {
        id: request_id,
        deadline: Some(DeadlineMs::new(30_000).unwrap()),
        call: AnyCall::Capture(ops::Capture {
            tab_id: tab(),
            target: None,
        }),
    })
    .encode()
    .unwrap();
    for chunk in encoded.chunks() {
        lab.pipe.write_all(chunk).await.unwrap();
    }
    let mut reader = FrameReader::default();
    let raw = loop {
        if let Some(raw) = reader.next_message().unwrap() {
            break raw;
        }
        let read = lab.pipe.read_buf(reader.buffer_mut()).await.unwrap();
        assert_ne!(read, 0, "the adapter closed its output");
    };
    let reply =
        decode_from_adapter(&raw, |id| (id == request_id).then_some(Operation::Capture)).unwrap();
    assert_eq!(
        reply,
        AdapterMessage::Reply(Reply {
            id: request_id,
            outcome: AnyOutcome::Capture(Err(failed(
                ErrorCode::UnsupportedOperation,
                "this adapter does not support capture",
            ))),
        })
    );
}

#[tokio::test(start_paused = true)]
async fn a_closed_input_stops_the_engine_while_the_output_is_full_and_unread() {
    let mut lab = Lab::started_through(4096).await;

    lab.backend.flood_requests(1000);
    tokio::time::sleep(Duration::from_millis(1)).await;
    lab.pipe.shutdown().await.unwrap();

    let served = tokio::time::timeout(Duration::from_secs(5), &mut lab.served).await;
    assert!(matches!(served, Ok(Ok(Ok(())))), "{served:?}");
    assert_eq!(lab.backend.calls().last().map(String::as_str), Some("stop"));
}

#[tokio::test(start_paused = true)]
async fn a_request_read_while_the_output_is_full_is_answered_once_the_output_drains() {
    let mut lab = Lab::started_through(4096).await;

    lab.backend.flood_requests(200);
    tokio::time::sleep(Duration::from_millis(1)).await;
    let ticket = lab.send(ops::GetUrl { tab_id: tab() }, 30_000);
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;

    let answered = tokio::time::timeout(Duration::from_secs(5), lab.finish(&ticket)).await;
    let (events, outcome) =
        answered.expect("the request read during a full output was never answered");
    assert_eq!(events.len(), 200);
    assert_eq!(outcome, Ok("about:blank".to_owned()));
}

#[tokio::test(start_paused = true)]
async fn a_closed_input_stops_the_engine_after_more_input_than_it_buffers_while_the_output_is_full()
{
    let mut lab = Lab::started_through(4096).await;

    lab.backend.flood_requests(1000);
    tokio::time::sleep(Duration::from_millis(1)).await;
    lab.send(
        ops::RunPageScript {
            tab_id: tab(),
            script: "x".repeat(2 << 20),
            argument: Json::Null,
        },
        30_000,
    );
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        lab.flush().await;
        lab.pipe.shutdown().await.unwrap();
    })
    .await;
    assert!(closed.is_ok(), "the adapter stopped reading its input");

    let served = tokio::time::timeout(Duration::from_secs(5), &mut lab.served).await;
    assert!(matches!(served, Ok(Ok(Ok(())))), "{served:?}");
    assert_eq!(lab.backend.calls().last().map(String::as_str), Some("stop"));
}

#[tokio::test(start_paused = true)]
async fn a_request_read_while_the_output_is_full_keeps_the_deadline_it_arrived_with() {
    let mut lab = Lab::started_through(4096).await;

    lab.backend.flood_requests(200);
    tokio::time::sleep(Duration::from_millis(1)).await;
    let ticket = lab.send(
        ops::Navigate {
            tab_id: tab(),
            url: NEVER_LOADS.to_owned(),
            wait_until: LoadState::Domcontentloaded,
        },
        50,
    );
    lab.flush().await;
    let sent = Instant::now();
    tokio::time::sleep(Duration::from_millis(200)).await;

    let (events, outcome) = lab.finish(&ticket).await;
    assert_eq!(
        (events.len(), outcome, sent.elapsed().as_millis()),
        (200, Err(AdapterError::DeadlineExpired), 200)
    );
}

async fn overwhelmed(lab: &mut Lab) {
    let served = tokio::time::timeout(Duration::from_secs(5), &mut lab.served).await;
    assert!(
        matches!(served, Ok(Ok(Err(ServeError::Overwhelmed(_))))),
        "{served:?}"
    );
    assert_eq!(lab.backend.calls().last().map(String::as_str), Some("stop"));
}

#[tokio::test(start_paused = true)]
async fn a_broker_that_falls_behind_while_the_output_is_full_is_dropped_without_draining_it() {
    let mut lab = Lab::started_through(4096).await;

    lab.backend.flood_requests(1000);
    tokio::time::sleep(Duration::from_millis(1)).await;
    lab.backend.flood_requests(20_000);

    overwhelmed(&mut lab).await;
}

#[tokio::test(start_paused = true)]
async fn output_counts_against_the_backlog_until_it_is_written() {
    let mut lab = Lab::started_through(4096).await;
    lab.backend.flood_requests(8_000);
    tokio::time::sleep(Duration::from_millis(1)).await;
    lab.backend.flood_requests(8_000);
    let (events, synced) = lab.call(ops::Sync {}).await;
    assert_eq!((events.len(), synced), (16_000, Ok(())));

    let mut lab = Lab::started_through(4096).await;
    lab.backend.flood_requests(10_000);
    tokio::time::sleep(Duration::from_millis(1)).await;
    lab.backend.flood_requests(10_000);
    overwhelmed(&mut lab).await;
}

fn click(id: i64) -> (RequestId, Encoded) {
    let id = RequestId::new(id).unwrap();
    let encoded = BrokerMessage::Request(Request {
        id,
        deadline: Some(DeadlineMs::new(30_000).unwrap()),
        call: AnyCall::Click(ops::Click {
            tab_id: tab(),
            target: target("0:main:e1").unwrap(),
            point: None,
        }),
    })
    .encode()
    .unwrap();
    (id, encoded)
}

#[tokio::test(start_paused = true)]
async fn an_undeclared_operations_result_follows_the_events_before_it_while_the_output_is_full() {
    let mut lab = Lab::started_through(4096).await;
    lab.backend.flood_requests(200);
    tokio::time::sleep(Duration::from_millis(1)).await;
    lab.backend.flood_requests(100);

    let (id, encoded) = click(1_000);
    assert!(lab.write(&encoded).await);
    let mut reader = FrameReader::default();
    let mut events = 0;
    let reply = loop {
        let Some(raw) = reader.next_message().unwrap() else {
            let read = lab.pipe.read_buf(reader.buffer_mut()).await.unwrap();
            assert_ne!(read, 0, "the adapter closed its output");
            continue;
        };
        match decode_from_adapter(&raw, |of| (of == id).then_some(Operation::Click)).unwrap() {
            AdapterMessage::Event(_) => events += 1,
            AdapterMessage::Reply(reply) => break reply,
            other @ (AdapterMessage::Welcome(_)
            | AdapterMessage::Refused(_)
            | AdapterMessage::Violation(_)) => panic!("unexpected {other:?}"),
        }
    };
    assert_eq!(
        (events, reply),
        (
            300,
            Reply {
                id,
                outcome: AnyOutcome::Click(Err(failed(
                    ErrorCode::UnsupportedOperation,
                    "this adapter does not support click",
                ))),
            }
        )
    );
}

#[tokio::test(start_paused = true)]
async fn a_broker_that_floods_undeclared_operations_while_the_output_is_full_is_dropped() {
    let mut lab = Lab::started_through(4096).await;
    lab.backend.flood_requests(1000);
    tokio::time::sleep(Duration::from_millis(1)).await;

    for id in 1_000..21_000 {
        if !lab.write(&click(id).1).await {
            break;
        }
    }

    overwhelmed(&mut lab).await;
}

#[tokio::test(start_paused = true)]
async fn a_broker_that_floods_requests_while_the_output_is_full_is_dropped() {
    let mut lab = Lab::started_through(4096).await;
    lab.backend.flood_requests(1000);
    tokio::time::sleep(Duration::from_millis(1)).await;

    for _ in 0..20_000 {
        lab.send(
            ops::Navigate {
                tab_id: tab(),
                url: NEVER_LOADS.to_owned(),
                wait_until: LoadState::Domcontentloaded,
            },
            60_000,
        );
    }
    lab.flood().await;

    overwhelmed(&mut lab).await;
}

struct EndingInput {
    inner: ReadHalf<DuplexStream>,
    ended: Arc<AtomicBool>,
}

impl AsyncRead for EndingInput {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buffer.filled().len();
        let polled = Pin::new(&mut self.inner).poll_read(context, buffer);
        if matches!(polled, Poll::Ready(Ok(()))) && buffer.filled().len() == before {
            self.ended.store(true, Ordering::SeqCst);
        }
        polled
    }
}

struct EndedOutput {
    inner: WriteHalf<DuplexStream>,
    ended: Arc<AtomicBool>,
}

impl EndedOutput {
    fn broken(&self) -> Option<io::Error> {
        self.ended
            .load(Ordering::SeqCst)
            .then(|| io::ErrorKind::BrokenPipe.into())
    }
}

impl AsyncWrite for EndedOutput {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.broken() {
            Some(broken) => Poll::Ready(Err(broken)),
            None => Pin::new(&mut self.inner).poll_write(context, data),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.broken() {
            Some(broken) => Poll::Ready(Err(broken)),
            None => Pin::new(&mut self.inner).poll_flush(context),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(context)
    }
}

#[tokio::test(start_paused = true)]
async fn a_closed_input_ends_cleanly_when_the_broker_closes_the_output_with_it() {
    let ended = Arc::new(AtomicBool::new(false));
    let (lab, _) = Lab::connected_via(4096, |input, output| {
        (
            EndingInput {
                inner: input,
                ended: Arc::clone(&ended),
            },
            EndedOutput {
                inner: output,
                ended: Arc::clone(&ended),
            },
        )
    })
    .await;
    let mut lab = lab.start().await;

    lab.backend.flood_requests(1000);
    tokio::time::sleep(Duration::from_millis(1)).await;
    lab.pipe.shutdown().await.unwrap();

    let served = tokio::time::timeout(Duration::from_secs(5), &mut lab.served).await;
    assert!(matches!(served, Ok(Ok(Ok(())))), "{served:?}");
    assert!(ended.load(Ordering::SeqCst));
    assert_eq!(lab.backend.calls().last().map(String::as_str), Some("stop"));
}

#[tokio::test(start_paused = true)]
async fn a_request_without_a_deadline_or_with_the_largest_one_runs_to_its_end() {
    let mut lab = Lab::started().await;

    let unbounded = lab
        .session
        .send(ops::GetUrl { tab_id: tab() }, None)
        .unwrap();
    assert_eq!(
        lab.finish(&unbounded).await,
        (Vec::new(), Ok("about:blank".to_owned()))
    );
    let largest = lab.send(ops::GetUrl { tab_id: tab() }, i64::MAX);
    assert_eq!(
        lab.finish(&largest).await,
        (Vec::new(), Ok("about:blank".to_owned()))
    );
    let settled = lab.send(
        ops::Settle {
            tab_id: tab(),
            include_frames: false,
            quiet_ms: 500,
            timeout_ms: i64::MAX,
        },
        i64::MAX,
    );
    assert_eq!(lab.finish(&settled).await, (Vec::new(), Ok(())));
    let waited = lab.send(
        ops::WaitForUrl {
            tab_id: tab(),
            url_glob: "about:blank".to_owned(),
            timeout_ms: i64::MAX,
        },
        i64::MAX,
    );
    assert_eq!(lab.finish(&waited).await, (Vec::new(), Ok(())));
}

#[tokio::test(start_paused = true)]
async fn a_picture_that_loads_holds_a_settle_but_is_not_reported() {
    let mut lab = Lab::started().await;
    let settle = ops::Settle {
        tab_id: tab(),
        include_frames: false,
        quiet_ms: 0,
        timeout_ms: 5_000,
    };

    lab.backend.load_picture("picture", false);
    lab.quiet().await;
    let asked = Instant::now();
    assert_eq!(lab.call(settle).await, (Vec::new(), Ok(())));
    assert_eq!(asked.elapsed().as_millis(), 1_500);
    lab.backend.load_picture("picture", true);
    lab.quiet().await;
}

#[tokio::test(start_paused = true)]
async fn a_document_the_engine_replaces_is_reported_for_its_tab() {
    let mut lab = Lab::started().await;

    lab.backend.change_documents();

    assert_eq!(
        lab.call(ops::Sync {}).await,
        (vec![Event::DocumentChanged { tab_id: tab() }], Ok(()))
    );
}

#[tokio::test(start_paused = true)]
async fn a_filled_field_is_redacted_when_it_is_the_look_target_or_only_a_sliver_of_the_region() {
    let (pipe, theirs) = tokio::io::duplex(1 << 20);
    let (input, output) = tokio::io::split(theirs);
    let backend = ViewAndInputBackend::default();
    let served = tokio::spawn(serve(backend.clone(), input, output));
    let mut lab = Lab {
        session: BrokerSession::new(MINORS.to_vec()).unwrap(),
        pipe,
        backend: backend.0,
        served,
    };
    lab.flush().await;
    assert!(matches!(lab.next().await, FromAdapter::Welcomed(_)));
    let mut lab = lab.start().await;
    let filled = ElementTarget::new("0:main:e3").unwrap();
    let side = |value: f64| FiniteF64::new(value).unwrap();
    let area = |x: f64, y: f64, width: f64, height: f64| Bounds {
        x: side(x),
        y: side(y),
        width: side(width),
        height: side(height),
    };

    let (_, itself) = lab
        .call(ops::CaptureView {
            tab_id: tab(),
            target: Some(filled.clone()),
            marks: vec![filled.clone()],
            media: Vec::new(),
            region: None,
            redact_targets: vec![filled.clone()],
        })
        .await;
    assert_eq!(
        vec![area(0.0, 0.0, 100.0, 40.0)],
        itself.unwrap().redactions
    );

    let (_, sliver) = lab
        .call(ops::CaptureView {
            tab_id: tab(),
            target: None,
            marks: Vec::new(),
            media: Vec::new(),
            region: Some(area(108.0, 0.0, 50.0, 100.0)),
            redact_targets: vec![filled.clone()],
        })
        .await;
    assert_eq!(vec![area(0.0, 20.0, 2.0, 40.0)], sliver.unwrap().redactions);

    let (_, elsewhere) = lab
        .call(ops::CaptureView {
            tab_id: tab(),
            target: None,
            marks: Vec::new(),
            media: Vec::new(),
            region: Some(area(300.0, 300.0, 50.0, 50.0)),
            redact_targets: vec![filled],
        })
        .await;
    assert!(elsewhere.unwrap().redactions.is_empty());
}

#[tokio::test(start_paused = true)]
async fn view_and_input_serve_pictures_emit_input_visible_before_results_and_track_held_drag() {
    let (pipe, theirs) = tokio::io::duplex(1 << 20);
    let (input, output) = tokio::io::split(theirs);
    let backend = ViewAndInputBackend::default();
    let served = tokio::spawn(serve(backend.clone(), input, output));
    let mut lab = Lab {
        session: BrokerSession::new(MINORS.to_vec()).unwrap(),
        pipe,
        backend: backend.0,
        served,
    };
    lab.flush().await;
    assert!(matches!(lab.next().await, FromAdapter::Welcomed(_)));
    let mut lab = lab.start().await;

    let (events, view) = lab
        .call(ops::CaptureView {
            tab_id: tab(),
            target: None,
            marks: vec![ElementTarget::new("0:main:e2").unwrap()],
            media: Vec::new(),
            region: None,
            redact_targets: Vec::new(),
        })
        .await;
    assert!(events.is_empty());
    let view = view.unwrap();
    assert_eq!(view.png.as_ref(), PNG);
    assert_eq!(view.width, 1280);
    assert_eq!(view.height, 800);
    assert_eq!(view.clickables.len(), 1);
    assert_eq!(view.clickables[0].name.as_deref(), Some("More"));

    let (_, pixels) = lab
        .call(ops::CapturePixels {
            tab_id: tab(),
            r#box: Bounds {
                x: FiniteF64::new(10.0).unwrap(),
                y: FiniteF64::new(20.0).unwrap(),
                width: FiniteF64::new(50.0).unwrap(),
                height: FiniteF64::new(40.0).unwrap(),
            },
        })
        .await;
    assert_eq!(pixels.unwrap().unwrap().as_ref(), PNG);

    let click_ticket = lab.send(
        ops::Click {
            tab_id: tab(),
            target: ElementTarget::new("0:main:e2").unwrap(),
            point: None,
        },
        30_000,
    );
    let click_id = click_ticket.id();
    let (events, result) = lab.finish(&click_ticket).await;
    assert_eq!(result, Ok(()));
    assert_eq!(
        events,
        vec![Event::InputVisible {
            request_id: click_id
        }]
    );

    let fill_ticket = lab.send(
        ops::Fill {
            tab_id: tab(),
            text: "hello".to_owned(),
            target: ElementTarget::new("0:main:e3").unwrap(),
        },
        30_000,
    );
    let fill_id = fill_ticket.id();
    let (events, result) = lab.finish(&fill_ticket).await;
    assert_eq!(result, Ok(None));
    assert_eq!(
        events,
        vec![Event::InputVisible {
            request_id: fill_id
        }]
    );

    let press_bad = lab.send(
        ops::Press {
            tab_id: tab(),
            key: "Meta+l".to_owned(),
            target: None,
        },
        30_000,
    );
    let (events, result) = lab.finish(&press_bad).await;
    assert!(events.is_empty());
    assert!(matches!(
        result,
        Err(AdapterError::Failed(PlainFailure {
            code: ErrorCode::InvalidTarget,
            ..
        }))
    ));

    let end = Point {
        x: FiniteF64::new(200.0).unwrap(),
        y: FiniteF64::new(150.0).unwrap(),
    };
    let drag_ticket = lab.send(
        ops::DragAt {
            tab_id: tab(),
            start: Point {
                x: FiniteF64::new(50.0).unwrap(),
                y: FiniteF64::new(50.0).unwrap(),
            },
            end: end.clone(),
            scroll: Point {
                x: FiniteF64::new(0.0).unwrap(),
                y: FiniteF64::new(0.0).unwrap(),
            },
            hold: true,
        },
        30_000,
    );
    let drag_id = drag_ticket.id();
    let (events, result) = lab.finish(&drag_ticket).await;
    assert_eq!(result, Ok(()));
    assert_eq!(
        events,
        vec![
            Event::InputVisible {
                request_id: drag_id
            },
            Event::PointerHeld {
                tab_id: tab(),
                point: Some(end),
            },
        ]
    );

    let release_ticket = lab.send(
        ops::ReleaseDrag {
            tab_id: tab(),
            watch: None,
        },
        30_000,
    );
    let release_id = release_ticket.id();
    let (events, result) = lab.finish(&release_ticket).await;
    assert_eq!(result, Ok(None));
    assert_eq!(
        events,
        vec![
            Event::InputVisible {
                request_id: release_id
            },
            Event::PointerHeld {
                tab_id: tab(),
                point: None,
            },
        ]
    );
}

async fn started_view_and_input() -> Lab {
    let (pipe, theirs) = tokio::io::duplex(1 << 20);
    let (input, output) = tokio::io::split(theirs);
    let backend = ViewAndInputBackend::default();
    let served = tokio::spawn(serve(backend.clone(), input, output));
    let mut lab = Lab {
        session: BrokerSession::new(MINORS.to_vec()).unwrap(),
        pipe,
        backend: backend.0,
        served,
    };
    lab.flush().await;
    assert!(matches!(lab.next().await, FromAdapter::Welcomed(_)));
    lab.start().await
}

async fn covered_click(found: Value) -> AdapterError {
    let mut lab = started_view_and_input().await;
    lab.backend.cover_refs(found);
    let (events, refused) = lab
        .call(ops::Click {
            tab_id: tab(),
            target: ElementTarget::new("0:main:e2").unwrap(),
            point: None,
        })
        .await;
    assert_eq!(events, vec![]);
    let calls = lab.backend.calls();
    assert!(
        !calls.iter().any(|call| call == "dispatch_mouse"),
        "{calls:?}"
    );
    refused.unwrap_err()
}

#[tokio::test(start_paused = true)]
async fn what_covers_a_ref_reaches_the_broker_with_targets_it_can_act_on() {
    let element = |handle: &str| json!({"$document": "main", "$element": handle});
    let refused = covered_click(json!({"by": "cover", "cover": {
        "role": "banner",
        "name": "Acme Docs",
        "target": element("e7"),
        "controls": [{"role": "button", "name": "Close menu", "target": element("e8")}],
        "opener": null,
        "escapable": false,
        "passing": false,
        "scroll": {"direction": "up", "pixels": 62, "nested": false},
    }}))
    .await;
    assert_eq!(
        refused,
        AdapterError::Covered(Box::new(Cover {
            role: "banner".to_owned(),
            name: Some("Acme Docs".to_owned()),
            target: ElementTarget::new("0:main:e7").unwrap(),
            controls: vec![CoverControl {
                role: "button".to_owned(),
                name: "Close menu".to_owned(),
                target: ElementTarget::new("0:main:e8").unwrap(),
            }],
            opener: None,
            escapable: false,
            passing: false,
            scroll: Some(CoverScroll {
                direction: ScrollDirection::Up,
                pixels: 62,
                nested: false,
            }),
        }))
    );
}

#[tokio::test(start_paused = true)]
async fn a_click_that_would_miss_its_ref_is_refused_without_naming_a_cover() {
    for (by, said) in [
        ("outside", "the click point is outside the viewport"),
        ("through", "the ref ignores the pointer"),
        ("beside", "the click point misses the part of the ref"),
        ("unheard of", "the ref is covered; run look"),
    ] {
        let AdapterError::Failed(refused) = covered_click(json!({"by": by})).await else {
            panic!("{by} is not a plain failure");
        };
        assert_eq!(refused.code, ErrorCode::InvalidTarget);
        assert!(refused.detail.starts_with(said), "{}", refused.detail);
    }
}

#[tokio::test(start_paused = true)]
async fn an_upload_waits_for_the_input_before_it_and_marks_its_own_input_visible() {
    let mut lab = started_view_and_input().await;
    let gate = lab.backend.gate("dispatch_mouse");
    let click = lab.send(
        ops::Click {
            tab_id: tab(),
            target: ElementTarget::new("0:main:e2").unwrap(),
            point: None,
        },
        30_000,
    );
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    let upload = lab.send(
        ops::Upload {
            tab_id: tab(),
            file: UploadFile {
                name: "notes.txt".to_owned(),
                content: Bytes::from_static(b"notes"),
            },
            target: ElementTarget::new("0:main:e3").unwrap(),
        },
        30_000,
    );
    lab.flush().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    let uploads = |lab: &Lab| {
        lab.backend
            .calls()
            .into_iter()
            .filter(|call| call.starts_with("upload"))
            .count()
    };
    assert_eq!(uploads(&lab), 0);

    gate.open();
    let (mut events, clicked) = lab.finish(&click).await;
    assert_eq!(clicked, Ok(()));
    let (more, uploaded) = lab.finish(&upload).await;
    assert_eq!(uploaded, Ok(()));
    events.extend(more);
    assert_eq!(uploads(&lab), 1);
    assert_eq!(
        events,
        [
            Event::InputVisible {
                request_id: click.id()
            },
            Event::InputVisible {
                request_id: upload.id()
            },
        ]
    );
}

fn point(x: f64, y: f64) -> Point {
    Point {
        x: FiniteF64::new(x).unwrap(),
        y: FiniteF64::new(y).unwrap(),
    }
}

#[tokio::test(start_paused = true)]
async fn a_drag_whose_deadline_expires_during_the_hold_pause_releases_the_button() {
    let mut lab = started_view_and_input().await;

    let ticket = lab.send(
        ops::DragAt {
            tab_id: tab(),
            start: point(50.0, 50.0),
            end: point(200.0, 150.0),
            scroll: point(0.0, 0.0),
            hold: false,
        },
        40,
    );
    let (events, outcome) = lab.finish(&ticket).await;
    assert_eq!(outcome, Err(AdapterError::DeadlineExpired));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::PointerHeld { .. })),
        "{events:?}"
    );
    lab.quiet().await;

    let calls = lab.backend.calls();
    let pressed = calls.iter().position(|call| call == "mouse_press");
    let released = calls.iter().position(|call| call == "mouse_release");
    assert!(
        matches!((pressed, released), (Some(p), Some(r)) if r > p),
        "expected mouse_release after mouse_press: {calls:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_drag_whose_move_fails_releases_the_button_without_emitting_pointer_held() {
    let mut lab = started_view_and_input().await;
    lab.backend.fail("mouse_drag");

    let ticket = lab.send(
        ops::DragAt {
            tab_id: tab(),
            start: point(50.0, 50.0),
            end: point(200.0, 150.0),
            scroll: point(0.0, 0.0),
            hold: false,
        },
        30_000,
    );
    let id = ticket.id();
    let (events, outcome) = lab.finish(&ticket).await;
    assert!(matches!(outcome, Err(AdapterError::DriverFailure(_))));
    assert_eq!(events, vec![Event::InputVisible { request_id: id }]);

    let calls = lab.backend.calls();
    let pressed = calls.iter().position(|call| call == "mouse_press");
    let dragged = calls.iter().position(|call| call == "mouse_drag");
    let released = calls.iter().position(|call| call == "mouse_release");
    assert!(
        matches!((pressed, dragged, released), (Some(p), Some(d), Some(r)) if p < d && d < r),
        "expected press -> failed drag -> release: {calls:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_chord_that_fails_midway_releases_its_pressed_modifiers() {
    let mut lab = started_view_and_input().await;
    lab.backend.fail("key_raw_down a");

    let (_, outcome) = lab
        .call(ops::Press {
            tab_id: tab(),
            key: "Cmd+a".to_owned(),
            target: None,
        })
        .await;
    assert!(matches!(outcome, Err(AdapterError::DriverFailure(_))));

    let modifier = if cfg!(target_os = "macos") {
        "Meta"
    } else {
        "Control"
    };
    let calls = lab.backend.calls();
    let down = calls
        .iter()
        .position(|call| call == &format!("key_raw_down {modifier}"));
    let up = calls
        .iter()
        .position(|call| call == &format!("key_up {modifier}"));
    assert!(
        matches!((down, up), (Some(d), Some(u)) if u > d),
        "expected modifier release after failed chord: {calls:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_watch_capture_does_not_abort_click_at_or_release_drag() {
    let mut lab = started_view_and_input().await;

    let (_, held) = lab
        .call(ops::DragAt {
            tab_id: tab(),
            start: point(50.0, 50.0),
            end: point(200.0, 150.0),
            scroll: point(0.0, 0.0),
            hold: true,
        })
        .await;
    assert_eq!(held, Ok(()));

    let watch = Bounds {
        x: FiniteF64::new(10.0).unwrap(),
        y: FiniteF64::new(20.0).unwrap(),
        width: FiniteF64::new(40.0).unwrap(),
        height: FiniteF64::new(30.0).unwrap(),
    };
    lab.backend.fail("capture_screenshot");
    let (_, clicked) = lab
        .call(ops::ClickAt {
            tab_id: tab(),
            point: point(60.0, 70.0),
            scroll: point(0.0, 0.0),
            watch: Some(watch.clone()),
        })
        .await;
    assert_eq!(clicked, Ok(None));

    lab.backend.fail("capture_screenshot");
    let (events, released) = lab
        .call(ops::ReleaseDrag {
            tab_id: tab(),
            watch: Some(watch),
        })
        .await;
    assert_eq!(released, Ok(None));
    assert!(
        events.contains(&Event::PointerHeld {
            tab_id: tab(),
            point: None,
        }),
        "{events:?}"
    );
    let releases = lab
        .backend
        .calls()
        .into_iter()
        .filter(|call| call == "mouse_release")
        .count();
    assert_eq!(releases, 2);
}

#[tokio::test(start_paused = true)]
async fn an_upload_marks_its_input_visible_and_is_refused_when_no_chooser_takes_the_file() {
    let mut lab = Lab::started().await;
    lab.navigate(PAGE).await.1.unwrap();
    let upload = |name: &str, token: &str| ops::Upload {
        tab_id: tab(),
        file: UploadFile {
            name: name.to_owned(),
            content: Bytes::from_static(b"notes"),
        },
        target: target(token).unwrap(),
    };

    let given = lab.send(upload("notes.txt", "0:main:e3"), 30_000);
    assert_eq!(
        lab.finish(&given).await,
        (
            vec![Event::InputVisible {
                request_id: given.id()
            }],
            Ok(())
        )
    );
    assert_eq!(
        lab.call(upload("notes.txt", "0:old:e3")).await,
        (
            Vec::new(),
            Err(failed(ErrorCode::StaleRef, "element is detached"))
        )
    );
    assert_eq!(
        lab.call(upload("a/b", "0:main:e3")).await,
        (
            Vec::new(),
            Err(failed(
                ErrorCode::InvalidTarget,
                "the file has a name or size a page cannot receive"
            ))
        )
    );
    lab.navigate(NO_CHOOSER).await.1.unwrap();
    let unanswered = lab.send(upload("notes.txt", "0:main:e3"), 30_000);
    assert_eq!(
        lab.finish(&unanswered).await,
        (
            vec![Event::InputVisible {
                request_id: unanswered.id()
            }],
            Err(failed(
                ErrorCode::InvalidTarget,
                "the element is no file input and opened no file chooser"
            ))
        )
    );
    let uploads: Vec<String> = lab
        .backend
        .calls()
        .into_iter()
        .filter(|call| call.starts_with("upload"))
        .collect();
    assert_eq!(uploads, ["upload notes.txt 5", "upload notes.txt 5"]);
}

fn download_calls(lab: &Lab) -> Vec<String> {
    lab.backend
        .calls()
        .into_iter()
        .filter(|call| call.contains("_download"))
        .collect()
}

#[tokio::test(start_paused = true)]
async fn downloads_are_kept_per_tab_until_taken_and_an_unfinished_one_is_cancelled() {
    let mut lab = Lab::started().await;
    lab.navigate(PAGE).await.1.unwrap();
    let started = Event::DownloadStarted { tab_id: tab() };
    let take = ops::TakeDownloads {
        tab_id: tab(),
        timeout_ms: 1000,
    };
    let wait = ops::AwaitDownload {
        tab_id: tab(),
        since_ms: 250,
        timeout_ms: 1000,
    };
    let not_started = DownloadWait {
        started: false,
        loading: None,
    };

    assert_eq!(lab.call(wait.clone()).await, (Vec::new(), Ok(not_started)));
    lab.backend.start_download(
        "d1",
        "Q3 report.pdf",
        Some("application/pdf; charset=binary"),
    );
    lab.backend.start_download("d2", "big.bin", None);
    lab.backend.start_download("d3", "notes.txt", None);
    assert_eq!(
        lab.call(ops::Sync {}).await,
        (vec![started.clone(); 3], Ok(()))
    );
    assert_eq!(
        lab.call(wait).await,
        (
            Vec::new(),
            Ok(DownloadWait {
                started: true,
                loading: None
            })
        )
    );
    lab.backend
        .end_download("d1", DownloadEnd::Completed, b"%PDF");
    lab.backend.end_download("d2", DownloadEnd::TooLarge, b"");
    let asked = Instant::now();
    assert_eq!(
        lab.call(take.clone()).await,
        (
            Vec::new(),
            Ok(vec![
                DownloadedFile {
                    name: "Q3_report.pdf".to_owned(),
                    mime_type: "application/pdf".to_owned(),
                    content: Bytes::from_static(b"%PDF"),
                    failure: None,
                },
                DownloadedFile {
                    name: "big.bin".to_owned(),
                    mime_type: "application/octet-stream".to_owned(),
                    content: Bytes::new(),
                    failure: Some(DownloadFailure::TooLarge),
                },
                DownloadedFile {
                    name: "notes.txt".to_owned(),
                    mime_type: "text/plain".to_owned(),
                    content: Bytes::new(),
                    failure: Some(DownloadFailure::Unfinished),
                },
            ])
        )
    );
    assert_eq!(asked.elapsed(), Duration::from_secs(1));
    assert_eq!(lab.call(take).await, (Vec::new(), Ok(Vec::new())));
    assert_eq!(
        download_calls(&lab),
        [
            "await_download 250 1000",
            "read_download d1",
            "discard_download d1",
            "discard_download d2",
            "discard_download d3",
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn full_download_queues_fit_in_two_adapter_messages() {
    let mut lab = Lab::started().await;
    assert!(lab.navigate(PAGE).await.1.is_ok());
    for index in 0..8 {
        let key = format!("d{index}");
        lab.backend
            .start_download(&key, &format!("{key}.bin"), None);
        lab.backend
            .end_download(&key, DownloadEnd::Completed, b"file");
    }
    assert_eq!(lab.call(ops::Sync {}).await.1, Ok(()));
    let take = ops::TakeDownloads {
        tab_id: tab(),
        timeout_ms: 1000,
    };
    for start in [0, 4] {
        let expected = (start..start + 4)
            .map(|index| format!("d{index}.bin"))
            .collect::<Vec<_>>();
        let names = lab
            .call(take.clone())
            .await
            .1
            .map(|files| files.into_iter().map(|file| file.name).collect::<Vec<_>>());
        assert_eq!(names, Ok(expected));
    }
    assert_eq!(lab.call(take).await.1, Ok(Vec::new()));
}

#[tokio::test(start_paused = true)]
async fn a_download_past_the_tab_limit_or_left_on_a_closed_tab_is_discarded() {
    let mut lab = Lab::started().await;
    lab.navigate(PAGE).await.1.unwrap();
    for index in 0..9 {
        lab.backend
            .start_download(&format!("d{index}"), "file.bin", None);
    }
    let (events, synced) = lab.call(ops::Sync {}).await;
    assert_eq!(
        (events, synced),
        (vec![Event::DownloadStarted { tab_id: tab() }; 8], Ok(()))
    );
    assert_eq!(download_calls(&lab), ["discard_download d8"]);
    lab.backend.close_pages();
    assert_eq!(lab.call(ops::Sync {}).await.1, Ok(()));
    let mut discarded = download_calls(&lab);
    discarded.sort();
    assert_eq!(
        discarded,
        (0..9)
            .map(|index| format!("discard_download d{index}"))
            .collect::<Vec<_>>()
    );
}

#[tokio::test(start_paused = true)]
async fn page_data_joins_the_engine_s_json_responses_to_the_page_s_embedded_data() {
    let mut lab = Lab::started().await;
    lab.navigate(PAGE).await.1.unwrap();
    assert_eq!(
        lab.call(ops::PageData {
            tab_id: tab(),
            quiet_ms: 150,
            hold_ms: 8_000,
            timeout_ms: 9_000,
        })
        .await,
        (
            Vec::new(),
            Ok(PageData {
                responses: vec![JsonResponse {
                    sequence: 3,
                    url: "https://fake.test/api".to_owned(),
                    size: 11,
                    content: Bytes::from_static(b"{\"ok\":true}"),
                }],
                embedded: vec![EmbeddedScript {
                    kind: EmbeddedDataKind::JsonLd,
                    name: String::new(),
                    text: "{\"@type\":\"Thing\"}".to_owned(),
                }],
                loading: 1,
                meta: vec![MetaTag {
                    name: "description".to_owned(),
                    content: "A fake page".to_owned(),
                }],
                skipped: SkippedData {
                    too_large: SkippedResponses {
                        count: 1,
                        latest: vec![SkippedResponse {
                            url: "https://fake.test/large".to_owned(),
                            size: Some(3_000_000),
                        }],
                    },
                    scripts: SkippedScripts {
                        count: 3,
                        latest: vec![SkippedScript {
                            kind: EmbeddedDataKind::State,
                            name: "__STATE__".to_owned(),
                            size: 9,
                        }],
                    },
                    ..SkippedData::default()
                },
            })
        )
    );
    assert!(
        lab.backend
            .calls()
            .contains(&"json_responses 150 8000 9000".to_owned())
    );
}

#[tokio::test(start_paused = true)]
async fn find_media_reads_the_source_or_body_the_ref_shows() {
    let mut lab = Lab::started().await;
    lab.navigate(PAGE).await.1.unwrap();
    let find = || ops::FindMedia {
        tab_id: tab(),
        target: target("0:main:e3").unwrap(),
    };
    let shown = |kind, url: Option<&str>, body: Option<(&'static [u8], &str)>| Media {
        kind,
        url: url.map(str::to_owned),
        body: body.map(|(content, declared)| MediaBody {
            content: Bytes::from_static(content),
            declared_type: Some(declared.to_owned()),
        }),
    };

    lab.backend.show_media(serde_json::json!({
        "kind": "image", "base": "https://fake.test/page", "src": "small.png", "currentSrc": "",
        "srcsets": ["big.png 800w, small.png 200w"], "layoutWidth": 200.0,
    }));
    assert_eq!(
        lab.call(find()).await.1,
        Ok(shown(
            MediaKind::Image,
            Some("https://fake.test/big.png"),
            None
        ))
    );
    lab.backend
        .show_media(serde_json::json!({"kind": "svg", "markup": "<svg/>"}));
    assert_eq!(
        lab.call(find()).await.1,
        Ok(shown(
            MediaKind::Svg,
            None,
            Some((b"<svg/>", "image/svg+xml"))
        ))
    );
    lab.backend
        .show_media(serde_json::json!({"kind": "canvas", "self": true}));
    assert_eq!(
        lab.call(find()).await.1,
        Ok(shown(
            MediaKind::Canvas,
            None,
            Some((b"\x89PNG", "image/png"))
        ))
    );
    let inline = "data:image/gif;base64,R0lG";
    lab.backend.show_media(
        serde_json::json!({"kind": "background", "base": "https://fake.test/page", "src": inline}),
    );
    assert_eq!(
        lab.call(find()).await.1,
        Ok(shown(
            MediaKind::Background,
            Some(inline),
            Some((b"GIF", "image/gif"))
        ))
    );
    lab.backend.show_media(serde_json::json!({
        "kind": "image", "base": "https://fake.test/page", "src": "", "currentSrc": "",
        "srcsets": [], "layoutWidth": 10,
    }));
    assert_eq!(
        lab.call(find()).await.1,
        Err(failed(ErrorCode::NotFound, "the ref's image has no source"))
    );
    lab.backend.show_media(Value::Null);
    assert_eq!(
        lab.call(find()).await.1,
        Err(failed(
            ErrorCode::NotFound,
            "the ref shows no image, SVG, background image, video poster, or canvas"
        ))
    );
}

#[tokio::test(start_paused = true)]
async fn media_is_read_from_the_engine_s_responses_or_loaded_by_the_page() {
    let mut lab = Lab::started().await;
    lab.navigate(PAGE).await.1.unwrap();
    let picture = MediaBody {
        content: Bytes::from_static(PNG_BYTES),
        declared_type: Some("image/png".to_owned()),
    };
    let received = |url: &str| ops::ReceivedMedia {
        tab_id: tab(),
        url: url.to_owned(),
    };
    let request = |url: &str| ops::RequestMedia {
        tab_id: tab(),
        url: url.to_owned(),
    };

    assert_eq!(
        lab.call(received(PICTURE)).await.1,
        Ok(Some(picture.clone()))
    );
    assert_eq!(lab.call(received(CACHED_PICTURE)).await.1, Ok(None));
    assert_eq!(lab.call(request(PICTURE)).await.1, Ok(picture));
    assert_eq!(
        lab.call(request(CACHED_PICTURE)).await.1,
        Err(failed(
            ErrorCode::NotFound,
            "the browser drew the image from its memory cache, and those bytes cannot be read without a request the page would not make"
        ))
    );
    assert_eq!(
        lab.call(request(NEVER_LOADS)).await.1,
        Err(failed(
            ErrorCode::NotFound,
            "the browser could not load the media"
        ))
    );
    let media: Vec<String> = lab
        .backend
        .calls()
        .into_iter()
        .filter(|call| call.contains("media"))
        .collect();
    assert_eq!(
        media,
        [
            format!("received_media {PICTURE} 2000"),
            format!("received_media {CACHED_PICTURE} 2000"),
            format!("expect_media {PICTURE}"),
            format!("media_arrival {PICTURE} true"),
            format!("expect_media {CACHED_PICTURE}"),
            format!("media_arrival {CACHED_PICTURE} true"),
            format!("expect_media {NEVER_LOADS}"),
            format!("media_arrival {NEVER_LOADS} false"),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_dialog_answered_is_claimed_once_and_the_one_it_opens_stays_held() {
    let mut lab = Lab::started().await;
    let confirm = |message: &str| Dialog {
        kind: DialogKind::Confirm,
        message: message.to_owned(),
        default_value: String::new(),
    };
    let answer = || ops::AnswerDialog {
        tab_id: tab(),
        accept: true,
        text: None,
    };
    let hold = lab.send(ops::HoldDialogs { tab_id: tab() }, 30_000);
    assert_eq!(lab.finish(&hold).await, (Vec::new(), Ok(())));
    let (events, _) = lab.navigate(CONFIRMS_TWICE).await;
    assert_eq!(
        events.last(),
        Some(&Event::DialogOpened {
            tab_id: tab(),
            dialog: confirm("Proceed?"),
            held: true,
        })
    );

    let gate = lab.backend.gate("answer_dialog");
    let first = lab.send(answer(), 30_000);
    lab.flush().await;
    let twice = lab.send(answer(), 30_000);
    let (mut events, again) = lab.finish(&twice).await;
    assert_eq!(again, Err(failed(ErrorCode::NotFound, "no dialog is open")));
    gate.open();
    let (more, answered) = lab.finish(&first).await;
    events.extend(more);
    assert_eq!(answered, Ok(()));
    let (synced, _) = lab.call(ops::Sync {}).await;
    events.extend(synced);
    assert_eq!(
        events,
        [
            Event::DialogClosed { tab_id: tab() },
            Event::DialogOpened {
                tab_id: tab(),
                dialog: confirm("Again?"),
                held: true,
            },
        ]
    );
    assert_eq!(
        lab.call(answer()).await,
        (vec![Event::DialogClosed { tab_id: tab() }], Ok(()))
    );
}

#[tokio::test(start_paused = true)]
async fn an_unheld_prompt_is_reported_without_its_default_and_dismissed() {
    let mut lab = Lab::started().await;
    let (events, _) = lab.navigate(PROMPTS).await;
    assert_eq!(
        events.last(),
        Some(&Event::DialogOpened {
            tab_id: tab(),
            dialog: Dialog {
                kind: DialogKind::Prompt,
                message: "Name?".to_owned(),
                default_value: String::new(),
            },
            held: false,
        })
    );
    lab.quiet().await;
    assert!(
        lab.backend
            .calls()
            .contains(&"answer_dialog 1 false None".to_owned())
    );
}

#[tokio::test(start_paused = true)]
async fn a_canvas_the_page_may_not_read_or_that_has_no_pixels_is_refused_plainly() {
    let mut lab = Lab::started().await;
    lab.navigate(PAGE).await.1.unwrap();
    let find = || ops::FindMedia {
        tab_id: tab(),
        target: target("0:main:e3").unwrap(),
    };
    lab.backend
        .show_media(serde_json::json!({"kind": "canvas", "self": true}));
    for (drawn, detail) in [
        (
            serde_json::json!({"tainted": true}),
            "the ref's canvas shows pixels from another site, which the page may not read",
        ),
        (
            serde_json::json!("data:,"),
            "the ref's canvas has no pixels",
        ),
        (Value::Null, "the ref's canvas has gone"),
    ] {
        lab.backend.draw_canvas(drawn);
        assert_eq!(
            lab.call(find()).await.1,
            Err(failed(ErrorCode::NotFound, detail))
        );
    }
}

async fn settled_after(lab: &mut Lab, include_frames: bool) -> Duration {
    let asked = Instant::now();
    let settle = ops::Settle {
        tab_id: tab(),
        include_frames,
        quiet_ms: 500,
        timeout_ms: 3_000,
    };
    assert_eq!(lab.call(settle).await.1, Ok(()));
    asked.elapsed()
}

#[tokio::test(start_paused = true)]
async fn a_settle_that_includes_frames_outlasts_a_frame_that_draws_itself() {
    let mut lab = Lab::started().await;
    lab.navigate(FRAMED).await.1.unwrap();

    lab.backend.draw_child_for(Duration::from_secs(2));
    assert_eq!(settled_after(&mut lab, false).await, Duration::ZERO);
    assert_eq!(
        settled_after(&mut lab, true).await,
        Duration::from_millis(2_500)
    );
    lab.backend.draw_child_for(Duration::from_secs(60));
    assert_eq!(settled_after(&mut lab, true).await, Duration::from_secs(3));
}

#[tokio::test(start_paused = true)]
async fn a_frame_that_never_answers_holds_a_settle_only_to_its_timeout() {
    let mut lab = Lab::started().await;
    lab.navigate(FRAMED).await.1.unwrap();

    let _unanswered = lab.backend.gate("child_quiet");
    assert_eq!(settled_after(&mut lab, true).await, Duration::from_secs(3));
}
