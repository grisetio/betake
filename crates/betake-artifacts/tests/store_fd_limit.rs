use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use betake_artifacts::{ArtifactId, ArtifactStore, Looks, Wall};
use betake_core::{SessionError, SessionId, SessionValue};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

const NOW: i64 = 1_790_251_200_000_000;
const DAY: i64 = 24 * 60 * 60 * 1_000_000;

fn at(micros: i64) -> Wall {
    Wall::from_micros(micros)
}

fn ids(first: u8) -> impl Iterator<Item = ArtifactId> {
    (first..).map(|digit| ArtifactId::from_random([digit; 16]))
}

fn session(name: &str) -> Result<SessionId, SessionError> {
    Ok(SessionId::for_session(Some(&SessionValue::new(name)?)))
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(test: &str) -> io::Result<Self> {
        let path =
            std::env::temp_dir().join(format!("betake-artifacts-{}-{test}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path)?;
        Ok(Self(path))
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn names(path: &Path) -> io::Result<Vec<String>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(path)? {
        found.push(entry?.file_name().to_string_lossy().into_owned());
    }
    found.sort();
    Ok(found)
}

#[test]
fn more_sessions_than_the_process_may_open_files_still_list_and_expire() {
    const OPEN_FILES: usize = 24;
    let sessions = OPEN_FILES + 8;
    let scratch = Scratch::new("many-sessions").unwrap();
    let path = scratch.join("looks");
    let mut store = ArtifactStore::<Looks>::open(&path, at(NOW)).unwrap();
    setrlimit(
        Resource::Nofile,
        Rlimit {
            current: Some(OPEN_FILES.try_into().unwrap()),
            maximum: getrlimit(Resource::Nofile).maximum,
        },
    )
    .unwrap();

    for number in 0..sessions {
        let agent = session(&format!("agent-{number}")).unwrap();
        store.write(agent, b"image", ids(1), (), at(NOW)).unwrap();
    }

    assert_eq!(sessions, store.artifacts(at(NOW)).unwrap().len());
    assert_eq!(
        Some(Duration::from_secs(24 * 60 * 60)),
        store.until_next_expiry(at(NOW)).unwrap()
    );
    assert_eq!(sessions, store.expire(at(NOW + DAY)).unwrap());
    assert!(names(&path).unwrap().is_empty());
}
