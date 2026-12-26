#![cfg(test)]

mod support;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use betake_adapter_protocol::types::{
    AdapterError, AttributeInspection, ElementInspection, ElementInspectionKind, ElementMatch,
    ElementWaitState, ErrorCode, LookupKind, ObservationFailed, ObservationFailure, PlainFailure,
    RenderedPart, RenderedText, ShownDocumentState, SnapshotEntry, SnapshotFrame, SnapshotNode,
    ValueInspection,
};
use betake_adapter_protocol::{ElementTarget, Json, TabId, ops};
use betake_cdp::{DIRECTORY_VARIABLE, Executable};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::support::{AdapterProcess, assert_no_browser_running};

const DATA: &str = "{\"lab\": true}";
const REPORT: &str = "lab report";
const REPORT_NAME: &str = "lab report.txt";
const CROSS_ORIGIN: &str = "{cross}";
const SETTLE_QUIET_MS: i64 = 300;
const SETTLE_TIMEOUT_MS: i64 = 5_000;

fn lab_fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/lab-observation")
}

struct PageServer {
    origin: String,
    cross: String,
}

fn page_body(path: &str, cross: &str) -> Option<(String, String)> {
    if path == "/data.json" {
        return Some(("Content-Type: application/json".to_owned(), DATA.to_owned()));
    }
    if path == "/report" {
        return Some((
            format!(
                "Content-Type: text/plain; charset=utf-8\r\nContent-Disposition: inline; filename=\"{REPORT_NAME}\""
            ),
            REPORT.to_owned(),
        ));
    }
    let name = path.strip_prefix('/')?;
    if name.contains('/') || !name.ends_with(".html") {
        return None;
    }
    let page = std::fs::read_to_string(lab_fixtures().join("pages").join(name)).ok()?;
    Some((
        "Content-Type: text/html; charset=utf-8".to_owned(),
        page.replace(CROSS_ORIGIN, cross),
    ))
}

impl PageServer {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let origin = format!("http://127.0.0.1:{port}");
        let cross = Arc::<str>::from(format!("http://localhost:{port}"));
        let serving = Arc::clone(&cross);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let cross = Arc::clone(&serving);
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
                        .unwrap_or("/")
                        .to_owned();
                    let (status, headers, body) = match page_body(&path, &cross) {
                        Some((headers, body)) => ("200 OK", headers, body),
                        None => (
                            "404 Not Found",
                            "Content-Type: text/plain".to_owned(),
                            "not found".to_owned(),
                        ),
                    };
                    let response = format!(
                        "HTTP/1.1 {status}\r\n{headers}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    drop(stream.write_all(response.as_bytes()).await);
                });
            }
        });
        Self {
            origin,
            cross: cross.to_string(),
        }
    }

    fn url(&self, page: &str) -> String {
        format!("{}/{page}", self.origin)
    }

    fn neutral(&self, text: &str) -> String {
        text.replace(&self.origin, "{origin}")
            .replace(&self.cross, CROSS_ORIGIN)
    }
}

struct Lab {
    adapter: AdapterProcess,
    site: PageServer,
    tab: TabId,
}

impl Lab {
    async fn open() -> Option<Self> {
        let Some(directory) = Executable::from_environment()
            .unwrap()
            .and(std::env::var_os(DIRECTORY_VARIABLE))
            .map(PathBuf::from)
        else {
            eprintln!("skipped: {DIRECTORY_VARIABLE} names no Chrome for Testing");
            return None;
        };
        let site = PageServer::start().await;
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
    }

    async fn visit(&mut self, page: &str) {
        let url = self.site.url(page);
        let (_, navigated) = self
            .adapter
            .call(ops::Navigate {
                tab_id: self.tab.clone(),
                url: url.clone(),
                wait_until: betake_adapter_protocol::types::LoadState::Domcontentloaded,
            })
            .await;
        assert_eq!(navigated.unwrap().url, url);
        self.settle().await;
    }

