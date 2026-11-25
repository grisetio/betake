use std::fs::{self, DirBuilder, Permissions};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream as ProbeStream;
use std::path::{Path, PathBuf};

use thiserror::Error;
use tokio::net::UnixListener;

const DIRECTORY_MODE: u32 = 0o700;
const SOCKET_MODE: u32 = 0o600;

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
        let unavailable = |source| SocketError::Unavailable {
            path: path.to_owned(),
            source,
        };
        let listener = UnixListener::bind(path).map_err(unavailable)?;
        fs::set_permissions(path, Permissions::from_mode(SOCKET_MODE)).map_err(unavailable)?;
        let metadata = fs::metadata(path).map_err(unavailable)?;
        Ok(Self {
            listener,
            file: SocketFile {
                path: path.to_owned(),
                device: metadata.dev(),
                inode: metadata.ino(),
            },
        })
    }

    pub fn split(self) -> (UnixListener, SocketFile) {
        (self.listener, self.file)
    }
}

impl SocketFile {
    pub fn remove(self) {
        let ours = fs::symlink_metadata(&self.path)
            .is_ok_and(|metadata| metadata.dev() == self.device && metadata.ino() == self.inode);
        if ours {
            let _ = fs::remove_file(&self.path);
        }
    }
}
