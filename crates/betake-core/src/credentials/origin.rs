use std::fmt;

const HTTP_PORT: u16 = 80;
const HTTPS_PORT: u16 = 443;
const LOOPBACK_HOSTS: [&str; 3] = ["127.0.0.1", "localhost", "[::1]"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OriginScheme {
    Http,
    Https,
}

impl OriginScheme {
    const fn name(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
        }
    }

    const fn default_port(self) -> u16 {
        match self {
            Self::Http => HTTP_PORT,
            Self::Https => HTTPS_PORT,
        }
    }

    fn parse(text: &str) -> Option<Self> {
        if text.eq_ignore_ascii_case("https") {
            Some(Self::Https)
        } else if text.eq_ignore_ascii_case("http") {
            Some(Self::Http)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WebOrigin {
    scheme: OriginScheme,
    host: String,
    port: Option<u16>,
}

fn host_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_')
}

fn bracketed(host: &str) -> bool {
    host.strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .is_some_and(|inner| {
            !inner.is_empty()
                && inner.chars().all(|character| {
                    character.is_ascii_hexdigit() || matches!(character, ':' | '.')
                })
        })
}

fn split_port(authority: &str) -> Option<(&str, Option<u16>)> {
    if authority.starts_with('[') {
        let close = authority.find(']')?;
        let (host, rest) = authority.split_at(close + 1);
        return match rest.strip_prefix(':') {
            None if rest.is_empty() => Some((host, None)),
            None => None,
            Some("") => Some((host, None)),
            Some(port) => Some((host, Some(port.parse().ok()?))),
        };
    }
    match authority.rsplit_once(':') {
        None => Some((authority, None)),
        Some((host, "")) => Some((host, None)),
        Some((host, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) => {
            Some((host, Some(port.parse().ok()?)))
        }
        Some(_) => None,
    }
}

impl WebOrigin {
    pub fn of_url(url: &str) -> Option<Self> {
        let (scheme, rest) = url.split_once("://")?;
        let scheme = OriginScheme::parse(scheme)?;
        let end = rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len());
        let authority = rest.get(..end)?;
        let authority = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        let (host, port) = split_port(authority)?;
        let host = host.to_ascii_lowercase();
        let plain = !host.is_empty() && host.chars().all(host_character);
        if !plain && !bracketed(&host) {
            return None;
        }
        Some(Self {
            scheme,
            host,
            port: port.filter(|port| *port != scheme.default_port()),
        })
    }

    pub fn scheme(&self) -> OriginScheme {
        self.scheme
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> Option<u16> {
        self.port
    }

    pub fn is_loopback(&self) -> bool {
        LOOPBACK_HOSTS.contains(&self.host.as_str())
    }
}

impl fmt::Display for WebOrigin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}://{}", self.scheme.name(), self.host)?;
        match self.port {
            Some(port) => write!(formatter, ":{port}"),
            None => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OriginPolicy {
    pub allow_loopback_http: bool,
}

impl OriginPolicy {
    pub fn admits(self, origin: &WebOrigin) -> bool {
        match origin.scheme {
            OriginScheme::Https => true,
            OriginScheme::Http => self.allow_loopback_http && origin.is_loopback(),
        }
    }

    pub fn admitted(self, url: &str) -> Option<WebOrigin> {
        WebOrigin::of_url(url).filter(|origin| self.admits(origin))
    }
}

#[cfg(test)]
mod tests {
    use super::{OriginPolicy, WebOrigin};

    fn shown(url: &str) -> Option<String> {
        WebOrigin::of_url(url).map(|origin| origin.to_string())
    }

    #[test]
    fn an_origin_keeps_scheme_host_and_a_port_other_than_the_default() {
        assert_eq!(
            Some("https://example.com".to_owned()),
            shown("https://User:pw@Example.COM:443/sign-in?next=/#top")
        );
        assert_eq!(
            Some("https://example.com:8443".to_owned()),
            shown("HTTPS://example.com:8443")
        );
        assert_eq!(
            Some("http://127.0.0.1:9000".to_owned()),
            shown("http://127.0.0.1:9000/login")
        );
        assert_eq!(
            Some("https://[::1]:7000".to_owned()),
            shown("https://[::1]:7000/")
        );
        assert_eq!(
            Some("https://example.com".to_owned()),
            shown("https://example.com:")
        );
    }

    #[test]
    fn an_opaque_or_malformed_url_has_no_origin() {
        for url in [
            "about:blank",
            "about:srcdoc",
            "data:text/html,hi",
            "blob:https://example.com/1",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "https://",
            "https://exa mple.com/",
            "https://example.com:99999/",
            "https://example.com:8x/",
            "ftp://example.com/",
        ] {
            assert_eq!(None, shown(url), "{url}");
        }
    }

    #[test]
    fn loopback_http_is_admitted_only_when_the_policy_allows_it() {
        let strict = OriginPolicy::default();
        let loose = OriginPolicy {
            allow_loopback_http: true,
        };
        assert!(strict.admitted("https://example.com/").is_some());
        assert!(strict.admitted("http://127.0.0.1:8080/").is_none());
        assert!(loose.admitted("http://127.0.0.1:8080/").is_some());
        assert!(loose.admitted("http://localhost:3000/").is_some());
        assert!(loose.admitted("http://example.com/").is_none());
    }
}
