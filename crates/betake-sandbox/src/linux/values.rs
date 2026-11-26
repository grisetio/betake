use std::ffi::OsStr;
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};

const HOST_ROOTS: [&str; 14] = [
    "/run",
    "/var/run",
    "/var",
    "/proc",
    "/sys",
    "/dev",
    "/etc",
    "/nix/var",
    "/home",
    "/root",
    "/mnt",
    "/media",
    "/tmp/.X11-unix",
    "/tmp/.ICE-unix",
];
const HOST_ROOT_VARIABLES: [&str; 2] = ["HOME", "XDG_RUNTIME_DIR"];
const SHARED_ROOTS: [&str; 2] = ["/tmp", "/var/tmp"];
const SHARED_ROOT_VARIABLES: [&str; 1] = ["TMPDIR"];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathRefused {
    #[error("the sandbox path {path:?} is not absolute")]
    NotAbsolute { path: PathBuf },
    #[error("the sandbox path {path:?} is the root directory")]
    Root { path: PathBuf },
    #[error("the sandbox path {path:?} has an empty, . or .. component")]
    NotNormal { path: PathBuf },
    #[error("the sandbox path {path:?} does not resolve: {reason}")]
    Unresolved { path: PathBuf, reason: String },
    #[error(
        "the sandbox path {path:?} resolves to {resolved:?}, which overlaps {root:?}, where the host keeps sockets, devices or users' files"
    )]
    HostDirectory {
        path: PathBuf,
        resolved: PathBuf,
        root: PathBuf,
    },
    #[error("the read-only sandbox path {path:?} is not a file or directory")]
    NotAFileOrDirectory { path: PathBuf },
    #[error("the scratch directory {path:?} is not a directory")]
    NotADirectory { path: PathBuf },
    #[error("the scratch directory {path:?} is not empty")]
    ScratchNotEmpty { path: PathBuf },
    #[error("the proxy socket {path:?} is not a Unix socket")]
    NotASocket { path: PathBuf },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SandboxPath(PathBuf);

impl SandboxPath {
    pub fn new(path: impl AsRef<Path>) -> Result<Self, PathRefused> {
        let path = path.as_ref().to_path_buf();
        let bytes = path.as_os_str().as_encoded_bytes();
        let Some(below_root) = bytes.strip_prefix(b"/") else {
            return Err(PathRefused::NotAbsolute { path });
        };
        if below_root.is_empty() {
            return Err(PathRefused::Root { path });
        }
        if below_root
            .split(|byte| *byte == b'/')
            .any(|component| matches!(component, b"" | b"." | b".."))
        {
            return Err(PathRefused::NotNormal { path });
        }
        Ok(Self(path))
    }

    pub fn as_path(&self) -> &Path {
        &self.0
    }

