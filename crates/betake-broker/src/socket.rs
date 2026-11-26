use std::fs::{self, DirBuilder, Permissions};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream as ProbeStream;
use std::path::{Path, PathBuf};

use thiserror::Error;
use tokio::net::UnixListener;

const DIRECTORY_MODE: u32 = 0o700;
const SOCKET_MODE: u32 = 0o600;
const STAGING_BYTES: usize = 4;
const STAGED_NAME: &str = "s";

#[derive(Debug, Error)]
pub enum SocketError {
    #[error(
        "BETAKE_SOCKET_PATH must hold a path where the broker can create its socket: {}",
        .0.display()
    )]
    InUse(PathBuf),
    #[error(
        "BETAKE_SOCKET_PATH must hold a path where the broker can create its socket: {}",
        .path.display()
    )]
    Unavailable { path: PathBuf, source: io::Error },
}

fn create_directory(directory: &Path) -> io::Result<()> {
    if let Some(parent) = directory.parent() {
        fs::create_dir_all(parent)?;
    }
    match DirBuilder::new().mode(DIRECTORY_MODE).create(directory) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists => Err(error),
        Ok(()) | Err(_) => Ok(()),
    }
}

fn remove_dead_socket(path: &Path) {
    let is_socket =
        fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_socket());
    if !is_socket {
        return;
    }
    if let Err(error) = ProbeStream::connect(path)
        && error.kind() == ErrorKind::ConnectionRefused
    {
        let _ = fs::remove_file(path);
    }
}

pub fn claim(path: &Path) -> Result<(), SocketError> {
    let unavailable = |source| SocketError::Unavailable {
        path: path.to_owned(),
        source,
    };
    if let Some(parent) = path.parent() {
        create_directory(parent).map_err(unavailable)?;
    }
    remove_dead_socket(path);
    if path.exists() {
        return Err(SocketError::InUse(path.to_owned()));
    }
    Ok(())
}

struct Staging {
    directory: PathBuf,
}

impl Staging {
    fn create(beside: &Path) -> io::Result<Self> {
        let mut bytes = [0; STAGING_BYTES];
        getrandom::fill(&mut bytes).map_err(io::Error::other)?;
        let name: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let directory = beside
            .parent()
            .unwrap_or_else(|| Path::new(""))
            .join(format!(".{name}"));
        DirBuilder::new().mode(DIRECTORY_MODE).create(&directory)?;
        Ok(Self { directory })
    }

    fn socket(&self) -> PathBuf {
        self.directory.join(STAGED_NAME)
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.socket());
        let _ = fs::remove_dir(&self.directory);
    }
}

#[derive(Debug)]
pub struct SocketFile {
    path: PathBuf,
    device: u64,
    inode: u64,
}

#[derive(Debug)]
pub struct Listening {
    listener: UnixListener,
    file: SocketFile,
}

impl Listening {
    pub fn bind(path: &Path) -> Result<Self, SocketError> {
        Self::bind_then(path, |path| {
            fs::set_permissions(path, Permissions::from_mode(SOCKET_MODE))
        })
    }

    fn bind_then(
        path: &Path,
        restrict: impl FnOnce(&Path) -> io::Result<()>,
    ) -> Result<Self, SocketError> {
        let unavailable = |source| SocketError::Unavailable {
            path: path.to_owned(),
            source,
        };
        let staging = Staging::create(path).map_err(unavailable)?;
        let staged = staging.socket();
        let listener = UnixListener::bind(&staged).map_err(unavailable)?;
        restrict(&staged).map_err(unavailable)?;
        let metadata = fs::symlink_metadata(&staged).map_err(unavailable)?;
        fs::hard_link(&staged, path).map_err(|error| {
            if error.kind() == ErrorKind::AlreadyExists {
                SocketError::InUse(path.to_owned())
            } else {
                unavailable(error)
            }
        })?;
        drop(staging);
        let file = SocketFile {
            path: path.to_owned(),
            device: metadata.dev(),
            inode: metadata.ino(),
        };
        Ok(Self { listener, file })
    }