    async fn settle(&mut self) {
        let (_, settled) = self
            .adapter
            .call(ops::Settle {
                tab_id: self.tab.clone(),
                include_frames: false,
                quiet_ms: SETTLE_QUIET_MS,
                timeout_ms: SETTLE_TIMEOUT_MS,
            })
            .await;
        assert_eq!(settled, Ok(()));
    }

    async fn capture(
        &mut self,
        target: Option<&ElementTarget>,
    ) -> Result<(String, Vec<SnapshotEntry>), AdapterError> {
        let (_, captured) = self
            .adapter
            .call(ops::Capture {
                tab_id: self.tab.clone(),
                target: target.cloned(),
            })
            .await;
        captured.map(|snapshot| (snapshot.url, snapshot.document.entries.into_entries()))
    }

    async fn find(
        &mut self,
        kind: LookupKind,
        query: &str,
        name: Option<&str>,
    ) -> Vec<ElementMatch> {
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
        found.unwrap()
    }

    async fn target(&mut self, kind: LookupKind, query: &str) -> ElementTarget {
        let found = self.find(kind, query, None).await;
        match found.as_slice() {
            [only] => only.target.clone().unwrap(),
            _ => panic!("expected one match for {query}: {found:?}"),
        }
    }

    async fn inspect(
        &mut self,
        target: &ElementTarget,
        kind: ElementInspectionKind,
        attribute_name: Option<&str>,
    ) -> Result<ElementInspection, AdapterError> {
        self.adapter
            .call(ops::InspectElement {
                tab_id: self.tab.clone(),
                target: target.clone(),
                kind,
                attribute_name: attribute_name.map(str::to_owned),
            })
            .await
            .1
    }

    async fn script(&mut self, script: &str) -> Json {
        self.adapter
            .call(ops::RunPageScript {
                tab_id: self.tab.clone(),
                script: script.to_owned(),
                argument: Json::Null,
            })
            .await
            .1
            .unwrap()
    }
}

fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap()
}

fn entry_line(entry: &SnapshotEntry) -> String {
    match entry {
        SnapshotEntry::Node(SnapshotNode {
            depth,
            role,
            name,
            states,
            target,
            interactive,
        }) => {
            let mut line = format!(
                "{}{role}",
                "  ".repeat(usize::try_from(*depth).unwrap() + 1)
            );
            if let Some(name) = name {
                line += &format!(" {}", quoted(name));
            }
            if !states.is_empty() {
                line += &format!(" [{}]", states.join(", "));
            }
            if target.is_some() {
                line += " ref";
            }
            if *interactive {
                line += " interactive";
            }
            line
        }
        SnapshotEntry::Frame(SnapshotFrame {
            depth,
            loaded,
            target,
            url,
        }) => {
            let mut line = format!(
                "{}frame {}",
                "  ".repeat(usize::try_from(*depth).unwrap() + 1),
                if *loaded { "loaded" } else { "unloaded" }
            );
            if let Some(url) = url {
                line += &format!(" {url}");
            }
            if target.is_some() {
                line += " ref";
            }
            line
        }
    }
}

fn match_line(found: &ElementMatch) -> String {
    let mut line = format!("  {}", found.role);
    if let Some(name) = &found.name {
        line += &format!(" {}", quoted(name));
    }
    if let Some(text) = &found.text {
        line += &format!(" text={}", quoted(text));
    }
    if found.name_mismatch {
        line += " name-mismatch";
    }
    if found.target.is_some() {
        line += " ref";
    }
    line
}

fn lookup(kind: &str) -> LookupKind {
    match kind {
        "role" => LookupKind::Role,
        "label" => LookupKind::Label,
        "text" => LookupKind::Text,
        other => panic!("unknown lookup {other}"),
    }
}

fn texts(rendered: &RenderedText) -> String {
    let mut joined = String::new();
    for part in &rendered.parts {
        match part {
            RenderedPart::Text(chunk) => joined += &chunk.text,
            RenderedPart::Control(control) => {
                joined += control.value.as_deref().unwrap_or_default();
            }
            RenderedPart::Frame(frame) => {
                if let Some(document) = &frame.document {
                    joined += &texts(document);
                }
            }
        }
    }
    joined
}

