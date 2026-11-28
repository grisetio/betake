use std::path::{Path, PathBuf};

use crate::files::{IoError, resolve};

const MARKER: &str = "engine/firefox/REVISION";

#[derive(Debug, thiserror::Error)]
pub enum RepositoryError {
    #[error("{0} is not inside a betake checkout; run betake-engine from the repository")]
    Outside(String),
    #[error("{0}")]
    Io(#[from] IoError),
}

pub fn root() -> Result<PathBuf, RepositoryError> {
    let here = resolve(Path::new("."))?;
    here.ancestors()
        .find(|directory| {
            directory.join(MARKER).is_file() && directory.join("Cargo.toml").is_file()
        })
        .map(Path::to_path_buf)
        .ok_or_else(|| RepositoryError::Outside(here.display().to_string()))
}

#[cfg(test)]
pub fn for_tests() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}
