use std::net::{Ipv4Addr, SocketAddrV4};
use std::num::NonZeroU16;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathRefused {
    #[error("the sandbox path {path:?} is not UTF-8")]
    NotUtf8 { path: String },
    #[error("the sandbox path {path:?} is not absolute")]
    NotAbsolute { path: String },
    #[error("the sandbox path {path:?} is the root directory")]
    Root { path: String },
    #[error("the sandbox path {path:?} has an empty, . or .. component")]
    NotNormal { path: String },
    #[error("the sandbox path {path:?} holds {character:?}, which a profile cannot quote")]
    Unquotable { path: String, character: char },
    #[error("the sandbox path {path:?} cannot be resolved: {reason}")]
    Unresolved { path: String, reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SandboxPath(String);

impl SandboxPath {
    fn lexical(path: impl AsRef<Path>) -> Result<Self, PathRefused> {
        let path = path.as_ref();
        let Some(text) = path.to_str() else {
            return Err(PathRefused::NotUtf8 {
                path: path.to_string_lossy().into_owned(),
            });
        };
        let path = text.to_owned();
        let Some(below_root) = text.strip_prefix('/') else {
            return Err(PathRefused::NotAbsolute { path });
        };
        if below_root.is_empty() {
            return Err(PathRefused::Root { path });
        }
        if below_root
            .split('/')
            .any(|component| matches!(component, "" | "." | ".."))
        {
            return Err(PathRefused::NotNormal { path });
        }
        if let Some(character) = text
            .chars()
            .find(|character| matches!(character, '"' | '\\') || character.is_control())
        {
            return Err(PathRefused::Unquotable { path, character });
        }
        Ok(Self(path))
    }

    pub fn resolve(path: impl AsRef<Path>) -> Result<Self, PathRefused> {
        let path = path.as_ref();
        let resolved = path
            .canonicalize()
            .map_err(|error| PathRefused::Unresolved {
                path: path.to_string_lossy().into_owned(),
                reason: error.to_string(),
            })?;
        Self::lexical(resolved)
    }

    #[cfg(test)]
    pub(super) fn unresolved(path: &str) -> Result<Self, PathRefused> {
        Self::lexical(path)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProxyRefused {
    #[error("the lab proxy listens on {address}, not on 127.0.0.1")]
    NotLoopback { address: SocketAddrV4 },
    #[error("the lab proxy has no port")]
    NoPort,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LoopbackProxy(NonZeroU16);

impl LoopbackProxy {
    pub fn at(address: SocketAddrV4) -> Result<Self, ProxyRefused> {
        if *address.ip() != Ipv4Addr::LOCALHOST {
            return Err(ProxyRefused::NotLoopback { address });
        }
        NonZeroU16::new(address.port())
            .map(Self)
            .ok_or(ProxyRefused::NoPort)
    }

    pub fn port(self) -> NonZeroU16 {
        self.0
    }

    pub fn address(self) -> SocketAddrV4 {
        SocketAddrV4::new(Ipv4Addr::LOCALHOST, self.0.get())
    }
}

const REVIEWED_SERVICES: [&str; 2] = [
    "com.apple.coreservices.launchservicesd",
    "com.apple.windowserver.active",
];

const REVIEWED_MACH_PREFIXES: [&str; 1] =
    ["com.google.chrome.for.testing.MachPortRendezvousServer."];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ServiceRefused {
    #[error("the service {name:?} is not on the lab sandbox's reviewed list")]
    NotReviewed { name: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MachService(&'static str);

impl MachService {
    pub fn reviewed(name: &str) -> Result<Self, ServiceRefused> {
        REVIEWED_SERVICES
            .iter()
            .copied()
            .find(|reviewed| *reviewed == name)
            .map(Self)
            .ok_or_else(|| ServiceRefused::NotReviewed {
                name: name.to_owned(),
            })
    }

    pub fn chrome() -> Vec<Self> {
        REVIEWED_SERVICES.into_iter().map(Self).collect()
    }

    #[cfg(test)]
    pub(super) fn unreviewed(name: &'static str) -> Self {
        Self(name)
    }

    pub fn as_str(&self) -> &str {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MachPrefix(&'static str);

impl MachPrefix {
    pub fn reviewed(name: &str) -> Result<Self, ServiceRefused> {
        REVIEWED_MACH_PREFIXES
            .iter()
            .copied()
            .find(|reviewed| *reviewed == name)
            .map(Self)
            .ok_or_else(|| ServiceRefused::NotReviewed {
                name: name.to_owned(),
            })
    }

    pub fn chrome() -> Vec<Self> {
        REVIEWED_MACH_PREFIXES.into_iter().map(Self).collect()
    }

    pub fn as_str(&self) -> &str {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::net::{Ipv4Addr, SocketAddrV4};
    use std::os::unix::ffi::OsStrExt;
    use std::path::PathBuf;

    use super::{
        LoopbackProxy, MachPrefix, MachService, PathRefused, ProxyRefused, REVIEWED_MACH_PREFIXES,
        REVIEWED_SERVICES, SandboxPath, ServiceRefused,
    };

    #[test]
    fn a_path_that_could_end_its_quotes_in_the_profile_is_refused() {
        let escape = "/scratch\") (allow network*) (allow file-read* (subpath \"/Users";
        assert_eq!(
            SandboxPath::lexical(escape),
            Err(PathRefused::Unquotable {
                path: escape.to_owned(),
                character: '"',
            })
        );
        for (path, character) in [("/scratch\\", '\\'), ("/scratch\n", '\n'), ("/a\0b", '\0')] {
            assert_eq!(
                SandboxPath::lexical(path),
                Err(PathRefused::Unquotable {
                    path: path.to_owned(),
                    character,
                })
            );
        }
    }

    #[test]
    fn only_a_normal_absolute_path_below_the_root_is_a_sandbox_path() {
        assert_eq!(
            SandboxPath::lexical("/private/var/scratch").map(|path| path.as_str().to_owned()),
            Ok("/private/var/scratch".to_owned())
        );
        let path = |text: &str| text.to_owned();
        assert_eq!(
            SandboxPath::lexical("scratch"),
            Err(PathRefused::NotAbsolute {
                path: path("scratch")
            })
        );
        assert_eq!(
            SandboxPath::lexical("/"),
            Err(PathRefused::Root { path: path("/") })
        );
        for text in ["/scratch/", "/a//b", "/a/./b", "/a/../b", "//"] {
            assert_eq!(
                SandboxPath::lexical(text),
                Err(PathRefused::NotNormal { path: path(text) })
            );
        }
        assert_eq!(
            SandboxPath::lexical(OsStr::from_bytes(b"/scratch/\xff")),
            Err(PathRefused::NotUtf8 {
                path: path("/scratch/\u{fffd}")
            })
        );
    }

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_resolved_path_names_the_target_of_its_links() {
        let base = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("betake-sandbox-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let scratch = Scratch(base.clone());
        std::fs::create_dir_all(base.join("target")).unwrap();
        std::fs::create_dir_all(base.join("quote\"d")).unwrap();
        std::os::unix::fs::symlink(base.join("target"), base.join("link")).unwrap();
        std::os::unix::fs::symlink(base.join("quote\"d"), base.join("plain")).unwrap();
        let resolved = SandboxPath::resolve(base.join("link").join(".").join("..").join("link"));
        let missing = SandboxPath::resolve(base.join("missing"));
        let unquotable = SandboxPath::resolve(base.join("plain"));
        drop(scratch);
        assert_eq!(
            resolved.map(|path| path.as_str().to_owned()),
            Ok(base.join("target").display().to_string())
        );
        assert!(matches!(missing, Err(PathRefused::Unresolved { .. })));
        assert_eq!(
            unquotable,
            Err(PathRefused::Unquotable {
                path: base.join("quote\"d").display().to_string(),
                character: '"',
            })
        );
    }

    #[test]
    fn the_proxy_address_handed_to_an_engine_is_127_0_0_1() {
        let proxy = LoopbackProxy::at(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 49152)).unwrap();
        assert_eq!(proxy.address().to_string(), "127.0.0.1:49152");
        let elsewhere = SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 83), 49152);
        assert_eq!(
            LoopbackProxy::at(elsewhere),
            Err(ProxyRefused::NotLoopback { address: elsewhere })
        );
        assert_eq!(
            LoopbackProxy::at(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 49152)).ok(),
            None
        );
        assert_eq!(
            LoopbackProxy::at(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
            Err(ProxyRefused::NoPort)
        );
    }

    const SERVICES_THAT_CARRY_TRAFFIC: [&str; 11] = [
        "com.apple.dnssd.",
        "com.apple.mDNSResponder",
        "com.apple.nsurlsessiond",
        "com.apple.networkd",
        "com.apple.SystemConfiguration.",
        "com.apple.trustd",
        "com.apple.ocspd",
        "com.apple.lsd.",
        "com.apple.coreservices.appleevents",
        "com.apple.pasteboard.",
        "com.apple.tccd.",
    ];

    #[test]
    fn chrome_services_and_rendezvous_prefix_are_reviewed() {
        assert_eq!(
            MachService::chrome()
                .iter()
                .map(MachService::as_str)
                .collect::<Vec<_>>(),
            vec![
                "com.apple.coreservices.launchservicesd",
                "com.apple.windowserver.active",
            ]
        );
        for service in MachService::chrome() {
            assert_eq!(MachService::reviewed(service.as_str()), Ok(service));
        }
        assert_eq!(
            MachPrefix::chrome()
                .iter()
                .map(MachPrefix::as_str)
                .collect::<Vec<_>>(),
            vec!["com.google.chrome.for.testing.MachPortRendezvousServer."]
        );
        for prefix in MachPrefix::chrome() {
            assert_eq!(MachPrefix::reviewed(prefix.as_str()), Ok(prefix));
        }
    }

    #[test]
    fn a_reviewed_service_is_quotable_and_carries_no_traffic() {
        for name in REVIEWED_SERVICES
            .iter()
            .copied()
            .chain(REVIEWED_MACH_PREFIXES.iter().copied())
        {
            assert!(
                !name.is_empty()
                    && name.chars().all(|character| {
                        character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_')
                    }),
                "{name}"
            );
            assert!(
                !SERVICES_THAT_CARRY_TRAFFIC
                    .iter()
                    .any(|family| name.starts_with(family)),
                "{name}"
            );
        }
        for prefix in REVIEWED_MACH_PREFIXES {
            assert!(prefix.ends_with('.'), "{prefix}");
        }
    }

    #[test]
    fn a_service_off_the_reviewed_list_is_refused() {
        for name in [
            "com.apple.fonts",
            "com.example.relay",
            "com.apple.dnssd.service",
            "com.apple.mDNSResponder",
            "com.apple.networkd_privileged",
            "com.apple.SystemConfiguration.configd",
            "com.apple.lsd.openurl",
            "com.apple.tccd.system",
            "",
            "com.apple.fonts\") (allow network*",
        ] {
            assert_eq!(
                MachService::reviewed(name),
                Err(ServiceRefused::NotReviewed {
                    name: name.to_owned()
                })
            );
        }
        for name in [
            "com.apple.",
            "com.google.chrome.for.testing.",
            "com.google.chrome.for.testing.MachPortRendezvousServer",
            "",
        ] {
            assert_eq!(
                MachPrefix::reviewed(name),
                Err(ServiceRefused::NotReviewed {
                    name: name.to_owned()
                })
            );
        }
    }
}
