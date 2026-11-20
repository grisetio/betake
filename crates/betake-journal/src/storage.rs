use std::fs::{self, DirBuilder, OpenOptions};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::error::JournalError;

pub const DATABASE_NAME: &str = "operational-journal.sqlite3";
const SIDECAR_SUFFIXES: [&str; 3] = ["-wal", "-shm", "-journal"];
const PERMISSION_BITS: u32 = 0o7777;
const DIRECTORY_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;

pub(crate) struct Paths {
    pub(crate) database: PathBuf,
    sidecars: [PathBuf; 3],
}

impl Paths {
    pub(crate) fn new(directory: &Path) -> Paths {
        let database = directory.join(DATABASE_NAME);
        let sidecars =
            SIDECAR_SUFFIXES.map(|suffix| directory.join(format!("{DATABASE_NAME}{suffix}")));
        Paths { database, sidecars }
    }

    pub(crate) fn verify_sidecars(&self) -> Result<(), JournalError> {
        for sidecar in &self.sidecars {
            if exists(sidecar)? {
                verify_private_file(sidecar)?;
            }
        }
        Ok(())
    }
}

fn owned_by_us(metadata: &fs::Metadata) -> bool {
    metadata.uid() == rustix::process::geteuid().as_raw()
}

pub(crate) fn create_directory(directory: &Path) -> Result<(), JournalError> {
    match DirBuilder::new().mode(DIRECTORY_MODE).create(directory) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(_) => Err(JournalError::DirectoryNotCreated),
    }
}

pub(crate) fn verify_private_directory(directory: &Path) -> Result<(), JournalError> {
    let metadata =
        fs::symlink_metadata(directory).map_err(|_| JournalError::DirectoryUnavailable)?;
    if metadata.file_type().is_dir()
        && metadata.mode() & PERMISSION_BITS == DIRECTORY_MODE
        && owned_by_us(&metadata)
    {
        Ok(())
    } else {
        Err(JournalError::DirectoryUnsafe)
    }
}

pub(crate) fn verify_private_file(path: &Path) -> Result<(), JournalError> {
    let metadata = fs::symlink_metadata(path).map_err(|_| JournalError::FileUnavailable)?;
    if metadata.file_type().is_file()
        && metadata.mode() & PERMISSION_BITS == FILE_MODE
        && owned_by_us(&metadata)
    {
        Ok(())
    } else {
        Err(JournalError::FileUnsafe)
    }
}

pub(crate) fn exists(path: &Path) -> Result<bool, JournalError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err(JournalError::Storage),
    }
}

pub(crate) fn create_private_file(path: &Path) -> Result<(), JournalError> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(FILE_MODE)
        .open(path)
        .map(drop)
        .map_err(|_| JournalError::Storage)
}