    pub fn split(self) -> (UnixListener, SocketFile) {
        (self.listener, self.file)
    }
}

impl Drop for SocketFile {
    fn drop(&mut self) {
        let ours = fs::symlink_metadata(&self.path)
            .is_ok_and(|metadata| metadata.dev() == self.device && metadata.ino() == self.inode);
        if ours {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, Permissions};
    use std::io;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};

    use tokio::runtime::Builder;

    use super::{Listening, SocketError};

    fn scratch(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("betake-socket-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("scratch directory");
        directory
    }

    fn entries(directory: &Path) -> Vec<PathBuf> {
        fs::read_dir(directory)
            .expect("listing")
            .map(|entry| entry.expect("entry").path())
            .collect()
    }

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777
    }

    #[test]
    fn a_failed_mode_change_after_the_bind_leaves_no_socket() {
        let directory = scratch("mode");
        let path = directory.join("broker.sock");
        let runtime = Builder::new_current_thread()
            .enable_io()
            .build()
            .expect("runtime");
        let bound = runtime.block_on(async {
            Listening::bind_then(&path, |_| {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            })
        });
        assert!(matches!(bound, Err(SocketError::Unavailable { .. })));
        assert!(entries(&directory).is_empty());
        std::fs::remove_dir_all(&directory).expect("cleanup");
    }

    #[test]
    fn a_bound_socket_answers_at_its_path_with_only_the_owner_allowed() {
        let directory = scratch("bound");
        let path = directory.join("broker.sock");
        let runtime = Builder::new_current_thread()
            .enable_io()
            .build()
            .expect("runtime");
        let (listener, file) = runtime
            .block_on(async { Listening::bind(&path) })
            .expect("bound")
            .split();
        assert_eq!(vec![path.clone()], entries(&directory));
        assert_eq!(0o600, mode(&path));
        UnixStream::connect(&path).expect("connected");
        drop(listener);
        drop(file);
        assert!(entries(&directory).is_empty());
        std::fs::remove_dir_all(&directory).expect("cleanup");
    }

    #[test]
    fn a_file_that_takes_the_path_while_binding_is_neither_changed_nor_removed() {
        let directory = scratch("taken");
        let path = directory.join("broker.sock");
        let runtime = Builder::new_current_thread()
            .enable_io()
            .build()
            .expect("runtime");
        let bound = runtime.block_on(async {
            Listening::bind_then(&path, |staged| {
                fs::write(&path, b"other")?;
                fs::set_permissions(&path, Permissions::from_mode(0o644))?;
                fs::set_permissions(staged, Permissions::from_mode(0o600))
            })
        });
        assert!(matches!(bound, Err(SocketError::InUse(_))));
        assert_eq!(vec![path.clone()], entries(&directory));
        assert_eq!(0o644, mode(&path));
        assert_eq!(
            b"other".as_slice(),
            fs::read(&path).expect("kept").as_slice()
        );
        std::fs::remove_dir_all(&directory).expect("cleanup");
    }

    #[test]
    fn a_stopped_listener_removes_only_its_own_socket() {
        let directory = scratch("own");
        let path = directory.join("broker.sock");
        let runtime = Builder::new_current_thread()
            .enable_io()
            .build()
            .expect("runtime");
        let (listener, file) = runtime
            .block_on(async { Listening::bind(&path) })
            .expect("bound")
            .split();
        drop(listener);
        std::fs::remove_file(&path).expect("unlink");
        std::fs::write(&path, b"other").expect("replacement");
        drop(file);
        assert_eq!(
            b"other".as_slice(),
            std::fs::read(&path).expect("kept").as_slice()
        );
        std::fs::remove_dir_all(&directory).expect("cleanup");
    }
}
