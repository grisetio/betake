use std::error::Error;
use std::ffi::OsStr;
use std::path::Path;

use super::directory::{Directory, PrivateDirectory};

pub trait PrivateFiles {
    type Error: Error + Send + Sync + 'static;

    fn ensure_directory(&self, path: &Path) -> Result<PrivateDirectory, Self::Error>;

    fn ensure_directory_in(
        &self,
        parent: &Directory,
        name: &OsStr,
    ) -> Result<PrivateDirectory, Self::Error>;

    fn create_directory_in(
        &self,
        parent: &Directory,
        name: &OsStr,
    ) -> Result<Option<PrivateDirectory>, Self::Error>;

    fn replace_file(
        &self,
        directory: &PrivateDirectory,
        name: &OsStr,
        payload: &[u8],
    ) -> Result<(), Self::Error>;
}
