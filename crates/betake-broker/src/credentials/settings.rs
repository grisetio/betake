use std::ffi::OsString;
use std::path::{Path, PathBuf};

use betake_core::credentials::OriginPolicy;

pub const VAULT_SOCKET: &str = "BETAKE_VAULT_SOCKET";
pub const ALLOW_LOOPBACK_HTTP: &str = "BETAKE_VAULT_ALLOW_LOOPBACK_HTTP";
pub const AUTOSUBMIT_MS: &str = "BETAKE_VAULT_AUTOSUBMIT_MS";
pub const FORMS: &str = "BETAKE_VAULT_FORMS";
pub const COOKIE_DOMAINS: &str = "BETAKE_COOKIE_BROKER_DOMAINS";
pub const COOKIE_SOCKET: &str = "BETAKE_COOKIE_SOCKET";

const DEFAULT_AUTOSUBMIT_MS: u64 = 10_000;
const LONGEST_AUTOSUBMIT_MS: u64 = 120_000;
const FORMS_NAME: &str = "forms.v1.json";
const LATCH_SOCKET: &str = "betake.sock";
const LATCH_DIRECTORY: &str = "latch";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultSettings {
    pub socket: Option<PathBuf>,
    pub policy: OriginPolicy,
    pub autosubmit_ms: u64,
    pub forms: Option<PathBuf>,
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
            autosubmit_ms: DEFAULT_AUTOSUBMIT_MS,
            forms: None,
            cookie_domains: Vec::new(),
            cookie_socket: None,
        }
    }

    pub fn read(variable: impl Fn(&str) -> Option<OsString>, data_dir: &Path) -> Self {
        let filled = |name: &str| variable(name).filter(|value| !value.is_empty());
        let text = |name: &str| filled(name).and_then(|value| value.into_string().ok());
        let socket = filled(VAULT_SOCKET)
            .map(PathBuf::from)
            .or_else(|| default_socket(&variable));
        let autosubmit_ms = text(AUTOSUBMIT_MS)
            .and_then(|value| value.trim().parse::<u64>().ok())
            .filter(|value| *value > 0)
            .map_or(DEFAULT_AUTOSUBMIT_MS, |value| {
                value.min(LONGEST_AUTOSUBMIT_MS)
            });
        let cookie_domains = text(COOKIE_DOMAINS)
            .map(|listed| listed.split(',').filter_map(cookie_domain).collect())
            .unwrap_or_default();
        Self {
            socket,
            policy: OriginPolicy {
                allow_loopback_http: text(ALLOW_LOOPBACK_HTTP).as_deref() == Some("1"),
            },
            autosubmit_ms,
            forms: Some(filled(FORMS).map_or_else(|| data_dir.join(FORMS_NAME), PathBuf::from)),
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
        VaultSettings::read(|name| variables.get(name).cloned(), Path::new("/data"))
    }

    #[test]
    fn the_socket_and_forms_follow_their_variables_and_otherwise_the_platform() {
        let set = read(&[
            ("BETAKE_VAULT_SOCKET", "/run/vault.sock"),
            ("BETAKE_VAULT_FORMS", "/etc/forms.json"),
        ]);
        assert_eq!(Some(PathBuf::from("/run/vault.sock")), set.socket);
        assert_eq!(Some(PathBuf::from("/etc/forms.json")), set.forms);
        let defaulted = read(&[("HOME", "/Users/u"), ("XDG_RUNTIME_DIR", "/run/user/1")]);
        let expected = if cfg!(target_os = "macos") {
            "/Users/u/Library/Caches/latch/betake.sock"
        } else {
            "/run/user/1/latch/betake.sock"
        };
        assert_eq!(Some(PathBuf::from(expected)), defaulted.socket);
        assert_eq!(Some(PathBuf::from("/data/forms.v1.json")), defaulted.forms);
        assert_eq!(None, read(&[]).socket);
    }

    #[test]
    fn loopback_http_needs_exactly_one_and_the_autosubmit_wait_is_bounded() {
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
        assert_eq!(10_000, read(&[]).autosubmit_ms);
        assert_eq!(
            250,
            read(&[("BETAKE_VAULT_AUTOSUBMIT_MS", "250")]).autosubmit_ms
        );
        assert_eq!(
            10_000,
            read(&[("BETAKE_VAULT_AUTOSUBMIT_MS", "0")]).autosubmit_ms
        );
        assert_eq!(
            120_000,
            read(&[("BETAKE_VAULT_AUTOSUBMIT_MS", "9999999")]).autosubmit_ms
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
