use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub const LOOPBACK: &str = "127.0.0.1";
pub const REQUEST_LINE_LIMIT: usize = 8192;
pub const READ_TIMEOUT: Duration = Duration::from_secs(5);
pub const TUNNEL_IDLE: Duration = Duration::from_secs(60);
pub const TUNNEL_CHUNK: usize = 65536;
pub const TUNNEL_PORT: &str = "443";
pub const REFUSAL: &[u8] =
    b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
pub const TUNNEL_OPENED: &[u8] = b"HTTP/1.1 200 Connection established\r\n\r\n";
const HEAD_END: &[u8] = b"\r\n\r\n";
const SOCKS_VERSIONS: [u8; 2] = [4, 5];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct OutsideRequest {
    pub host: String,
    pub method: String,
    pub tunnelled: bool,
}

impl OutsideRequest {
    pub fn new(host: impl Into<String>, method: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            method: method.into(),
            tunnelled: false,
        }
    }
}

pub fn tunnel_allowed(method: &str, target: &str, hosts: &[String]) -> bool {
    let Some((host, port)) = target.rsplit_once(':') else {
        return false;
    };
    if method != "CONNECT" || port != TUNNEL_PORT {
        return false;
    }
    hosts.iter().any(|allowed| {
        host == allowed || (allowed.starts_with('.') && host.ends_with(allowed.as_str()))
    })
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| char::from(*byte)).collect()
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

pub fn parse_request_line(head: &[u8]) -> Option<(String, String)> {
    if head
        .first()
        .is_some_and(|byte| SOCKS_VERSIONS.contains(byte))
    {
        return Some(("SOCKS".into(), "socks".into()));
    }
    let line = match find(head, b"\r\n") {
        Some(end) => head.get(..end).unwrap_or(head),
        None => head,
    };
    let text = latin1(line);
    let parts: Vec<&str> = text.split(' ').collect();
    let [method, target, _version] = parts.as_slice() else {
        return None;
    };
    if *method == "CONNECT" {
        return Some(((*method).to_owned(), (*target).to_owned()));
    }
    let host = url_netloc(target);
    (!host.is_empty()).then(|| ((*method).to_owned(), host))
}

pub fn url_netloc(url: &str) -> String {
    let after_scheme = match url.split_once(':') {
        Some((scheme, rest))
            if scheme
                .chars()
                .next()
                .is_some_and(|first| first.is_ascii_alphabetic())
                && scheme.chars().all(|each| {
                    each.is_ascii_alphanumeric() || matches!(each, '+' | '-' | '.')
                }) =>
        {
            rest
        }
        Some(_) | None => url,
    };
    let Some(authority) = after_scheme.strip_prefix("//") else {
        return String::new();
    };
    authority
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .to_owned()
}

fn pump(mut source: TcpStream, mut sink: TcpStream) {
    let mut buffer = vec![0_u8; TUNNEL_CHUNK];
    loop {
        match source.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                let chunk = buffer.get(..read).unwrap_or_default();
                if sink.write_all(chunk).is_err() {
                    break;
                }
            }
        }
    }
    let _ = sink.shutdown(Shutdown::Write);
}

pub fn splice(client: &TcpStream, upstream: &TcpStream, early: &[u8]) -> io::Result<()> {
    client.set_read_timeout(Some(TUNNEL_IDLE))?;
    upstream.set_read_timeout(Some(TUNNEL_IDLE))?;
    client.set_write_timeout(Some(TUNNEL_IDLE))?;
    upstream.set_write_timeout(Some(TUNNEL_IDLE))?;
    if !early.is_empty() {
        (&*upstream).write_all(early)?;
    }
    let outward = {
        let client = client.try_clone()?;
        let upstream = upstream.try_clone()?;
        thread::spawn(move || pump(client, upstream))
    };
    pump(upstream.try_clone()?, client.try_clone()?);
    let _ = outward.join();
    Ok(())
}

#[derive(Debug, Default)]
struct Shared {
    requests: Mutex<Vec<OutsideRequest>>,
    stopped: AtomicBool,
}

