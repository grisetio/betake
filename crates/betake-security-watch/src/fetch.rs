use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ureq::config::{AutoHeaderValue, Config};
use ureq::http::Uri;
use ureq::http::header::HOST;
use ureq::http::uri::Authority;
use ureq::tls::{Certificate, PemItem, RootCerts, TlsConfig, TlsProvider, parse_pem};
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{Connector as _, DefaultConnector};
use ureq::{Agent, Proxy};

use crate::crash::Crash;
use crate::proxy::{ProxySettings, SystemProxies, environment_proxies};
use crate::pyhttp::{self, BodyError, Framing};
use crate::pyurl::{
    Endpoint, Port, Redirect, Request, connection_host, has_control_character, redirect_url,
};
use crate::wire::{Stop, Wire};

pub const USER_AGENT: &str = "betake";
const ACCEPT_ENCODING: &str = "identity";
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);
pub const MAX_RESPONSE_BYTES: usize = 4 << 20;
const REDIRECT_STATUSES: [u16; 5] = [301, 302, 303, 307, 308];
const MAX_REPEATS: u32 = 4;
const MAX_REDIRECTIONS: usize = 10;
const HTTPS_PORT: u16 = 443;
const HOST_PLACEHOLDER: &str = "host.invalid";
const LOCATION: &str = "location";
const URI: &str = "uri";
const TRANSFER_ENCODING: &str = "transfer-encoding";
const CONTENT_LENGTH: &str = "content-length";
#[cfg(target_os = "macos")]
const DEFAULT_CERT_FILES: &[&str] = &[
    "/nix/var/nix/profiles/default/etc/ssl/certs/ca-bundle.crt",
    "/etc/ssl/cert.pem",
];
#[cfg(not(target_os = "macos"))]
const DEFAULT_CERT_FILES: &[&str] = &["/etc/ssl/certs/ca-certificates.crt"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FetchError {
    #[error("could not fetch the document")]
    Refused { status: Option<u16> },
    #[error("{0}")]
    Crash(Crash),
}

pub trait Fetch {
    fn fetch(&mut self, url: &str) -> Result<Vec<u8>, FetchError>;
}

pub struct Environment {
    pub proxies: ProxySettings,
    pub cert_file: Option<PathBuf>,
    pub cert_directory: Option<String>,
}

impl Environment {
    pub fn from_variables(
        variables: impl IntoIterator<Item = (OsString, OsString)>,
        system_proxies: impl FnOnce() -> SystemProxies,
    ) -> Self {
        let variables: Vec<(OsString, OsString)> = variables.into_iter().collect();
        let lookup = |name: &str| {
            variables
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        };
        let found = environment_proxies(&variables);
        let proxies = if found.is_empty() {
            ProxySettings::System(system_proxies())
        } else {
            ProxySettings::Environment {
                https: found.get("https").cloned(),
                no_proxy: found.get("no").cloned(),
            }
        };
        Self {
            proxies,
            cert_file: lookup("NIX_SSL_CERT_FILE")
                .or_else(|| lookup("SSL_CERT_FILE"))
                .map(PathBuf::from),
            cert_directory: lookup("SSL_CERT_DIR").and_then(|value| value.into_string().ok()),
        }
    }
}

fn hashed_name(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    match name.split_once('.') {
        Some((hash, number)) => {
            hash.len() == 8
                && hash
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
                && !number.is_empty()
                && number.bytes().all(|byte| byte.is_ascii_digit())
        }
        None => false,
    }
}

fn certificates_in(pem: &[u8], into: &mut Vec<Certificate<'static>>) {
    for item in parse_pem(pem) {
        if let Ok(PemItem::Certificate(certificate)) = item {
            into.push(certificate);
        }
    }
}

fn first_certificates(candidates: &[&Path]) -> Vec<Certificate<'static>> {
    let mut certificates = Vec::new();
    for candidate in candidates {
        if let Ok(pem) = std::fs::read(candidate) {
            certificates_in(&pem, &mut certificates);
        }
        if !certificates.is_empty() {
            break;
        }
    }
    certificates
}

fn root_certificates(environment: &Environment) -> Vec<Certificate<'static>> {
    let defaults: Vec<&Path> = DEFAULT_CERT_FILES.iter().map(Path::new).collect();
    root_certificates_from(environment, &defaults)
}

fn root_certificates_from(
    environment: &Environment,
    defaults: &[&Path],
) -> Vec<Certificate<'static>> {
    let mut certificates = match &environment.cert_file {
        Some(file) => first_certificates(&[file.as_path()]),
        None => first_certificates(defaults),
    };
    let directories = environment.cert_directory.clone().unwrap_or_default();
    for directory in directories.split(':').filter(|part| !part.is_empty()) {
        let Ok(entries) = std::fs::read_dir(Path::new(directory)) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.file_name().is_some_and(hashed_name))
            .collect();
        paths.sort();
        for path in paths {
            if let Ok(pem) = std::fs::read(path) {
                certificates_in(&pem, &mut certificates);
            }
        }
    }
    certificates
}

fn bypasses_proxy(host: &str, no_proxy: &str) -> bool {
    if no_proxy == "*" {
        return true;
    }
    let host = host.to_lowercase();
    let host_only = host
        .rsplit_once(':')
        .map_or(host.as_str(), |(name, _)| name);
    no_proxy
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .any(|name| {
            let name = name.trim_start_matches('.').to_lowercase();
            let dotted = format!(".{name}");
            host_only == name
                || host == name
                || host_only.ends_with(&dotted)
                || host.ends_with(&dotted)
        })
}

fn body_error(error: BodyError) -> FetchError {
    match error {
        BodyError::IncompleteRead => FetchError::Crash(Crash::IncompleteRead),
        BodyError::LineTooLong => FetchError::Crash(Crash::LineTooLong),
        BodyError::TooManyTrailers => FetchError::Crash(Crash::HTTPException),
        BodyError::NegativeReadLength => FetchError::Refused { status: None },
        BodyError::IndexOverflow => FetchError::Crash(Crash::OverflowError),
        BodyError::Io(_) => FetchError::Refused { status: None },
    }
}

