use std::collections::hash_map::RandomState;
use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::hash::{BuildHasher as _, Hasher as _};
use std::io::{self, ErrorKind, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

const PRIVATE_DIRECTORY_MODE: u32 = 0o700;
const PRIVATE_FILE_MODE: u32 = 0o600;
const DEFAULT_DIRECTORY_MODE: u32 = 0o777;
const TEMPORARY_ATTEMPTS: u32 = 10_000;
const TEMPORARY_CHARACTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";

#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("{0}")]
    Os(OsFailure),
    #[error("protected path is not a directory: {}", .0.display())]
    NotADirectory(PathBuf),
    #[error("protected directory must have mode 0700: {}", .0.display())]
    NotPrivate(PathBuf),
}

#[derive(Debug)]
pub struct OsFailure {
    error: io::Error,
    paths: Vec<PathBuf>,
}

fn python_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::from(quote);
    for character in text.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ if character == quote => {
                out.push('\\');
                out.push(character);
            }
            '\u{0}'..='\u{1f}' | '\u{7f}'..='\u{a0}' => {
                out.push_str(&format!("\\x{:02x}", u32::from(character)));
            }
            _ => out.push(character),
        }
    }
    out.push(quote);
    out
}

impl fmt::Display for OsFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some(code) = self.error.raw_os_error() else {
            return write!(formatter, "{}", self.error);
        };
        let described = io::Error::from_raw_os_error(code).to_string();
        let message = described
            .strip_suffix(&format!(" (os error {code})"))
            .unwrap_or(&described);
        write!(formatter, "[Errno {code}] {message}")?;
        let names: Vec<String> = self
            .paths
            .iter()
            .map(|path| python_repr(&path.to_string_lossy()))
            .collect();
        if !names.is_empty() {
            write!(formatter, ": {}", names.join(" -> "))?;
        }
        Ok(())
    }
}

fn failure(paths: &[&Path]) -> impl FnOnce(io::Error) -> WriteError {
    let paths = paths.iter().map(|path| path.to_path_buf()).collect();
    move |error| WriteError::Os(OsFailure { error, paths })
}

fn make_directory(path: &Path, mode: u32, parents: bool) -> Result<(), WriteError> {
    match DirBuilder::new().mode(mode).create(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound && parents => match path.parent() {
            Some(parent) if parent != path && !parent.as_os_str().is_empty() => {
                make_directory(parent, DEFAULT_DIRECTORY_MODE, true)?;
                make_directory(path, mode, false)
            }
            Some(_) | None => Err(failure(&[path])(error)),
        },
        Err(error) => {
            if path.is_dir() {
                Ok(())
            } else {
                Err(failure(&[path])(error))
            }
        }
    }
}

fn verify_private_directory(path: &Path) -> Result<(), WriteError> {
    let metadata = fs::symlink_metadata(path).map_err(failure(&[path]))?;
    if !metadata.is_dir() || metadata.permissions().mode() & 0o7777 != PRIVATE_DIRECTORY_MODE {
        return Err(WriteError::NotPrivate(path.to_path_buf()));
    }
    Ok(())
}

fn ensure_private_directory(path: &Path) -> Result<(), WriteError> {
    make_directory(path, PRIVATE_DIRECTORY_MODE, true)?;
    let metadata = fs::symlink_metadata(path).map_err(failure(&[path]))?;
    if !metadata.is_dir() {
        return Err(WriteError::NotADirectory(path.to_path_buf()));
    }
    fs::set_permissions(path, Permissions::from_mode(PRIVATE_DIRECTORY_MODE))
        .map_err(failure(&[path]))?;
    verify_private_directory(path)
}

fn temporary_name(prefix: &str, seed: &RandomState, attempt: u32) -> String {
    let mut hasher = seed.build_hasher();
    hasher.write_u32(attempt);
    hasher.write_u32(std::process::id());
    let mut value = hasher.finish();
    let mut name = String::from(prefix);
    for _ in 0..8 {
        let count = u64::try_from(TEMPORARY_CHARACTERS.len()).unwrap_or(1);
        let index = usize::try_from(value % count).unwrap_or(0);
        name.push(char::from(
            TEMPORARY_CHARACTERS.get(index).copied().unwrap_or(b'_'),
        ));
        value /= count;
    }
    name.push_str(".tmp");
    name
}

fn stage_private_file(
    path: &Path,
    directory: &Path,
    payload: &[u8],
) -> Result<PathBuf, WriteError> {
    let prefix = format!(
        ".{}.",
        path.file_name()
            .map(|name| name.to_string_lossy())
            .unwrap_or_default()
    );
    let seed = RandomState::new();
    let mut attempt = 0;
    let (temporary_path, mut file) = loop {
        let candidate = directory.join(temporary_name(&prefix, &seed, attempt));
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(PRIVATE_FILE_MODE)
            .open(&candidate)
        {
            Ok(file) => break (candidate, file),
            Err(error)
                if error.kind() == ErrorKind::AlreadyExists && attempt + 1 < TEMPORARY_ATTEMPTS =>
            {
                attempt += 1;
            }
            Err(error) => return Err(failure(&[&candidate])(error)),
        }
    };
    let written = file
        .set_permissions(Permissions::from_mode(PRIVATE_FILE_MODE))
        .and_then(|()| file.write_all(payload))
        .and_then(|()| file.flush())
        .and_then(|()| file.sync_all());
    if let Err(error) = written {
        let _ = fs::remove_file(&temporary_path);
        return Err(failure(&[])(error));
    }
    Ok(temporary_path)
}

fn sync_directory(directory: &Path) -> Result<(), WriteError> {
    let handle = File::open(directory).map_err(failure(&[directory]))?;
    handle.sync_all().map_err(failure(&[]))
}

pub fn replace_private_file(path: &Path, payload: &[u8]) -> Result<(), WriteError> {
    let directory = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        Some(_) | None => PathBuf::from("."),
    };
    ensure_private_directory(&directory)?;
    let temporary_path = stage_private_file(path, &directory, payload)?;
    let replaced = fs::rename(&temporary_path, path)
        .map_err(failure(&[&temporary_path, path]))
        .and_then(|()| sync_directory(&directory));
    let _ = fs::remove_file(&temporary_path);
    replaced
}

#[cfg(test)]
mod tests {
    use super::{python_repr, temporary_name};
    use std::collections::hash_map::RandomState;

    #[test]
    fn names_are_quoted_like_python_repr() {
        assert_eq!("'/tmp/data'", python_repr("/tmp/data"));
        assert_eq!("\"it's\"", python_repr("it's"));
        assert_eq!("'a\\nb'", python_repr("a\nb"));
    }

    #[test]
    fn temporary_names_look_like_mkstemp() {
        let name = temporary_name(".security-watch.json.", &RandomState::new(), 0);
        assert_eq!(".security-watch.json.".len() + 8 + 4, name.len());
        assert!(name.ends_with(".tmp"));
    }
}
