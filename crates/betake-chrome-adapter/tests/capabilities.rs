#![cfg(test)]

mod scripted;
mod support;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use betake_adapter_protocol::types::{
    AdapterError, Dialog, DialogKind, DownloadFailure, DownloadedFile, EmbeddedDataKind,
    EmbeddedScript, ErrorCode, Frame, LoadState, LookupKind, MediaBody, MediaKind, MetaTag,
    PlainFailure, SkippedData, SkippedResponse, SkippedResponses, SkippedScript, SkippedScripts,
    SkippedSocket, SkippedSockets, UploadFile, WindowRoom, WindowSize,
};
use betake_adapter_protocol::{
    Bytes, ElementTarget, Event, FromAdapter, HoldId, Json, StreamId, TabId, ops,
};
use betake_cdp::{DIRECTORY_VARIABLE, Executable};
use betake_core::downloads::DOWNLOAD_MAX_BYTES;
use betake_page_data::page_data::DATA_BODY_MAX_BYTES;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::scripted::Scripted;
use crate::support::{AdapterProcess, assert_no_browser_running};

const EVENT_WAIT: Duration = Duration::from_secs(10);

fn scratch_left(adapter_pid: u32) -> Vec<std::path::PathBuf> {
    let marker = format!("betake-cdp-{adapter_pid}-");
    std::fs::read_dir(std::env::temp_dir())
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|entry| entry.file_name().to_string_lossy().starts_with(&marker))
                .map(|entry| entry.path())
                .collect()
        })
        .unwrap_or_default()
}

