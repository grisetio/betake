use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

use crate::process::DIRECTORY_VARIABLE;

pub const PIN_JSON: &str = include_str!("../data/pin.json");
pub const PINNED_PROTOCOL_JSON: &str = include_str!("../data/protocol.json");
pub const PROTOCOL_FILE_IN_DIRECTORY: &str = "protocol.json";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProtocolDrift {
    #[error("could not read {path}: {kind}")]
    Read { path: PathBuf, kind: io::ErrorKind },
    #[error(
        "installed protocol at {path} (sha256 {actual_sha256}) differs from pinned copy (sha256 {expected_sha256})"
    )]
    Mismatch {
        path: PathBuf,
        expected_sha256: String,
        actual_sha256: String,
    },
}

pub fn protocol_path_from_environment() -> Option<PathBuf> {
    protocol_path_from_directory(std::env::var_os(DIRECTORY_VARIABLE))
}

fn protocol_path_from_directory(directory: Option<OsString>) -> Option<PathBuf> {
    directory
        .filter(|value| !value.is_empty())
        .map(|directory| PathBuf::from(directory).join(PROTOCOL_FILE_IN_DIRECTORY))
}

pub fn check_protocol_file(path: &Path) -> Result<(), ProtocolDrift> {
    let actual = fs::read(path).map_err(|error| ProtocolDrift::Read {
        path: path.to_path_buf(),
        kind: error.kind(),
    })?;
    let expected = PINNED_PROTOCOL_JSON.as_bytes();
    if actual == expected {
        return Ok(());
    }
    Err(ProtocolDrift::Mismatch {
        path: path.to_path_buf(),
        expected_sha256: hex_sha256(expected),
        actual_sha256: hex_sha256(&actual),
    })
}

fn hex_sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use super::protocol_path_from_directory;

    #[test]
    fn empty_or_unset_environment_directory_yields_no_protocol_path() {
        assert_eq!(None, protocol_path_from_directory(None));
        assert_eq!(None, protocol_path_from_directory(Some(OsString::new())));
        assert_eq!(
            Some(PathBuf::from("/opt/webkit/protocol.json")),
            protocol_path_from_directory(Some(OsString::from("/opt/webkit")))
        );
    }
}
