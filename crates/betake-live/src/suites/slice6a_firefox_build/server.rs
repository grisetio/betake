use std::collections::BTreeMap;
use std::path::{Component, Path};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Map, Value};

use super::zip::fixture_dir;
use crate::clock;
use crate::fixtures::{HttpServer, Request, Response};
use crate::registry::CaseOutcome;
use crate::suites::slice6a_firefox_launch::{os_error, python_dumps};

const AWAIT_PREFIX: &str = "/await/";
const REPORT_PREFIX: &str = "/report/";

#[derive(Default)]
struct Reports {
    received: Mutex<BTreeMap<String, Vec<Value>>>,
    arrived: Condvar,
}

impl Reports {
    fn latest(&self, name: &str) -> Option<Value> {
        self.received
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(name)
            .and_then(|values| values.first())
            .cloned()
    }
}

pub struct FixtureServer {
    server: HttpServer,
    reports: Arc<Reports>,
}

fn no_store(response: Response) -> Response {
    response.with_header("Cache-Control", "no-store")
}

fn fixture_page(directory: &Path, path: &str) -> Option<Vec<u8>> {
    let relative = Path::new(path.trim_start_matches('/'));
    if !path.ends_with(".html")
        || relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return None;
    }
    std::fs::read(directory.join(relative)).ok()
}

fn serve(reports: &Reports, directory: &Path, request: &Request) -> Option<Response> {
    match request.method.as_str() {
        "GET" => {
            if let Some(name) = request.path.strip_prefix(AWAIT_PREFIX) {
                return Some(no_store(match reports.latest(name) {
                    Some(value) => {
                        Response::new(200, "application/json", python_dumps(&value).into_bytes())
                    }
                    None => Response::new(204, "text/plain", Vec::new()),
                }));
            }
            fixture_page(directory, &request.path)
                .map(|body| no_store(Response::new(200, "text/html; charset=utf-8", body)))
        }
        "POST" => {
            if let Some(name) = request.path.strip_prefix(REPORT_PREFIX) {
                let report = if request.body.is_empty() {
                    Value::Null
                } else {
                    serde_json::from_slice::<Value>(&request.body).ok()?
                };
                reports
                    .received
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .entry(name.to_owned())
                    .or_default()
                    .push(report);
                reports.arrived.notify_all();
            }
            Some(no_store(Response::new(204, "text/plain", Vec::new())))
        }
        _ => None,
    }
}

impl FixtureServer {
    pub fn start() -> CaseOutcome<Self> {
        let reports = Arc::new(Reports::default());
        let served = Arc::clone(&reports);
        let directory = fixture_dir();
        let server = HttpServer::start(move |request| serve(&served, &directory, request), None)
            .map_err(os_error)?;
        Ok(Self { server, reports })
    }

    pub fn base_url(&self) -> String {
        self.server.base_url()
    }

    pub fn wait_for(&self, name: &str, timeout: Duration) -> Option<Value> {
        let deadline = clock::now() + timeout;
        let mut received = self
            .reports
            .received
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(first) = received.get(name).and_then(|values| values.first()) {
                return Some(first.clone());
            }
            let left = deadline.saturating_duration_since(clock::now());
            if left.is_zero() {
                return None;
            }
            received = self
                .reports
                .arrived
                .wait_timeout(received, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    pub fn latest(&self, name: &str) -> Option<Value> {
        self.reports.latest(name)
    }

    pub fn received_names(&self) -> Vec<String> {
        self.reports
            .received
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(_, values)| !values.is_empty())
            .map(|(name, _)| name.clone())
            .collect()
    }

    pub fn first_reports(&self) -> Map<String, Value> {
        self.reports
            .received
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter_map(|(name, values)| values.first().map(|first| (name.clone(), first.clone())))
            .collect()
    }

    pub fn close(&mut self) {
        self.server.close();
    }
}
