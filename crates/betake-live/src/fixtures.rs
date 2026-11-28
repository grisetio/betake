use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::Value;

use crate::clock;
use crate::pages::{DIRECTORIES, PAGES, TURNSTILE_FRAME_DOCUMENT};

pub const LOOPBACK: &str = "127.0.0.1";
const HEAD_LIMIT: usize = 65536;
const READ_TIMEOUT: Duration = Duration::from_secs(30);
const CLOSE_JOIN: Duration = Duration::from_secs(5);
pub const TURNSTILE_FRAME_PATH: &str = "/cdn-cgi/challenge-platform/h/b/turnstile/if/ov2/av0/rcv0/0/fixture/3x00000000000000000000FF/light/fbE/normal/auto/";
pub const MARKUP_TITLE: &str = "Fixture Title";
pub const DEFERRED_TITLE: &str = "Fixture Title From Script";
pub const RELEASE_IMAGE: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    pub target: String,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(known, _)| known.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn query_values(&self, name: &str) -> Vec<String> {
        parse_qs(&self.query)
            .into_iter()
            .filter(|(key, _)| key == name)
            .map(|(_, value)| value)
            .collect()
    }

    pub fn query_value(&self, name: &str) -> Option<String> {
        let mut values = self.query_values(name);
        match values.len() {
            1 => values.pop(),
            _ => None,
        }
    }

    pub fn path_and_query(&self) -> String {
        if self.query.is_empty() {
            self.path.clone()
        } else {
            format!("{}?{}", self.path, self.query)
        }
    }
}