impl Shared {
    fn record(&self, request: OutsideRequest) {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(request);
    }
}

#[derive(Debug)]
pub struct OutsideRequestRecorder {
    shared: Arc<Shared>,
    address: SocketAddr,
    accept: Mutex<Option<JoinHandle<()>>>,
}

impl OutsideRequestRecorder {
    pub fn start(tunnelled_hosts: Vec<String>) -> io::Result<Self> {
        let listener = TcpListener::bind((LOOPBACK, 0))?;
        let address = listener.local_addr()?;
        let shared = Arc::new(Shared::default());
        let hosts = Arc::new(tunnelled_hosts);
        let accept = {
            let shared = Arc::clone(&shared);
            thread::spawn(move || {
                for connection in listener.incoming() {
                    if shared.stopped.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(connection) = connection else {
                        continue;
                    };
                    let shared = Arc::clone(&shared);
                    let hosts = Arc::clone(&hosts);
                    thread::spawn(move || handle(&shared, &hosts, connection));
                }
            })
        };
        Ok(Self {
            shared,
            address,
            accept: Mutex::new(Some(accept)),
        })
    }

    pub fn port(&self) -> u16 {
        self.address.port()
    }

    pub fn take(&self) -> Vec<OutsideRequest> {
        std::mem::take(
            &mut *self
                .shared
                .requests
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }

    pub fn close(&self) {
        if self.shared.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = TcpStream::connect(self.address);
        let accept = self
            .accept
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(accept) = accept {
            let _ = accept.join();
        }
    }
}

impl Drop for OutsideRequestRecorder {
    fn drop(&mut self) {
        self.close();
    }
}

fn read_head(connection: &mut TcpStream) -> Vec<u8> {
    let mut head = Vec::new();
    let mut buffer = vec![0_u8; REQUEST_LINE_LIMIT];
    while find(&head, b"\r\n").is_none() && head.len() < REQUEST_LINE_LIMIT {
        match connection.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                head.extend_from_slice(buffer.get(..read).unwrap_or_default());
                if head
                    .first()
                    .is_some_and(|byte| SOCKS_VERSIONS.contains(byte))
                {
                    break;
                }
            }
        }
    }
    head
}

fn handle(shared: &Shared, hosts: &[String], mut connection: TcpStream) {
    if connection.set_read_timeout(Some(READ_TIMEOUT)).is_err() {
        return;
    }
    let head = read_head(&mut connection);
    let Some((method, host)) = parse_request_line(&head) else {
        return;
    };
    if tunnel_allowed(&method, &host, hosts) {
        shared.record(OutsideRequest {
            host: host.clone(),
            method,
            tunnelled: true,
        });
        tunnel(connection, &host, head);
        return;
    }
    let socks = method == "SOCKS";
    shared.record(OutsideRequest::new(host, method));
    if !socks {
        let _ = connection.write_all(REFUSAL);
    }
}

fn tunnel(mut connection: TcpStream, target: &str, mut head: Vec<u8>) {
    let mut buffer = vec![0_u8; REQUEST_LINE_LIMIT];
    while find(&head, HEAD_END).is_none() && head.len() < REQUEST_LINE_LIMIT {
        match connection.read(&mut buffer) {
            Ok(0) => return,
            Ok(read) => head.extend_from_slice(buffer.get(..read).unwrap_or_default()),
            Err(_) => {
                let _ = connection.write_all(REFUSAL);
                return;
            }
        }
    }
    let Some(upstream) = connect_upstream(target) else {
        let _ = connection.write_all(REFUSAL);
        return;
    };
    let early = find(&head, HEAD_END)
        .and_then(|end| head.get(end + HEAD_END.len()..))
        .unwrap_or_default();
    if connection.write_all(TUNNEL_OPENED).is_err() {
        return;
    }
    let _ = splice(&connection, &upstream, early);
}