fn detached() -> AdapterError {
    AdapterError::ObservationFailed(ObservationFailed {
        failure: ObservationFailure::TargetDetached,
    })
}

fn stale(error: AdapterError) -> bool {
    matches!(
        error,
        AdapterError::Failed(PlainFailure {
            code: ErrorCode::StaleRef,
            ..
        })
    )
}

#[tokio::test(flavor = "current_thread")]
async fn the_lab_fixture_pages_read_as_the_outline_firefox_gives() {
    let Some(mut lab) = Lab::open().await else {
        return;
    };
    let pages: Value =
        serde_json::from_str(&std::fs::read_to_string(lab_fixtures().join("finds.json")).unwrap())
            .unwrap();
    let mut lines = Vec::new();
    for read in pages.as_array().unwrap() {
        let page = read["page"].as_str().unwrap();
        lab.visit(page).await;
        let (url, entries) = lab.capture(None).await.unwrap();
        lines.push(format!("page {page} {url}"));
        lines.extend(entries.iter().map(entry_line));
        for find in read["finds"].as_array().unwrap() {
            let kind = find[0].as_str().unwrap();
            let query = find[1].as_str().unwrap();
            let name = find[2].as_str();
            let mut header = format!("find {kind} {}", quoted(query));
            if let Some(name) = name {
                header += &format!(" name {}", quoted(name));
            }
            lines.push(header);
            let found = lab.find(lookup(kind), query, name).await;
            lines.extend(found.iter().map(match_line));
        }
    }
    let outline = lab.site.neutral(&(lines.join("\n") + "\n"));

    assert_eq!(
        std::fs::read_to_string(lab_fixtures().join("observed.txt")).unwrap(),
        outline
    );
    lab.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_handle_from_a_replaced_document_reads_as_stale() {
    let Some(mut lab) = Lab::open().await else {
        return;
    };
    lab.visit("first.html").await;
    let first = lab.target(LookupKind::Role, "button").await;
    let (_, kept) = lab.capture(Some(&first)).await.unwrap();
    assert!(
        kept.iter().any(|entry| matches!(
            entry,
            SnapshotEntry::Node(node) if node.name.as_deref() == Some("Same button")
        )),
        "{kept:?}"
    );

    lab.visit("second.html").await;
    assert_eq!(Err(detached()), lab.capture(Some(&first)).await);
    let inspected = lab
        .inspect(&first, ElementInspectionKind::Value, None)
        .await;
    assert!(stale(inspected.clone().unwrap_err()), "{inspected:?}");
    let second = lab.target(LookupKind::Role, "button").await;
    assert_ne!(first, second);
    assert!(lab.capture(Some(&second)).await.is_ok());

    let (_, reloaded) = lab
        .adapter
        .call(ops::Reload {
            tab_id: lab.tab.clone(),
            wait_until: betake_adapter_protocol::types::LoadState::Domcontentloaded,
        })
        .await;
    assert!(reloaded.is_ok(), "{reloaded:?}");
    assert_eq!(Err(detached()), lab.capture(Some(&second)).await);

    lab.visit("cross.html").await;
    let coupon = lab.target(LookupKind::Label, "Coupon").await;
    assert!(lab.capture(Some(&coupon)).await.is_ok());
    lab.script(&format!(
        "() => {{ document.querySelector('iframe').src = '{}/cross-grandchild.html'; }}",
        lab.site.cross
    ))
    .await;
    lab.settle().await;
    assert_eq!(Err(detached()), lab.capture(Some(&coupon)).await);
    let (_, rejoined) = lab.capture(None).await.unwrap();
    let rejoined: Vec<String> = rejoined.iter().map(entry_line).collect();
    assert!(
        rejoined
            .iter()
            .any(|line| line.trim() == "link \"Back up\" ref interactive"),
        "{rejoined:?}"
    );
    lab.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn text_inspection_geometry_and_waits_reach_into_every_frame() {
    let Some(mut lab) = Lab::open().await else {
        return;
    };
    lab.visit("form.html").await;
    let email = lab.target(LookupKind::Label, "Email").await;
    assert_eq!(
        Ok(ElementInspection::Value(ValueInspection {
            input_type: Some("email".to_owned()),
            value: "ada@example.test".to_owned(),
        })),
        lab.inspect(&email, ElementInspectionKind::Value, None)
            .await
    );
    let name = lab.target(LookupKind::Label, "Full name").await;
    assert_eq!(
        Ok(ElementInspection::Attribute(AttributeInspection {
            input_type: Some("text".to_owned()),
            value: "Ada Lovelace".to_owned(),
        })),
        lab.inspect(&name, ElementInspectionKind::Attribute, Some("placeholder"))
            .await
    );

    lab.visit("cross.html").await;
    let (_, rendered) = lab
        .adapter
        .call(ops::ReadRenderedText {
            tab_id: lab.tab.clone(),
            target: None,
            controls: Vec::new(),
            media: Vec::new(),
        })
        .await;
    let rendered = texts(&rendered.unwrap());
    for shown in [
        "Host page",
        "Other site",
        "Deep in the other site.",
        "Host button",
    ] {
        assert!(
            rendered.contains(shown),
            "{shown} missing from {rendered:?}"
        );
    }
    let (_, waited) = lab
        .adapter
        .call(ops::WaitForText {
            tab_id: lab.tab.clone(),
            text: "Deep in the other site.".to_owned(),
            timeout_ms: 2_000,
        })
        .await;
    assert_eq!(Ok(()), waited);
    let (_, waited) = lab
        .adapter
        .call(ops::WaitForUrl {
            tab_id: lab.tab.clone(),
            url_glob: "**/cross.html".to_owned(),
            timeout_ms: 2_000,
        })
        .await;
    assert_eq!(Ok(()), waited);

    let coupon = lab.target(LookupKind::Role, "textbox").await;
    let (_, waited) = lab
        .adapter
        .call(ops::WaitForElement {
            tab_id: lab.tab.clone(),
            target: coupon.clone(),
            state: ElementWaitState::Visible,
            timeout_ms: 2_000,
        })
        .await;
    assert_eq!(Ok(()), waited);
    let (_, entries) = lab.capture(None).await.unwrap();
    let holder = entries
        .iter()
        .find_map(|entry| match entry {
            SnapshotEntry::Frame(frame) if frame.depth == 1 => frame.target.clone(),
            SnapshotEntry::Frame(_) | SnapshotEntry::Node(_) => None,
        })
        .unwrap();
    let (_, geometry) = lab
        .adapter
        .call(ops::Geometry {
            tab_id: lab.tab.clone(),
            targets: vec![holder, coupon],
            shown: true,
        })
        .await;
    let geometry = geometry.unwrap();
    let [Some(frame), Some(field)] = geometry.placements.as_slice() else {
        panic!("{geometry:?}");
    };
    let inside = |start: f64, length: f64, point: f64| start < point && point < start + length;
    assert!(
        inside(
            frame.r#box.x.get(),
            frame.r#box.width.get(),
            field.view.x.get()
        ) && inside(
            frame.r#box.y.get(),
            frame.r#box.height.get(),
            field.view.y.get()
        ),
        "the coupon field's centre lies outside its frame: {geometry:?}"
    );

    let back_up = lab.target(LookupKind::Role, "link").await;
    let (_, resolved) = lab
        .adapter
        .call(ops::ResolveUrl {
            tab_id: lab.tab.clone(),
            target: back_up,
        })
        .await;
    assert_eq!(
        Ok(Some(format!("{}/cross-child.html", lab.site.cross))),
        resolved
    );
    assert_eq!(
        Json::String("Cross".to_owned()),
        lab.script("() => document.title").await
    );
    lab.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn an_image_resolves_to_the_address_it_shows() {
    let Some(mut lab) = Lab::open().await else {
        return;
    };
    lab.visit("images.html").await;
    let found = lab.find(LookupKind::Role, "img", None).await;
    let mut shown = Vec::new();
    for image in found {
        let (_, url) = lab
            .adapter
            .call(ops::ResolveUrl {
                tab_id: lab.tab.clone(),
                target: image.target.unwrap(),
            })
            .await;
        shown.push((image.name.unwrap(), url.unwrap()));
    }
    let beside = |name: &str| Some(format!("{}/{name}", lab.site.origin));
    assert_eq!(
        vec![
            ("Plain".to_owned(), beside("plain.png?w=640&q=75")),
            ("Responsive".to_owned(), beside("large.png")),
            (
                "Inline".to_owned(),
                Some("data:image/gif;base64,...".to_owned())
            ),
            ("Drawn".to_owned(), None),
        ],
        shown
    );
    lab.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_dialog_covers_what_lies_behind_it() {
    let Some(mut lab) = Lab::open().await else {
        return;
    };
    lab.visit("dialog.html").await;
    let dialog = lab.target(LookupKind::Role, "dialog").await;
    let behind = lab.target(LookupKind::Text, "Delete account").await;
    let inside = lab.target(LookupKind::Label, "I understand").await;
    let (_, covered) = lab
        .adapter
        .call(ops::BehindDialog {
            tab_id: lab.tab.clone(),
            dialog: dialog.clone(),
            targets: vec![behind, inside],
        })
        .await;
    assert_eq!(Ok(vec![true, false]), covered);
    let (_, inert) = lab
        .adapter
        .call(ops::Inertness {
            tab_id: lab.tab.clone(),
            dialogs: vec![dialog],
        })
        .await;
    let inert = inert.unwrap();
    assert_eq!(1, inert.dialogs.len(), "{inert:?}");
    assert!(
        inert.dialogs[0]
            .as_ref()
            .is_some_and(|cover| cover.inert_controls > 0),
        "{inert:?}"
    );
    lab.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_file_shown_in_the_tab_is_kept_and_a_page_is_not() {
    let Some(mut lab) = Lab::open().await else {
        return;
    };
    lab.visit("form.html").await;
    let (_, shown) = lab
        .adapter
        .call(ops::ShownDocument {
            tab_id: lab.tab.clone(),
        })
        .await;
    assert_eq!(ShownDocumentState::WebPage, shown.unwrap().state);
    let (_, file) = lab
        .adapter
        .call(ops::ShownFile {
            tab_id: lab.tab.clone(),
        })
        .await;
    assert_eq!(Ok(None), file);

    lab.visit("data.json").await;
    let (_, shown) = lab
        .adapter
        .call(ops::ShownDocument {
            tab_id: lab.tab.clone(),
        })
        .await;
    let shown = shown.unwrap();
    assert_eq!(ShownDocumentState::Kept, shown.state, "{shown:?}");
    let body = shown.body.unwrap();
    assert_eq!(DATA.as_bytes(), body.content.as_ref());
    assert_eq!(Some("application/json"), body.declared_type.as_deref());
    let (_, file) = lab
        .adapter
        .call(ops::ShownFile {
            tab_id: lab.tab.clone(),
        })
        .await;
    let file = file.unwrap().unwrap();
    assert_eq!("application/json", file.media_type);
    assert_eq!(Some(i64::try_from(DATA.len()).unwrap()), file.size);
    assert_eq!(lab.site.url("data.json"), file.url);
    assert_eq!("", file.file_name);

    lab.visit("report").await;
    let (_, shown) = lab
        .adapter
        .call(ops::ShownDocument {
            tab_id: lab.tab.clone(),
        })
        .await;
    let shown = shown.unwrap();
    assert_eq!(ShownDocumentState::Kept, shown.state, "{shown:?}");
    assert_eq!(REPORT_NAME, shown.file_name);
    assert_eq!(
        Some("text/plain"),
        shown.body.unwrap().declared_type.as_deref()
    );
    let (_, file) = lab
        .adapter
        .call(ops::ShownFile {
            tab_id: lab.tab.clone(),
        })
        .await;
    let file = file.unwrap().unwrap();
    assert_eq!(REPORT_NAME, file.file_name);
    assert_eq!("text/plain", file.media_type);
    lab.close().await;
}