fn stop_error(stop: Stop) -> FetchError {
    match stop {
        Stop::Interim(status) => FetchError::Refused {
            status: Some(status),
        },
        Stop::TooManyContinues | Stop::TooManyHeaders => FetchError::Crash(Crash::HTTPException),
        Stop::LineTooLong => FetchError::Crash(Crash::LineTooLong),
        Stop::BadStatusLine => FetchError::Crash(Crash::BadStatusLine),
        Stop::UnknownProtocol => FetchError::Crash(Crash::UnknownProtocol),
    }
}

fn request_target(selector: &str) -> Result<&str, FetchError> {
    let target = if selector.is_empty() { "/" } else { selector };
    if has_control_character(target) {
        return Err(FetchError::Crash(Crash::InvalidURL));
    }
    if !target.is_ascii() {
        return Err(FetchError::Refused { status: None });
    }
    Ok(target)
}

fn request_uri(endpoint: Endpoint<'_>) -> Option<Uri> {
    let port = match endpoint.port {
        Port::Default => HTTPS_PORT,
        Port::Number(port) => port,
        Port::Unreachable => return None,
    };
    if endpoint.name.contains('@') {
        return None;
    }
    let authority = if endpoint.name.contains(':') {
        format!("[{}]:{port}", endpoint.name)
    } else {
        format!("{}:{port}", endpoint.name)
    };
    let uri: Uri = format!("https://{authority}/").parse().ok()?;
    let carried = uri.authority().map(Authority::as_str) == Some(authority.as_str());
    carried.then_some(uri)
}

fn illegal_header_value(value: &[u8]) -> bool {
    value.iter().enumerate().any(|(index, byte)| {
        let next = value.get(index + 1);
        match byte {
            b'\n' => !matches!(next, Some(b' ' | b'\t')),
            b'\r' => !matches!(next, Some(b' ' | b'\t' | b'\n')),
            _ => false,
        }
    })
}

fn host_header(host: &str) -> Result<Vec<u8>, FetchError> {
    let refused = FetchError::Refused { status: None };
    let latin1: Vec<u8> = host
        .chars()
        .map(|character| u8::try_from(u32::from(character)).ok())
        .collect::<Option<_>>()
        .ok_or(refused)?;
    if illegal_header_value(&latin1) {
        return Err(refused);
    }
    Ok(latin1)
}

pub struct PublicFetch {
    agent: Option<Agent>,
    no_proxy_agent: Agent,
    proxies: ProxySettings,
    wire: Wire,
}

pub fn tls_config(environment: &Environment) -> TlsConfig {
    TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(RootCerts::new_with_certs(&root_certificates(environment)))
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build()
}

fn agent(environment: &Environment, proxy: Option<Proxy>, wire: &Wire) -> Agent {
    Agent::with_parts(
        config(tls_config(environment), proxy),
        DefaultConnector::new().chain(wire.clone()),
        DefaultResolver::default(),
    )
}

fn config(tls: TlsConfig, proxy: Option<Proxy>) -> Config {
    Agent::config_builder()
        .tls_config(tls)
        .proxy(proxy)
        .https_only(true)
        .max_redirects(0)
        .http_status_as_error(false)
        .user_agent(USER_AGENT)
        .accept(AutoHeaderValue::None)
        .accept_encoding(ACCEPT_ENCODING)
        .timeout_resolve(Some(FETCH_TIMEOUT))
        .timeout_connect(Some(FETCH_TIMEOUT))
        .timeout_per_read(Some(FETCH_TIMEOUT))
        .timeout_per_write(Some(FETCH_TIMEOUT))
        .build()
}

impl PublicFetch {
    pub fn new(environment: &Environment) -> Self {
        let wire = Wire::default();
        let agent_for_proxy = match environment.proxies.https().map(Proxy::new) {
            None => Some(agent(environment, None, &wire)),
            Some(Ok(proxy)) => Some(agent(environment, Some(proxy), &wire)),
            Some(Err(_)) => None,
        };
        Self {
            agent: agent_for_proxy,
            no_proxy_agent: agent(environment, None, &wire),
            proxies: environment.proxies.clone(),
            wire,
        }
    }
}

impl PublicFetch {
    fn route(&self, host: &str) -> Option<(&Agent, bool)> {
        let bypassed = match &self.proxies {
            ProxySettings::Environment { no_proxy, .. } => no_proxy
                .as_deref()
                .is_some_and(|no_proxy| bypasses_proxy(host, no_proxy)),
            ProxySettings::System(system) => system.bypasses(host),
        };
        if bypassed {
            return Some((&self.no_proxy_agent, true));
        }
        let direct = self.proxies.https().is_none();
        self.agent.as_ref().map(|agent| (agent, direct))
    }

    fn framing(&self, status: u16) -> Framing {
        pyhttp::framing(
            status,
            self.wire.header(TRANSFER_ENCODING).as_deref(),
            self.wire.header(CONTENT_LENGTH).as_deref(),
        )
    }
}

