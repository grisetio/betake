use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::clock;
use crate::fixtures::{HttpServer, Request, Response};
use crate::registry::{CaseError, CaseOutcome, python_equal};

pub const RECORD_TIMEOUT: Duration = Duration::from_secs(20);

pub fn distinct(values: impl IntoIterator<Item = Value>) -> Vec<Value> {
    let mut seen: Vec<Value> = Vec::new();
    for value in values {
        if !seen.iter().any(|known| python_equal(known, &value)) {
            seen.push(value);
        }
    }
    seen
}

#[derive(Debug, Default)]
struct Posts {
    events: BTreeMap<String, Vec<Value>>,
    reports: BTreeMap<String, Vec<Value>>,
    last_arrival: Option<Instant>,
}

#[derive(Debug, Default)]
pub struct PostState {
    posts: Mutex<Posts>,
    arrived: Condvar,
}

impl PostState {
    fn locked(&self) -> MutexGuard<'_, Posts> {
        self.posts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn add_events(&self, load: &str, events: Vec<Value>) {
        let mut posts = self.locked();
        posts
            .events
            .entry(load.to_owned())
            .or_default()
            .extend(events);
        posts.last_arrival = Some(clock::now());
        self.arrived.notify_all();
    }

    pub fn add_report(&self, load: &str, report: Value) {
        let mut posts = self.locked();
        posts
            .reports
            .entry(load.to_owned())
            .or_default()
            .push(report);
        self.arrived.notify_all();
    }

    fn wait<'a>(&self, posts: MutexGuard<'a, Posts>, timeout: Duration) -> MutexGuard<'a, Posts> {
        self.arrived
            .wait_timeout(posts, timeout)
            .unwrap_or_else(PoisonError::into_inner)
            .0
    }
}

fn sequence(event: &Value) -> i64 {
    event["sequence"].as_i64().unwrap_or(i64::MAX)
}

fn ordered(events: Option<&Vec<Value>>) -> Vec<Value> {
    let mut events = events.cloned().unwrap_or_default();
    events.sort_by_key(sequence);
    events
}

pub fn json_body(request: &Request) -> Option<Value> {
    serde_json::from_slice(&request.body).ok()
}

pub fn page_response(page: &str) -> Response {
    Response::html(page.to_owned())
}

pub struct PostRecord {
    state: Arc<PostState>,
    server: HttpServer,
    quiet: Duration,
}

impl PostRecord {
    pub fn start(
        quiet: Duration,
        route: impl Fn(&PostState, &Request) -> Option<Response> + Send + Sync + 'static,
    ) -> CaseOutcome<Self> {
        let state = Arc::new(PostState::default());
        state.locked().last_arrival = Some(clock::now());
        let server = {
            let state = Arc::clone(&state);
            HttpServer::start(move |request: &Request| route(&state, request), None)
                .map_err(|error| CaseError::error("OSError", error))?
        };
        Ok(Self {
            state,
            server,
            quiet,
        })
    }

    pub fn url(&self, path: &str) -> String {
        self.server.url(path)
    }

    fn since_last(posts: &Posts) -> Duration {
        posts.last_arrival.map_or(Duration::MAX, |last| {
            clock::now().saturating_duration_since(last)
        })
    }

    pub fn count(&self, load: &str) -> usize {
        self.state.locked().events.get(load).map_or(0, Vec::len)
    }

    pub fn events_after(
        &self,
        load: &str,
        start: usize,
        arrived: impl Fn(&[Value]) -> bool,
    ) -> Vec<Value> {
        let deadline = clock::now() + RECORD_TIMEOUT;
        let mut posts = self.state.locked();
        loop {
            let events: Vec<Value> = ordered(posts.events.get(load))
                .into_iter()
                .skip(start)
                .collect();
            let quiet = Self::since_last(&posts) >= self.quiet;
            let remaining = deadline.saturating_duration_since(clock::now());
            if (quiet && arrived(&events)) || remaining.is_zero() {
                return events;
            }
            posts = self.state.wait(posts, remaining.min(self.quiet));
        }
    }

    pub fn report(&self, load: &str, at: &str) -> CaseOutcome<Value> {
        let deadline = clock::now() + RECORD_TIMEOUT;
        let mut posts = self.state.locked();
        loop {
            let found = posts
                .reports
                .get(load)
                .into_iter()
                .flatten()
                .find(|report| report["at"].as_str() == Some(at));
            if let Some(report) = found {
                return Ok(report.clone());
            }
            let remaining = deadline.saturating_duration_since(clock::now());
            if remaining.is_zero() {
                return Err(CaseError::Failed(format!(
                    "the {load} page sent no {at} report"
                )));
            }
            posts = self.state.wait(posts, remaining);
        }
    }

    pub fn settled(&self) -> Vec<Value> {
        let deadline = clock::now() + RECORD_TIMEOUT;
        let mut posts = self.state.locked();
        while Self::since_last(&posts) < self.quiet && clock::now() < deadline {
            posts = self.state.wait(posts, self.quiet);
        }
        ordered(posts.events.get(""))
    }
}

pub fn wheel_record(page: String, quiet: Duration) -> CaseOutcome<PostRecord> {
    PostRecord::start(quiet, move |state, request| match request.method.as_str() {
        "GET" => Some(page_response(&page)),
        "POST" => {
            let batch = json_body(request)
                .and_then(|batch| batch.as_array().cloned())
                .unwrap_or_default();
            state.add_events("", batch);
            Some(Response::status(204))
        }
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;

    use serde_json::json;

    use super::{distinct, wheel_record};

    fn post(port: u16, body: &str) {
        let mut connection = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(
            connection,
            "POST /events HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut answer = String::new();
        connection.read_to_string(&mut answer).unwrap();
        assert!(answer.starts_with("HTTP/1.0 204"), "{answer}");
    }

    #[test]
    fn a_wheel_record_orders_posted_events_by_sequence_once_quiet() {
        let record = wheel_record("<p>page</p>".into(), Duration::from_millis(50)).unwrap();
        let port = record
            .url("")
            .rsplit(':')
            .next()
            .and_then(|tail| tail.trim_end_matches('/').parse().ok())
            .unwrap();
        post(
            port,
            r#"[{"sequence":1,"type":"b"},{"sequence":0,"type":"a"}]"#,
        );
        let settled = record.settled();
        assert_eq!(
            vec![
                json!({"sequence":0,"type":"a"}),
                json!({"sequence":1,"type":"b"})
            ],
            settled
        );
    }

    #[test]
    fn distinct_values_follow_python_equality() {
        assert_eq!(
            vec![json!(2), json!("2")],
            distinct([json!(2), json!(2.0), json!("2")])
        );
    }
}