    pub(super) fn as_os_str(&self) -> &OsStr {
        self.0.as_os_str()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostRoots {
    host: Vec<PathBuf>,
    shared: Vec<PathBuf>,
}

fn with_resolved(roots: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    roots
        .into_iter()
        .filter(|root| root.is_absolute())
        .flat_map(|root| {
            let resolved = root.canonicalize().ok();
            std::iter::once(root).chain(resolved)
        })
        .collect()
}

fn named(fixed: &[&str], variables: &[&str]) -> Vec<PathBuf> {
    fixed
        .iter()
        .map(PathBuf::from)
        .chain(
            variables
                .iter()
                .filter_map(std::env::var_os)
                .map(PathBuf::from),
        )
        .collect()
}

impl HostRoots {
    pub fn of_this_host() -> Self {
        Self::new(
            named(&HOST_ROOTS, &HOST_ROOT_VARIABLES),
            named(&SHARED_ROOTS, &SHARED_ROOT_VARIABLES),
        )
    }

    fn new(host: Vec<PathBuf>, shared: Vec<PathBuf>) -> Self {
        Self {
            host: with_resolved(host),
            shared: with_resolved(shared),
        }
    }

    fn overlapped_by(&self, resolved: &Path) -> Option<&Path> {
        let within_or_holding =
            |root: &&PathBuf| resolved.starts_with(root) || root.starts_with(resolved);
        let holding = |root: &&PathBuf| root.starts_with(resolved);
        self.host
            .iter()
            .find(within_or_holding)
            .or_else(|| self.shared.iter().find(holding))
            .map(PathBuf::as_path)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    ReadOnly,
    Scratch,
    Socket,
}

fn resolve(requested: &SandboxPath, role: Role, roots: &HostRoots) -> Result<PathBuf, PathRefused> {
    let path = || requested.0.clone();
    let unresolved = |error: std::io::Error| PathRefused::Unresolved {
        path: path(),
        reason: error.to_string(),
    };
    let resolved = requested.0.canonicalize().map_err(unresolved)?;
    if let Some(root) = roots.overlapped_by(&resolved) {
        return Err(PathRefused::HostDirectory {
            path: path(),
            resolved,
            root: root.to_path_buf(),
        });
    }
    let kind = resolved.symlink_metadata().map_err(unresolved)?.file_type();
    match role {
        Role::ReadOnly if !(kind.is_dir() || kind.is_file()) => {
            Err(PathRefused::NotAFileOrDirectory { path: path() })
        }
        Role::Scratch if !kind.is_dir() => Err(PathRefused::NotADirectory { path: path() }),
        Role::Scratch => match std::fs::read_dir(&resolved).map_err(unresolved)?.next() {
            Some(_) => Err(PathRefused::ScratchNotEmpty { path: path() }),
            None => Ok(resolved),
        },
        Role::Socket if !kind.is_socket() => Err(PathRefused::NotASocket { path: path() }),
        Role::ReadOnly | Role::Socket => Ok(resolved),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadOnlySource {
    outside: PathBuf,
    inside: PathBuf,
}

impl ReadOnlySource {
    pub fn resolve(path: impl AsRef<Path>, roots: &HostRoots) -> Result<Self, PathRefused> {
        let inside = SandboxPath::new(path)?;
        Ok(Self {
            outside: resolve(&inside, Role::ReadOnly, roots)?,
            inside: inside.0,
        })
    }

    #[cfg(test)]
    pub(super) fn unchecked(path: &str) -> Self {
        Self {
            outside: path.into(),
            inside: path.into(),
        }
    }

    pub fn outside(&self) -> &Path {
        &self.outside
    }

    pub fn inside(&self) -> &Path {
        &self.inside
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScratchDirectory(PathBuf);

impl ScratchDirectory {
    pub fn resolve(path: impl AsRef<Path>, roots: &HostRoots) -> Result<Self, PathRefused> {
        resolve(&SandboxPath::new(path)?, Role::Scratch, roots).map(Self)
    }

    #[cfg(test)]
    pub(super) fn unchecked(path: &str) -> Self {
        Self(path.into())
    }

    pub fn outside(&self) -> &Path {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxySocket(PathBuf);

impl ProxySocket {
    pub fn resolve(path: impl AsRef<Path>, roots: &HostRoots) -> Result<Self, PathRefused> {
        resolve(&SandboxPath::new(path)?, Role::Socket, roots).map(Self)
    }

    #[cfg(test)]
    pub(super) fn unchecked(path: &str) -> Self {
        Self(path.into())
    }

    pub fn outside(&self) -> &Path {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::{
        HostRoots, PathRefused, ProxySocket, ReadOnlySource, SandboxPath, ScratchDirectory,
    };

    static NAMES: AtomicUsize = AtomicUsize::new(0);

    struct Host {
        top: PathBuf,
        roots: HostRoots,
    }

    impl Host {
        fn new() -> Self {
            let top = std::env::temp_dir().canonicalize().unwrap().join(format!(
                "bs-{}-{}",
                std::process::id(),
                NAMES.fetch_add(1, Ordering::Relaxed)
            ));
            for directory in [
                "run/user/1000",
                "home/me/.ssh",
                "tmp/lab/store",
                "tmp/lab/scratch",
            ] {
                std::fs::create_dir_all(top.join(directory)).unwrap();
            }
            let roots = HostRoots::new(
                vec![top.join("run"), top.join("home"), top.join("var/run")],
                vec![top.join("tmp")],
            );
            symlink(top.join("run"), top.join("var-run")).unwrap();
            Self { top, roots }
        }

        fn at(&self, path: &str) -> PathBuf {
            self.top.join(path)
        }

        fn refused_root(&self, refusal: Result<impl std::fmt::Debug, PathRefused>) -> PathBuf {
            match refusal {
                Err(PathRefused::HostDirectory { root, .. }) => root,
                other => panic!("expected a host directory refusal, got {other:?}"),
            }
        }
    }

    impl Drop for Host {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.top).ok();
        }
    }

    fn refusal(path: &str) -> String {
        SandboxPath::new(path).unwrap_err().to_string()
    }

    #[test]
    fn a_path_is_absolute_and_spelled_without_detours() {
        let store = SandboxPath::new("/nix/store/chrome-for-testing").unwrap();
        assert_eq!(store.as_path(), Path::new("/nix/store/chrome-for-testing"));
        assert!(SandboxPath::new(OsStr::from_bytes(b"/nix/store/\xff")).is_ok());
        assert_eq!(
            refusal("store/chrome"),
            "the sandbox path \"store/chrome\" is not absolute"
        );
        assert_eq!(refusal("/"), "the sandbox path \"/\" is the root directory");
        for detour in [
            "/nix/store/",
            "/nix//store",
            "/nix/./store",
            "/nix/store/../var",
        ] {
            assert_eq!(
                SandboxPath::new(detour),
                Err(PathRefused::NotNormal {
                    path: detour.into()
                })
            );
            let roots = HostRoots::of_this_host();
            assert!(matches!(
                ReadOnlySource::resolve(detour, &roots),
                Err(PathRefused::NotNormal { .. })
            ));
        }
    }

    #[test]
    fn a_mount_inside_or_holding_a_host_root_is_refused_at_any_depth() {
        let host = Host::new();
        for (path, root) in [
            ("run", "run"),
            ("run/user", "run"),
            ("run/user/1000", "run"),
            ("home/me/.ssh", "home"),
            ("var", "var/run"),
        ] {
            std::fs::create_dir_all(host.at(path)).unwrap();
            assert_eq!(
                host.refused_root(ReadOnlySource::resolve(host.at(path), &host.roots)),
                host.at(root),
                "{path}"
            );
            assert_eq!(
                host.refused_root(ScratchDirectory::resolve(host.at(path), &host.roots)),
                host.at(root),
                "{path}"
            );
        }
        assert_eq!(
            host.refused_root(ReadOnlySource::resolve(&host.top, &host.roots)),
            host.at("run")
        );
        assert_eq!(
            host.refused_root(ReadOnlySource::resolve(host.at("tmp"), &host.roots)),
            host.at("tmp")
        );
    }

    #[test]
    fn a_symlink_is_judged_by_where_it_leads() {
        let host = Host::new();
        let alias = host.at("tmp/lab/alias");
        symlink(host.at("run/user/1000"), &alias).unwrap();
        let socket = host.at("run/user/1000/bus");
        let _listener = UnixListener::bind(&socket).unwrap();
        let socket_alias = host.at("tmp/lab/bus");
        symlink(&socket, &socket_alias).unwrap();
        assert_eq!(
            ReadOnlySource::resolve(&alias, &host.roots),
            Err(PathRefused::HostDirectory {
                path: alias.clone(),
                resolved: host.at("run/user/1000"),
                root: host.at("run"),
            })
        );
        assert_eq!(
            host.refused_root(ScratchDirectory::resolve(&alias, &host.roots)),
            host.at("run")
        );
        assert_eq!(
            host.refused_root(ProxySocket::resolve(&socket_alias, &host.roots)),
            host.at("run")
        );
        assert_eq!(
            host.refused_root(ReadOnlySource::resolve(
                host.at("var-run/user"),
                &host.roots
            )),
            host.at("run")
        );
        let refused = ReadOnlySource::resolve(&alias, &host.roots)
            .unwrap_err()
            .to_string();
        assert!(
            refused.ends_with("where the host keeps sockets, devices or users' files"),
            "{refused}"
        );
    }

    #[test]
    fn a_read_only_mount_binds_what_the_path_resolves_to_where_it_was_named() {
        let host = Host::new();
        let store = host.at("tmp/lab/store");
        let named = host.at("tmp/lab/named");
        symlink(&store, &named).unwrap();
        let source = ReadOnlySource::resolve(&named, &host.roots).unwrap();
        assert_eq!(source.outside(), store);
        assert_eq!(source.inside(), named);
        std::fs::write(store.join("file"), b"").unwrap();
        assert!(ReadOnlySource::resolve(store.join("file"), &host.roots).is_ok());
        assert!(matches!(
            ReadOnlySource::resolve(host.at("tmp/lab/missing"), &host.roots),
            Err(PathRefused::Unresolved { .. })
        ));
        let socket = host.at("tmp/lab/proxy.sock");
        let _listener = UnixListener::bind(&socket).unwrap();
        assert_eq!(
            ReadOnlySource::resolve(&socket, &host.roots),
            Err(PathRefused::NotAFileOrDirectory { path: socket })
        );
    }

    #[test]
    fn the_scratch_directory_is_an_empty_directory_of_the_lab() {
        let host = Host::new();
        let scratch = host.at("tmp/lab/scratch");
        assert_eq!(
            ScratchDirectory::resolve(&scratch, &host.roots)
                .unwrap()
                .outside(),
            scratch
        );
        std::fs::write(scratch.join("left"), b"").unwrap();
        assert_eq!(
            ScratchDirectory::resolve(&scratch, &host.roots),
            Err(PathRefused::ScratchNotEmpty {
                path: scratch.clone()
            })
        );
        assert_eq!(
            ScratchDirectory::resolve(scratch.join("left"), &host.roots),
            Err(PathRefused::NotADirectory {
                path: scratch.join("left")
            })
        );
    }

    #[test]
    fn the_proxy_socket_is_a_unix_socket_outside_every_host_root() {
        let host = Host::new();
        let socket = host.at("tmp/lab/proxy.sock");
        let _listener = UnixListener::bind(&socket).unwrap();
        assert_eq!(
            ProxySocket::resolve(&socket, &host.roots)
                .unwrap()
                .outside(),
            socket
        );
        assert_eq!(
            ProxySocket::resolve(host.at("tmp/lab/store"), &host.roots),
            Err(PathRefused::NotASocket {
                path: host.at("tmp/lab/store")
            })
        );
        let inside_a_root = host.at("run/user/1000/proxy.sock");
        let _host_listener = UnixListener::bind(&inside_a_root).unwrap();
        assert_eq!(
            host.refused_root(ProxySocket::resolve(&inside_a_root, &host.roots)),
            host.at("run")
        );
    }

    #[test]
    fn this_hosts_roots_refuse_its_runtime_and_configuration_directories() {
        let roots = HostRoots::of_this_host();
        for path in ["/etc", "/dev", "/var/run", "/tmp"] {
            if Path::new(path).exists() {
                assert!(
                    matches!(
                        ReadOnlySource::resolve(path, &roots),
                        Err(PathRefused::HostDirectory { .. })
                    ),
                    "{path}"
                );
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            assert!(matches!(
                ScratchDirectory::resolve(home, &roots),
                Err(PathRefused::HostDirectory { .. })
            ));
        }
        let host = Host::new();
        let alias = host.at("tmp/lab/etc");
        symlink("/etc", &alias).unwrap();
        assert!(matches!(
            ReadOnlySource::resolve(&alias, &roots),
            Err(PathRefused::HostDirectory { .. })
        ));
    }
}
