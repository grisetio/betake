use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const NAME_CHARACTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
const NAME_LENGTH: usize = 8;
const ATTEMPTS: usize = 100;

static CREATED: AtomicU64 = AtomicU64::new(0);

pub struct Scratch {
    path: PathBuf,
}

fn random_name(prefix: &str) -> String {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(CREATED.fetch_add(1, Ordering::Relaxed));
    hasher.write_u32(std::process::id());
    let mut seed = hasher.finish();
    let mut name = prefix.to_owned();
    for _ in 0..NAME_LENGTH {
        let count = u64::try_from(NAME_CHARACTERS.len()).unwrap_or(1);
        let index = usize::try_from(seed % count).unwrap_or(0);
        name.push(char::from(*NAME_CHARACTERS.get(index).unwrap_or(&b'_')));
        seed /= count;
    }
    name
}

impl Scratch {
    pub fn new(prefix: &str) -> io::Result<Self> {
        let parent = std::env::temp_dir();
        for _ in 0..ATTEMPTS {
            let path = parent.join(random_name(prefix));
            match std::fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {
                    let path = path.canonicalize()?;
                    return Ok(Self { path });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "no unused scratch directory name",
        ))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}
