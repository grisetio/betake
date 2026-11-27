use std::fs::DirBuilder;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const PREFIX: &str = "betake-lab-";
const SCRATCH: &str = "scratch";
const PROXY_SOCKET: &str = "proxy.sock";
#[cfg(target_os = "linux")]
const FILTER: &str = "seccomp";

static NEXT: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
pub struct Place {
    root: PathBuf,
}

impl Place {
    pub fn create(parent: &Path) -> io::Result<Self> {
        let parent = parent.canonicalize()?;
        loop {
            let number = NEXT.fetch_add(1, Ordering::Relaxed);
            let root = parent.join(format!("{PREFIX}{}-{number}", std::process::id()));
            match DirBuilder::new().mode(0o700).create(&root) {
                Ok(()) => {
                    let place = Self { root };
                    DirBuilder::new().mode(0o700).create(place.scratch())?;
                    return Ok(place);
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
    }

    #[cfg(test)]
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn scratch(&self) -> PathBuf {
        self.root.join(SCRATCH)
    }

    pub fn proxy_socket(&self) -> PathBuf {
        self.root.join(PROXY_SOCKET)
    }

    #[cfg(target_os = "linux")]
    pub fn filter(&self) -> PathBuf {
        self.root.join(FILTER)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.root));
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::Place;

    #[test]
    fn a_place_is_private_and_leaves_nothing_once_dropped() {
        let place = Place::create(&std::env::temp_dir()).unwrap();
        let root = place.root().to_owned();
        let mode =
            |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(0o700, mode(&root));
        assert_eq!(0o700, mode(&place.scratch()));
        std::fs::write(place.scratch().join("left"), b"x").unwrap();
        drop(place);
        assert!(!root.exists());
    }
}
