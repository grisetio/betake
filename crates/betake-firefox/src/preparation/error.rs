use std::error::Error;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

use super::directory::{Directory, PrivateDirectory};
use super::private_files::PrivateFiles;
use super::python_text::repr;

#[derive(Debug, thiserror::Error)]
pub enum PrepareError {
    #[error("the phishing list at {} is unreadable", .path.display())]
    PhishingListUnreadable {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("the phishing list at {} is empty", .0.display())]
    PhishingListEmpty(PathBuf),
    #[error("uBlock Origin at {} lists no phishing list", .0.display())]
    PhishingListUnlisted(PathBuf),
    #[error("uBlock Origin lists the phishing list without sources")]
    PhishingListWithoutSources,
    #[error("uBlock Origin at {} could not take the phishing list", .ublock.display())]
    PhishingListNotTaken {
        ublock: PathBuf,
        #[source]
        source: Box<PrepareError>,
    },
    #[error("the add-on id {} is not one file name", repr(.0))]
    AddonIdNotAFileName(String),
    #[error("the private profile lies inside the persistent one")]
    PrivateProfileInsidePersistent,
    #[error("{} is not JSON", .0.display())]
    NotJson(PathBuf),
    #[error("{} cannot be written as text", .0.display())]
    PathNotUnicode(PathBuf),
    #[error("{}: {source}", .path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(transparent)]
    PrivateFiles(Box<dyn Error + Send + Sync>),
}

impl PrepareError {
    pub fn refuses_the_launch_as_a_crash(&self) -> bool {
        match self {
            Self::PhishingListUnreadable { .. }
            | Self::PhishingListEmpty(_)
            | Self::PhishingListUnlisted(_)
            | Self::PhishingListWithoutSources
            | Self::PhishingListNotTaken { .. }
            | Self::AddonIdNotAFileName(_)
            | Self::PrivateProfileInsidePersistent => true,
            Self::NotJson(_)
            | Self::PathNotUnicode(_)
            | Self::Io { .. }
            | Self::PrivateFiles(_) => false,
        }
    }
}

pub(crate) trait At<T> {
    fn at(self, path: &Path) -> Result<T, PrepareError>;
}

impl<T> At<T> for io::Result<T> {
    fn at(self, path: &Path) -> Result<T, PrepareError> {
        self.map_err(|source| PrepareError::Io {
            path: path.to_path_buf(),
            source,
        })
    }
}

fn refused<E: Error + Send + Sync + 'static>(error: E) -> PrepareError {
    PrepareError::PrivateFiles(Box::new(error))
}

pub(crate) fn ensure_directory<F: PrivateFiles>(
    files: &F,
    path: &Path,
) -> Result<PrivateDirectory, PrepareError> {
    files.ensure_directory(path).map_err(refused)
}

pub(crate) fn ensure_directory_in<F: PrivateFiles>(
    files: &F,
    parent: &Directory,
    name: &OsStr,
) -> Result<PrivateDirectory, PrepareError> {
    files.ensure_directory_in(parent, name).map_err(refused)
}

pub(crate) fn create_directory_in<F: PrivateFiles>(
    files: &F,
    parent: &Directory,
    name: &OsStr,
) -> Result<Option<PrivateDirectory>, PrepareError> {
    files.create_directory_in(parent, name).map_err(refused)
}

pub(crate) fn replace_file<F: PrivateFiles>(
    files: &F,
    directory: &PrivateDirectory,
    name: &OsStr,
    payload: &[u8],
) -> Result<(), PrepareError> {
    files
        .replace_file(directory, name, payload)
        .map_err(refused)
}