async fn assert_no_scratch_left(adapter_pid: u32) {
    for _ in 0..100 {
        if scratch_left(adapter_pid).is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let left = scratch_left(adapter_pid);
    panic!("scratch directories of adapter {adapter_pid} outlived it: {left:#?}");
}

type Responder = fn(&str) -> Option<(String, Vec<u8>)>;

fn html(body: &str) -> Option<(String, Vec<u8>)> {
    Some((
        "Content-Type: text/html; charset=utf-8".to_owned(),
        format!("<!doctype html><html><head><meta charset=\"utf-8\"><title>Lab</title></head><body>{body}</body></html>").into_bytes(),
    ))
}

fn pages(path: &str) -> Option<(String, Vec<u8>)> {
    match path {
        "/dialogs" => html("<p id=\"out\">none</p>"),
        "/stream" => html(
            "<style>@keyframes turn { to { transform: rotate(360deg); } } #spin { width: 80px; height: 80px; background: teal; animation: turn 1s linear infinite; }</style><div id=\"spin\"></div>",
        ),
        "/window" => html("<p>window</p>"),
        "/upload" => html(UPLOAD_PAGE),
        "/downloads" => html(DOWNLOADS_PAGE),
        "/data" => html(DATA_PAGE),
        "/late" => html(LATE_PAGE),
        "/late.js" => Some((
            "Content-Type: text/javascript".to_owned(),
            b"window.late = true;".to_vec(),
        )),
        "/api" | "/slow-api" => Some((
            "Content-Type: application/json".to_owned(),
            b"{\"items\": [1, 2]}".to_vec(),
        )),
        "/skipped" => html(&format!(
            "<script type=\"application/json\" id=\"catalogue\">[\"{}\"]</script><script>fetch('/large?token=hidden');</script>",
            "x".repeat(DATA_BODY_MAX_BYTES)
        )),
        "/large?token=hidden" => Some((
            "Content-Type: application/json".to_owned(),
            format!("[\"{}\"]", "y".repeat(DATA_BODY_MAX_BYTES)).into_bytes(),
        )),
        "/pic.png" | "/other.png" | "/bg.png" | "/slow-pic.png" => {
            Some(("Content-Type: image/png".to_owned(), png()))
        }
        "/report" => Some((
            "Content-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"Q3 report.pdf\""
                .to_owned(),
            REPORT.to_vec(),
        )),
        "/big" => Some((
            "Content-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"big.bin\""
                .to_owned(),
            vec![0; DOWNLOAD_MAX_BYTES + 1],
        )),
        _ => None,
    }
}

const SLOW: Duration = Duration::from_millis(2_500);
const LATE_PAGE: &str = "<img src=\"/slow-pic.png\" alt=\"Picture\"><script src=\"/late.js\"></script><script>fetch('/slow-api').then((response) => response.json());</script>";
const DOWNLOADS_PAGE: &str = "<a id=\"report\" href=\"/report\">Report</a><a id=\"notes\" download=\"notes.txt\" href=\"data:text/plain,hello\">Notes</a><a id=\"big\" href=\"/big\">Big</a>";
const REPORT: &[u8] = b"%PDF-1.4 lab";
const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";
const DATA_PAGE: &str = "<meta name=\"description\" content=\"Lab data\"><script type=\"application/ld+json\">{\"@type\": \"Thing\"}</script><img src=\"/pic.png\" alt=\"Picture\" width=\"20\"><svg role=\"img\" aria-label=\"Logo\" width=\"10\" height=\"10\"><rect width=\"10\" height=\"10\"/></svg><canvas role=\"img\" aria-label=\"Board\" width=\"4\" height=\"4\"></canvas><div role=\"img\" aria-label=\"Backdrop\" style=\"width: 10px; height: 10px; background-image: url(/bg.png)\"></div><script>document.querySelector('canvas').getContext('2d').fillRect(0, 0, 4, 4); fetch('/api').then((response) => response.json());</script>";

fn png() -> Vec<u8> {
    betake_core::page_media::data_url_body(PNG).unwrap().content
}

const UPLOAD_PAGE: &str = "<label for=\"direct\">Direct file</label><input type=\"file\" id=\"direct\"><input type=\"file\" id=\"hidden\" style=\"display: none\"><button onclick=\"document.querySelector('#hidden').click()\">Open picker</button><button>Plain</button><p id=\"out\">none</p><script>for (const input of document.querySelectorAll('input')) { input.addEventListener('change', async () => { const file = input.files[0]; document.querySelector('#out').textContent = `${input.id}:${file.name}:${await file.text()}`; }); }</script>";

struct Site {
    origin: String,
}

impl Site {
    async fn start(respond: Responder) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let respond = Arc::new(respond);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let respond = Arc::clone(&respond);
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
                    if path.starts_with("/slow-") {
                        tokio::time::sleep(SLOW).await;
                    }
                    let (status, headers, body) = match respond(&path) {
                        Some((headers, body)) => ("200 OK", headers, body),
                        None => (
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
        Self { origin }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.origin)
    }
}

struct Lab {
    adapter: AdapterProcess,
    site: Site,
    tab: TabId,
}

fn chrome_dir() -> Option<PathBuf> {
    let directory = Executable::from_environment()
        .unwrap()
        .and(std::env::var_os(DIRECTORY_VARIABLE))
        .map(PathBuf::from);
    if directory.is_none() {
        eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
    }
    directory
}

impl Lab {
    async fn open(respond: Responder) -> Option<Self> {
        let directory = chrome_dir()?;
        let site = Site::start(respond).await;
        let mut adapter = AdapterProcess::spawn(Some(&directory));
        adapter.connect().await;
        adapter.next().await;
        assert_eq!(adapter.call(ops::Start {}).await.1, Ok(()));
        let tab = TabId::new("lab");
        let (_, created) = adapter
            .call(ops::CreateTab {
                url: None,
                tab_id: Some(tab.clone()),
                jar: None,
            })
            .await;
        assert_eq!(created.unwrap().tab_id, tab);
        Some(Self { adapter, site, tab })
    }

    async fn close(self) {
        let pid = self.adapter.pid;
        assert!(self.adapter.wait_exit().await.success());
        assert_no_browser_running(pid).await;
        assert_no_scratch_left(pid).await;
    }

    async fn visit(&mut self, path: &str) -> Vec<Event> {
        let url = self.site.url(path);
        let (events, navigated) = self
            .adapter
            .call(ops::Navigate {
                tab_id: self.tab.clone(),
                url: url.clone(),
                wait_until: LoadState::Domcontentloaded,
            })
            .await;
        assert_eq!(navigated.unwrap().url, url);
        events
    }

    async fn script(&mut self, script: &str) -> Value {
        let (_, ran) = self
            .adapter
            .call(ops::RunPageScript {
                tab_id: self.tab.clone(),
                script: script.to_owned(),
                argument: Json::Null,
            })
            .await;
        plain(&ran.unwrap())
    }

    async fn find(&mut self, kind: LookupKind, query: &str, name: Option<&str>) -> ElementTarget {
        let (_, found) = self
            .adapter
            .call(ops::Find {
                tab_id: self.tab.clone(),
                kind,
                query: query.to_owned(),
                name: name.map(str::to_owned),
                limit: None,
            })
            .await;
        let found = found.unwrap();
        match found.as_slice() {
            [only] => only.target.clone().unwrap(),
            _ => panic!("expected one match for {query}: {found:?}"),
        }
    }

    async fn upload(
        &mut self,
        target: &ElementTarget,
        name: &str,
        content: &'static str,
    ) -> (Vec<Event>, Result<(), AdapterError>) {
        let ticket = self.adapter.send(
            ops::Upload {
                tab_id: self.tab.clone(),
                file: UploadFile {
                    name: name.to_owned(),
                    content: Bytes::from_static(content.as_bytes()),
                },
                target: target.clone(),
            },
            30_000,
        );
        let (events, uploaded) = self.adapter.finish(&ticket).await;
        assert_eq!(
            events.first(),
            Some(&Event::InputVisible {
                request_id: ticket.id()
            })
        );
        (events, uploaded)
    }

    async fn event(&mut self, wanted: impl Fn(&Event) -> bool) -> Event {
        tokio::time::timeout(EVENT_WAIT, async {
            loop {
                if let FromAdapter::Event(event) = self.adapter.next().await
                    && wanted(&event)
                {
                    return event;
                }
            }
        })
        .await
        .unwrap()
    }

    async fn until_shown(&mut self, script: &str, wanted: &Value) {
        let waited = tokio::time::Instant::now();
        loop {
            let shown = self.script(script).await;
            if shown == *wanted {
                return;
            }
            assert!(
                waited.elapsed() < EVENT_WAIT,
                "the page shows {shown}, not {wanted}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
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

const SHOWN_ANSWER: &str = "() => document.querySelector('#out').textContent";

fn ask(kind: &str) -> String {
    format!(
        "() => {{ setTimeout(() => {{ document.querySelector('#out').textContent = String({kind}); }}, 0); return true; }}"
    )
}

#[tokio::test(flavor = "current_thread")]
async fn a_held_dialog_waits_for_its_answer_and_an_unheld_one_is_dismissed() {
    let Some(mut lab) = Lab::open(pages).await else {
        return;
    };
    lab.visit("/dialogs").await;
    let hold = lab.adapter.send(
        ops::HoldDialogs {
            tab_id: lab.tab.clone(),
        },
        30_000,
    );
    assert_eq!(lab.adapter.finish(&hold).await.1, Ok(()));

    lab.script(&ask("confirm('Proceed?')")).await;
    let opened = lab
        .event(|event| matches!(event, Event::DialogOpened { .. }))
        .await;
    assert_eq!(
        opened,
        Event::DialogOpened {
            tab_id: lab.tab.clone(),
            dialog: Dialog {
                kind: DialogKind::Confirm,
                message: "Proceed?".to_owned(),
                default_value: String::new(),
            },
            held: true,
        }
    );
    let (events, answered) = lab
        .adapter
        .call(ops::AnswerDialog {
            tab_id: lab.tab.clone(),
            accept: true,
            text: None,
        })
        .await;
    assert_eq!(answered, Ok(()));
    assert!(
        events.contains(&Event::DialogClosed {
            tab_id: lab.tab.clone()
        }),
        "{events:?}"
    );
    lab.until_shown(SHOWN_ANSWER, &json!("true")).await;

    lab.script(&ask("prompt('Name?', 'Ada')")).await;
    let opened = lab
        .event(|event| matches!(event, Event::DialogOpened { .. }))
        .await;
    let Event::DialogOpened { dialog, held, .. } = opened else {
        unreachable!();
    };
    assert_eq!(
        (dialog.kind, dialog.default_value.as_str(), held),
        (DialogKind::Prompt, "Ada", true)
    );
    let (_, answered) = lab
        .adapter
        .call(ops::AnswerDialog {
            tab_id: lab.tab.clone(),
            accept: true,
            text: Some("Grace".to_owned()),
        })
        .await;
    assert_eq!(answered, Ok(()));
    lab.until_shown(SHOWN_ANSWER, &json!("Grace")).await;

    let (_, released) = lab
        .adapter
        .call(ops::ReleaseDialogs {
            hold: HoldId::from(hold.id()),
        })
        .await;
    assert_eq!(released, Ok(()));
    lab.script(&ask("confirm('Again?')")).await;
    let opened = lab
        .event(|event| matches!(event, Event::DialogOpened { .. }))
        .await;
    assert!(
        matches!(opened, Event::DialogOpened { held: false, .. }),
        "{opened:?}"
    );
    lab.until_shown(SHOWN_ANSWER, &json!("false")).await;
    lab.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_frame_stream_carries_pictures_of_the_page_until_it_closes() {
    let Some(mut lab) = Lab::open(pages).await else {
        return;
    };
    lab.visit("/stream").await;
    let open = lab.adapter.send(
        ops::StreamFramesOpen {
            tab_id: lab.tab.clone(),
        },
        30_000,
    );
    let stream = StreamId::from(open.id());
    let (_, opened) = lab.adapter.finish(&open).await;
    assert_eq!(opened, Ok(()));
    for _ in 0..3 {
        let Event::StreamFrame { stream: of, frame } = lab
            .event(|event| matches!(event, Event::StreamFrame { .. }))
            .await
        else {
            unreachable!();
        };
        assert_eq!(of, stream);
        assert!(frame.jpeg.starts_with(&[0xff, 0xd8]), "not a JPEG");
        assert!(frame.width > 0 && frame.height > 0, "{frame:?}");
    }
    let (_, closed) = lab.adapter.call(ops::StreamClose { stream }).await;
    assert_eq!(closed, Ok(()));
    assert_eq!(lab.adapter.call(ops::Sync {}).await.1, Ok(()));
    let (events, _) = lab.adapter.call(ops::Sync {}).await;
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::StreamFrame { .. })),
        "{events:?}"
    );
    lab.close().await;
}

const INNER_SIZE: &str = "() => [innerWidth, innerHeight]";

#[tokio::test(flavor = "current_thread")]
async fn a_window_is_sized_to_fit_and_restored_to_its_normal_size() {
    let Some(mut lab) = Lab::open(pages).await else {
        return;
    };
    lab.visit("/window").await;
    let (_, room) = lab
        .adapter
        .call(ops::WindowRoom {
            tab_id: lab.tab.clone(),
        })
        .await;
    let room = room.unwrap().unwrap();
    assert!(
        room.normal.width > 0 && room.normal.height > 0 && room.available_height >= 0,
        "{room:?}"
    );
    let inner = |size: WindowSize| {
        json!([
            size.width - room.chrome.width,
            size.height - room.chrome.height
        ])
    };

    let fitted = WindowSize {
        width: 640,
        height: 480,
    };
    let (_, sized) = lab
        .adapter
        .call(ops::SizeWindow {
            tab_id: lab.tab.clone(),
            size: Some(fitted.clone()),
        })
        .await;
    assert_eq!(sized, Ok(()));
    lab.until_shown(INNER_SIZE, &inner(fitted)).await;
    let (_, fitted_room) = lab
        .adapter
        .call(ops::WindowRoom {
            tab_id: lab.tab.clone(),
        })
        .await;
    assert_eq!(fitted_room.unwrap().unwrap().normal, room.normal);

    let (_, restored) = lab
        .adapter
        .call(ops::SizeWindow {
            tab_id: lab.tab.clone(),
            size: None,
        })
        .await;
    assert_eq!(restored, Ok(()));
    lab.until_shown(INNER_SIZE, &inner(room.normal.clone()))
        .await;
    lab.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_file_reaches_a_file_input_directly_or_through_the_chooser_a_click_opens() {
    let Some(mut lab) = Lab::open(pages).await else {
        return;
    };
    lab.visit("/upload").await;
    let direct = lab.find(LookupKind::Label, "Direct file", None).await;
    let (events, uploaded) = lab.upload(&direct, "notes.txt", "hello lab").await;
    assert_eq!(uploaded, Ok(()));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::FileChooserOpened { .. })),
        "{events:?}"
    );
    lab.until_shown(SHOWN_ANSWER, &json!("direct:notes.txt:hello lab"))
        .await;

    let opener = lab
        .find(LookupKind::Role, "button", Some("Open picker"))
        .await;
    let (_, uploaded) = lab.upload(&opener, "other.txt", "via button").await;
    assert_eq!(uploaded, Ok(()));
    lab.until_shown(SHOWN_ANSWER, &json!("hidden:other.txt:via button"))
        .await;

    let plain = lab.find(LookupKind::Role, "button", Some("Plain")).await;
    let (_, refused) = lab.upload(&plain, "notes.txt", "hello lab").await;
    assert_eq!(
        refused,
        Err(AdapterError::Failed(PlainFailure {
            code: ErrorCode::InvalidTarget,
            detail: "the element is no file input and opened no file chooser".to_owned(),
        }))
    );
    lab.close().await;
}

async fn next_event(adapter: &mut AdapterProcess, wanted: impl Fn(&Event) -> bool) -> Event {
    tokio::time::timeout(EVENT_WAIT, async {
        loop {
            if let FromAdapter::Event(event) = adapter.next().await
                && wanted(&event)
            {
                return event;
            }
        }
    })
    .await
    .unwrap()
}

struct ScriptedLab {
    scripted: Scripted,
    adapter: AdapterProcess,
    tab: TabId,
    seen: Vec<Event>,
}

impl ScriptedLab {
    async fn open() -> Self {
        let scripted = Scripted::new("activity");
        let mut adapter = scripted.started().await;
        let tab = TabId::new("scripted");
        let (_, created) = adapter
            .call(ops::CreateTab {
                url: None,
                tab_id: Some(tab.clone()),
                jar: None,
            })
            .await;
        assert_eq!(created.unwrap().tab_id, tab);
        Self {
            scripted,
            adapter,
            tab,
            seen: Vec::new(),
        }
    }

    async fn visit(&mut self, fragment: &str) {
        let (events, navigated) = self
            .adapter
            .call(ops::Navigate {
                tab_id: self.tab.clone(),
                url: format!("about:blank#{fragment}"),
                wait_until: LoadState::Domcontentloaded,
            })
            .await;
        navigated.unwrap();
        self.seen.extend(events);
    }

    async fn event(&mut self, wanted: impl Fn(&Event) -> bool) -> Event {
        if let Some(index) = self.seen.iter().position(&wanted) {
            return self.seen.remove(index);
        }
        next_event(&mut self.adapter, wanted).await
    }

    async fn answer(&mut self, accept: bool, text: Option<&str>) -> Vec<Event> {
        let (events, answered) = self
            .adapter
            .call(ops::AnswerDialog {
                tab_id: self.tab.clone(),
                accept,
                text: text.map(str::to_owned),
            })
            .await;
        assert_eq!(answered, Ok(()));
        events
    }

    async fn close(self) {
        let pid = self.adapter.pid;
        assert!(self.adapter.wait_exit().await.success());
        assert_no_browser_running(pid).await;
        assert_no_scratch_left(pid).await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn scripted_dialogs_are_held_and_answered_in_their_session_or_dismissed() {
    let mut lab = ScriptedLab::open().await;
    let hold = lab.adapter.send(
        ops::HoldDialogs {
            tab_id: lab.tab.clone(),
        },
        30_000,
    );
    assert_eq!(lab.adapter.finish(&hold).await.1, Ok(()));

    lab.visit("confirm").await;
    let opened = lab
        .event(|event| matches!(event, Event::DialogOpened { .. }))
        .await;
    assert_eq!(
        opened,
        Event::DialogOpened {
            tab_id: lab.tab.clone(),
            dialog: Dialog {
                kind: DialogKind::Confirm,
                message: "Proceed?".to_owned(),
                default_value: String::new(),
            },
            held: true,
        }
    );
    let closed = Event::DialogClosed {
        tab_id: lab.tab.clone(),
    };
    assert!(lab.answer(true, None).await.contains(&closed));

    lab.visit("prompt").await;
    let opened = lab
        .event(|event| matches!(event, Event::DialogOpened { .. }))
        .await;
    let Event::DialogOpened { dialog, held, .. } = opened else {
        unreachable!();
    };
    assert_eq!(
        (dialog.kind, dialog.default_value.as_str(), held),
        (DialogKind::Prompt, "Ada", true)
    );
    assert!(lab.answer(true, Some("Grace")).await.contains(&closed));

    let (_, released) = lab
        .adapter
        .call(ops::ReleaseDialogs {
            hold: HoldId::from(hold.id()),
        })
        .await;
    assert_eq!(released, Ok(()));
    lab.visit("confirm").await;
    let opened = lab
        .event(|event| matches!(event, Event::DialogOpened { .. }))
        .await;
    assert!(matches!(opened, Event::DialogOpened { held: false, .. }));
    assert_eq!(lab.adapter.call(ops::Sync {}).await.1, Ok(()));
    let session = lab.scripted.logged("Page.handleJavaScriptDialog")[0]["sessionId"].clone();
    assert_eq!(session, json!("S1"));
    assert_eq!(
        lab.scripted.sent("Page.handleJavaScriptDialog"),
        [
            json!({"accept": true}),
            json!({"accept": true, "promptText": "Grace"}),
            json!({"accept": false}),
        ]
    );
    lab.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_scripted_dialog_held_in_a_frame_closes_when_the_frame_detaches() {
    let mut lab = ScriptedLab::open().await;
    let hold = lab.adapter.send(
        ops::HoldDialogs {
            tab_id: lab.tab.clone(),
        },
        30_000,
    );
    assert_eq!(lab.adapter.finish(&hold).await.1, Ok(()));
    lab.visit("frame-dialog").await;
    let opened = lab
        .event(|event| matches!(event, Event::DialogOpened { .. }))
        .await;
    assert!(matches!(opened, Event::DialogOpened { held: true, .. }));
    let closed = Event::DialogClosed {
        tab_id: lab.tab.clone(),
    };
    assert_eq!(lab.event(|event| *event == closed).await, closed);
    let (_, answered) = lab
        .adapter
        .call(ops::AnswerDialog {
            tab_id: lab.tab.clone(),
            accept: true,
            text: None,
        })
        .await;
    assert_eq!(
        answered,
        Err(AdapterError::Failed(PlainFailure {
            code: ErrorCode::NotFound,
            detail: "no dialog is open".to_owned(),
        }))
    );
    assert_eq!(
        lab.scripted.sent("Page.handleJavaScriptDialog"),
        Vec::<Value>::new()
    );
    lab.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_scripted_file_chooser_no_upload_answered_is_reported_for_its_tab() {
    let mut lab = ScriptedLab::open().await;
    assert_eq!(
        lab.scripted.sent("Page.setInterceptFileChooserDialog"),
        [json!({"enabled": true})]
    );
    lab.visit("chooser").await;
    let opened = lab
        .event(|event| matches!(event, Event::FileChooserOpened { .. }))
        .await;
    assert_eq!(
        opened,
        Event::FileChooserOpened {
            tab_id: lab.tab.clone()
        }
    );
    lab.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_scripted_screencast_frame_is_streamed_acknowledged_and_stopped() {
    let mut lab = ScriptedLab::open().await;
    let open = lab.adapter.send(
        ops::StreamFramesOpen {
            tab_id: lab.tab.clone(),
        },
        30_000,
    );
    let stream = StreamId::from(open.id());
    assert_eq!(lab.adapter.finish(&open).await.1, Ok(()));
    let frame = lab
        .event(|event| matches!(event, Event::StreamFrame { .. }))
        .await;
    assert_eq!(
        frame,
        Event::StreamFrame {
            stream,
            frame: Frame {
                jpeg: Bytes::from_static(&[0xff, 0xd8, 0xff, 0xd9]),
                width: 800,
                height: 600,
            },
        }
    );
    assert_eq!(
        lab.adapter.call(ops::StreamClose { stream }).await.1,
        Ok(())
    );
    assert_eq!(
        lab.scripted.sent("Page.startScreencast"),
        [json!({"format": "jpeg", "quality": 70, "everyNthFrame": 1})]
    );
    assert_eq!(
        lab.scripted.sent("Page.screencastFrameAck"),
        [json!({"sessionId": 1})]
    );
    assert_eq!(lab.scripted.sent("Page.stopScreencast").len(), 1);
    lab.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_scripted_window_reports_its_room_and_is_sized_then_restored() {
    let mut lab = ScriptedLab::open().await;
    let normal = WindowSize {
        width: 1280,
        height: 800,
    };
    let room = WindowRoom {
        normal: normal.clone(),
        chrome: WindowSize {
            width: 0,
            height: 80,
        },
        available_height: 880,
    };
    let read_room = async |lab: &mut ScriptedLab| {
        let (_, room) = lab
            .adapter
            .call(ops::WindowRoom {
                tab_id: lab.tab.clone(),
            })
            .await;
        room.unwrap()
    };
    assert_eq!(read_room(&mut lab).await, Some(room.clone()));
    let (_, sized) = lab
        .adapter
        .call(ops::SizeWindow {
            tab_id: lab.tab.clone(),
            size: Some(WindowSize {
                width: 640,
                height: 480,
            }),
        })
        .await;
    assert_eq!(sized, Ok(()));
    assert_eq!(read_room(&mut lab).await, Some(room));
    let (_, restored) = lab
        .adapter
        .call(ops::SizeWindow {
            tab_id: lab.tab.clone(),
            size: None,
        })
        .await;
    assert_eq!(restored, Ok(()));
    assert_eq!(
        lab.scripted.sent("Browser.setWindowBounds"),
        [
            json!({"windowId": 1, "bounds": {"width": 640, "height": 480}}),
            json!({"windowId": 1, "bounds": {"left": 0, "top": 20, "width": 1280, "height": 800}}),
        ]
    );
    lab.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_scripted_upload_clicks_with_a_gesture_and_gives_the_written_file_to_the_chosen_input() {
    let mut lab = ScriptedLab::open().await;
    let target = ElementTarget::new("0:doc-1:1").unwrap();
    let ticket = lab.adapter.send(
        ops::Upload {
            tab_id: lab.tab.clone(),
            file: UploadFile {
                name: "notes.txt".to_owned(),
                content: Bytes::from_static(b"hello"),
            },
            target,
        },
        30_000,
    );
    let (events, uploaded) = lab.adapter.finish(&ticket).await;
    assert_eq!(uploaded, Ok(()));
    assert_eq!(
        events,
        [Event::InputVisible {
            request_id: ticket.id()
        }]
    );
    let gestures: Vec<Value> = lab
        .scripted
        .sent("Runtime.callFunctionOn")
        .into_iter()
        .filter(|call| call.get("userGesture").is_some())
        .collect();
    assert_eq!(1, gestures.len(), "{gestures:?}");
    let given = lab.scripted.sent("DOM.setFileInputFiles");
    let [given] = given.as_slice() else {
        panic!("one file input was to be set: {given:?}");
    };
    assert_eq!(given["backendNodeId"], json!(9));
    let path = PathBuf::from(given["files"][0].as_str().unwrap());
    assert_eq!(path.file_name().unwrap(), "notes.txt");
    assert_eq!(std::fs::read(&path).unwrap(), b"hello");
    lab.close().await;
    assert!(!path.exists());
}

fn uploads_left(adapter_pid: u32) -> Vec<PathBuf> {
    scratch_left(adapter_pid)
        .into_iter()
        .filter_map(|scratch| std::fs::read_dir(scratch.join("betake-uploads")).ok())
        .flat_map(|entries| entries.filter_map(Result::ok).map(|entry| entry.path()))
        .collect()
}

#[tokio::test(flavor = "current_thread")]
async fn a_scripted_upload_no_chooser_answers_or_with_a_path_for_a_name_leaves_no_file() {
    let mut lab = ScriptedLab::open().await;
    lab.visit("stale-click").await;
    for name in ["notes.txt", "../notes.txt"] {
        let (_, uploaded) = lab
            .adapter
            .call(ops::Upload {
                tab_id: lab.tab.clone(),
                file: UploadFile {
                    name: name.to_owned(),
                    content: Bytes::from_static(b"hello"),
                },
                target: ElementTarget::new("0:doc-1:1").unwrap(),
            })
            .await;
        assert!(uploaded.is_err(), "{name}: {uploaded:?}");
        assert_eq!(uploads_left(lab.adapter.pid), Vec::<PathBuf>::new());
    }
    let gestures = lab
        .scripted
        .sent("Runtime.callFunctionOn")
        .into_iter()
        .filter(|call| call.get("userGesture").is_some())
        .count();
    assert_eq!(gestures, 1);
    assert_eq!(
        lab.scripted.sent("DOM.setFileInputFiles"),
        Vec::<Value>::new()
    );
    lab.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_scripted_wait_on_a_tab_that_closes_itself_returns_when_it_closes() {
    let mut lab = ScriptedLab::open().await;
    lab.visit("closes-itself").await;
    let asked = tokio::time::Instant::now();
    let (_, received) = lab
        .adapter
        .call(ops::ReceivedMedia {
            tab_id: lab.tab.clone(),
            url: "https://lab.test/stalled.png".to_owned(),
        })
        .await;
    assert!(received.is_err(), "{received:?}");
    assert!(asked.elapsed() < Duration::from_millis(1500));
    lab.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_scripted_download_is_saved_taken_and_one_past_the_limit_is_cancelled() {
    let mut lab = ScriptedLab::open().await;
    let started = Event::DownloadStarted {
        tab_id: lab.tab.clone(),
    };
    lab.visit("download").await;
    assert_eq!(lab.event(|event| *event == started).await, started);
    lab.visit("large").await;
    assert_eq!(lab.event(|event| *event == started).await, started);

    let (_, taken) = lab
        .adapter
        .call(ops::TakeDownloads {
            tab_id: lab.tab.clone(),
            timeout_ms: 5000,
        })
        .await;
    assert_eq!(
        taken,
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
        ])
    );
    let behaviors = lab.scripted.sent("Browser.setDownloadBehavior");
    assert_eq!(
        (
            behaviors.len(),
            &behaviors[0]["behavior"],
            &behaviors[0]["eventsEnabled"]
        ),
        (1, &json!("allowAndName"), &json!(true))
    );
    assert_eq!(
        lab.scripted
            .sent("Browser.cancelDownload")
            .iter()
            .map(|cancelled| cancelled["guid"].clone())
            .collect::<Vec<_>>(),
        [json!("G2")]
    );
    lab.close().await;
}

impl Lab {
    async fn download(&mut self, link: &str) -> Vec<DownloadedFile> {
        let began = tokio::time::Instant::now();
        let clicked = self
            .script(&format!(
                "() => {{ document.querySelector('#{link}').click(); return true; }}"
            ))
            .await;
        assert_eq!(clicked, json!(true));
        let (_, waited) = self
            .adapter
            .call(ops::AwaitDownload {
                tab_id: self.tab.clone(),
                since_ms: i64::try_from(began.elapsed().as_millis()).unwrap() + 1,
                timeout_ms: 5000,
            })
            .await;
        assert!(waited.unwrap().started, "{link} started no download");
        let (_, taken) = self
            .adapter
            .call(ops::TakeDownloads {
                tab_id: self.tab.clone(),
                timeout_ms: 10_000,
            })
            .await;
        taken.unwrap()
    }
}

fn saved_downloads(adapter_pid: u32) -> Vec<PathBuf> {
    scratch_left(adapter_pid)
        .iter()
        .flat_map(|scratch| {
            std::fs::read_dir(scratch.join("betake-downloads"))
                .unwrap()
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .collect::<Vec<_>>()
        })
        .collect()
}

#[tokio::test(flavor = "current_thread")]
async fn a_download_a_click_starts_is_taken_from_the_tab_and_one_past_the_limit_is_refused() {
    let Some(mut lab) = Lab::open(pages).await else {
        return;
    };
    lab.visit("/downloads").await;
    let (_, idle) = lab
        .adapter
        .call(ops::AwaitDownload {
            tab_id: lab.tab.clone(),
            since_ms: 0,
            timeout_ms: 1000,
        })
        .await;
    assert_eq!(idle.map(|waited| waited.started), Ok(false));

    assert_eq!(
        lab.download("report").await,
        [DownloadedFile {
            name: "Q3_report.pdf".to_owned(),
            mime_type: "application/pdf".to_owned(),
            content: Bytes::from_static(REPORT),
            failure: None,
        }]
    );
    assert_eq!(
        lab.download("notes").await,
        [DownloadedFile {
            name: "notes.txt".to_owned(),
            mime_type: "text/plain".to_owned(),
            content: Bytes::from_static(b"hello"),
            failure: None,
        }]
    );
    let refused = lab.download("big").await;
    assert_eq!(
        refused
            .iter()
            .map(|file| (file.name.as_str(), file.content.len(), file.failure))
            .collect::<Vec<_>>(),
        [("big.bin", 0, Some(DownloadFailure::TooLarge))]
    );
    let pid = lab.adapter.pid;
    for _ in 0..100 {
        if saved_downloads(pid).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(saved_downloads(pid), Vec::<PathBuf>::new());
    lab.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn page_data_waits_for_a_slow_response_and_pictures_are_not_reported() {
    let Some(mut lab) = Lab::open(pages).await else {
        return;
    };
    let mut events = lab.visit("/late").await;
    let (later, data) = lab
        .adapter
        .call(ops::PageData {
            tab_id: lab.tab.clone(),
            quiet_ms: 150,
            hold_ms: 10_000,
            timeout_ms: 10_000,
        })
        .await;
    events.extend(later);
    let data = data.unwrap();
    assert_eq!((data.responses.len(), data.loading), (1, 0));
    assert_eq!(data.responses[0].url, lab.site.url("/slow-api"));
    let (mut started, mut ended) = (Vec::new(), Vec::new());
    for event in events {
        if let Event::NetworkRequestStarted { request, .. } = event {
            started.push(request);
        } else if let Event::NetworkRequestEnded { request, .. } = event {
            ended.push(request);
        }
    }
    started.sort();
    ended.sort();
    assert_eq!(started.len(), 3, "a document, a script and a fetch");
    assert_eq!(started, ended);
    lab.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn page_data_media_and_json_are_read_from_what_the_page_shows_and_received() {
    let Some(mut lab) = Lab::open(pages).await else {
        return;
    };
    lab.visit("/data").await;
    let (_, data) = lab
        .adapter
        .call(ops::PageData {
            tab_id: lab.tab.clone(),
            quiet_ms: 150,
            hold_ms: 1_000,
            timeout_ms: 1_000,
        })
        .await;
    let data = data.unwrap();
    assert_eq!(
        data.responses
            .iter()
            .map(|response| (response.url.as_str(), plain_json(&response.content)))
            .collect::<Vec<_>>(),
        [(lab.site.url("/api").as_str(), json!({"items": [1, 2]}))]
    );
    assert_eq!(
        (data.embedded, data.meta, data.loading),
        (
            vec![EmbeddedScript {
                kind: EmbeddedDataKind::JsonLd,
                name: String::new(),
                text: "{\"@type\": \"Thing\"}".to_owned(),
            }],
            vec![MetaTag {
                name: "description".to_owned(),
                content: "Lab data".to_owned(),
            }],
            0
        )
    );

    let mut media = Vec::new();
    for name in ["Picture", "Logo", "Board", "Backdrop"] {
        let target = lab.find(LookupKind::Role, "img", Some(name)).await;
        let (_, found) = lab
            .adapter
            .call(ops::FindMedia {
                tab_id: lab.tab.clone(),
                target,
            })
            .await;
        media.push(found.unwrap());
    }
    assert_eq!(
        media
            .iter()
            .map(|found| (found.kind, found.url.clone()))
            .collect::<Vec<_>>(),
        [
            (MediaKind::Image, Some(lab.site.url("/pic.png"))),
            (MediaKind::Svg, None),
            (MediaKind::Canvas, None),
            (MediaKind::Background, Some(lab.site.url("/bg.png"))),
        ]
    );
    let svg = media[1].body.as_ref().unwrap();
    assert!(svg.content.starts_with(b"<svg"));
    let canvas = media[2].body.as_ref().unwrap();
    assert_eq!(
        (&canvas.content[1..4], canvas.declared_type.as_deref()),
        (&b"PNG"[..], Some("image/png"))
    );

    let picture = MediaBody {
        content: Bytes::from(png()),
        declared_type: Some("image/png".to_owned()),
    };
    let (_, received) = lab
        .adapter
        .call(ops::ReceivedMedia {
            tab_id: lab.tab.clone(),
            url: lab.site.url("/pic.png"),
        })
        .await;
    assert_eq!(received, Ok(Some(picture.clone())));
    let (_, unseen) = lab
        .adapter
        .call(ops::ReceivedMedia {
            tab_id: lab.tab.clone(),
            url: lab.site.url("/other.png"),
        })
        .await;
    assert_eq!(unseen, Ok(None));
    let (_, requested) = lab
        .adapter
        .call(ops::RequestMedia {
            tab_id: lab.tab.clone(),
            url: lab.site.url("/other.png"),
        })
        .await;
    assert_eq!(requested, Ok(picture));
    let (_, missing) = lab
        .adapter
        .call(ops::RequestMedia {
            tab_id: lab.tab.clone(),
            url: lab.site.url("/missing.png"),
        })
        .await;
    assert_eq!(
        missing,
        Err(AdapterError::Failed(PlainFailure {
            code: ErrorCode::NotFound,
            detail: "the browser could not load the media".to_owned(),
        }))
    );
    lab.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn page_data_names_the_large_response_and_script_it_skipped() {
    let Some(mut lab) = Lab::open(pages).await else {
        return;
    };
    lab.visit("/skipped").await;
    let (_, data) = lab
        .adapter
        .call(ops::PageData {
            tab_id: lab.tab.clone(),
            quiet_ms: 150,
            hold_ms: 1_000,
            timeout_ms: 1_000,
        })
        .await;
    let data = data.unwrap();
    let size = i64::try_from(DATA_BODY_MAX_BYTES + r#"[""]"#.len()).unwrap();
    assert_eq!((data.responses.len(), data.embedded.len()), (0, 0));
    assert_eq!(
        data.skipped,
        SkippedData {
            too_large: SkippedResponses {
                count: 1,
                latest: vec![SkippedResponse {
                    url: lab.site.url("/large?token=[redacted]"),
                    size: Some(size),
                }],
            },
            scripts: SkippedScripts {
                count: 1,
                latest: vec![SkippedScript {
                    kind: EmbeddedDataKind::Json,
                    name: "catalogue".to_owned(),
                    size,
                }],
            },
            ..SkippedData::default()
        }
    );
    lab.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn scripted_bodies_chrome_evicts_and_sockets_are_named_as_skipped() {
    let mut lab = ScriptedLab::open().await;
    lab.visit("skipped").await;
    let (_, data) = lab
        .adapter
        .call(ops::PageData {
            tab_id: lab.tab.clone(),
            quiet_ms: 150,
            hold_ms: 1_000,
            timeout_ms: 1_000,
        })
        .await;
    assert_eq!(
        data.unwrap().skipped,
        SkippedData {
            too_large: SkippedResponses {
                count: 1,
                latest: vec![SkippedResponse {
                    url: "https://lab.test/huge?token=[redacted]".to_owned(),
                    size: None,
                }],
            },
            evicted: SkippedResponses {
                count: 1,
                latest: vec![SkippedResponse {
                    url: "https://lab.test/purged?token=[redacted]".to_owned(),
                    size: Some(4096),
                }],
            },
            sockets: SkippedSockets {
                count: 1,
                latest: vec![SkippedSocket {
                    url: "wss://lab.test/feed".to_owned(),
                    messages: 2,
                    size: 9,
                }],
            },
            ..SkippedData::default()
        }
    );
    lab.close().await;
}

fn plain_json(content: &[u8]) -> Value {
    serde_json::from_slice(content).unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn scripted_json_and_image_responses_are_read_back_from_their_session() {
    let mut lab = ScriptedLab::open().await;
    lab.visit("data").await;
    let (_, data) = lab
        .adapter
        .call(ops::PageData {
            tab_id: lab.tab.clone(),
            quiet_ms: 150,
            hold_ms: 1_000,
            timeout_ms: 1_000,
        })
        .await;
    let data = data.unwrap();
    assert_eq!(
        (
            data.responses
                .iter()
                .map(|response| (response.url.as_str(), plain_json(&response.content)))
                .collect::<Vec<_>>(),
            data.loading,
            data.embedded.len(),
        ),
        (vec![("https://lab.test/api", json!({"ok": true}))], 0, 0)
    );
    let picture = MediaBody {
        content: Bytes::from_static(b"\x89PNG"),
        declared_type: Some("image/png".to_owned()),
    };
    let (_, received) = lab
        .adapter
        .call(ops::ReceivedMedia {
            tab_id: lab.tab.clone(),
            url: "https://lab.test/pic.png".to_owned(),
        })
        .await;
    assert_eq!(received, Ok(Some(picture.clone())));
    let (_, requested) = lab
        .adapter
        .call(ops::RequestMedia {
            tab_id: lab.tab.clone(),
            url: "https://lab.test/other.png".to_owned(),
        })
        .await;
    assert_eq!(requested, Ok(picture));
    let read: Vec<Value> = lab
        .scripted
        .sent("Network.getResponseBody")
        .iter()
        .map(|sent| sent["requestId"].clone())
        .collect();
    assert_eq!(read, [json!("J1"), json!("I1"), json!("I2")]);
    lab.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn scripted_cookies_come_from_every_tab_context() {
    let scripted = Scripted::new("credentials");
    let mut adapter = scripted.started().await;
    let tab = TabId::new("scripted");
    let (_, created) = adapter
        .call(ops::CreateTab {
            url: None,
            tab_id: Some(tab.clone()),
            jar: None,
        })
        .await;
    assert_eq!(created.unwrap().tab_id, tab);
    let (_, read) = adapter
        .call(ops::ReadCookies {
            domain: "login.bank.test".to_owned(),
        })
        .await;
    let read = read.unwrap();
    assert_eq!(
        vec![("sid", "in-default"), ("auth", "in-C1")],
        read.iter()
            .map(|cookie| (cookie.name.as_str(), cookie.value.as_str()))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        vec![json!({}), json!({"browserContextId": "C1"})],
        scripted.sent("Storage.getCookies")
    );
    let pid = adapter.pid;
    assert!(adapter.wait_exit().await.success());
    assert_no_browser_running(pid).await;
}
