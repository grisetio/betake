use std::fs::OpenOptions;
use std::io::{self, Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::hpack::hpack_literal;
use super::http2::{
    ACK, DATA, END_HEADERS, END_STREAM, FrameBuffer, GOAWAY, H2_PREFACE, HEADERS, Http2Connection,
    PING, SETTINGS, frame, http2_record, replaced, settings_payload,
};
use super::quic::quic_record;
use super::repr::python_repr;
use super::tls::{
    ParseError, Record, TCP, big_endian, first_handshake_message, latin1, parse_client_hello,
    py_slice, tls_record,
};
use crate::clock;
use crate::engine::{Prefs, quiet_service_prefs, synthetic_identity};
use crate::process_table::release_tree_acls;
use crate::registry::{CaseError, CaseOutcome};
use crate::suites::slice6a_firefox_launch::{
    LAUNCH_TIMEOUT, launch_environment, launch_prefs, log_tail, os_error, python_dumps,
    spawn_headless, stop_process_group, user_js,
};
use crate::tempdir::TempDir;

pub const LOOPBACK: &str = "127.0.0.1";
pub const OVERRIDE_ALGORITHM: &str = "OID.2.16.840.1.101.3.4.2.1";
pub const OVERRIDE_FILE: &str = "cert_override.txt";
pub const ORIGIN_PLACEHOLDER: &str = "ORIGIN";
pub const PORT_PLACEHOLDER: &str = "PORT";
pub const ALPN_PROTOCOLS: [&str; 2] = ["h2", "http/1.1"];
pub const SERVER_SETTINGS: [(u64, u64); 3] = [(0x3, 100), (0x4, 65535), (0x5, 16384)];
pub const RECEIVE_BYTES: usize = 65536;
pub const DATAGRAM_LIMIT: usize = 64;
pub const SOCKET_TIMEOUT: Duration = Duration::from_millis(500);
pub const SETTLE: Duration = Duration::from_secs(2);
pub const QUIC_WAIT: Duration = Duration::from_secs(5);
pub const BIND_ATTEMPTS: usize = 20;
pub const PIXEL_RATIO_PREF: &str = "layout.css.devPixelsPerPx";
pub const LANGUAGES_PREF: &str = "intl.accept_languages";
pub const PRIVATE_MODE: u32 = 0o700;
pub const PAGE: &str = "/netfp/page";
pub const DONE: &str = "/netfp/done";
pub const QUIC_PROBE: &str = "/netfp/h3";

pub fn certificate_config() -> String {
    format!(
        "[req]\ndistinguished_name = subject\nx509_extensions = leaf\nprompt = no\n[subject]\nCN = {LOOPBACK}\n[leaf]\nbasicConstraints = critical,CA:FALSE\nkeyUsage = critical,digitalSignature\nextendedKeyUsage = serverAuth\nsubjectAltName = IP:{LOOPBACK}\n"
    )
}

pub const PAGE_HTML: &[u8] = b"<!doctype html><html><head><meta charset=\"utf-8\">
<title>network fingerprint</title><link rel=\"icon\" href=\"data:,\">
<link rel=\"stylesheet\" href=\"/netfp/style.css\">
<script src=\"/netfp/script.js\"></script></head>
<body><p>network fingerprint</p><img src=\"/netfp/image.gif\" alt=\"\" hidden></body></html>
";
pub const PAGE_SCRIPT: &[u8] = b"window.addEventListener(\"load\", async () => {
  await fetch(\"/netfp/fetch\");
  await new Promise((resolve) => {
    const request = new XMLHttpRequest();
    request.onloadend = resolve;
    request.open(\"GET\", \"/netfp/xhr\");
    request.send();
  });
  await fetch(\"/netfp/done\");
  await fetch(\"/netfp/h3\").catch(() => null);
});
";
pub const PIXEL_GIF: &[u8] = &[
    0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00,
    0xff, 0xff, 0xff, 0x21, 0xf9, 0x04, 0x01, 0x00, 0x00, 0x00, 0x00, 0x2c, 0x00, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x01, 0x00, 0x00, 0x02, 0x02, 0x44, 0x01, 0x00, 0x3b,
];
pub const RESOURCES: [(&str, &str, &[u8]); 8] = [
    (PAGE, "text/html; charset=utf-8", PAGE_HTML),
    ("/netfp/style.css", "text/css", b"p { margin: 1em; }\n"),
    ("/netfp/script.js", "text/javascript", PAGE_SCRIPT),
    ("/netfp/image.gif", "image/gif", PIXEL_GIF),
    ("/netfp/fetch", "application/json", b"{}"),
    ("/netfp/xhr", "text/plain", b"xhr"),
    (DONE, "text/plain", b"done"),
    (QUIC_PROBE, "text/plain", b"h3"),
];
pub const NOT_FOUND: (&str, &[u8]) = ("text/plain", b"not found");

pub fn resource(path: &str) -> Option<(&'static str, &'static [u8])> {
    RESOURCES
        .iter()
        .find(|(known, _, _)| *known == path)
        .map(|(_, content_type, body)| (*content_type, *body))
}

pub fn sorted_resources() -> Vec<&'static str> {
    let mut paths: Vec<&str> = RESOURCES.iter().map(|(path, _, _)| *path).collect();
    paths.sort_unstable();
    paths
}

#[derive(Debug, thiserror::Error)]
pub enum FixtureError {
    #[error("the fixture needs openssl to make its certificate")]
    NoOpenssl,
    #[error("openssl failed to make the certificate: {0}")]
    Openssl(String),
    #[error("no loopback port was free for both TCP and UDP")]
    NoPort,
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Pem(#[from] rustls::pki_types::pem::Error),
    #[error("{0}")]
    Tls(#[from] rustls::Error),
}

impl From<FixtureError> for CaseError {
    fn from(error: FixtureError) -> Self {
        let kind = match &error {
            FixtureError::NoOpenssl | FixtureError::NoPort => "RuntimeError",
            FixtureError::Openssl(_) => "CalledProcessError",
            FixtureError::Io(_) => "OSError",
            FixtureError::Pem(_) | FixtureError::Tls(_) => "SSLError",
        };
        Self::error(kind, error)
    }
}

pub fn parse_failure(error: &ParseError) -> CaseError {
    CaseError::error("ParseError", error)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Certificate {
    pub certificate: PathBuf,
    pub key: PathBuf,
    pub sha256: String,
}

pub fn colon_fingerprint(der: &[u8]) -> String {
    Sha256::digest(der)
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

pub fn throwaway_certificate(directory: &Path) -> Result<Certificate, FixtureError> {
    let config = directory.join("openssl.cnf");
    std::fs::write(&config, certificate_config())?;
    let certificate = directory.join("certificate.pem");
    let key = directory.join("key.pem");
    let completed = Command::new("openssl")
        .args([
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-days",
            "1",
            "-config",
        ])
        .arg(&config)
        .arg("-keyout")
        .arg(&key)
        .arg("-out")
        .arg(&certificate)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                FixtureError::NoOpenssl
            } else {
                FixtureError::Io(error)
            }
        })?;
    if !completed.status.success() {
        return Err(FixtureError::Openssl(
            String::from_utf8_lossy(&completed.stderr).into_owned(),
        ));
    }
    let der = CertificateDer::from_pem_file(&certificate)?;
    Ok(Certificate {
        certificate,
        key,
        sha256: colon_fingerprint(&der),
    })
}

pub fn override_line(port: u16, sha256: &str) -> String {
    format!("{LOOPBACK}:{port}:\t{OVERRIDE_ALGORITHM}\t{sha256}\t\n")
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Connection {
    pub records: Vec<u8>,
    pub client_hello: Option<Vec<u8>>,
    pub alpn: Option<String>,
    pub http2: Option<Http2Connection>,
    pub http1: Vec<Vec<(String, String)>>,
    pub paths: Vec<String>,
}

impl Connection {
    pub fn from_the_page(&self) -> bool {
        self.paths.iter().any(|path| resource(path).is_some())
    }
}

#[derive(Debug, thiserror::Error)]
enum ServeError {
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Tls(#[from] rustls::Error),
    #[error("{0}")]
    Parse(#[from] ParseError),
}

#[derive(Default)]
struct State {
    connections: Vec<Arc<Mutex<Connection>>>,
    datagrams: Vec<Vec<u8>>,
    served: Vec<String>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    closed: AtomicBool,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn served(&self, connection: &Mutex<Connection>, path: &str) {
        let mut state = locked(&self.state);
        locked(connection).paths.push(path.to_owned());
        if resource(path).is_some() {
            state.served.push(path.to_owned());
        }
        drop(state);
        self.changed.notify_all();
    }
}

struct TlsStream {
    raw: TcpStream,
    tls: ServerConnection,
    shared: Arc<Shared>,
}

impl TlsStream {
    fn flush(&mut self) -> Result<(), ServeError> {
        while self.tls.wants_write() {
            self.tls.write_tls(&mut self.raw)?;
        }
        Ok(())
    }

    fn receive(&mut self) -> Vec<u8> {
        let mut buffer = vec![0_u8; RECEIVE_BYTES];
        while !self.shared.closed() {
            match self.raw.read(&mut buffer) {
                Ok(read) => return buffer.get(..read).unwrap_or_default().to_vec(),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) => {}
                Err(_) => return Vec::new(),
            }
        }
        Vec::new()
    }

    fn feed(&mut self, data: &[u8]) -> Result<(), ServeError> {
        let mut rest = data;
        while !rest.is_empty() {
            if self.tls.read_tls(&mut rest)? == 0 {
                break;
            }
            self.tls.process_new_packets()?;
        }
        Ok(())
    }

    fn handshake(&mut self, connection: &Mutex<Connection>) -> Result<bool, ServeError> {
        loop {
            self.flush()?;
            if !self.tls.is_handshaking() {
                return Ok(true);
            }
            let data = self.receive();
            if data.is_empty() {
                return Ok(false);
            }
            {
                let mut connection = locked(connection);
                if connection.client_hello.is_none() {
                    connection.records.extend_from_slice(&data);
                    if let Ok(hello) = first_handshake_message(&connection.records) {
                        connection.client_hello = hello;
                    }
                }
            }
            self.feed(&data)?;
        }
    }

    fn read(&mut self) -> Result<Vec<u8>, ServeError> {
        let mut buffer = vec![0_u8; RECEIVE_BYTES];
        loop {
            match self.tls.reader().read(&mut buffer) {
                Ok(read) => return Ok(buffer.get(..read).unwrap_or_default().to_vec()),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error.into()),
            }
            self.flush()?;
            let data = self.receive();
            if data.is_empty() {
                return Ok(Vec::new());
            }
            self.feed(&data)?;
        }
    }

    fn write(&mut self, data: &[u8]) -> Result<(), ServeError> {
        self.tls.writer().write_all(data)?;
        self.flush()
    }
}

pub fn response_headers(
    port: u16,
    path: &str,
    length: usize,
    content_type: &str,
) -> Vec<(String, String)> {
    let mut headers = vec![
        ("content-type".to_owned(), content_type.to_owned()),
        ("content-length".to_owned(), length.to_string()),
        ("cache-control".to_owned(), "no-store".to_owned()),
    ];
    if path == DONE {
        headers.push(("alt-svc".into(), format!("h3=\":{port}\"; ma=60")));
    }
    headers
}

fn served_resource(path: &str) -> (&'static str, &'static [u8], bool) {
    match resource(path) {
        Some((content_type, body)) => (content_type, body, true),
        None => (NOT_FOUND.0, NOT_FOUND.1, false),
    }
}

fn serve_http2(
    stream: &mut TlsStream,
    connection: &Mutex<Connection>,
    port: u16,
) -> Result<(), ServeError> {
    let mut received = Vec::new();
    while received.len() < H2_PREFACE.len() {
        let data = stream.read()?;
        if data.is_empty() {
            return Ok(());
        }
        received.extend(data);
    }
    if !received.starts_with(H2_PREFACE) {
        return Ok(());
    }
    locked(connection).http2 = Some(Http2Connection::default());
    stream.write(&frame(SETTINGS, 0, 0, &settings_payload(&SERVER_SETTINGS)))?;
    let mut frames = FrameBuffer::default();
    let mut data = received
        .get(H2_PREFACE.len()..)
        .unwrap_or_default()
        .to_vec();
    loop {
        for incoming in frames.feed(&data) {
            let block = {
                let mut connection = locked(connection);
                match connection.http2.as_mut() {
                    Some(http2) => http2.receive(incoming.clone())?,
                    None => None,
                }
            };
            if incoming.kind == SETTINGS && incoming.flags & ACK == 0 {
                stream.write(&frame(SETTINGS, ACK, 0, &[]))?;
            } else if incoming.kind == PING && incoming.flags & ACK == 0 {
                stream.write(&frame(PING, ACK, 0, &incoming.payload))?;
            } else if incoming.kind == GOAWAY {
                return Ok(());
            }
            if let Some(block) = block {
                let path = block.path().unwrap_or_default().to_owned();
                let (content_type, body, found) = served_resource(&path);
                let mut encoded = hpack_literal(":status", if found { "200" } else { "404" });
                for (name, value) in response_headers(port, &path, body.len(), content_type) {
                    encoded.extend(hpack_literal(&name, &value));
                }
                let mut response = frame(HEADERS, END_HEADERS, block.stream, &encoded);
                response.extend(frame(DATA, END_STREAM, block.stream, body));
                stream.write(&response)?;
                stream.shared.served(connection, &path);
            }
        }
        data = stream.read()?;
        if data.is_empty() {
            return Ok(());
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn serve_http1(
    stream: &mut TlsStream,
    connection: &Mutex<Connection>,
    port: u16,
) -> Result<(), ServeError> {
    let mut buffered: Vec<u8> = Vec::new();
    loop {
        let end = loop {
            if let Some(end) = find(&buffered, b"\r\n\r\n") {
                break end;
            }
            let data = stream.read()?;
            if data.is_empty() {
                return Ok(());
            }
            buffered.extend(data);
        };
        let head = latin1(buffered.get(..end).unwrap_or_default());
        buffered.drain(..end + 4);
        let mut lines = head.split("\r\n");
        let request_line = lines.next().unwrap_or_default();
        let parts: Vec<&str> = request_line.splitn(3, ' ').collect();
        let [method, path, _] = parts.as_slice() else {
            return Err(ParseError("the request line has no path".into()).into());
        };
        let mut request = vec![("request".to_owned(), (*method).to_owned())];
        for line in lines {
            let Some((name, value)) = line.split_once(':') else {
                return Err(ParseError("a header line has no colon".into()).into());
            };
            request.push((name.trim().to_lowercase(), value.trim().to_owned()));
        }
        locked(connection).http1.push(request);
        let (content_type, body, found) = served_resource(path);
        let headers: String = response_headers(port, path, body.len(), content_type)
            .iter()
            .map(|(name, value)| format!("{name}: {value}\r\n"))
            .collect();
        let status = if found { "200 OK" } else { "404 Not Found" };
        let mut response = format!("HTTP/1.1 {status}\r\n{headers}\r\n").into_bytes();
        response.extend_from_slice(body);
        stream.write(&response)?;
        stream.shared.served(connection, path);
    }
}

fn serve(
    raw: TcpStream,
    connection: &Mutex<Connection>,
    shared: Arc<Shared>,
    config: Arc<ServerConfig>,
    port: u16,
) -> Result<(), ServeError> {
    let mut stream = TlsStream {
        raw,
        tls: ServerConnection::new(config)?,
        shared,
    };
    if !stream.handshake(connection)? {
        return Ok(());
    }
    let alpn = stream.tls.alpn_protocol().map(latin1);
    locked(connection).alpn.clone_from(&alpn);
    if alpn.as_deref() == Some("h2") {
        serve_http2(&mut stream, connection, port)
    } else {
        serve_http1(&mut stream, connection, port)
    }
}

pub fn connection_record(
    connection: &Connection,
    replacements: &[(String, String)],
) -> Result<Record, ParseError> {
    let tls = match &connection.client_hello {
        None => Value::Null,
        Some(hello) => {
            let mut record = json!({
                "record_version": format!("0x{:04x}", big_endian(py_slice(&connection.records, 1, 3))),
            });
            if let (Value::Object(fields), Value::Object(extra)) =
                (&mut record, tls_record(&parse_client_hello(hello)?, TCP)?)
            {
                fields.extend(extra);
            }
            record
        }
    };
    let http2 = match &connection.http2 {
        None => Value::Null,
        Some(http2) => http2_record(http2, replacements)?,
    };
    Ok(json!({
        "tls": tls,
        "alpn": connection.alpn,
        "http2": http2,
        "http1": connection
            .http1
            .iter()
            .map(|request| {
                request
                    .iter()
                    .map(|(name, value)| json!([name, replaced(value, replacements)]))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>(),
    }))
}

fn server_config(certificate: &Certificate) -> Result<ServerConfig, FixtureError> {
    let chain = vec![CertificateDer::from_pem_file(&certificate.certificate)?];
    let key = PrivateKeyDer::from_pem_file(&certificate.key)?;
    let mut config =
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(chain, key)?;
    config.alpn_protocols = ALPN_PROTOCOLS
        .iter()
        .map(|protocol| protocol.as_bytes().to_vec())
        .collect();
    Ok(config)
}

fn bind() -> Result<(TcpListener, UdpSocket), FixtureError> {
    for _ in 0..BIND_ATTEMPTS {
        let listener = TcpListener::bind((LOOPBACK, 0))?;
        let port = listener.local_addr()?.port();
        let Ok(udp) = UdpSocket::bind((LOOPBACK, port)) else {
            continue;
        };
        udp.set_read_timeout(Some(SOCKET_TIMEOUT))?;
        return Ok((listener, udp));
    }
    Err(FixtureError::NoPort)
}

fn accept(listener: &TcpListener, shared: &Arc<Shared>, config: &Arc<ServerConfig>, port: u16) {
    for incoming in listener.incoming() {
        if shared.closed() {
            return;
        }
        let Ok(raw) = incoming else {
            return;
        };
        if raw.set_read_timeout(Some(SOCKET_TIMEOUT)).is_err() {
            continue;
        }
        let connection = Arc::new(Mutex::new(Connection::default()));
        locked(&shared.state)
            .connections
            .push(Arc::clone(&connection));
        let shared = Arc::clone(shared);
        let config = Arc::clone(config);
        thread::spawn(move || {
            let _ = serve(raw, &connection, shared, config, port);
        });
    }
}

fn receive_datagrams(udp: &UdpSocket, shared: &Shared) {
    let mut buffer = vec![0_u8; RECEIVE_BYTES];
    while !shared.closed() {
        match udp.recv(&mut buffer) {
            Ok(read) => {
                let mut state = locked(&shared.state);
                if state.datagrams.len() < DATAGRAM_LIMIT {
                    state
                        .datagrams
                        .push(buffer.get(..read).unwrap_or_default().to_vec());
                }
                drop(state);
                shared.changed.notify_all();
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(_) => return,
        }
    }
}

pub struct FingerprintServer {
    pub certificate: Certificate,
    pub port: u16,
    address: SocketAddr,
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
    directory: Option<TempDir>,
}

impl FingerprintServer {
    pub fn new(certificate: Certificate) -> Result<Self, FixtureError> {
        let config = Arc::new(server_config(&certificate)?);
        let (listener, udp) = bind()?;
        let address = listener.local_addr()?;
        let port = address.port();
        let shared = Arc::new(Shared::default());
        let threads = vec![
            {
                let shared = Arc::clone(&shared);
                thread::spawn(move || accept(&listener, &shared, &config, port))
            },
            {
                let shared = Arc::clone(&shared);
                thread::spawn(move || receive_datagrams(&udp, &shared))
            },
        ];
        Ok(Self {
            certificate,
            port,
            address,
            shared,
            threads,
            directory: None,
        })
    }

    pub fn origin(&self) -> String {
        format!("https://{LOOPBACK}:{}", self.port)
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.origin())
    }

    pub fn replacements(&self) -> Vec<(String, String)> {
        vec![
            (self.origin(), ORIGIN_PLACEHOLDER.into()),
            (
                format!("{LOOPBACK}:{}", self.port),
                ORIGIN_PLACEHOLDER.into(),
            ),
            (format!(":{}", self.port), format!(":{PORT_PLACEHOLDER}")),
        ]
    }

    pub fn trust_in(&self, profile: &Path) -> CaseOutcome {
        let mut overrides = OpenOptions::new()
            .create(true)
            .append(true)
            .open(profile.join(OVERRIDE_FILE))
            .map_err(os_error)?;
        overrides
            .write_all(override_line(self.port, &self.certificate.sha256).as_bytes())
            .map_err(os_error)
    }

    pub fn served(&self) -> Vec<String> {
        locked(&self.shared.state).served.clone()
    }

    pub fn wait_for(&self, path: &str, timeout: Duration) -> CaseOutcome {
        let deadline = clock::now() + timeout;
        let mut state = locked(&self.shared.state);
        while !state.served.iter().any(|served| served == path) {
            let left = deadline.saturating_duration_since(clock::now());
            if left.is_zero() {
                let served = Value::from(state.served.clone());
                return Err(CaseError::error(
                    "TimeoutError",
                    format!(
                        "{path} was never requested; served {}",
                        python_repr(&served)
                    ),
                ));
            }
            state = self
                .shared
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        Ok(())
    }

    pub fn wait_for_datagrams(&self, timeout: Duration) {
        let deadline = clock::now() + timeout;
        let mut state = locked(&self.shared.state);
        while state.datagrams.is_empty() {
            let left = deadline.saturating_duration_since(clock::now());
            if left.is_zero() {
                return;
            }
            state = self
                .shared
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    pub fn capture(&self) -> CaseOutcome<Record> {
        let (connections, datagrams, served) = {
            let state = locked(&self.shared.state);
            (
                state.connections.clone(),
                state.datagrams.clone(),
                state.served.clone(),
            )
        };
        let replacements = self.replacements();
        let mut records = Vec::new();
        for connection in connections {
            let connection = locked(&connection).clone();
            if connection.from_the_page() {
                records.push(
                    connection_record(&connection, &replacements)
                        .map_err(|error| parse_failure(&error))?,
                );
            }
        }
        let mut served: Vec<String> = served
            .iter()
            .map(|path| replaced(path, &replacements))
            .collect();
        served.sort();
        let quic = if datagrams.is_empty() {
            Value::Null
        } else {
            quic_record(&datagrams).map_err(|error| parse_failure(&error))?
        };
        Ok(json!({"connections": records, "served": served, "quic": quic}))
    }

    pub fn close(&mut self) {
        if self.shared.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = TcpStream::connect_timeout(&self.address, SOCKET_TIMEOUT);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

impl Drop for FingerprintServer {
    fn drop(&mut self) {
        self.close();
        if let Some(mut directory) = self.directory.take() {
            directory.cleanup();
        }
    }
}

pub fn fingerprint_server() -> CaseOutcome<FingerprintServer> {
    let directory = TempDir::new("betake-netfp-", None).map_err(os_error)?;
    let certificate = throwaway_certificate(directory.path())?;
    let mut server = FingerprintServer::new(certificate)?;
    server.directory = Some(directory);
    Ok(server)
}

pub fn settle(server: &FingerprintServer) -> CaseOutcome {
    server.wait_for(DONE, LAUNCH_TIMEOUT)?;
    server.wait_for_datagrams(QUIC_WAIT);
    clock::pause(SETTLE);
    Ok(())
}

pub fn ensure_private_directory(path: &Path) -> CaseOutcome {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(PRIVATE_MODE)
        .create(path)
        .map_err(os_error)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(PRIVATE_MODE)).map_err(os_error)
}

pub fn identity_prefs(identity: &Value) -> Prefs {
    let ratio = identity["pixel_ratio"].as_f64().unwrap_or(0.0);
    let languages: Vec<&str> = identity["languages"]
        .as_array()
        .map(|languages| languages.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut prefs = Prefs::default();
    prefs.set(PIXEL_RATIO_PREF, python_dumps(&Value::from(ratio)));
    prefs.set(LANGUAGES_PREF, languages.join(", "));
    prefs
}

pub fn reference_prefs() -> Prefs {
    let mut prefs = launch_prefs("", "", None, false, &serde_json::Map::new(), &[]);
    prefs.merge(&quiet_service_prefs());
    prefs.merge(&identity_prefs(&synthetic_identity()));
    prefs
}

pub fn undriven_capture(app: &Path, prefs: Option<&Prefs>) -> CaseOutcome<Record> {
    let mut scratch = TempDir::new("betake-netfp-run-", None).map_err(os_error)?;
    let captured = undriven_capture_in(scratch.path(), app, prefs);
    release_tree_acls(scratch.path());
    scratch.cleanup();
    captured
}

fn undriven_capture_in(scratch: &Path, app: &Path, prefs: Option<&Prefs>) -> CaseOutcome<Record> {
    let server = fingerprint_server()?;
    let profile = scratch.join("profile");
    ensure_private_directory(&profile)?;
    server.trust_in(&profile)?;
    let prefs = prefs.cloned().unwrap_or_else(reference_prefs);
    std::fs::write(profile.join("user.js"), user_js(&prefs)).map_err(os_error)?;
    let log_path = scratch.join("browser.log");
    let environment = launch_environment(scratch, &[])?;
    let mut child = spawn_headless(
        app,
        &profile,
        Some(&server.url(PAGE)),
        &environment,
        &log_path,
    )?;
    let settled = settle(&server).map_err(|error| match error {
        CaseError::Error(detail) if detail.starts_with("TimeoutError: ") => {
            CaseError::Error(format!("{detail}; log tail:\n{}", log_tail(&log_path)))
        }
        other @ (CaseError::Error(_) | CaseError::Failed(_) | CaseError::Skipped(_)) => other,
    });
    let stopped = stop_process_group(&mut child);
    settled?;
    stopped?;
    server.capture()
}
