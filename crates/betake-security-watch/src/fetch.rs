use std::ffi::{OsStr, OsString};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ureq::config::AutoHeaderValue;
use ureq::tls::{Certificate, PemItem, RootCerts, TlsConfig, TlsProvider, parse_pem};
use ureq::{Agent, Proxy};

use crate::proxy::{ProxySettings, SystemProxies, environment_proxies};

pub const USER_AGENT: &str = "betake";
const ACCEPT_ENCODING: &str = "identity";
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);
pub const MAX_RESPONSE_BYTES: usize = 4 << 20;
const MAX_REDIRECTS: u32 = 10;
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

fn host_of(url: &str) -> &str {
    let rest = url.strip_prefix("https://").unwrap_or(url);
    rest.split(['/', '?', '#']).next().unwrap_or(rest)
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
        .max_redirects(MAX_REDIRECTS)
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

impl Fetch for PublicFetch {
    fn fetch(&mut self, url: &str) -> Result<Vec<u8>, FetchError> {
        let refused = FetchError { status: None };
        if !url.starts_with("https://") || !url.is_ascii() {
            return Err(refused);
        }
        let host = host_of(url);
        let direct = match &self.proxies {
            ProxySettings::Environment { no_proxy, .. } => no_proxy
                .as_deref()
                .is_some_and(|no_proxy| bypasses_proxy(host, no_proxy)),
            ProxySettings::System(system) => system.bypasses(host),
        };
        let agent = if direct {
            &self.no_proxy_agent
        } else {
            self.agent.as_ref().ok_or(refused)?
        };
        let response = agent.get(url).call().map_err(|_| refused)?;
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
    use super::{Environment, Fetch, PublicFetch, bypasses_proxy, hashed_name};
    use crate::proxy::{ProxySettings, SystemProxies};
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    use rustls::{ServerConfig, ServerConnection, StreamOwned};
    use std::ffi::{OsStr, OsString};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::thread;

    fn tls_fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/security-watch/tls")
            .join(name)
    }

    fn serve_once(listener: TcpListener) -> String {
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
        let (socket, _) = listener.accept().unwrap();
        let connection = ServerConnection::new(Arc::new(config)).unwrap();
        let mut stream = StreamOwned::new(connection, socket);
        let mut head = Vec::new();
        let mut byte = [0_u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .unwrap();
        stream.flush().unwrap();
        stream.conn.send_close_notify();
        stream.flush().unwrap();
        String::from_utf8(head).unwrap()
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
