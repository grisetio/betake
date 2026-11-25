use std::ffi::OsStr;
use std::path::{Path, PathBuf};

const HOST_DIRECTORIES: [&str; 14] = [
    "/run",
    "/var",
    "/var/run",
    "/tmp",
    "/home",
    "/root",
    "/proc",
    "/sys",
    "/dev",
    "/etc",
    "/nix",
    "/nix/var",
    "/nix/var/nix",
    "/nix/var/nix/daemon-socket",
];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathRefused {
    #[error("the sandbox path {path:?} is not absolute")]
    NotAbsolute { path: PathBuf },
    #[error("the sandbox path {path:?} is the root directory")]
    Root { path: PathBuf },
    #[error("the sandbox path {path:?} has an empty, . or .. component")]
    NotNormal { path: PathBuf },
    #[error("the sandbox path {path:?} holds the host's sockets, devices or users' files")]
    HostDirectory { path: PathBuf },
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
        if HOST_DIRECTORIES
            .iter()
            .any(|directory| directory.as_bytes() == bytes)
        {
            return Err(PathRefused::HostDirectory { path });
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

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    use super::{PathRefused, SandboxPath};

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
        }
    }

    #[test]
    fn a_directory_that_holds_the_hosts_sockets_is_never_a_sandbox_path() {
        for directory in [
            "/run",
            "/var",
            "/var/run",
            "/tmp",
            "/home",
            "/root",
            "/proc",
            "/sys",
            "/dev",
            "/etc",
            "/nix",
            "/nix/var",
            "/nix/var/nix",
            "/nix/var/nix/daemon-socket",
        ] {
            assert_eq!(
                SandboxPath::new(directory),
                Err(PathRefused::HostDirectory {
                    path: directory.into()
                })
            );
        }
        assert_eq!(
            refusal("/run"),
            "the sandbox path \"/run\" holds the host's sockets, devices or users' files"
        );
        for inside in [
            "/nix/store",
            "/run/user/1000/betake/lab/1",
            "/home/me/target",
        ] {
            assert!(SandboxPath::new(inside).is_ok());
        }
    }
}
