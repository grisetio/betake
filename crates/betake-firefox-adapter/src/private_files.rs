use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::Stdio;

use betake_firefox::preparation::{Directory, PrivateDirectory, PrivateFiles};
use betake_private_fs::{PrivateDir, PrivateFsError};
use rustix::fs::Mode;
use rustix::io::Errno;

const BROWSER_OUTPUT_MODE: u32 = 0o600;

#[derive(Debug, Clone, Copy, Default)]
pub struct PrivateFs;

impl PrivateFiles for PrivateFs {
    type Error = PrivateFsError;

    fn ensure_directory(&self, path: &Path) -> Result<PrivateDirectory, PrivateFsError> {
        let directory = PrivateDir::ensure(path)?;
        let opened = Directory::open(directory.path()).map_err(|source| PrivateFsError::Os {
            path: directory.path().to_path_buf(),
            source,
        })?;
        PrivateDirectory::checked(opened)
            .map_err(|_| PrivateFsError::DirectoryNotPrivate(directory.path().to_path_buf()))
    }

    fn ensure_directory_in(
        &self,
        parent: &Directory,
        name: &OsStr,
    ) -> Result<PrivateDirectory, PrivateFsError> {
        let path = parent.join(name);
        PrivateDir::ensure(&path)?;
        let opened = parent.open_in(name).map_err(|source| PrivateFsError::Os {
            path: path.clone(),
            source,
        })?;
        PrivateDirectory::checked(opened).map_err(|_| PrivateFsError::DirectoryNotPrivate(path))
    }

    fn create_directory_in(
        &self,
        parent: &Directory,
        name: &OsStr,
    ) -> Result<Option<PrivateDirectory>, PrivateFsError> {
        let path = parent.join(name);
        match rustix::fs::mkdirat(parent, name, Mode::RWXU) {
            Ok(()) => {}
            Err(Errno::EXIST) => return Ok(None),
            Err(errno) => {
                return Err(PrivateFsError::Os {
                    path,
                    source: errno.into(),
                });
            }
        }
        let opened = parent.open_in(name).map_err(|source| PrivateFsError::Os {
            path: path.clone(),
            source,
        })?;
        rustix::fs::fchmod(&opened, Mode::RWXU).map_err(|errno| PrivateFsError::Os {
            path: path.clone(),
            source: errno.into(),
        })?;
        PrivateDirectory::checked(opened)
            .map(Some)
            .map_err(|_| PrivateFsError::DirectoryNotPrivate(path))
    }

    fn replace_file(
        &self,
        directory: &PrivateDirectory,
        name: &OsStr,
        payload: &[u8],
    ) -> Result<(), PrivateFsError> {
        PrivateDir::verify(directory.path())?.replace(name, payload)
    }
}

pub fn ensure_installation_directories(directories: &[&Path]) -> Result<(), PrivateFsError> {
    for directory in directories {
        PrivateDir::ensure(directory)?;
    }
    Ok(())
}

pub fn browser_output_stdio(path: Option<&Path>) -> io::Result<(Stdio, Stdio)> {
    let Some(path) = path else {
        return Ok((Stdio::null(), Stdio::null()));
    };
    let stdout = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(BROWSER_OUTPUT_MODE)
        .open(path)?;
    let stderr = stdout.try_clone()?;
    Ok((Stdio::from(stdout), Stdio::from(stderr)))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    use super::browser_output_stdio;

    #[test]
    fn browser_output_file_keeps_every_launch_privately() {
        let root = std::env::temp_dir().join(format!("betake-output-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("browser-output.log");
        for _ in 0..2 {
            let (stdout, stderr) = browser_output_stdio(Some(&path)).unwrap();
            let status = Command::new("/bin/sh")
                .args(["-c", "printf 'out\\n'; printf 'err\\n' >&2"])
                .stdout(stdout)
                .stderr(stderr)
                .status()
                .unwrap();
            assert!(status.success());
        }
        let content = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = content.split_whitespace().collect();
        assert_eq!(lines, ["out", "err", "out", "err"]);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
