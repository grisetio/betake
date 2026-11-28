use std::fs;
use std::path::PathBuf;

use betake_adapter_protocol::types::{
    ElementMatch, LookupKind, SnapshotEntry, SnapshotFrame, SnapshotNode,
};
use serde_json::Value;

use crate::fixtures::{HttpServer, Request, Response};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};
use crate::suites::slice5_helpers::{Browse as _, json_error, os_error, repository};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_lab_observation",
    "LabObservationTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_the_lab_fixture_pages_read_as_the_outline_chrome_is_held_to",
        the_lab_fixture_pages_read_as_the_outline_chrome_is_held_to,
    )],
);

const CROSS_ORIGIN: &str = "{cross}";
const SETTLE_QUIET_MS: i64 = 300;
const SETTLE_TIMEOUT_MS: i64 = 5_000;

fn lab_fixtures() -> PathBuf {
    repository().join("fixtures").join("lab-observation")
}

fn pages() -> PathBuf {
    lab_fixtures().join("pages")
}

fn served_page(request: &Request, cross: &str) -> Option<Response> {
    if request.method != "GET" {
        return None;
    }
    let name = request.target.split('?').next().unwrap_or_default();
    let name = name.trim_start_matches('/');
    let page = pages().join(name);
    let single = !name.is_empty() && !name.contains('/') && name != "." && name != "..";
    if !single || !name.ends_with(".html") || !page.is_file() {
        return Some(Response::status(404));
    }
    let body = fs::read_to_string(&page).ok()?.replace(CROSS_ORIGIN, cross);
    Some(Response::new(200, "text/html; charset=utf-8", body))
}

struct PageServer {
    server: HttpServer,
    origin: String,
    cross: String,
}

impl PageServer {
    fn start() -> CaseOutcome<Self> {
        let server = HttpServer::start_with(
            |port| {
                let cross = format!("http://localhost:{port}");
                move |request: &Request| served_page(request, &cross)
            },
            None,
        )
        .map_err(os_error)?;
        let origin = server.base_url();
        let cross = format!("http://localhost:{}", server.port());
        Ok(Self {
            server,
            origin,
            cross,
        })
    }

    fn neutral(&self, text: &str) -> String {
        text.replace(&self.origin, "{origin}")
            .replace(&self.cross, CROSS_ORIGIN)
    }
}

fn quoted(text: &str) -> String {
    Value::from(text).to_string()
}

fn node_line(node: &SnapshotNode) -> String {
    let mut line = node.role.clone();
    if let Some(name) = &node.name {
        line.push_str(&format!(" {}", quoted(name)));
    }
    if !node.states.is_empty() {
        line.push_str(&format!(" [{}]", node.states.join(", ")));
    }
    if node.target.is_some() {
        line.push_str(" ref");
    }
    if node.interactive {
        line.push_str(" interactive");
    }
    line
}

fn frame_line(frame: &SnapshotFrame) -> String {
    let mut line = if frame.loaded {
        "frame loaded".to_owned()
    } else {
        "frame unloaded".to_owned()
    };
    if let Some(url) = &frame.url {
        line.push_str(&format!(" {url}"));
    }
    if frame.target.is_some() {
        line.push_str(" ref");
    }
    line
}

fn part_lines(entries: &[SnapshotEntry], depth: i64) -> Vec<String> {
    entries
        .iter()
        .map(|entry| {
            let line = match entry {
                SnapshotEntry::Frame(frame) => frame_line(frame),
                SnapshotEntry::Node(node) => node_line(node),
            };
            let indent = usize::try_from(depth + entry.depth()).unwrap_or(0);
            format!("{}{line}", "  ".repeat(indent))
        })
        .collect()
}

fn find_line(kind: &str, query: &str, name: Option<&str>) -> String {
    let mut line = format!("find {kind} {}", quoted(query));
    if let Some(name) = name {
        line.push_str(&format!(" name {}", quoted(name)));
    }
    line
}

fn match_line(found: &ElementMatch) -> String {
    let mut line = format!("  {}", found.role);
    if let Some(name) = &found.name {
        line.push_str(&format!(" {}", quoted(name)));
    }
    if let Some(text) = &found.text {
        line.push_str(&format!(" text={}", quoted(text)));
    }
    if found.name_mismatch {
        line.push_str(" name-mismatch");
    }
    if found.target.is_some() {
        line.push_str(" ref");
    }
    line
}

fn the_lab_fixture_pages_read_as_the_outline_chrome_is_held_to(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let mut driver = ctx.started(None)?;
    let finds = fs::read_to_string(lab_fixtures().join("finds.json")).map_err(os_error)?;
    let reads: Vec<Value> = serde_json::from_str(&finds).map_err(json_error)?;
    let mut site = PageServer::start()?;
    let outline = observe(&mut driver, &site, &reads);
    site.server.close();
    let outline = outline?;
    let observed = fs::read_to_string(lab_fixtures().join("observed.txt")).map_err(os_error)?;
    ctx.assert_eq(observed, outline)
}

fn observe(
    driver: &mut crate::firefox_case::Driver,
    site: &PageServer,
    reads: &[Value],
) -> CaseOutcome<String> {
    let tab = driver.create_tab(None, None)?.tab_id;
    let mut lines: Vec<String> = Vec::new();
    for read in reads {
        let page = read["page"]
            .as_str()
            .ok_or_else(|| CaseError::error("KeyError", "'page'"))?;
        driver.navigate(&tab, &format!("{}/{page}", site.origin))?;
        driver.settle(&tab, SETTLE_QUIET_MS, SETTLE_TIMEOUT_MS)?;
        let snapshot = driver.capture(&tab)?;
        lines.push(format!("page {page} {}", snapshot.url));
        lines.extend(part_lines(snapshot.document.entries.entries(), 1));
        for find in read["finds"].as_array().cloned().unwrap_or_default() {
            let kind = find[0].as_str().unwrap_or_default();
            let query = find[1].as_str().unwrap_or_default();
            let name = find[2].as_str();
            lines.push(find_line(kind, query, name));
            let lookup = LookupKind::from_name(kind)
                .ok_or_else(|| CaseError::error("ValueError", format!("{kind} is not a lookup")))?;
            let matches = driver.find(&tab, lookup, query, name)?;
            lines.extend(matches.iter().map(match_line));
        }
    }
    Ok(site.neutral(&format!("{}\n", lines.join("\n"))))
}
