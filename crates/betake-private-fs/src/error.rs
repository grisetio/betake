use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};

use rustix::io::Errno;

#[derive(Debug, thiserror::Error)]
pub enum PrivateFsError {
    #[error("protected directory must have mode 0700: {}", .0.display())]
    DirectoryNotPrivate(PathBuf),
    #[error("protected file must have mode 0600: {}", .0.display())]
    FileNotPrivate(PathBuf),
    #[error("protected path is not a directory: {}", .0.display())]
    NotADirectory(PathBuf),
    #[error("protected file name must be one path component: {}", .0.display())]
    NotAFileName(PathBuf),
    #[error("{}", python_os_error(.source, .path))]
    Os { path: PathBuf, source: io::Error },
}

impl PrivateFsError {
    pub(crate) fn os(errno: Errno, path: &Path) -> Self {
        Self::Os {
            path: path.to_path_buf(),
            source: errno.into(),
        }
    }
}

fn python_os_error(source: &io::Error, path: &Path) -> String {
    let path = python_repr(&path.to_string_lossy());
    match source.raw_os_error() {
        Some(number) => {
            let described = io::Error::from_raw_os_error(number).to_string();
            let message = described
                .strip_suffix(&format!(" (os error {number})"))
                .unwrap_or(&described);
            format!("[Errno {number}] {message}: {path}")
        }
        None => format!("{source}: {path}"),
    }
}

fn python_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut repr = String::from(quote);
    for character in text.chars() {
        match character {
            '\\' => repr.push_str("\\\\"),
            '\n' => repr.push_str("\\n"),
            '\r' => repr.push_str("\\r"),
            '\t' => repr.push_str("\\t"),
            _ if character == quote => {
                repr.push('\\');
                repr.push(character);
            }
            _ if character.is_ascii_control() => {
                let _ = write!(repr, "\\x{:02x}", u32::from(character));
            }
            _ => repr.push(character),
        }
    }
    repr.push(quote);
    repr
}