fn connect_upstream(target: &str) -> Option<TcpStream> {
    let (host, port) = target.rsplit_once(':')?;
    let port: u16 = port.parse().ok()?;
    (host, port)
        .to_socket_addrs()
        .ok()?
        .find_map(|address| TcpStream::connect_timeout(&address, READ_TIMEOUT).ok())
}

static RECORDER: OnceLock<Result<OutsideRequestRecorder, String>> = OnceLock::new();

pub fn outside_requests() -> Result<&'static OutsideRequestRecorder, String> {
    RECORDER
        .get_or_init(|| {
            OutsideRequestRecorder::start(Vec::new())
                .map_err(|error| format!("the outside request recorder did not start: {error}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

pub fn outside_summary(case: &str, requests: &[OutsideRequest]) -> Option<String> {
    let mut counted: BTreeMap<String, usize> = BTreeMap::new();
    for request in requests {
        *counted
            .entry(format!("{} {}", request.method, request.host))
            .or_default() += 1;
    }
    if counted.is_empty() {
        return None;
    }
    let sent: Vec<String> = counted
        .into_iter()
        .map(|(target, count)| format!("{target} x{count}"))
        .collect();
    Some(format!(
        "{case} sent requests off loopback: {}",
        sent.join(", ")
    ))
}

pub fn assert_no_outside_requests(
    recorder: &OutsideRequestRecorder,
    case: &str,
) -> Result<(), String> {
    match outside_summary(case, &recorder.take()) {
        None => Ok(()),
        Some(summary) => Err(summary),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::time::Duration;

    use super::{
        LOOPBACK, OutsideRequest, OutsideRequestRecorder, assert_no_outside_requests,
        parse_request_line, splice, tunnel_allowed,
    };
    use crate::clock;

    fn send(recorder: &OutsideRequestRecorder, payload: &[u8]) -> Vec<u8> {
        let mut client = TcpStream::connect((LOOPBACK, recorder.port())).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        client.write_all(payload).unwrap();
        let mut reply = Vec::new();
        let _ = client.read_to_end(&mut reply);
        reply
    }

    fn taken(recorder: &OutsideRequestRecorder, count: usize) -> Vec<OutsideRequest> {
        let mut all = Vec::new();
        for _ in 0..200 {
            all.extend(recorder.take());
            if all.len() >= count {
                break;
            }
            clock::pause(Duration::from_millis(10));
        }
        all
    }

    #[test]
    fn a_tunnel_names_its_host_and_port() {
        assert_eq!(
            Some(("CONNECT".to_owned(), "example.com:443".to_owned())),
            parse_request_line(b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com\r\n")
        );
    }

    #[test]
    fn a_proxied_request_names_the_host_of_its_absolute_target() {
        assert_eq!(
            Some(("GET".to_owned(), "example.com:8080".to_owned())),
            parse_request_line(b"GET http://example.com:8080/path?q=1 HTTP/1.1\r\n")
        );
    }

    #[test]
    fn a_socks_greeting_is_recorded_without_a_host() {
        assert_eq!(
            Some(("SOCKS".to_owned(), "socks".to_owned())),
            parse_request_line(b"\x05\x01\x00")
        );
    }

    #[test]
    fn what_no_browser_sends_a_proxy_is_not_a_request() {
        for head in [
            b"".as_slice(),
            b"garbage\r\n",
            b"GET /relative HTTP/1.1\r\n",
            b"GET  http://example.com/ HTTP/1.1\r\n",
        ] {
            assert_eq!(None, parse_request_line(head), "{head:?}");
        }
    }

    #[test]
    fn every_request_is_recorded_once_and_refused() {
        let recorder = OutsideRequestRecorder::start(Vec::new()).unwrap();
        let reply = send(&recorder, b"GET http://outside.invalid/ HTTP/1.1\r\n\r\n");
        assert!(reply.starts_with(b"HTTP/1.1 502 "), "{reply:?}");
        assert_eq!(
            vec![OutsideRequest::new("outside.invalid", "GET")],
            taken(&recorder, 1)
        );
        assert_eq!(Vec::<OutsideRequest>::new(), recorder.take());
        recorder.close();
    }

    #[test]
    fn the_guard_names_what_went_off_loopback_and_clears_it() {
        let recorder = OutsideRequestRecorder::start(Vec::new()).unwrap();
        for _ in 0..2 {
            send(&recorder, b"CONNECT outside.invalid:443 HTTP/1.1\r\n\r\n");
        }
        send(&recorder, b"\x05\x01\x00");
        for _ in 0..200 {
            let held = recorder.shared.requests.lock().unwrap().len();
            if held >= 3 {
                break;
            }
            clock::pause(Duration::from_millis(10));
        }
        assert_eq!(
            Err("RecorderTests sent requests off loopback: CONNECT outside.invalid:443 x2, SOCKS socks x1".to_owned()),
            assert_no_outside_requests(&recorder, "RecorderTests")
        );
        assert_eq!(
            Ok(()),
            assert_no_outside_requests(&recorder, "RecorderTests")
        );
    }

    #[test]
    fn only_a_tls_tunnel_to_a_listed_host_or_domain_is_allowed() {
        let hosts = vec!["search.example".to_owned(), ".cdn.example".to_owned()];
        for (method, target, allowed) in [
            ("CONNECT", "search.example:443", true),
            ("CONNECT", "img.cdn.example:443", true),
            ("CONNECT", "cdn.example:443", false),
            ("CONNECT", "search.example:80", false),
            ("CONNECT", "search.example", false),
            ("GET", "search.example:443", false),
            ("CONNECT", "other.example:443", false),
        ] {
            assert_eq!(
                allowed,
                tunnel_allowed(method, target, &hosts),
                "{method} {target}"
            );
        }
    }

    #[test]
    fn a_spliced_tunnel_carries_early_bytes_and_both_directions() {
        let upstream_listener = TcpListener::bind((LOOPBACK, 0)).unwrap();
        let browser_listener = TcpListener::bind((LOOPBACK, 0)).unwrap();
        let upstream_client = TcpStream::connect(upstream_listener.local_addr().unwrap()).unwrap();
        let (mut server, _) = upstream_listener.accept().unwrap();
        let mut browser = TcpStream::connect(browser_listener.local_addr().unwrap()).unwrap();
        let (proxy_side, _) = browser_listener.accept().unwrap();
        let splicer =
            std::thread::spawn(move || splice(&proxy_side, &upstream_client, b"early hello"));
        server
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        browser
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut buffer = [0_u8; 64];
        let read = server.read(&mut buffer).unwrap();
        assert_eq!(b"early hello", &buffer[..read]);
        server.write_all(b"answer").unwrap();
        let read = browser.read(&mut buffer).unwrap();
        assert_eq!(b"answer", &buffer[..read]);
        browser.shutdown(Shutdown::Write).unwrap();
        server.shutdown(Shutdown::Both).unwrap();
        splicer.join().unwrap().unwrap();
    }

    #[test]
    fn a_tunnel_to_an_unlisted_host_is_refused_and_recorded() {
        let recorder = OutsideRequestRecorder::start(vec!["listed.example".into()]).unwrap();
        let reply = send(&recorder, b"CONNECT outside.invalid:443 HTTP/1.1\r\n\r\n");
        assert!(reply.starts_with(b"HTTP/1.1 502 "), "{reply:?}");
        assert_eq!(
            vec![OutsideRequest::new("outside.invalid:443", "CONNECT")],
            taken(&recorder, 1)
        );
    }

    #[test]
    fn a_listed_host_that_cannot_be_reached_is_refused() {
        let recorder = OutsideRequestRecorder::start(vec!["unreachable.invalid".into()]).unwrap();
        let reply = send(
            &recorder,
            b"CONNECT unreachable.invalid:443 HTTP/1.1\r\n\r\n",
        );
        assert!(reply.starts_with(b"HTTP/1.1 502 "), "{reply:?}");
        assert_eq!(
            vec![OutsideRequest {
                host: "unreachable.invalid:443".into(),
                method: "CONNECT".into(),
                tunnelled: true,
            }],
            taken(&recorder, 1)
        );
    }
}
