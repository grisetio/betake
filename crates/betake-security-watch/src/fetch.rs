use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ureq::config::AutoHeaderValue;
use ureq::http::Uri;
use ureq::http::header::LOCATION;
use ureq::http::uri::Authority;
use ureq::tls::{Certificate, PemItem, RootCerts, TlsConfig, TlsProvider, parse_pem};
use ureq::{Agent, Proxy};

use crate::proxy::{ProxySettings, SystemProxies, environment_proxies};

pub const USER_AGENT: &str = "betake";
const ACCEPT_ENCODING: &str = "identity";
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);
pub const MAX_RESPONSE_BYTES: usize = 4 << 20;
const REDIRECT_STATUSES: [u16; 5] = [301, 302, 303, 307, 308];
const MAX_REPEATS: u32 = 4;
const MAX_REDIRECTIONS: usize = 10;
const URI: &str = "uri";
#[cfg(target_os = "macos")]
const DEFAULT_CERT_FILE: &str = "/nix/var/nix/profiles/default/etc/ssl/certs/ca-bundle.crt";
#[cfg(not(target_os = "macos"))]
const DEFAULT_CERT_FILE: &str = "/etc/ssl/certs/ca-certificates.crt";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("could not fetch the document")]
pub struct FetchError {
    pub status: Option<u16>,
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

fn root_certificates(environment: &Environment) -> Vec<Certificate<'static>> {
    let mut certificates = Vec::new();
    let file = environment
        .cert_file
        .clone()
        .unwrap_or_else(|| PathBuf::from(DEFAULT_CERT_FILE));
    if let Ok(pem) = std::fs::read(file) {
        certificates_in(&pem, &mut certificates);
    }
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

fn remove_dot_segments(path: &str) -> String {
    let segments: Vec<&str> = path.split('/').collect();
    let mut kept: Vec<&str> = Vec::new();
    for (index, segment) in segments.iter().enumerate() {
        match *segment {
            "." | ".." => {
                if *segment == ".." && kept.len() > 1 {
                    kept.pop();
                }
                if index + 1 == segments.len() {
                    kept.push("");
                }
            }
            _ => kept.push(segment),
        }
    }
    kept.join("/")
}

fn redirect_target(base: &Uri, location: &str) -> Option<Uri> {
    let location = location.split('#').next().unwrap_or(location);
    if let Ok(target) = location.parse::<Uri>()
        && target.scheme().is_some()
    {
        return Some(target);
    }
    if location.starts_with("//") {
        return format!("{}:{location}", base.scheme_str()?).parse().ok();
    }
    let (reference, query) = match location.split_once('?') {
        Some((reference, query)) => (reference, Some(query)),
        None => (location, None),
    };
    let (path, query) = if reference.is_empty() {
        (base.path().to_owned(), query.or_else(|| base.query()))
    } else if reference.starts_with('/') {
        (remove_dot_segments(reference), query)
    } else {
        let directory = base
            .path()
            .rsplit_once('/')
            .map_or("", |(directory, _)| directory);
        (
            remove_dot_segments(&format!("{directory}/{reference}")),
            query,
        )
    };
    let path_and_query = match query {
        Some(query) => format!("{path}?{query}"),
        None => path,
    };
    let mut parts = base.clone().into_parts();
    parts.path_and_query = Some(path_and_query.parse().ok()?);
    Uri::from_parts(parts).ok()
}

pub struct PublicFetch {
    agent: Option<Agent>,
    no_proxy_agent: Agent,
    proxies: ProxySettings,
}

fn agent(environment: &Environment, proxy: Option<Proxy>) -> Agent {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(RootCerts::new_with_certs(&root_certificates(environment)))
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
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
        .into()
}

impl PublicFetch {
    pub fn new(environment: &Environment) -> Self {
        let agent_for_proxy = match environment.proxies.https().map(Proxy::new) {
            None => Some(agent(environment, None)),
            Some(Ok(proxy)) => Some(agent(environment, Some(proxy))),
            Some(Err(_)) => None,
        };
        Self {
            agent: agent_for_proxy,
            no_proxy_agent: agent(environment, None),
            proxies: environment.proxies.clone(),
        }
    }
}

impl PublicFetch {
    fn agent_for(&self, host: &str) -> Option<&Agent> {
        let direct = match &self.proxies {
            ProxySettings::Environment { no_proxy, .. } => no_proxy
                .as_deref()
                .is_some_and(|no_proxy| bypasses_proxy(host, no_proxy)),
            ProxySettings::System(system) => system.bypasses(host),
        };
        if direct {
            Some(&self.no_proxy_agent)
        } else {
            self.agent.as_ref()
        }
    }
}

impl Fetch for PublicFetch {
    fn fetch(&mut self, url: &str) -> Result<Vec<u8>, FetchError> {
        let refused = FetchError { status: None };
        if !url.starts_with("https://") || !url.is_ascii() {
            return Err(refused);
        }
        let mut uri: Uri = url.parse().map_err(|_| refused)?;
        let mut visited: BTreeMap<String, u32> = BTreeMap::new();
        let response = loop {
            let host = uri.authority().map_or("", Authority::as_str);
            let agent = self.agent_for(host).ok_or(refused)?;
            let response = agent.get(&uri).call().map_err(|_| refused)?;
            let status = response.status().as_u16();
            if !REDIRECT_STATUSES.contains(&status) {
                break response;
            }
            let declined = FetchError {
                status: Some(status),
            };
            let headers = response.headers();
            let location = headers
                .get_all(LOCATION)
                .iter()
                .next()
                .or_else(|| headers.get_all(URI).iter().next())
                .ok_or(declined)?
                .to_str()
                .map_err(|_| refused)?;
            let target = redirect_target(&uri, location).ok_or(refused)?;
            let key = target.to_string();
            let repeats = visited.get(&key).copied().unwrap_or(0);
            if repeats >= MAX_REPEATS || visited.len() >= MAX_REDIRECTIONS {
                return Err(declined);
            }
            visited.insert(key, repeats + 1);
            uri = target;
        };
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(FetchError {
                status: Some(status),
            });
        }
        let mut payload = Vec::new();
        response
            .into_body()
            .into_reader()
            .take(u64::try_from(MAX_RESPONSE_BYTES + 1).unwrap_or(u64::MAX))
            .read_to_end(&mut payload)
            .map_err(|_| refused)?;
        if payload.len() > MAX_RESPONSE_BYTES {
            return Err(refused);
        }
        Ok(payload)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Environment, Fetch, FetchError, PublicFetch, bypasses_proxy, hashed_name, redirect_target,
    };
    use crate::proxy::{ProxySettings, SystemProxies};
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    use rustls::{ServerConfig, ServerConnection, StreamOwned};
    use std::ffi::{OsStr, OsString};
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::thread;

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
        String::from_utf8(head).unwrap()
    }

    fn serve_tls(socket: TcpStream, response: &[u8]) -> String {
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
        let mut stream = StreamOwned::new(connection, socket);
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

    fn ok() -> Vec<u8> {
        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec()
    }

    fn fetch_through(responses: Vec<Vec<u8>>) -> (Result<Vec<u8>, FetchError>, Vec<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            responses
                .iter()
                .map(|response| {
                    let (socket, _) = listener.accept().unwrap();
                    let head = serve_tls(socket, response);
                    head.split(' ').nth(1).unwrap().to_owned()
                })
                .collect::<Vec<_>>()
        });
        let result = direct_fetch().fetch(&format!("https://127.0.0.1:{port}/start"));
        (result, server.join().unwrap())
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
                Err(FetchError {
                    status: Some(status)
                }),
                result
            );
            assert_eq!(vec!["/start"], paths);
        }
        let unplaced = b"HTTP/1.1 302 Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let (result, _) = fetch_through(vec![unplaced.to_vec()]);
        assert_eq!(Err(FetchError { status: Some(302) }), result);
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
        assert_eq!(Err(FetchError { status: Some(302) }), result);
        assert_eq!(11, paths.len());

        let fifth_visit = vec![redirect(302, "/same"); 5];
        let (result, paths) = fetch_through(fifth_visit);
        assert_eq!(Err(FetchError { status: Some(302) }), result);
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
    fn redirect_locations_resolve_against_the_previous_url() {
        let base = "https://a.example/x/y.json?q".parse().unwrap();
        let resolve = |location| redirect_target(&base, location).unwrap().to_string();
        assert_eq!("https://b.example/z", resolve("https://b.example/z"));
        assert_eq!("https://b.example/z", resolve("//b.example/z"));
        assert_eq!("https://a.example/z?r", resolve("/z?r#f"));
        assert_eq!("https://a.example/x/z", resolve("z"));
        assert_eq!("https://a.example/z", resolve("../../z"));
        assert_eq!("https://a.example/x/y.json?r", resolve("?r"));
        assert_eq!("https://a.example/x/y.json?q", resolve(""));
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
}