impl Fetch for PublicFetch {
    fn fetch(&mut self, url: &str) -> Result<Vec<u8>, FetchError> {
        let refused = FetchError::Refused { status: None };
        let invalid_url = FetchError::Crash(Crash::InvalidURL);
        if !url.starts_with("https://") || !url.is_ascii() {
            return Err(refused);
        }
        let mut request = Request::new(url).map_err(|_| refused)?;
        let mut visited: BTreeMap<String, u32> = BTreeMap::new();
        let (response, status) = loop {
            let host = request
                .host
                .clone()
                .filter(|host| !host.is_empty())
                .ok_or(refused)?;
            let (agent, direct) = self.route(&host).ok_or(refused)?;
            let endpoint = connection_host(&host).map_err(|_| invalid_url)?;
            if direct && has_control_character(endpoint.name) {
                return Err(invalid_url);
            }
            let target = request_target(&request.selector)?;
            let uri = request_uri(endpoint).ok_or(refused)?;
            self.wire.send_request(target, host_header(&host)?);
            let response = agent
                .get(&uri)
                .header(HOST, HOST_PLACEHOLDER)
                .call()
                .map_err(|_| self.wire.stop().map_or(refused, stop_error))?;
            let status = self.wire.status().ok_or(refused)?;
            if !REDIRECT_STATUSES.contains(&status) {
                break (response, status);
            }
            let declined = FetchError::Refused {
                status: Some(status),
            };
            let location = self
                .wire
                .header(LOCATION)
                .or_else(|| self.wire.header(URI))
                .ok_or(declined)?;
            let target = match redirect_url(&request.full_url, &location) {
                Ok(Redirect::To(target)) => target,
                Ok(Redirect::SchemeRefused) => return Err(declined),
                Err(_) => return Err(refused),
            };
            let next = Request::new(&target).map_err(|_| refused)?;
            if next.scheme != "https" {
                return Err(declined);
            }
            let repeats = visited.get(&target).copied().unwrap_or(0);
            if repeats >= MAX_REPEATS || visited.len() >= MAX_REDIRECTIONS {
                return Err(declined);
            }
            visited.insert(target, repeats + 1);
            pyhttp::drain(response.into_body().into_reader(), self.framing(status))
                .map_err(body_error)?;
            request = next;
        };
        if !(200..300).contains(&status) {
            return Err(FetchError::Refused {
                status: Some(status),
            });
        }
        let payload = pyhttp::read(
            response.into_body().into_reader(),
            self.framing(status),
            u64::try_from(MAX_RESPONSE_BYTES + 1).unwrap_or(u64::MAX),
        )
        .map_err(body_error)?;
        if payload.len() > MAX_RESPONSE_BYTES {
            return Err(refused);
        }
        Ok(payload)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Environment, Fetch, FetchError, MAX_RESPONSE_BYTES, PublicFetch, bypasses_proxy, config,
        first_certificates, hashed_name, illegal_header_value, root_certificates,
        root_certificates_from,
    };
    use crate::crash::Crash;
    use crate::proxy::{ProxySettings, SystemProxies};
    use crate::wire::Wire;
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    use rustls::{ServerConfig, ServerConnection, StreamOwned};
    use std::collections::VecDeque;
    use std::ffi::{OsStr, OsString};
    use std::io::{ErrorKind, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread;
    use std::time::Duration;
    use ureq::Agent;
    use ureq::tls::TlsConfig;
    use ureq::unversioned::resolver::DefaultResolver;
    use ureq::unversioned::transport::{
        Buffers, ConnectionDetails, Connector, LazyBuffers, NextTimeout, Transport,
    };

    const SCRIPTED_BYTES: usize = 64 * 1024;

    type Reads = VecDeque<Result<Vec<u8>, ErrorKind>>;

    #[derive(Debug)]
    struct Script(Mutex<Reads>);

    #[derive(Debug)]
    struct Scripted {
        buffers: LazyBuffers,
        reads: Reads,
    }

    impl Connector for Script {
        type Out = Box<dyn Transport>;

        fn connect(
            &self,
            _: &ConnectionDetails,
            _: Option<()>,
        ) -> Result<Option<Self::Out>, ureq::Error> {
            Ok(Some(Box::new(Scripted {
                buffers: LazyBuffers::new(SCRIPTED_BYTES, SCRIPTED_BYTES),
                reads: std::mem::take(&mut *self.0.lock().unwrap()),
            })))
        }
    }

    impl Transport for Scripted {
        fn buffers(&mut self) -> &mut dyn Buffers {
            &mut self.buffers
        }

        fn transmit_output(&mut self, _: usize, _: NextTimeout) -> Result<(), ureq::Error> {
            Ok(())
        }

        fn await_input(&mut self, _: NextTimeout) -> Result<bool, ureq::Error> {
            match self.reads.pop_front() {
                Some(Ok(bytes)) => {
                    self.buffers
                        .input_append_buf()
                        .get_mut(..bytes.len())
                        .unwrap()
                        .copy_from_slice(&bytes);
                    self.buffers.input_appended(bytes.len());
                    Ok(!bytes.is_empty())
                }
                Some(Err(kind)) => Err(ureq::Error::Io(kind.into())),
                None => Ok(false),
            }
        }

        fn is_open(&mut self) -> bool {
            true
        }

        fn is_tls(&self) -> bool {
            true
        }
    }

    fn fetch_scripted(response: &[u8], end: Option<ErrorKind>) -> Result<Vec<u8>, FetchError> {
        let reads = [Ok(response.to_vec())].into_iter().chain(end.map(Err));
        let wire = Wire::default();
        let agent = Agent::with_parts(
            config(TlsConfig::default(), None),
            Script(Mutex::new(reads.collect())).chain(wire.clone()),
            DefaultResolver::default(),
        );
        PublicFetch {
            agent: Some(agent.clone()),
            no_proxy_agent: agent,
            proxies: ProxySettings::Environment {
                https: None,
                no_proxy: None,
            },
            wire,
        }
        .fetch("https://127.0.0.1:1/start")
    }

    #[test]
    fn a_broken_connection_fails_the_fetch_where_a_closed_one_ends_the_body() {
        let short = b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nab";
        let until_close = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nab";
        let moved = b"HTTP/1.1 302 Found\r\nLocation: /done\r\nContent-Length: 10\r\n\r\nab";
        for response in [&short[..], until_close] {
            for broken in [ErrorKind::ConnectionReset, ErrorKind::ConnectionAborted] {
                assert_eq!(
                    Err(FetchError::Refused { status: None }),
                    fetch_scripted(response, Some(broken)),
                    "{broken:?} {response:?}"
                );
            }
            for closed in [None, Some(ErrorKind::UnexpectedEof)] {
                assert_eq!(
                    Ok(b"ab".to_vec()),
                    fetch_scripted(response, closed),
                    "{closed:?} {response:?}"
                );
            }
        }
        assert_eq!(
            Err(FetchError::Refused { status: None }),
            fetch_scripted(moved, Some(ErrorKind::ConnectionReset))
        );
        assert_eq!(
            Err(FetchError::Crash(Crash::IncompleteRead)),
            fetch_scripted(moved, Some(ErrorKind::UnexpectedEof))
        );
        assert_eq!(
            Err(FetchError::Refused { status: None }),
            fetch_scripted(b"HTTP/1.1 200 OK\r\nCont", Some(ErrorKind::ConnectionReset))
        );
    }

    fn tls_fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/security-watch/tls")
            .join(name)
    }

