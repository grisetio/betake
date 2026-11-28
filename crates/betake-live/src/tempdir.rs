use std::io;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use sha2::{Digest, Sha256};

use crate::clock;
use crate::engine::Environ;
use crate::process_table::release_tree_acls;

pub const SYSTEM_TEMPORARY_DIR: &str = "/tmp";
pub const HARNESS_TEMPORARY_PREFIX: &str = "betake-live-";
const NAME_CHARACTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
const NAME_LENGTH: usize = 8;
const ATTEMPTS: usize = 64;

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn random_name() -> String {
    let mut hasher = Sha256::new();
    hasher.update(std::process::id().to_le_bytes());
    hasher.update(COUNTER.fetch_add(1, Ordering::SeqCst).to_le_bytes());
    hasher.update(format!("{:?}", clock::now()).as_bytes());
    hasher.update(clock::stamp().as_bytes());
    hasher
        .finalize()
        .iter()
        .take(NAME_LENGTH)
        .map(|byte| {
            let index = usize::from(*byte) % NAME_CHARACTERS.len();
            char::from(NAME_CHARACTERS.get(index).copied().unwrap_or(b'x'))
        })
        .collect()
}

fn named_temporary(environ: &Environ) -> Option<&String> {
    environ
        .get("TMPDIR")
        .filter(|value| !value.is_empty() && Path::new(value).is_dir())
}

pub fn default_base(environ: &Environ) -> PathBuf {
    named_temporary(environ).map_or_else(|| PathBuf::from(SYSTEM_TEMPORARY_DIR), PathBuf::from)
}

#[derive(Debug)]
pub struct TempDir {
    path: Option<PathBuf>,
}

impl TempDir {
    pub fn new(prefix: &str, base: Option<&Path>) -> io::Result<Self> {
        let base = base.map_or_else(
            || default_base(&crate::engine::process_environ()),
            Path::to_path_buf,
        );
        for _ in 0..ATTEMPTS {
            let candidate = base.join(format!("{prefix}{}", random_name()));
            match std::fs::DirBuilder::new().mode(0o700).create(&candidate) {
                Ok(()) => {
                    return Ok(Self {
                        path: Some(candidate),
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("no free temporary name under {}", base.display()),
        ))
    }

    pub fn path(&self) -> &Path {
        self.path
            .as_deref()
            .unwrap_or_else(|| Path::new(SYSTEM_TEMPORARY_DIR))
    }

    pub fn resolved(&self) -> PathBuf {
        std::fs::canonicalize(self.path()).unwrap_or_else(|_| self.path().to_path_buf())
    }

    pub fn cleanup(&mut self) {
        if let Some(path) = self.path.take() {
            release_tree_acls(&path);
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        self.cleanup();
    }
}

pub fn account_homes(environ: &Environ) -> Vec<PathBuf> {
    let mut homes = Vec::new();
    if let Some(home) = environ.get("HOME").filter(|home| !home.is_empty()) {
        homes.push(PathBuf::from(home));
    }
    if let Ok(Some(user)) = nix::unistd::User::from_uid(nix::unistd::getuid()) {
        homes.push(user.dir);
    }
    homes
        .into_iter()
        .map(|home| std::fs::canonicalize(&home).unwrap_or(home))
        .collect()
}

pub fn harness_temporary_dir(environ: &Environ, homes: &[PathBuf]) -> Result<PathBuf, String> {
    let candidates = [
        named_temporary(environ).cloned(),
        Some(SYSTEM_TEMPORARY_DIR.to_owned()),
    ];
    for candidate in candidates.into_iter().flatten() {
        let temporary =
            std::fs::canonicalize(&candidate).unwrap_or_else(|_| PathBuf::from(&candidate));
        if !homes.iter().any(|home| temporary.starts_with(home)) {
            return Ok(temporary);
        }
    }
    Err("no temporary directory outside HOME is available for the live harness".into())
}

pub fn harness_temporary_directory(environ: &Environ) -> Result<TempDir, String> {
    let homes = account_homes(environ);
    let base = harness_temporary_dir(environ, &homes)?;
    for _ in 0..16 {
        let temporary = TempDir::new(HARNESS_TEMPORARY_PREFIX, Some(&base))
            .map_err(|error| format!("{}: {error}", base.display()))?;
        let root = temporary.resolved();
        if !homes
            .iter()
            .any(|home| root.starts_with(home) || home.starts_with(&root))
        {
            return Ok(temporary);
        }
    }
    Err(format!(
        "could not create a temporary directory outside HOME under {}",
        base.display()
    ))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::PathBuf;

    use super::{TempDir, default_base, harness_temporary_dir};
    use crate::engine::Environ;

    #[test]
    fn a_temporary_directory_is_private_and_removed_on_drop() {
        let directory = TempDir::new("betake-live-test-", Some(&PathBuf::from("/tmp"))).unwrap();
        let path = directory.path().to_path_buf();
        assert_eq!(
            0o700,
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777
        );
        assert!(
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("betake-live-test-")
        );
        drop(directory);
        assert!(!path.exists());
    }

    #[test]
    fn a_missing_tmpdir_falls_back_to_the_system_temporary_directory() {
        let environ: Environ = [("TMPDIR".to_owned(), "/nonexistent/tmp".to_owned())]
            .into_iter()
            .collect();
        assert_eq!(PathBuf::from("/tmp"), default_base(&environ));
        assert_eq!(
            Ok(std::fs::canonicalize("/tmp").unwrap()),
            harness_temporary_dir(&environ, &[PathBuf::from("/nonexistent-home")])
        );
        let existing = TempDir::new("named-tmpdir", Some(std::path::Path::new("/tmp"))).unwrap();
        let named: Environ = [(
            "TMPDIR".to_owned(),
            existing.path().to_string_lossy().into_owned(),
        )]
        .into_iter()
        .collect();
        assert_eq!(existing.path(), default_base(&named));
    }

    #[test]
    fn the_harness_never_takes_a_temporary_directory_inside_home() {
        let home = std::fs::canonicalize("/tmp").unwrap();
        let environ: Environ = [("TMPDIR".to_owned(), "/tmp".to_owned())]
            .into_iter()
            .collect();
        assert_eq!(
            Err("no temporary directory outside HOME is available for the live harness".to_owned()),
            harness_temporary_dir(&environ, &[home])
        );
        let elsewhere = PathBuf::from("/nonexistent-home");
        assert_eq!(
            Ok(std::fs::canonicalize("/tmp").unwrap()),
            harness_temporary_dir(&environ, &[elsewhere])
        );
    }
}
