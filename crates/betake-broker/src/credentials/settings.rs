use std::ffi::OsString;
use std::path::{Path, PathBuf};

use betake_core::credentials::OriginPolicy;

pub const VAULT_SOCKET: &str = "BETAKE_VAULT_SOCKET";
pub const ALLOW_LOOPBACK_HTTP: &str = "BETAKE_VAULT_ALLOW_LOOPBACK_HTTP";
pub const COOKIE_DOMAINS: &str = "BETAKE_COOKIE_BROKER_DOMAINS";
pub const COOKIE_SOCKET: &str = "BETAKE_COOKIE_SOCKET";
pub const LATCH_BROWSER_SOCKET: &str = "LATCH_BROWSER_SOCKET";

const LATCH_SOCKET: &str = "browser.sock";
const LATCH_DIRECTORY: &str = "latch";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultSettings {
    pub socket: Option<PathBuf>,
    pub policy: OriginPolicy,
    pub cookie_domains: Vec<String>,
    pub cookie_socket: Option<PathBuf>,
}

fn default_socket(variable: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        variable("HOME")
            .filter(|home| !home.is_empty())
            .map(|home| {
                PathBuf::from(home)
                    .join("Library")
                    .join("Caches")
                    .join(LATCH_DIRECTORY)
                    .join(LATCH_SOCKET)
            })
    } else {
        variable("XDG_RUNTIME_DIR")
            .filter(|runtime| !runtime.is_empty())
            .map(|runtime| {
                PathBuf::from(runtime)
                    .join(LATCH_DIRECTORY)
                    .join(LATCH_SOCKET)
            })
    }
}

fn cookie_domain(listed: &str) -> Option<String> {
    let domain = listed.trim().trim_start_matches('.').to_ascii_lowercase();
    let plain = !domain.is_empty()
        && domain
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'));
    plain.then_some(domain)
}

impl VaultSettings {
    pub fn absent() -> Self {
        Self {
            socket: None,
            policy: OriginPolicy::default(),
            cookie_domains: Vec::new(),
            cookie_socket: None,
        }
    }

    pub fn read(variable: impl Fn(&str) -> Option<OsString>) -> Self {
        let filled = |name: &str| variable(name).filter(|value| !value.is_empty());
        let text = |name: &str| filled(name).and_then(|value| value.into_string().ok());
        let socket = filled(VAULT_SOCKET)
            .or_else(|| filled(LATCH_BROWSER_SOCKET))
            .map(PathBuf::from)
            .or_else(|| default_socket(&variable));
        let cookie_domains = text(COOKIE_DOMAINS)
            .map(|listed| listed.split(',').filter_map(cookie_domain).collect())
            .unwrap_or_default();
        Self {
            socket,
            policy: OriginPolicy {
                allow_loopback_http: text(ALLOW_LOOPBACK_HTTP).as_deref() == Some("1"),
            },
            cookie_domains,
            cookie_socket: filled(COOKIE_SOCKET).map(PathBuf::from),
        }
    }

    pub fn cookie_listener(&self) -> Option<&Path> {
        self.cookie_socket
            .as_deref()
            .filter(|_| !self.cookie_domains.is_empty())
    }

    pub fn cookie_domain_allowed(&self, domain: &str) -> bool {
        cookie_domain(domain).is_some_and(|domain| {
            self.cookie_domains.iter().any(|allowed| {
                domain == *allowed
                    || domain
                        .strip_suffix(allowed.as_str())
                        .is_some_and(|prefix| prefix.ends_with('.'))
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    use super::VaultSettings;

    fn read(pairs: &[(&str, &str)]) -> VaultSettings {
        let variables: HashMap<String, OsString> = pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), OsString::from(value)))
            .collect();
        VaultSettings::read(|name| variables.get(name).cloned())
    }

    fn platform_socket() -> PathBuf {
        PathBuf::from(if cfg!(target_os = "macos") {
            "/Users/u/Library/Caches/latch/browser.sock"
        } else {
            "/run/user/1/latch/browser.sock"
        })
    }

    const PLATFORM: [(&str, &str); 2] = [("HOME", "/Users/u"), ("XDG_RUNTIME_DIR", "/run/user/1")];

    #[test]
    fn the_betake_socket_wins_over_latchs_and_the_platform() {
        let set = read(&[
            ("BETAKE_VAULT_SOCKET", "/run/vault.sock"),
            ("LATCH_BROWSER_SOCKET", "/run/latch/browser.sock"),
            PLATFORM[0],
            PLATFORM[1],
        ]);
        assert_eq!(Some(PathBuf::from("/run/vault.sock")), set.socket);
    }

    #[test]
    fn latchs_socket_serves_when_the_betake_socket_is_unset_or_empty() {
        let expected = Some(PathBuf::from("/run/latch/browser.sock"));
        let unset = read(&[
            ("LATCH_BROWSER_SOCKET", "/run/latch/browser.sock"),
            PLATFORM[0],
            PLATFORM[1],
        ]);
        assert_eq!(expected, unset.socket);
        let empty = read(&[
            ("BETAKE_VAULT_SOCKET", ""),
            ("LATCH_BROWSER_SOCKET", "/run/latch/browser.sock"),
            PLATFORM[0],
            PLATFORM[1],
        ]);
        assert_eq!(expected, empty.socket);
    }

    #[test]
    fn the_platform_socket_is_latchs_browser_socket() {
        assert_eq!(Some(platform_socket()), read(&PLATFORM).socket);
        let empty = read(&[
            ("BETAKE_VAULT_SOCKET", ""),
            ("LATCH_BROWSER_SOCKET", ""),
            PLATFORM[0],
            PLATFORM[1],
        ]);
        assert_eq!(Some(platform_socket()), empty.socket);
        assert_eq!(None, read(&[]).socket);
    }

    #[test]
    fn loopback_http_needs_exactly_one() {
        assert!(
            read(&[("BETAKE_VAULT_ALLOW_LOOPBACK_HTTP", "1")])
                .policy
                .allow_loopback_http
        );
        assert!(
            !read(&[("BETAKE_VAULT_ALLOW_LOOPBACK_HTTP", "true")])
                .policy
                .allow_loopback_http
        );
    }

    #[test]
    fn cookie_domains_admit_themselves_and_their_subdomains_only() {
        let set = read(&[(
            "BETAKE_COOKIE_BROKER_DOMAINS",
            " .Example.com, bad domain ,b.test",
        )]);
        assert_eq!(
            vec!["example.com".to_owned(), "b.test".to_owned()],
            set.cookie_domains
        );
        assert_eq!(None, set.cookie_listener());
        assert!(set.cookie_domain_allowed("example.com"));
        assert!(set.cookie_domain_allowed("api.example.com"));
        assert!(!set.cookie_domain_allowed("evilexample.com"));
        assert!(!set.cookie_domain_allowed("example.org"));
        assert_eq!(
            None,
            read(&[("BETAKE_COOKIE_SOCKET", "/run/c.sock")]).cookie_listener()
        );
        assert_eq!(
            Some(Path::new("/run/c.sock")),
            read(&[
                ("BETAKE_COOKIE_SOCKET", "/run/c.sock"),
                ("BETAKE_COOKIE_BROKER_DOMAINS", "example.com"),
            ])
            .cookie_listener()
        );
    }
}