    fn read_head(stream: &mut impl Read) -> String {
        let mut head = Vec::new();
        let mut byte = [0_u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        head.into_iter().map(char::from).collect()
    }

    fn accept_tls(socket: TcpStream) -> StreamOwned<ServerConnection, TcpStream> {
        let certificates = CertificateDer::pem_file_iter(tls_fixture("certificate.pem"))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let key = PrivateKeyDer::from_pem_file(tls_fixture("key.pem")).unwrap();
        let config =
            ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(certificates, key)
                .unwrap();
        let connection = ServerConnection::new(Arc::new(config)).unwrap();
        StreamOwned::new(connection, socket)
    }

    fn serve_tls(socket: TcpStream, response: &[u8]) -> String {
        let mut stream = accept_tls(socket);
        let head = read_head(&mut stream);
        stream.write_all(response).unwrap();
        stream.flush().unwrap();
        stream.conn.send_close_notify();
        stream.flush().unwrap();
        head
    }

    fn serve_once(listener: TcpListener) -> String {
        let (socket, _) = listener.accept().unwrap();
        serve_tls(
            socket,
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
        )
    }

    fn direct_fetch() -> PublicFetch {
        PublicFetch::new(&Environment {
            proxies: ProxySettings::Environment {
                https: None,
                no_proxy: None,
            },
            cert_file: Some(tls_fixture("certificate.pem")),
            cert_directory: None,
        })
    }

    fn redirect(status: u16, location: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 {status} Moved\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .into_bytes()
    }

    const EARLY_HINTS: &[u8] = b"HTTP/1.1 103 Early Hints\r\nLink: </x>\r\n\r\n";

    fn ok() -> Vec<u8> {
        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec()
    }

    fn fetch_through(responses: Vec<Vec<u8>>) -> (Result<Vec<u8>, FetchError>, Vec<String>) {
        fetch_from("/start", responses)
    }

    fn fetch_from(
        start: &str,
        responses: Vec<Vec<u8>>,
    ) -> (Result<Vec<u8>, FetchError>, Vec<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (result, heads) = fetch_heads(
            listener,
            &format!("https://127.0.0.1:{port}{start}"),
            |_| responses,
        );
        let paths = heads
            .iter()
            .map(|head| head.split(' ').nth(1).unwrap().to_owned())
            .collect();
        (result, paths)
    }

    fn fetch_heads(
        listener: TcpListener,
        url: &str,
        responses: impl FnOnce(u16) -> Vec<Vec<u8>>,
    ) -> (Result<Vec<u8>, FetchError>, Vec<String>) {
        let responses = responses(listener.local_addr().unwrap().port());
        let server = thread::spawn(move || {
            responses
                .iter()
                .map(|response| {
                    let (socket, _) = listener.accept().unwrap();
                    serve_tls(socket, response)
                })
                .collect::<Vec<_>>()
        });
        let result = direct_fetch().fetch(url);
        (result, server.join().unwrap())
    }

    fn underscored(port: u16) -> String {
        let digits = port.to_string();
        let (first, rest) = digits.split_at(1);
        format!("{first}_{rest}")
    }

    #[test]
    fn a_port_is_read_as_int_reads_it_and_its_text_stays_in_the_host_header() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let url = format!("https://127.0.0.1:{}/start", underscored(port));
        let (result, heads) = fetch_heads(listener, &url, |port| {
            vec![
                redirect(302, &format!("https://127.0.0.1:+{port}/done")),
                ok(),
            ]
        });
        assert_eq!(Ok(b"ok".to_vec()), result);
        assert_eq!(
            vec![
                format!("127.0.0.1:{}", underscored(port)),
                format!("127.0.0.1:+{port}")
            ],
            hosts(&heads)
        );
        let (result, _) = fetch_through(vec![redirect(302, "https://127.0.0.1:65536/x")]);
        assert_eq!(Err(FetchError::Refused { status: None }), result);
    }

    fn hosts(heads: &[String]) -> Vec<String> {
        heads
            .iter()
            .map(|head| {
                head.lines()
                    .find_map(|line| line.strip_prefix("host: "))
                    .unwrap()
                    .to_owned()
            })
            .collect()
    }