pub fn percent_decode(text: &str, plus_is_space: bool) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(byte) = bytes.get(index) {
        let hex = |offset: usize| {
            bytes
                .get(index + offset)
                .and_then(|digit| char::from(*digit).to_digit(16))
        };
        match (byte, hex(1), hex(2)) {
            (b'%', Some(high), Some(low)) => {
                out.push(u8::try_from(high * 16 + low).unwrap_or(b'?'));
                index += 3;
            }
            (b'+', _, _) if plus_is_space => {
                out.push(b' ');
                index += 1;
            }
            _ => {
                out.push(*byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn parse_qs(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .filter_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            let value = percent_decode(value, true);
            (!value.is_empty()).then(|| (percent_decode(key, true), value))
        })
        .collect()
}

pub fn quote(text: &str, safe: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        let character = char::from(byte);
        if character.is_ascii_alphanumeric()
            || "_.-~".contains(character)
            || safe.contains(character)
        {
            out.push(character);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

pub fn carries_body(status: u16) -> bool {
    status >= 200 && status != 204 && status != 304
}

pub fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        _ => "Unknown",
    }
}

fn error_explanation(status: u16) -> (&'static str, &'static str) {
    match status {
        400 => (
            "Bad request syntax or unsupported method",
            "Bad request syntax or unsupported method",
        ),
        404 => ("File not found", "Nothing matches the given URI"),
        501 => (
            "Unsupported method",
            "Server does not support this operation",
        ),
        503 => (
            "Service Unavailable",
            "The server cannot process the request due to a high load",
        ),
        _ => (reason_phrase(status), reason_phrase(status)),
    }
}

impl Response {
    pub fn new(status: u16, content_type: &str, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".into(), content_type.into())],
            body: body.into(),
        }
    }

    pub fn html(body: impl Into<String>) -> Self {
        Self::new(200, "text/html; charset=utf-8", body.into())
    }

    pub fn text(body: impl Into<String>) -> Self {
        Self::new(200, "text/plain", body.into())
    }

    pub fn json(value: &Value) -> Self {
        Self::new(200, "application/json", value.to_string())
    }

    pub fn bytes(content_type: &str, body: impl Into<Vec<u8>>) -> Self {
        Self::new(200, content_type, body)
    }

    pub fn redirect(location: &str) -> Self {
        Self {
            status: 302,
            headers: vec![("Location".into(), location.into())],
            body: Vec::new(),
        }
    }

    pub fn status(status: u16) -> Self {
        if !carries_body(status) {
            return Self {
                status,
                headers: vec![("Connection".into(), "close".into())],
                body: Vec::new(),
            };
        }
        let (message, explanation) = error_explanation(status);
        let body = format!(
            "<!DOCTYPE HTML>\n<html lang=\"en\">\n    <head>\n        <meta charset=\"utf-8\">\n        <title>Error response</title>\n    </head>\n    <body>\n        <h1>Error response</h1>\n        <p>Error code: {status}</p>\n        <p>Message: {message}.</p>\n        <p>Error code explanation: {status} - {explanation}.</p>\n    </body>\n</html>\n"
        );
        Self {
            status,
            headers: vec![
                ("Connection".into(), "close".into()),
                ("Content-Type".into(), "text/html;charset=utf-8".into()),
            ],
            body: body.into_bytes(),
        }
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn encode(&self, head_only: bool) -> Vec<u8> {
        let mut head = format!(
            "HTTP/1.0 {} {}\r\n",
            self.status,
            reason_phrase(self.status)
        );
        for (name, value) in &self.headers {
            let _ = write!(head, "{name}: {value}\r\n");
        }
        if carries_body(self.status)
            && !self
                .headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("Content-Length"))
        {
            let _ = write!(head, "Content-Length: {}\r\n", self.body.len());
        }
        head.push_str("\r\n");
        let mut out = head.into_bytes();
        if !head_only && carries_body(self.status) {
            out.extend_from_slice(&self.body);
        }
        out
    }
}

pub fn content_type_for(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "html" | "htm" => "text/html",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "json" => "application/json",
        "txt" => "text/plain",
        "gif" => "image/gif",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

pub fn static_file(root: &Path, request: &Request) -> Response {
    let decoded = percent_decode(&request.path, false);
    let mut path = root.to_path_buf();
    let mut parts: Vec<String> = Vec::new();
    for component in Path::new(&decoded).components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::ParentDir => {
                parts.pop();
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    for part in &parts {
        path.push(part);
    }
    if path.is_dir() {
        if !request.path.ends_with('/') {
            let mut location = format!("{}/", request.path);
            if !request.query.is_empty() {
                let _ = write!(location, "?{}", request.query);
            }
            return Response::redirect(&location).with_status(301);
        }
        path.push("index.html");
    }
    match std::fs::read(&path) {
        Ok(body) => Response::new(200, content_type_for(&path), body),
        Err(_) => Response::status(404),
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

pub fn read_request(connection: &mut TcpStream) -> io::Result<Option<Request>> {
    let mut received = Vec::new();
    let mut buffer = [0_u8; 8192];
    let end = loop {
        if let Some(end) = find(&received, b"\r\n\r\n") {
            break end;
        }
        if received.len() > HEAD_LIMIT {
            return Ok(None);
        }
        let read = connection.read(&mut buffer)?;
        if read == 0 {
            return Ok(None);
        }
        received.extend_from_slice(buffer.get(..read).unwrap_or_default());
    };
    let head: String = received
        .get(..end)
        .unwrap_or_default()
        .iter()
        .map(|byte| char::from(*byte))
        .collect();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let parts: Vec<&str> = request_line.split(' ').collect();
    let [method, target, _version] = parts.as_slice() else {
        return Ok(None);
    };
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
        .collect();
    let mut body = received.get(end + 4..).unwrap_or_default().to_vec();
    let length = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("Content-Length"))
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    while body.len() < length {
        let read = connection.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(buffer.get(..read).unwrap_or_default());
    }
    body.truncate(length);
    let without_fragment = target.split('#').next().unwrap_or_default();
    let (path, query) = without_fragment
        .split_once('?')
        .unwrap_or((without_fragment, ""));
    Ok(Some(Request {
        method: (*method).to_owned(),
        target: (*target).to_owned(),
        path: path.to_owned(),
        query: query.to_owned(),
        headers,
        body,
    }))
}

pub type Route = dyn Fn(&Request) -> Option<Response> + Send + Sync;

#[derive(Debug)]
pub struct HttpServer {
    address: SocketAddr,
    stopped: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
}

fn serve(connection: &mut TcpStream, route: &Route, static_root: Option<&Path>) -> io::Result<()> {
    connection.set_read_timeout(Some(READ_TIMEOUT))?;
    let Some(request) = read_request(connection)? else {
        return Ok(());
    };
    let head_only = request.method == "HEAD";
    let response = match route(&request) {
        Some(response) => response,
        None => match (request.method.as_str(), static_root) {
            ("GET" | "HEAD", Some(root)) => static_file(root, &request),
            ("GET" | "HEAD", None) => Response::status(404),
            _ => Response::status(501),
        },
    };
    connection.write_all(&response.encode(head_only))?;
    connection.flush()
}

impl HttpServer {
    pub fn start(
        route: impl Fn(&Request) -> Option<Response> + Send + Sync + 'static,
        static_root: Option<PathBuf>,
    ) -> io::Result<Self> {
        Self::start_with(|_| route, static_root)
    }

    pub fn start_with<R>(
        build: impl FnOnce(u16) -> R,
        static_root: Option<PathBuf>,
    ) -> io::Result<Self>
    where
        R: Fn(&Request) -> Option<Response> + Send + Sync + 'static,
    {
        let listener = TcpListener::bind((LOOPBACK, 0))?;
        let address = listener.local_addr()?;
        let route: Arc<Route> = Arc::new(build(address.port()));
        let stopped = Arc::new(AtomicBool::new(false));
        let static_root = static_root.map(Arc::new);
        let accept = {
            let stopped = Arc::clone(&stopped);
            thread::spawn(move || {
                for connection in listener.incoming() {
                    if stopped.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(mut connection) = connection else {
                        continue;
                    };
                    let route = Arc::clone(&route);
                    let static_root = static_root.clone();
                    thread::spawn(move || {
                        let _ = serve(
                            &mut connection,
                            route.as_ref(),
                            static_root.as_deref().map(PathBuf::as_path),
                        );
                    });
                }
            })
        };
        Ok(Self {
            address,
            stopped,
            accept: Some(accept),
        })
    }

    pub fn port(&self) -> u16 {
        self.address.port()
    }

    pub fn base_url(&self) -> String {
        format!("http://{LOOPBACK}:{}", self.port())
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}/{}", self.base_url(), path.trim_start_matches('/'))
    }

    pub fn close(&mut self) {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = TcpStream::connect_timeout(&self.address, CLOSE_JOIN);
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
    }
}

impl Drop for HttpServer {
    fn drop(&mut self) {
        self.close();
    }
}

#[derive(Debug, Default)]
struct EventLog {
    events: Mutex<Vec<String>>,
    arrived: Condvar,
}

impl EventLog {
    fn record(&self, event: String) {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
        self.arrived.notify_all();
    }

    fn clear(&self) {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    fn all(&self) -> Vec<String> {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn wait_for(&self, event: &str, timeout: Duration) -> bool {
        let deadline = clock::now() + timeout;
        let mut events = self.events.lock().unwrap_or_else(PoisonError::into_inner);
        while !events.iter().any(|known| known == event) {
            let now = clock::now();
            if now >= deadline {
                return false;
            }
            events = self
                .arrived
                .wait_timeout(events, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }
}

#[derive(Debug, Default)]
struct Releases {
    released: BTreeSet<String>,
    closed: bool,
}

#[derive(Debug, Default)]
struct FixtureState {
    input_events: EventLog,
    mutation_events: EventLog,
    releases: Mutex<Releases>,
    release_arrived: Condvar,
    challenge_requests: Mutex<Vec<String>>,
}

impl FixtureState {
    fn until_released(&self, name: &str) -> bool {
        let mut releases = self.releases.lock().unwrap_or_else(PoisonError::into_inner);
        while !releases.released.contains(name) && !releases.closed {
            releases = self
                .release_arrived
                .wait(releases)
                .unwrap_or_else(PoisonError::into_inner);
        }
        releases.released.contains(name)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum FixtureError {
    #[error("the fixture pages cannot be written at {path}: {source}")]
    Write { path: PathBuf, source: io::Error },
    #[error("the fixture server did not start: {0}")]
    Serve(io::Error),
}

pub fn bounds_page() -> String {
    let mut page = String::from("<html><head><title>Output Bounds</title></head><body>");
    for index in 0..140 {
        let _ = write!(
            page,
            "<p>bounded text {index:03} {}</p><button type=\"button\">Bounded button {index:03} {}</button>",
            "x".repeat(160),
            "n".repeat(80)
        );
    }
    page.push_str("<p>bounds tail</p></body></html>");
    page
}

const OK_BODY: &str = "ok";

fn challenge_frame(port: u16, widget: &str, next_url: &str, frame_host: &str) -> String {
    let target = quote(&format!("http://{LOOPBACK}:{port}{next_url}"), "");
    format!(
        "<iframe width=\"320\" height=\"80\" src=\"http://{frame_host}:{port}/challenge/frame?widget={widget}&next={target}\"></iframe>"
    )
}

fn turnstile_frame(port: u16, next_url: Option<&str>) -> String {
    let query = next_url.map_or_else(String::new, |next_url| {
        format!(
            "?next={}",
            quote(&format!("http://{LOOPBACK}:{port}{next_url}"), "")
        )
    });
    format!(
        "<iframe width=\"300\" height=\"65\" style=\"border:none\" src=\"http://challenges.cloudflare.com.localhost:{port}{TURNSTILE_FRAME_PATH}{query}\"></iframe>"
    )
}

const BLOCK_MENTION_NAV: [&str; 12] = [
    "Community",
    "Categories",
    "Latest",
    "Top",
    "About",
    "Help",
    "Terms",
    "Privacy",
    "Cookies",
    "Contact",
    "Related",
    "alex_k",
];

fn challenge_page(port: u16, name: &str, request: &Request) -> Option<(u16, String)> {
    let cookies = request.header("Cookie").unwrap_or_default();
    Some(match name {
        "ip-restricted" => (
            403,
            "<html><head><title>Example shop</title></head><body><p>Example shop</p></body></html>".into(),
        ),
        "block-mention" => {
            let nav: String = BLOCK_MENTION_NAV
                .iter()
                .map(|label| format!("<a href='/{}'>{label}</a> ", label.to_lowercase()))
                .collect();
            (
                200,
                format!(
                    "<html><head><title>Sorry, you have been blocked - Community</title></head><body><header>{nav}<input type='search' aria-label='Search'></header><main><h1>Sorry, you have been blocked</h1><p>That is all I see when I open my bank's site. Is it my VPN?</p><button>Reply</button></main></body></html>"
                ),
            )
        }
        "turnstile-clears" | "turnstile-stuck" => (
            403,
            format!(
                "<html><head><title>Just a moment...</title></head><body><p>Verify you are human by completing the action below.</p>{}</body></html>",
                turnstile_frame(
                    port,
                    (name == "turnstile-clears").then_some("/challenge/cleared?from=turnstile")
                )
            ),
        ),
        "turnstile-clicked" => (200, OK_BODY.into()),
        "cookie-clears" if cookies.contains("cf_clearance=") => (
            200,
            "<html><head><title>Welcome</title></head><body><h1>Welcome</h1></body></html>".into(),
        ),
        "cookie-clears" => (
            403,
            "<html><head><title>Just a moment...</title></head><body><p>Verifying you are human.</p><script>const landing=location.pathname;history.replaceState(null,'',landing+'?__cf_chl_rt_tk=fixture');setTimeout(function(){document.cookie='cf_clearance=fixture; path=/challenge';location.replace(landing);},1000);</script></body></html>".into(),
        ),
        "auto-clears" => (
            403,
            "<html><head><title>Just a moment...</title></head><body><p>Verifying you are human.</p><script>setTimeout(function(){document.title='Welcome';document.body.innerHTML='<h1>Welcome</h1>';},1000);</script></body></html>".into(),
        ),
        "checkbox-clears" | "checkbox-loop" => {
            let round: i64 = request
                .query_values("round")
                .first()
                .map_or(Some(1), |round| round.parse().ok())?;
            let next_url = if name == "checkbox-clears" {
                "/challenge/cleared?from=checkbox".to_owned()
            } else {
                format!("/challenge/checkbox-loop?round={}", round + 1)
            };
            (
                403,
                format!(
                    "<html><head><title>Just a moment...</title></head><body><p>Verify you are human by completing the action below.</p>{}</body></html>",
                    challenge_frame(port, "cf-turnstile", &next_url, "challenges.cloudflare.com.localhost")
                ),
            )
        }
        "puzzle" => (
            403,
            format!(
                "<html><head><title>Human check</title></head><body><p>hCaptcha challenge</p><p>Please complete the security check</p>{}</body></html>",
                challenge_frame(port, "decoy", "/challenge/cleared?from=puzzle", "localhost")
            ),
        ),
        "frame" => (
            200,
            "<html><body><label><input id=\"box\" type=\"checkbox\" style=\"width:28px;height:28px\"> I am human</label><script>const next=new URLSearchParams(location.search).get('next');document.getElementById('box').addEventListener('change',()=>{window.top.location.href=next;});</script></body></html>".into(),
        ),
        "cleared" => (
            200,
            "<html><head><title>Welcome</title></head><body><h1>Welcome</h1></body></html>".into(),
        ),
        _ if name == TURNSTILE_FRAME_PATH => (200, TURNSTILE_FRAME_DOCUMENT.into()),
        _ => return None,
    })
}

fn serve_challenge(state: &FixtureState, port: u16, request: &Request) -> Response {
    state
        .challenge_requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(request.path_and_query());
    let name = request
        .path
        .strip_prefix("/challenge/")
        .unwrap_or(&request.path);
    let Some((status, document)) = challenge_page(port, name, request) else {
        return Response::status(404);
    };
    let mut response = Response {
        status,
        headers: Vec::new(),
        body: document.into_bytes(),
    };
    if status == 403 {
        let vendor_cookie = if request.path.ends_with("/ip-restricted") {
            "datadome"
        } else {
            "__cf_bm"
        };
        response = response.with_header(
            "Set-Cookie",
            &format!("{vendor_cookie}=fixture; Path=/challenge"),
        );
    }
    response.with_header("Content-Type", "text/html; charset=utf-8")
}

fn fixture_route(state: &FixtureState, port: u16, request: &Request) -> Option<Response> {
    if request.method != "GET" {
        return None;
    }
    let ok = || Response::new(200, "text/plain", OK_BODY);
    match request.path.as_str() {
        "/input-event" => Some(match request.query_value("value") {
            Some(value) => {
                state.input_events.record(value);
                ok()
            }
            None => Response::status(400),
        }),
        "/mutation-event" => Some(match request.query_value("event") {
            Some(event) if event == "dom-mutation" || event == "observer-ready" => {
                state.mutation_events.record(event);
                ok()
            }
            Some(_) | None => Response::status(400),
        }),
        "/release" => Some(match request.query_value("name") {
            Some(name) if state.until_released(&name) => {
                Response::new(200, "image/gif", RELEASE_IMAGE)
                    .with_header("Cache-Control", "no-store")
            }
            Some(_) => Response::status(503),
            None => Response::status(400),
        }),
        "/challenge" => Some(Response::new(
            403,
            "text/html; charset=utf-8",
            "<html><head><title>Just a moment...</title></head><body><p>Verifying you are human.</p></body></html>",
        )),
        "/redirect" => Some(Response::redirect("/next.html")),
        path if path.starts_with("/challenge/") || path.starts_with(TURNSTILE_FRAME_PATH) => {
            Some(serve_challenge(state, port, request))
        }
        _ => None,
    }
}

#[derive(Debug)]
pub struct FixturePages {
    state: Arc<FixtureState>,
    server: HttpServer,
}

macro_rules! page_urls {
    ($($name:ident => $path:literal),* $(,)?) => {
        $(
            pub fn $name(&self) -> String {
                self.url($path)
            }
        )*
    };
}

impl FixturePages {
    pub fn new(root: &Path) -> Result<Self, FixtureError> {
        let pages = root.join("fixture-pages");
        let written = |path: &Path, source: io::Error| FixtureError::Write {
            path: path.to_path_buf(),
            source,
        };
        std::fs::create_dir(&pages).map_err(|error| written(&pages, error))?;
        for directory in DIRECTORIES {
            let path = pages.join(directory);
            std::fs::create_dir(&path).map_err(|error| written(&path, error))?;
        }
        for (name, text) in PAGES {
            let path = pages.join(name);
            std::fs::write(&path, text).map_err(|error| written(&path, error))?;
        }
        let bounds = pages.join("bounds.html");
        std::fs::write(&bounds, bounds_page()).map_err(|error| written(&bounds, error))?;
        let state = Arc::new(FixtureState::default());
        let server = {
            let state = Arc::clone(&state);
            HttpServer::start_with(
                move |port| move |request: &Request| fixture_route(&state, port, request),
                Some(pages),
            )
            .map_err(FixtureError::Serve)?
        };
        Ok(Self { state, server })
    }

    pub fn port(&self) -> u16 {
        self.server.port()
    }

    pub fn url(&self, path: &str) -> String {
        self.server.url(path)
    }

    page_urls! {
        index_url => "index.html",
        challenge_url => "challenge",
        redirect_url => "redirect",
        linker_url => "linker.html",
        next_url => "next.html",
        url_links_url => "url-links.html",
        frame_target_url => "frame-local/frame-target.html",
        replacement_url => "replacement.html",
        before_target_url => "before-target.html",
        after_target_url => "after-target.html",
        profile_state_url => "profile-state.html",
        rich_url => "rich.html",
        popup_url => "popup.html",
        popup_target_url => "popup-target.html",
        bounds_url => "bounds.html",
        hard_bounds_url => "hard-bounds.html",
        hard_link_bounds_url => "hard-link-bounds.html",
        markers_url => "markers.html",
        delayed_url => "delayed.html",
        swapped_input_url => "swapped-input.html",
        swapped_refusals_url => "swapped-refusals.html",
        actions_url => "actions.html",
        shadow_route_exhausted_url => "shadow-route-exhausted.html",
        closed_shadow_route_url => "closed-shadow-route.html",
        recovery_url => "recovery.html",
        detach_url => "detach.html",
        action_changes_url => "action-changes.html",
        frame_order_url => "frame-order.html",
        challenge_auto_clears_url => "challenge/auto-clears",
        challenge_cookie_clears_url => "challenge/cookie-clears",
        challenge_ip_restricted_url => "challenge/ip-restricted",
        challenge_block_mention_url => "challenge/block-mention",
        challenge_turnstile_clears_url => "challenge/turnstile-clears",
        challenge_turnstile_stuck_url => "challenge/turnstile-stuck",
        challenge_checkbox_clears_url => "challenge/checkbox-clears",
        challenge_checkbox_loop_url => "challenge/checkbox-loop",
        challenge_puzzle_url => "challenge/puzzle",
        challenge_cleared_url => "challenge/cleared",
    }

    pub fn input_sequence_url(&self, sequence_id: &str) -> String {
        self.url(&format!(
            "input-sequence.html?id={}",
            quote(sequence_id, "/")
        ))
    }

    pub fn title_url(&self, name: &str) -> String {
        self.url(&format!("titles/{name}.html"))
    }

    pub fn challenge_requests(&self) -> Vec<String> {
        self.state
            .challenge_requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn clear_input_events(&self) {
        self.state.input_events.clear();
    }

    pub fn wait_for_input_event(&self, event: &str, timeout: Duration) -> bool {
        self.state.input_events.wait_for(event, timeout)
    }

    pub fn input_events(&self) -> Vec<String> {
        self.state.input_events.all()
    }

    pub fn clear_mutation_events(&self) {
        self.state.mutation_events.clear();
    }

    pub fn wait_for_mutation_event(&self, event: &str, timeout: Duration) -> bool {
        self.state.mutation_events.wait_for(event, timeout)
    }

    pub fn mutation_events(&self) -> Vec<String> {
        self.state.mutation_events.all()
    }

    pub fn release(&self, name: &str) {
        self.state
            .releases
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .released
            .insert(name.to_owned());
        self.state.release_arrived.notify_all();
    }

    pub fn close(&mut self) {
        {
            let mut releases = self
                .state
                .releases
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if releases.closed {
                return;
            }
            releases.closed = true;
        }
        self.state.release_arrived.notify_all();
        self.server.close();
    }
}

impl Drop for FixturePages {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;

    use serde_json::json;

    use super::{DEFERRED_TITLE, FixturePages, HttpServer, Response, bounds_page, parse_qs, quote};
    use crate::tempdir::TempDir;

    struct Answer {
        status: u16,
        head: String,
        body: Vec<u8>,
    }

    fn get(port: u16, target: &str, headers: &str) -> Answer {
        let mut connection = TcpStream::connect(("127.0.0.1", port)).unwrap();
        connection
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        write!(
            connection,
            "GET {target} HTTP/1.1\r\nHost: x\r\n{headers}\r\n"
        )
        .unwrap();
        let mut raw = Vec::new();
        connection.read_to_end(&mut raw).unwrap();
        let split = raw
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .unwrap();
        let head = String::from_utf8_lossy(&raw[..split]).into_owned();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        Answer {
            status,
            head,
            body: raw[split + 4..].to_vec(),
        }
    }

    fn pages() -> (TempDir, FixturePages) {
        let root = TempDir::new("betake-live-test-", None).unwrap();
        let pages = FixturePages::new(root.path()).unwrap();
        (root, pages)
    }

    #[test]
    fn static_pages_are_served_from_the_root() {
        let (_root, pages) = pages();
        let index = get(pages.port(), "/index.html", "");
        assert_eq!(200, index.status);
        assert!(
            index.head.contains("Content-Type: text/html"),
            "{}",
            index.head
        );
        assert!(String::from_utf8_lossy(&index.body).contains("<title>Fixture Index</title>"));
        let script = get(pages.port(), "/titles/deferred-title.js", "");
        assert_eq!(
            format!("document.title = \"{DEFERRED_TITLE}\";"),
            String::from_utf8_lossy(&script.body)
        );
        assert!(script.head.contains("text/javascript"), "{}", script.head);
        let root = get(pages.port(), "/", "");
        assert_eq!(index.body, root.body);
        assert_eq!(404, get(pages.port(), "/missing.html", "").status);
        assert_eq!(404, get(pages.port(), "/../../etc/passwd", "").status);
        let bounds = get(pages.port(), "/bounds.html", "");
        assert_eq!(bounds_page().into_bytes(), bounds.body);
        assert_eq!(
            format!("http://127.0.0.1:{}/titles/markup.html", pages.port()),
            pages.title_url("markup")
        );
    }

    #[test]
    fn the_bounds_page_matches_its_python_shape() {
        let page = bounds_page();
        assert!(page.starts_with(
            "<html><head><title>Output Bounds</title></head><body><p>bounded text 000 x"
        ));
        assert!(page.contains("<button type=\"button\">Bounded button 139 nnnn"));
        assert!(page.ends_with("<p>bounds tail</p></body></html>"));
        assert_eq!(140, page.matches("<button").count());
    }

    #[test]
    fn a_release_holds_its_request_until_the_test_lets_go() {
        let (_root, pages) = pages();
        let port = pages.port();
        let waiting = std::thread::spawn(move || get(port, "/release?name=detach", ""));
        crate::clock::pause(Duration::from_millis(200));
        assert!(!waiting.is_finished());
        pages.release("detach");
        let answer = waiting.join().unwrap();
        assert_eq!(200, answer.status);
        assert!(answer.body.starts_with(b"GIF89a"));
        assert!(answer.head.contains("Cache-Control: no-store"));
        assert_eq!(400, get(port, "/release", "").status);
    }

    #[test]
    fn closing_the_pages_frees_a_held_release() {
        let (_root, mut pages) = pages();
        let port = pages.port();
        let waiting = std::thread::spawn(move || get(port, "/release?name=never", ""));
        crate::clock::pause(Duration::from_millis(200));
        pages.close();
        assert_eq!(503, waiting.join().unwrap().status);
    }

    #[test]
    fn input_and_mutation_events_are_logged_and_awaited() {
        let (_root, pages) = pages();
        assert_eq!(
            200,
            get(pages.port(), "/input-event?value=a%3Astart", "").status
        );
        assert!(pages.wait_for_input_event("a:start", Duration::from_secs(1)));
        assert!(!pages.wait_for_input_event("a:end", Duration::from_millis(50)));
        assert_eq!(400, get(pages.port(), "/input-event", "").status);
        assert_eq!(
            400,
            get(pages.port(), "/input-event?value=a&value=b", "").status
        );
        assert_eq!(vec!["a:start".to_owned()], pages.input_events());
        pages.clear_input_events();
        assert!(pages.input_events().is_empty());
        assert_eq!(
            200,
            get(pages.port(), "/mutation-event?event=observer-ready", "").status
        );
        assert_eq!(
            400,
            get(pages.port(), "/mutation-event?event=other", "").status
        );
        assert!(pages.wait_for_mutation_event("observer-ready", Duration::from_secs(1)));
        assert_eq!(vec!["observer-ready".to_owned()], pages.mutation_events());
    }

    #[test]
    fn challenges_answer_as_vendors_do_and_are_recorded() {
        let (_root, pages) = pages();
        let port = pages.port();
        let challenge = get(port, "/challenge", "");
        assert_eq!(403, challenge.status);
        assert!(String::from_utf8_lossy(&challenge.body).contains("Just a moment..."));
        let restricted = get(port, "/challenge/ip-restricted", "");
        assert_eq!(403, restricted.status);
        assert!(
            restricted
                .head
                .contains("Set-Cookie: datadome=fixture; Path=/challenge")
        );
        let cookie = get(port, "/challenge/cookie-clears", "");
        assert!(
            cookie
                .head
                .contains("Set-Cookie: __cf_bm=fixture; Path=/challenge")
        );
        let cleared = get(
            port,
            "/challenge/cookie-clears",
            "Cookie: cf_clearance=fixture\r\n",
        );
        assert_eq!(200, cleared.status);
        let looped = get(port, "/challenge/checkbox-loop?round=2", "");
        assert!(String::from_utf8_lossy(&looped.body).contains(&format!(
            "next=http%3A%2F%2F127.0.0.1%3A{port}%2Fchallenge%2Fcheckbox-loop%3Fround%3D3"
        )));
        let turnstile = get(port, "/challenge/turnstile-clears", "");
        assert!(
            String::from_utf8_lossy(&turnstile.body)
                .contains("src=\"http://challenges.cloudflare.com.localhost:")
        );
        assert_eq!(404, get(port, "/challenge/unknown", "").status);
        assert_eq!(
            vec![
                "/challenge/ip-restricted",
                "/challenge/cookie-clears",
                "/challenge/cookie-clears",
                "/challenge/checkbox-loop?round=2",
                "/challenge/turnstile-clears",
                "/challenge/unknown",
            ],
            pages.challenge_requests()
        );
    }

    #[test]
    fn the_redirect_points_at_the_next_page() {
        let (_root, pages) = pages();
        let redirect = get(pages.port(), "/redirect", "");
        assert_eq!(302, redirect.status);
        assert!(redirect.head.contains("Location: /next.html"));
        assert!(redirect.head.contains("Content-Length: 0"));
    }

    #[test]
    fn a_custom_server_routes_first_and_builds_every_response_kind() {
        let server = HttpServer::start(
            |request| match request.path.as_str() {
                "/json" => Some(Response::json(&json!({"a": 1}))),
                "/text" => Some(Response::text("plain")),
                "/teapot" => Some(Response::status(418)),
                "/echo" => Some(Response::html(request.query_values("q").join(","))),
                _ => None,
            },
            None,
        )
        .unwrap();
        let json = get(server.port(), "/json", "");
        assert_eq!(b"{\"a\":1}".to_vec(), json.body);
        assert!(json.head.contains("application/json"));
        assert_eq!(b"plain".to_vec(), get(server.port(), "/text", "").body);
        assert_eq!(418, get(server.port(), "/teapot", "").status);
        assert_eq!(
            b"a b,c".to_vec(),
            get(server.port(), "/echo?q=a+b&q=c&q=", "").body
        );
        assert_eq!(404, get(server.port(), "/other", "").status);
    }

    #[test]
    fn no_content_and_not_modified_answers_carry_no_length_or_body() {
        assert_eq!(
            b"HTTP/1.0 204 No Content\r\nConnection: close\r\n\r\n".to_vec(),
            Response::status(204).encode(false)
        );
        assert_eq!(
            b"HTTP/1.0 304 Not Modified\r\nContent-Type: text/html\r\n\r\n".to_vec(),
            Response::new(304, "text/html", "stale").encode(false)
        );
        let found = Response::new(200, "text/plain", "ok").encode(false);
        assert!(
            String::from_utf8(found)
                .unwrap()
                .contains("Content-Length: 2\r\n")
        );
    }

    #[test]
    fn queries_and_quoting_follow_python_urllib() {
        assert_eq!(
            vec![
                ("a".to_owned(), "1 2".to_owned()),
                ("b".to_owned(), "é".to_owned())
            ],
            parse_qs("a=1+2&empty=&b=%C3%A9&novalue")
        );
        assert_eq!(
            vec![("a".to_owned(), "1;b=2".to_owned())],
            parse_qs("a=1;b=2")
        );
        assert_eq!("a%20b/c%3F", quote("a b/c?", "/"));
        assert_eq!("a%2Fb", quote("a/b", ""));
    }
}
