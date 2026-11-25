use std::error::Error;
use std::path::Path;

pub trait PrivateFiles {
    type Error: Error + Send + Sync + 'static;

    fn ensure_directory(&self, path: &Path) -> Result<(), Self::Error>;

    fn replace_file(&self, path: &Path, payload: &[u8]) -> Result<(), Self::Error>;
}