    #[test]
    fn the_host_header_is_encoded_as_urllib_encodes_it() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let url = format!("https://127.0.0.1:{port}/start");
        let (result, heads) = fetch_heads(listener, &url, |port| {
            vec![
                redirect(302, &format!("https://127.0.0.1:%C2%A0{port}/done")),
                ok(),
            ]
        });
        assert_eq!(Ok(b"ok".to_vec()), result);
        assert_eq!(
            vec![
                format!("127.0.0.1:{port}"),
                format!("127.0.0.1:\u{a0}{port}")
            ],
            hosts(&heads)
        );
        let fullwidth: String = port
            .to_string()
            .bytes()
            .map(|digit| format!("%EF%BC%{:X}", 0x90 + digit - b'0'))
            .collect();
        let (result, paths) = fetch_through(vec![redirect(
            302,
            &format!("https://127.0.0.1:{fullwidth}/done"),
        )]);
        assert_eq!(Err(FetchError::Refused { status: None }), result);
        assert_eq!(vec!["/start"], paths);
    }

    fn redirects_through(locations: &[&str]) -> (Result<Vec<u8>, FetchError>, Vec<String>) {
        let mut responses: Vec<Vec<u8>> = locations
            .iter()
            .map(|location| redirect(302, location))
            .collect();
        responses.push(ok());
        fetch_through(responses)
    }

    #[test]
    fn only_the_redirects_urllib_follows_are_followed() {
        for status in [301, 302, 303, 307, 308] {
            let (result, paths) = fetch_through(vec![redirect(status, "/done"), ok()]);
            assert_eq!(Ok(b"ok".to_vec()), result, "{status}");
            assert_eq!(vec!["/start", "/done"], paths);
        }
        for status in [300, 304, 305, 306] {
            let (result, paths) = fetch_through(vec![redirect(status, "/done")]);
            assert_eq!(
                Err(FetchError::Refused {
                    status: Some(status)
                }),
                result
            );
            assert_eq!(vec!["/start"], paths);
        }
        let unplaced = b"HTTP/1.1 302 Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let (result, _) = fetch_through(vec![unplaced.to_vec()]);
        assert_eq!(Err(FetchError::Refused { status: Some(302) }), result);
    }

    #[test]
    fn redirects_go_where_urllib_sends_them() {
        let latin1 = b"HTTP/1.1 302 Found\r\nURI: /not-this\r\nLocation: a//caf\xe9 here\r\nLocation: /second\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let (result, paths) = fetch_from("/base/relative", vec![latin1.to_vec(), ok()]);
        assert_eq!(Ok(b"ok".to_vec()), result);
        assert_eq!(vec!["/base/relative", "/base/a/caf%E9%20here"], paths);
        let uri_only = b"HTTP/1.1 302 Found\r\nURI: /via-uri\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let (result, paths) = fetch_through(vec![uri_only.to_vec(), ok()]);
        assert_eq!(Ok(b"ok".to_vec()), result);
        assert_eq!(vec!["/start", "/via-uri"], paths);
        let (result, _) = fetch_through(vec![redirect(302, "javascript:alert(1)")]);
        assert_eq!(Err(FetchError::Refused { status: Some(302) }), result);
        let (result, _) = fetch_through(vec![redirect(302, "https://127.0.0.1:abc/x")]);
        assert_eq!(Err(FetchError::Crash(Crash::InvalidURL)), result);
        let (result, _) = fetch_through(vec![redirect(302, "https://u@127.0.0.1/x")]);
        assert_eq!(Err(FetchError::Refused { status: None }), result);
    }

    #[test]
    fn a_redirect_after_100_continue_is_followed_and_other_interim_heads_end_the_fetch() {
        let continued = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 302 Found\r\nLocation: /done\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let (result, paths) = fetch_through(vec![continued.to_vec(), ok()]);
        assert_eq!(Ok(b"ok".to_vec()), result);
        assert_eq!(vec!["/start", "/done"], paths);
        let early_hints = b"HTTP/1.1 103 Early Hints\r\nLink: </x>\r\n\r\nHTTP/1.1 302 Found\r\nLocation: /done\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let (result, paths) = fetch_through(vec![early_hints.to_vec()]);
        assert_eq!(Err(FetchError::Refused { status: Some(103) }), result);
        assert_eq!(vec!["/start"], paths);
        let (result, paths) = fetch_through(vec![EARLY_HINTS.to_vec()]);
        assert_eq!(Err(FetchError::Refused { status: Some(103) }), result);
        assert_eq!(vec!["/start"], paths);
    }

    fn fetch_then_stall(response: Vec<u8>) -> Result<Vec<u8>, FetchError> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (fetched, stalled) = mpsc::channel::<()>();
        let server = thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            let mut stream = accept_tls(socket);
            read_head(&mut stream);
            stream.write_all(&response).unwrap();
            stream.flush().unwrap();
            stalled.recv_timeout(Duration::from_secs(60)).ok();
        });
        let result = direct_fetch().fetch(&format!("https://127.0.0.1:{port}/start"));
        fetched.send(()).unwrap();
        server.join().unwrap();
        result
    }

    fn fetch_then_drop(response: Vec<u8>) -> Result<Vec<u8>, FetchError> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            let mut stream = accept_tls(socket);
            read_head(&mut stream);
            stream.write_all(&response).unwrap();
            stream.flush().unwrap();
        });
        let result = direct_fetch().fetch(&format!("https://127.0.0.1:{port}/start"));
        server.join().unwrap();
        result
    }

    #[test]
    fn the_end_of_the_response_ends_its_head_as_http_client_reads_it() {
        for unended in [
            &b"HTTP/1.1 103 Early Hints\r\nLink: </x>\r\n"[..],
            b"HTTP/1.1 103",
        ] {
            let (result, paths) = fetch_through(vec![unended.to_vec()]);
            assert_eq!(
                Err(FetchError::Refused { status: Some(103) }),
                result,
                "{unended:?}"
            );
            assert_eq!(vec!["/start"], paths);
            assert_eq!(
                Err(FetchError::Refused { status: Some(103) }),
                fetch_then_drop(unended.to_vec()),
                "{unended:?}"
            );
        }
        for unended in [
            &b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n"[..],
            b"HTTP/1.1 200 OK",
        ] {
            assert_eq!(
                Ok(Vec::new()),
                fetch_through(vec![unended.to_vec()]).0,
                "{unended:?}"
            );
        }
        let (result, paths) = fetch_through(vec![b"XTTP/1.1 200 OK".to_vec()]);
        assert_eq!(Err(FetchError::Crash(Crash::BadStatusLine)), result);
        assert_eq!(vec!["/start"], paths);
        assert_eq!(
            Err(FetchError::Refused { status: None }),
            fetch_through(vec![b"HTTP/1.1 100 Continue\r\n".to_vec()]).0
        );
        assert_eq!(
            Err(FetchError::Refused { status: None }),
            fetch_through(vec![Vec::new()]).0
        );
    }

    #[test]
    fn a_status_line_http_client_accepts_is_followed_and_read() {
        for status_line in ["HTTP/1.5 302 Found", "HTTP/1.1 +0302 Found", "HTTP/1.0 302"] {
            let moved = format!(
                "{status_line}\r\nLocation: /done\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let (result, paths) = fetch_through(vec![moved.into_bytes(), ok()]);
            assert_eq!(Ok(b"ok".to_vec()), result, "{status_line}");
            assert_eq!(vec!["/start", "/done"], paths, "{status_line}");
        }
        for status_line in ["HTTP/1.5 200 OK", "HTTP/1.1 +0200 OK", "HTTP/0.9 2_00"] {
            let fine = format!("{status_line}\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
            let (result, _) = fetch_through(vec![fine.into_bytes()]);
            assert_eq!(Ok(b"ok".to_vec()), result, "{status_line}");
        }
    }

    #[test]
    fn a_final_head_keeps_the_line_limit_of_http_client() {
        let fine = |line: &[u8]| {
            [
                &b"HTTP/1.1 200 OK\r\n"[..],
                line,
                b"Content-Length: 2\r\nConnection: close\r\n\r\nok",
            ]
            .concat()
        };
        let moved = |line: &[u8]| {
            [
                &b"HTTP/1.1 302 Found\r\n"[..],
                line,
                b"Location: /done\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            ]
            .concat()
        };
        let longest = [field_line(65536), field_line(65536)].concat();
        assert_eq!(Ok(b"ok".to_vec()), fetch_through(vec![fine(&longest)]).0);
        let (result, paths) = fetch_through(vec![moved(&longest), ok()]);
        assert_eq!(Ok(b"ok".to_vec()), result);
        assert_eq!(vec!["/start", "/done"], paths);
        let longer = field_line(65537);
        for response in [fine(&longer), moved(&longer)] {
            let (result, paths) = fetch_through(vec![response]);
            assert_eq!(Err(FetchError::Crash(Crash::LineTooLong)), result);
            assert_eq!(vec!["/start"], paths);
        }
    }

    #[test]
    fn a_body_is_read_as_far_as_http_client_reads_it() {
        let short = b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nab";
        assert_eq!(Ok(b"ab".to_vec()), fetch_through(vec![short.to_vec()]).0);
        assert_eq!(Ok(b"ab".to_vec()), fetch_then_drop(short.to_vec()));
        let sized = |length: usize| {
            [
                format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n")
                    .into_bytes(),
                vec![b'a'; length],
            ]
            .concat()
        };
        let until_close = |length: usize| {
            [
                b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec(),
                vec![b'a'; length],
            ]
            .concat()
        };
        for response in [sized(MAX_RESPONSE_BYTES), until_close(MAX_RESPONSE_BYTES)] {
            let (result, _) = fetch_through(vec![response]);
            assert_eq!(Ok(MAX_RESPONSE_BYTES), result.map(|payload| payload.len()));
        }
        for response in [
            sized(MAX_RESPONSE_BYTES + 1),
            until_close(MAX_RESPONSE_BYTES + 1),
        ] {
            let (result, _) = fetch_through(vec![response]);
            assert_eq!(Err(FetchError::Refused { status: None }), result);
        }
        let chunked = |body: &[u8]| {
            [
                &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"[..],
                body,
            ]
            .concat()
        };
        let no_content = |framing: &[u8], body: &[u8]| {
            [
                &b"HTTP/1.1 204 No Content\r\n"[..],
                framing,
                b"Connection: close\r\n\r\n",
                body,
            ]
            .concat()
        };
        for (response, read) in [
            (
                no_content(b"Transfer-Encoding: chunked\r\n", b"2\r\nok\r\n0\r\n\r\n"),
                b"ok".to_vec(),
            ),
            (no_content(b"Content-Length: 2\r\n", b"ok"), Vec::new()),
            (no_content(b"", b"ok"), Vec::new()),
        ] {
            assert_eq!(Ok(read), fetch_through(vec![response]).0);
        }
        for (body, read) in [
            (&b"2\r\nok\r\n0\r\n\r\n"[..], Ok(b"ok".to_vec())),
            (b"5\r\nab", Err(FetchError::Crash(Crash::IncompleteRead))),
            (b"-2\r\nab", Err(FetchError::Refused { status: None })),
        ] {
            assert_eq!(read, fetch_through(vec![chunked(body)]).0, "{body:?}");
        }
    }

    #[test]
    fn folded_framing_and_location_headers_are_read_as_http_client_reads_them() {
        let folded_length =
            b"HTTP/1.1 200 OK\r\nContent-Length:\r\n 2\r\nConnection: close\r\n\r\nokay";
        assert_eq!(
            Ok(b"ok".to_vec()),
            fetch_through(vec![folded_length.to_vec()]).0
        );
        let folded_chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding:\r\n chunked\r\nConnection: close\r\n\r\n2\r\nok\r\n0\r\n\r\n";
        assert_eq!(
            Ok(b"ok".to_vec()),
            fetch_through(vec![folded_chunked.to_vec()]).0
        );
        let folded_location = b"HTTP/1.1 302 Found\r\nLocation:\r\n\t/done\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let (result, paths) = fetch_through(vec![folded_location.to_vec(), ok()]);
        assert_eq!(Ok(b"ok".to_vec()), result);
        assert_eq!(vec!["/start", "/done"], paths);
    }

    #[test]
    fn a_standalone_interim_head_ends_the_fetch_without_waiting_for_another() {
        assert_eq!(
            Err(FetchError::Refused { status: Some(103) }),
            fetch_then_stall(EARLY_HINTS.to_vec())
        );
        let unreasoned = b"HTTP/1.1 103\r\n\r\n";
        assert_eq!(
            Err(FetchError::Refused { status: Some(103) }),
            fetch_then_stall(unreasoned.to_vec())
        );
        let (result, paths) = fetch_through(vec![unreasoned.to_vec()]);
        assert_eq!(Err(FetchError::Refused { status: Some(103) }), result);
        assert_eq!(vec!["/start"], paths);
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "each part reaches the fetch as a read of its own"
    )]
    fn fetch_in_parts(parts: Vec<Vec<u8>>) -> Result<Vec<u8>, FetchError> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            let mut stream = accept_tls(socket);
            read_head(&mut stream);
            for part in parts {
                if stream
                    .write_all(&part)
                    .and_then(|()| stream.flush())
                    .is_err()
                {
                    return;
                }
                thread::sleep(Duration::from_millis(100));
            }
            stream.conn.send_close_notify();
            stream.flush().ok();
        });
        let result = direct_fetch().fetch(&format!("https://127.0.0.1:{port}/start"));
        server.join().unwrap();
        result
    }

    #[test]
    fn an_invalid_status_line_ends_the_fetch_wherever_the_read_splits() {
        let invalid = [
            b"XTTP/1.1 100 Continue\r\n\r\n".to_vec(),
            redirect(302, "/done"),
        ]
        .concat();
        let (result, paths) = fetch_through(vec![invalid.clone()]);
        assert_eq!(Err(FetchError::Crash(Crash::BadStatusLine)), result);
        assert_eq!(vec!["/start"], paths);
        for split in [1, 10, 25] {
            let (first, second) = invalid.split_at(split);
            assert_eq!(
                Err(FetchError::Crash(Crash::BadStatusLine)),
                fetch_in_parts(vec![first.to_vec(), second.to_vec()]),
                "{split}"
            );
        }
        let continued = [b"HTTP/1.1 100 Continue\r\n\r\n".to_vec(), ok()].concat();
        let (first, second) = continued.split_at(11);
        assert_eq!(
            Ok(b"ok".to_vec()),
            fetch_in_parts(vec![first.to_vec(), second.to_vec()])
        );
        let (result, _) = fetch_through(vec![b"HTTP/2 302 Found\r\n\r\n".to_vec()]);
        assert_eq!(Err(FetchError::Crash(Crash::UnknownProtocol)), result);
    }

    fn fields(count: usize) -> Vec<u8> {
        (0..count)
            .flat_map(|index| format!("A{index}: b\r\n").into_bytes())
            .collect()
    }

    fn field_line(length: usize) -> Vec<u8> {
        [&b"A: "[..], &b"b".repeat(length - 5), b"\r\n"].concat()
    }

    #[test]
    fn an_interim_head_past_the_limits_of_http_client_ends_the_fetch() {
        for status_line in [
            &b"HTTP/1.1 100 Continue\r\n"[..],
            b"HTTP/1.1 103 Early Hints\r\n",
        ] {
            for (head, stopped) in [
                (fields(100), Crash::HTTPException),
                (field_line(65537), Crash::LineTooLong),
            ] {
                let response = [status_line, &head, b"\r\n", &redirect(302, "/done")].concat();
                let (result, paths) = fetch_through(vec![response]);
                assert_eq!(Err(FetchError::Crash(stopped)), result, "{status_line:?}");
                assert_eq!(vec!["/start"], paths);
            }
        }
        for head in [fields(99), field_line(65536)] {
            let continued = [&b"HTTP/1.1 100 Continue\r\n"[..], &head, b"\r\n", &ok()].concat();
            assert_eq!(Ok(b"ok".to_vec()), fetch_through(vec![continued]).0);
            let early_hints = [&b"HTTP/1.1 103 Early Hints\r\n"[..], &head, b"\r\n"].concat();
            assert_eq!(
                Err(FetchError::Refused { status: Some(103) }),
                fetch_through(vec![early_hints]).0
            );
        }
    }

    fn continued(heads: usize) -> Vec<u8> {
        [
            b"HTTP/1.1 100 Continue\r\n\r\n".repeat(heads),
            redirect(302, "/done"),
        ]
        .concat()
    }

    #[test]
    fn a_fetch_reads_no_more_100_continue_heads_than_http_client_reads() {
        let (result, paths) = fetch_through(vec![continued(99), ok()]);
        assert_eq!(Ok(b"ok".to_vec()), result);
        assert_eq!(vec!["/start", "/done"], paths);
        for heads in [100, 101] {
            let (result, paths) = fetch_through(vec![continued(heads)]);
            assert_eq!(
                Err(FetchError::Crash(Crash::HTTPException)),
                result,
                "{heads}"
            );
            assert_eq!(vec!["/start"], paths, "{heads}");
        }
        assert_eq!(
            Err(FetchError::Crash(Crash::HTTPException)),
            fetch_then_stall(b"HTTP/1.1 100 Continue\r\n\r\n".repeat(100))
        );
    }

    #[test]
    fn a_redirect_sends_the_request_target_urllib_sends() {
        for (location, sent) in [
            ("/ok#a#b", "/ok#a"),
            ("/ok ", "/ok%20"),
            ("/ok \t ", "/ok%20%20"),
            ("/a<b>`c{d}|e", "/a<b>`c{d}|e"),
            ("?q#f", "/start?q"),
        ] {
            let (result, paths) = fetch_through(vec![redirect(302, location), ok()]);
            assert_eq!(Ok(b"ok".to_vec()), result, "{location:?}");
            assert_eq!(vec!["/start", sent], paths, "{location:?}");
        }
        let empty = b"HTTP/1.1 302 Found\r\nLocation: \r\nURI: /uri\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let (result, paths) = fetch_through(vec![empty.to_vec(), ok()]);
        assert_eq!(Ok(b"ok".to_vec()), result);
        assert_eq!(vec!["/start", "/start"], paths);
        assert_eq!(
            Err(FetchError::Crash(Crash::InvalidURL)),
            direct_fetch().fetch("https://127.0.0.1:1/a\x7fb")
        );
    }

    #[test]
    fn a_redirect_body_is_read_to_its_end_before_following() {
        let truncated = b"HTTP/1.1 302 Found\r\nLocation: /done\r\nContent-Length: 10\r\nConnection: close\r\n\r\nab";
        let (result, paths) = fetch_through(vec![truncated.to_vec()]);
        assert_eq!(Err(FetchError::Crash(Crash::IncompleteRead)), result);
        assert_eq!(vec!["/start"], paths);
        let chunked = b"HTTP/1.1 302 Found\r\nLocation: /done\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nab";
        let (result, _) = fetch_through(vec![chunked.to_vec()]);
        assert_eq!(Err(FetchError::Crash(Crash::IncompleteRead)), result);
        for length in [&b"g"[..], b"\xff", b"ggggggggggggggggggggg"] {
            let unreadable = [
                &b"HTTP/1.1 302 Found\r\nLocation: /done\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"[..],
                length,
                b"\r\n",
            ]
            .concat();
            let (result, paths) = fetch_through(vec![unreadable]);
            assert_eq!(
                Err(FetchError::Crash(Crash::IncompleteRead)),
                result,
                "{length:?}"
            );
            assert_eq!(vec!["/start"], paths);
        }
        for (length, stopped) in [
            (&b"-1"[..], FetchError::Crash(Crash::IncompleteRead)),
            (b"-2", FetchError::Refused { status: None }),
            (
                b"-8000000000000001",
                FetchError::Crash(Crash::OverflowError),
            ),
        ] {
            let negative = [
                &b"HTTP/1.1 302 Found\r\nLocation: /done\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"[..],
                length,
                b"\r\nabc",
            ]
            .concat();
            let (result, paths) = fetch_through(vec![negative]);
            assert_eq!(Err(stopped), result, "{length:?}");
            assert_eq!(vec!["/start"], paths);
        }
        let extended = b"HTTP/1.1 302 Found\r\nLocation: /done\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n0;valid-extension-longer-than-twenty\r\n\r\n";
        let (result, paths) = fetch_through(vec![extended.to_vec(), ok()]);
        assert_eq!(Ok(b"ok".to_vec()), result);
        assert_eq!(vec!["/start", "/done"], paths);
        let until_close = b"HTTP/1.1 302 Found\r\nLocation: /done\r\nConnection: close\r\n\r\nabc";
        let (result, paths) = fetch_through(vec![until_close.to_vec(), ok()]);
        assert_eq!(Ok(b"ok".to_vec()), result);
        assert_eq!(vec!["/start", "/done"], paths);
    }

    #[test]
    fn a_redirect_away_from_https_is_refused_with_its_status() {
        for location in ["http://127.0.0.1:1/plain", "ftp://127.0.0.1:1/plain"] {
            let (result, paths) = fetch_through(vec![redirect(302, location)]);
            assert_eq!(
                Err(FetchError::Refused { status: Some(302) }),
                result,
                "{location}"
            );
            assert_eq!(vec!["/start"], paths);
        }
    }

    #[test]
    fn redirects_stop_where_urllib_counts_its_visits() {
        let ten = ["/1", "/2", "/3", "/4", "/5", "/6", "/7", "/8", "/9", "/10"];
        let mut eleven_hops = vec!["/1"];
        eleven_hops.extend(ten);
        let (result, paths) = redirects_through(&eleven_hops);
        assert_eq!(Ok(b"ok".to_vec()), result);
        assert_eq!(12, paths.len());

        let mut eleventh_target: Vec<Vec<u8>> =
            ten.iter().map(|location| redirect(302, location)).collect();
        eleventh_target.push(redirect(302, "/11"));
        let (result, paths) = fetch_through(eleventh_target);
        assert_eq!(Err(FetchError::Refused { status: Some(302) }), result);
        assert_eq!(11, paths.len());

        let fifth_visit = vec![redirect(302, "/same"); 5];
        let (result, paths) = fetch_through(fifth_visit);
        assert_eq!(Err(FetchError::Refused { status: Some(302) }), result);
        assert_eq!(vec!["/start", "/same", "/same", "/same", "/same"], paths);
    }

    #[test]
    fn requests_ask_for_an_unencoded_body_like_urllib() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || serve_once(listener));
        let mut fetch = PublicFetch::new(&Environment {
            proxies: ProxySettings::Environment {
                https: None,
                no_proxy: None,
            },
            cert_file: Some(tls_fixture("certificate.pem")),
            cert_directory: None,
        });
        let body = fetch.fetch(&format!("https://127.0.0.1:{port}/firefox.json"));
        let head = server.join().unwrap().to_lowercase();
        assert_eq!(Ok(b"ok".to_vec()), body);
        let headers: Vec<&str> = head.split("\r\n").skip(1).collect();
        assert!(headers.contains(&"accept-encoding: identity"), "{head}");
        assert!(headers.contains(&"user-agent: betake"), "{head}");
    }

    #[test]
    fn a_redirect_to_a_bypassed_host_leaves_the_proxy_like_urllib() {
        let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy_port = proxy.local_addr().unwrap().port();
        let direct = TcpListener::bind("127.0.0.1:0").unwrap();
        let direct_port = direct.local_addr().unwrap().port();
        let tunnel = thread::spawn(move || {
            let (mut socket, _) = proxy.accept().unwrap();
            drop(proxy);
            let connect = read_head(&mut socket);
            socket
                .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                .unwrap();
            let redirect = format!(
                "HTTP/1.1 302 Found\r\nLocation: https://127.0.0.1:{direct_port}/firefox.json\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            serve_tls(socket, redirect.as_bytes());
            connect
        });
        let server = thread::spawn(move || serve_once(direct));
        let mut fetch = PublicFetch::new(&Environment {
            proxies: ProxySettings::Environment {
                https: Some(format!("http://127.0.0.1:{proxy_port}")),
                no_proxy: Some(format!("127.0.0.1:{direct_port}")),
            },
            cert_file: Some(tls_fixture("certificate.pem")),
            cert_directory: None,
        });
        let body = fetch.fetch("https://127.0.0.1:1/firefox.json");
        assert!(tunnel.join().unwrap().starts_with("CONNECT 127.0.0.1:1 "));
        assert_eq!(Ok(b"ok".to_vec()), body);
        assert!(server.join().unwrap().starts_with("GET /firefox.json "));
    }

    #[test]
    fn the_system_proxy_is_read_only_without_proxy_variables() {
        let system = || SystemProxies {
            https: Some("http://proxy.example:8443".to_owned()),
            ..SystemProxies::default()
        };
        let variable = |name: &str, value: &str| (OsString::from(name), OsString::from(value));
        let quiet = Environment::from_variables([variable("HOME", "/")], system);
        assert_eq!(ProxySettings::System(system()), quiet.proxies);
        let no_proxy_only = Environment::from_variables([variable("no_proxy", "x")], system);
        assert_eq!(
            ProxySettings::Environment {
                https: None,
                no_proxy: Some("x".to_owned()),
            },
            no_proxy_only.proxies
        );
    }

    #[test]
    fn a_header_value_is_refused_where_http_client_refuses_it() {
        assert!(!illegal_header_value(b"a\r\n b\r\tc\n\td\x0b"));
        assert!(illegal_header_value(b"a\nb"));
        assert!(illegal_header_value(b"a\rb"));
        assert!(illegal_header_value(b"a\r\n"));
    }

    #[test]
    fn no_proxy_matches_like_urllib() {
        assert!(bypasses_proxy("api.github.com", "github.com"));
        assert!(bypasses_proxy("api.github.com", " .github.com ,x"));
        assert!(bypasses_proxy("anything", "*"));
        assert!(!bypasses_proxy("api.github.com", "hub.com"));
        assert!(bypasses_proxy("API.GitHub.com:443", "github.com"));
    }

    #[test]
    fn only_hashed_certificate_names_are_read_from_a_directory() {
        assert!(hashed_name(OsStr::new("5ad8a5d6.0")));
        assert!(!hashed_name(OsStr::new("ca-bundle.crt")));
        assert!(!hashed_name(OsStr::new("5AD8A5D6.0")));
    }

    fn certificate_environment(cert_file: Option<PathBuf>) -> Environment {
        Environment {
            proxies: ProxySettings::Environment {
                https: None,
                no_proxy: None,
            },
            cert_file,
            cert_directory: None,
        }
    }

    #[test]
    fn the_first_default_bundle_that_holds_certificates_is_the_only_one_read() {
        let missing = tls_fixture("missing.pem");
        let key_only = tls_fixture("key.pem");
        let bundle = tls_fixture("certificate.pem");
        let defaults: [&Path; 4] = [&missing, &key_only, &bundle, &bundle];
        assert_eq!(
            1,
            root_certificates_from(&certificate_environment(None), &defaults).len()
        );
        assert!(first_certificates(&[&missing, &key_only]).is_empty());
    }

    #[test]
    fn a_named_certificate_file_replaces_the_default_bundles() {
        let bundle = tls_fixture("certificate.pem");
        let defaults: [&Path; 1] = [&bundle];
        assert!(
            root_certificates_from(
                &certificate_environment(Some(tls_fixture("key.pem"))),
                &defaults
            )
            .is_empty()
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_without_a_named_certificate_file_trusts_the_system_bundle() {
        assert!(!root_certificates(&certificate_environment(None)).is_empty());
    }
}
