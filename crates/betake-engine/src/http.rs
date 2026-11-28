use std::io::Read;
use std::time::Duration;

use betake_security_watch::fetch::{Environment, tls_config};
use betake_security_watch::proxy::SystemProxies;
use ureq::{Agent, Proxy};

const TIMEOUT: Duration = Duration::from_secs(60);
const MAX_REDIRECTS: usize = 10;
const REDIRECT_STATUSES: [u16; 5] = [301, 302, 303, 307, 308];
const USER_AGENT: &str = "betake";

#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    #[error("{from} redirects to {to}, which is not HTTPS")]
    NotHttps { from: String, to: String },
    #[error("{url} redirects more than {MAX_REDIRECTS} times")]
    TooManyRedirects { url: String },
    #[error("{url} answered HTTP {status}")]
    Status { url: String, status: u16 },
    #[error("{url}: {message}")]
    Transport { url: String, message: String },
    #[error("{url}: {error}")]
    Read { url: String, error: std::io::Error },
}

pub struct Reply {
    pub status: u16,
    pub location: Option<String>,
    pub body: Box<dyn Read>,
}

pub trait Transport {
    fn get(&mut self, url: &str) -> Result<Reply, HttpError>;
}

pub struct Web {
    agent: Agent,
}

impl Web {
    pub fn from_environment() -> Self {
        let environment = Environment::from_variables(std::env::vars_os(), SystemProxies::read);
        let proxy = environment
            .proxies
            .https()
            .and_then(|proxy| Proxy::new(proxy).ok());
        let config = Agent::config_builder()
            .tls_config(tls_config(&environment))
            .proxy(proxy)
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .user_agent(USER_AGENT)
            .timeout_resolve(Some(TIMEOUT))
            .timeout_connect(Some(TIMEOUT))
            .timeout_per_read(Some(TIMEOUT))
            .timeout_per_write(Some(TIMEOUT))
            .build();
        Self {
            agent: Agent::new_with_config(config),
        }
    }
}

impl Transport for Web {
    fn get(&mut self, url: &str) -> Result<Reply, HttpError> {
        let response = self
            .agent
            .get(url)
            .call()
            .map_err(|error| HttpError::Transport {
                url: url.to_owned(),
                message: error.to_string(),
            })?;
        let status = response.status().as_u16();
        let location = response
            .headers()
            .get("location")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let body = response
            .into_body()
            .into_with_config()
            .limit(u64::MAX)
            .reader();
        Ok(Reply {
            status,
            location,
            body: Box::new(body),
        })
    }
}

pub struct Opened {
    pub url: String,
    pub status: u16,
    pub body: Box<dyn Read>,
}

impl Opened {
    pub fn ok(self) -> Result<Box<dyn Read>, HttpError> {
        if (200..300).contains(&self.status) {
            return Ok(self.body);
        }
        Err(HttpError::Status {
            url: self.url,
            status: self.status,
        })
    }

    pub fn bytes(self) -> Result<Vec<u8>, HttpError> {
        let url = self.url.clone();
        let mut body = self.ok()?;
        let mut bytes = Vec::new();
        body.read_to_end(&mut bytes)
            .map_err(|error| HttpError::Read { url, error })?;
        Ok(bytes)
    }
}

pub fn open(transport: &mut dyn Transport, url: &str) -> Result<Opened, HttpError> {
    let mut current = url.to_owned();
    if !current.starts_with("https://") {
        return Err(HttpError::Transport {
            url: current,
            message: "not an HTTPS URL".to_owned(),
        });
    }
    for _ in 0..=MAX_REDIRECTS {
        let reply = transport.get(&current)?;
        let target = REDIRECT_STATUSES
            .contains(&reply.status)
            .then_some(reply.location)
            .flatten();
        let Some(location) = target else {
            return Ok(Opened {
                url: current,
                status: reply.status,
                body: reply.body,
            });
        };
        let next = join(&current, &location);
        if !next.starts_with("https://") {
            return Err(HttpError::NotHttps {
                from: current,
                to: next,
            });
        }
        current = next;
    }
    Err(HttpError::TooManyRedirects {
        url: url.to_owned(),
    })
}

fn has_scheme(location: &str) -> bool {
    location.split_once(':').is_some_and(|(scheme, _)| {
        scheme
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || "+-.".contains(character))
    })
}

fn join(base: &str, location: &str) -> String {
    if has_scheme(location) {
        return location.to_owned();
    }
    let (scheme, rest) = base.split_once("://").unwrap_or(("https", base));
    if let Some(network) = location.strip_prefix("//") {
        return format!("{scheme}://{network}");
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if location.starts_with('/') {
        return format!("{scheme}://{authority}{location}");
    }
    let path = rest
        .strip_prefix(authority)
        .unwrap_or_default()
        .split(['?', '#'])
        .next()
        .unwrap_or_default();
    let directory = path.rsplit_once('/').map_or("", |(directory, _)| directory);
    format!("{scheme}://{authority}{directory}/{location}")
}

#[cfg(test)]
pub mod fake {
    use std::collections::BTreeMap;

    use super::{HttpError, Reply, Transport};

    #[derive(Default)]
    pub struct Served {
        pub redirects: BTreeMap<String, String>,
        pub bodies: BTreeMap<String, Vec<u8>>,
        pub requested: Vec<String>,
    }

    impl Transport for Served {
        fn get(&mut self, url: &str) -> Result<Reply, HttpError> {
            self.requested.push(url.to_owned());
            if let Some(location) = self.redirects.get(url) {
                return Ok(Reply {
                    status: 302,
                    location: Some(location.clone()),
                    body: Box::new(std::io::empty()),
                });
            }
            let (status, body) = match self.bodies.get(url) {
                Some(body) => (200, body.clone()),
                None => (404, Vec::new()),
            };
            Ok(Reply {
                status,
                location: None,
                body: Box::new(std::io::Cursor::new(body)),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::Served;
    use super::{HttpError, join, open};

    #[test]
    fn relative_locations_resolve_against_the_request() {
        let base = "https://a.test/dir/file.zip?x=1";
        assert_eq!("https://b.test/y", join(base, "https://b.test/y"));
        assert_eq!("ftp://b.test/y", join(base, "ftp://b.test/y"));
        assert_eq!("https://c.test/z", join(base, "//c.test/z"));
        assert_eq!("https://a.test/root", join(base, "/root"));
        assert_eq!("https://a.test/dir/other", join(base, "other"));
    }

    #[test]
    fn https_redirects_are_followed() {
        let mut served = Served::default();
        served
            .redirects
            .insert("https://a.test/x".to_owned(), "/y".to_owned());
        served
            .bodies
            .insert("https://a.test/y".to_owned(), b"body".to_vec());

        let bytes = open(&mut served, "https://a.test/x")
            .unwrap()
            .bytes()
            .unwrap();

        assert_eq!(b"body".to_vec(), bytes);
    }

    #[test]
    fn a_redirect_that_leaves_https_is_refused() {
        let mut served = Served::default();
        served
            .redirects
            .insert("https://a.test/x".to_owned(), "http://a.test/y".to_owned());

        let error = open(&mut served, "https://a.test/x").err().unwrap();

        assert_eq!(
            "https://a.test/x redirects to http://a.test/y, which is not HTTPS",
            error.to_string()
        );
    }

    #[test]
    fn a_missing_document_names_its_status() {
        let mut served = Served::default();

        let error = open(&mut served, "https://a.test/x")
            .unwrap()
            .bytes()
            .err()
            .unwrap();

        assert!(matches!(error, HttpError::Status { status: 404, .. }));
    }
}
