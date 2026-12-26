use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use betake_artifacts::{
    Artifact, ArtifactId, ArtifactName, ArtifactStore, Captures, Downloads, Looks,
    MAX_ARTIFACT_BYTES, StoreError, Wall,
};
use betake_core::{SessionError, SessionId, SessionValue};

const NOW: i64 = 1_790_251_200_000_000;
const HOUR: i64 = 60 * 60 * 1_000_000;
const DAY: i64 = 24 * HOUR;

fn at(micros: i64) -> Wall {
    Wall::from_micros(micros)
}

fn id(digit: u8) -> ArtifactId {
    ArtifactId::from_random([digit; 16])
}

fn ids(first: u8) -> impl Iterator<Item = ArtifactId> {
    (first..).map(id)
}

const SESSION: SessionId = SessionId::DEFAULT;
const SESSION_NAME: &str = "session-default";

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

fn mode(path: &Path) -> io::Result<u32> {
    Ok(fs::symlink_metadata(path)?.mode() & 0o7777)
}

fn names(path: &Path) -> io::Result<Vec<String>> {
    let mut names = fs::read_dir(path)?
        .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
        .collect::<io::Result<Vec<_>>>()?;
    names.sort();
    Ok(names)
}

fn write_file(path: &Path, content: &[u8], mode: u32, modified: Option<i64>) -> io::Result<()> {
    fs::write(path, content)?;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    if let Some(micros) = modified {
        let when = SystemTime::UNIX_EPOCH + Duration::from_micros(micros.unsigned_abs());
        fs::File::options()
            .write(true)
            .open(path)?
            .set_modified(when)?;
    }
    Ok(())
}

#[test]
fn a_write_publishes_a_private_regular_file_under_an_opaque_id() {
    let scratch = Scratch::new("write").unwrap();
    let path = scratch.join("captures");
    let mut store = ArtifactStore::<Captures>::open(&path, at(NOW)).unwrap();

    let artifact_id = store
        .write(SESSION, b"sensitive artifact", ids(7), (), at(NOW))
        .unwrap();

    assert_eq!(id(7), artifact_id);
    let artifact = store.path_of(SESSION, &artifact_id, &());
    let shelf = path.join(SESSION_NAME);
    assert_eq!(shelf.join(artifact_id.to_string()), artifact);
    assert_eq!(
        b"sensitive artifact".as_slice(),
        fs::read(&artifact).unwrap()
    );
    assert_eq!(0o700, mode(&path).unwrap());
    assert_eq!(0o700, mode(&shelf).unwrap());
    assert!(fs::symlink_metadata(&artifact).unwrap().is_file());
    assert_eq!(0o600, mode(&artifact).unwrap());
    assert_eq!(NOW, fs::metadata(&artifact).unwrap().mtime() * 1_000_000);
    assert_eq!(vec![SESSION_NAME], names(&path).unwrap());
    assert_eq!(vec![artifact_id.to_string()], names(&shelf).unwrap());
}

#[test]
fn a_look_store_names_and_expires_only_its_own_artifacts() {
    let scratch = Scratch::new("looks").unwrap();
    let path = scratch.join("looks");
    let mut store = ArtifactStore::<Looks>::open(&path, at(NOW)).unwrap();
    let artifact_id = store.write(SESSION, b"image", ids(1), (), at(NOW)).unwrap();
    let foreign = path.join("0".repeat(32));
    write_file(&foreign, b"other", 0o644, None).unwrap();

    let artifact = store.path_of(SESSION, &artifact_id, &());
    assert_eq!(
        path.join(SESSION_NAME).join(format!("{artifact_id}.png")),
        artifact
    );
    assert_eq!(b"image".as_slice(), fs::read(&artifact).unwrap());
    assert_eq!(0o600, mode(&artifact).unwrap());
    assert!(format!("../{artifact_id}").parse::<ArtifactId>().is_err());

    assert_eq!(1, store.expire(at(NOW + 2 * DAY)).unwrap());
    assert!(!artifact.exists());
    assert!(foreign.exists());
}

#[test]
fn a_download_store_keeps_a_safe_name_after_the_opaque_id() {
    let scratch = Scratch::new("downloads").unwrap();
    let path = scratch.join("downloads");
    let mut store = ArtifactStore::<Downloads>::open(&path, at(NOW)).unwrap();
    let name: ArtifactName = "statement-2026-03.csv".parse().unwrap();
    let artifact_id = store
        .write(SESSION, b"date,amount\n", ids(2), name.clone(), at(NOW))
        .unwrap();
    let foreign = path.join("0".repeat(32));
    write_file(&foreign, b"other", 0o644, None).unwrap();

    let artifact = store.path_of(SESSION, &artifact_id, &name);
    assert_eq!(
        path.join(SESSION_NAME)
            .join(format!("{artifact_id}-statement-2026-03.csv")),
        artifact
    );
    assert_eq!(b"date,amount\n".as_slice(), fs::read(&artifact).unwrap());
    assert_eq!(0o600, mode(&artifact).unwrap());
    assert_eq!(
        vec![Artifact {
            session: Some(SESSION),
            id: artifact_id,
            name
        }],
        store.artifacts(at(NOW)).unwrap()
    );
    assert_eq!(1, store.purge().unwrap());
    assert!(!artifact.exists());
    assert!(foreign.exists());

    let name: ArtifactName = "a.txt".parse().unwrap();
    let kept_id = store
        .write(SESSION, b"x", ids(3), name.clone(), at(NOW))
        .unwrap();
    let kept = store.path_of(SESSION, &kept_id, &name);
    assert_eq!(1, store.expire(at(NOW + 2 * DAY)).unwrap());
    assert!(!kept.exists());
}

#[test]
fn open_expires_only_artifacts_at_least_24_hours_old() {
    let scratch = Scratch::new("expiry").unwrap();
    let path = scratch.join("captures");
    let artifact_id = ArtifactStore::<Captures>::open(&path, at(NOW))
        .unwrap()
        .write(SESSION, b"sensitive artifact", ids(4), (), at(NOW))
        .unwrap();
    let artifact = path.join(SESSION_NAME).join(artifact_id.to_string());

    for (now, kept) in [
        (NOW - DAY, true),
        (NOW - HOUR, true),
        (NOW + DAY - 1, true),
        (NOW + DAY, false),
    ] {
        ArtifactStore::<Captures>::open(&path, at(now)).unwrap();
        assert_eq!(kept, artifact.exists(), "{now}");
    }
}

#[test]
fn the_next_expiry_is_the_earliest_artifacts_delay() {
    let scratch = Scratch::new("next-expiry").unwrap();
    let path = scratch.join("captures");
    let mut store = ArtifactStore::<Captures>::open(&path, at(NOW)).unwrap();

    assert_eq!(None, store.until_next_expiry(at(NOW)).unwrap());
    store.write(SESSION, b"first", ids(5), (), at(NOW)).unwrap();
    store
        .write(SESSION, b"second", ids(6), (), at(NOW + HOUR))
        .unwrap();

    assert_eq!(
        Some(Duration::from_secs(23 * 60 * 60)),
        store.until_next_expiry(at(NOW + HOUR)).unwrap()
    );
    assert_eq!(
        Some(Duration::ZERO),
        store.until_next_expiry(at(NOW + 3 * DAY)).unwrap()
    );
}

#[test]
fn open_expires_abandoned_temporaries() {
    let scratch = Scratch::new("orphan").unwrap();
    let path = scratch.join("captures");
    ArtifactStore::<Captures>::open(&path, at(NOW)).unwrap();
    let orphan = path.join(format!(".{}.tmp", "b".repeat(32)));
    write_file(
        &orphan,
        b"partial sensitive artifact",
        0o600,
        Some(NOW - 25 * HOUR),
    )
    .unwrap();

    ArtifactStore::<Captures>::open(&path, at(NOW)).unwrap();

    assert!(!orphan.exists());
}

#[test]
fn purge_removes_artifacts_and_temporaries_and_counts_the_artifacts() {
    let scratch = Scratch::new("purge").unwrap();
    let path = scratch.join("captures");
    let mut store = ArtifactStore::<Captures>::open(&path, at(NOW)).unwrap();
    store.write(SESSION, b"first", ids(1), (), at(NOW)).unwrap();
    store
        .write(SESSION, b"second", ids(2), (), at(NOW))
        .unwrap();
    write_file(
        &path
            .join(SESSION_NAME)
            .join(format!(".{}.tmp", "c".repeat(32))),
        b"partial",
        0o600,
        None,
    )
    .unwrap();
    write_file(&path.join("unrelated"), b"leave alone", 0o644, None).unwrap();

    assert_eq!(2, store.purge().unwrap());

    assert_eq!(vec!["unrelated"], names(&path).unwrap());
}

#[test]
fn a_full_download_survives_reopening_and_one_extra_byte_is_never_published()
-> Result<(), Box<dyn std::error::Error>> {
    let scratch = Scratch::new("download-limit")?;
    let path = scratch.join("downloads");
    let mut store = ArtifactStore::<Downloads>::open(&path, at(NOW))?;
    let name = "full.bin".parse::<ArtifactName>()?;
    let limit = 45 * 1024 * 1024;
    let bytes = vec![b'x'; limit];
    let saved = store.write(SESSION, &bytes, ids(1), name.clone(), at(NOW))?;
    let mut entry = store.begin(SESSION, ids(2), name.clone(), at(NOW))?;
    entry.write_all(&bytes)?;
    assert!(matches!(
        entry.write_all(b"x"),
        Err(StoreError::TooLarge { .. })
    ));
    drop(entry);
    drop(store);
    let mut reopened = ArtifactStore::<Downloads>::open(&path, at(NOW))?;
    assert_eq!(
        limit as u64,
        fs::metadata(reopened.path_of(SESSION, &saved, &name))?.len()
    );
    assert_eq!(1, reopened.artifacts(at(NOW))?.len());
    assert_eq!(1, names(&path.join(SESSION_NAME))?.len());
    Ok(())
}

#[test]
fn a_write_takes_25_mib_and_refuses_more_leaving_nothing_behind() {
    let scratch = Scratch::new("limit").unwrap();
    let path = scratch.join("captures");
    let mut store = ArtifactStore::<Captures>::open(&path, at(NOW)).unwrap();
    let limit = usize::try_from(MAX_ARTIFACT_BYTES).unwrap();

    let artifact_id = store
        .write(SESSION, &vec![b'x'; limit], ids(1), (), at(NOW))
        .unwrap();
    let refused = store.write(SESSION, &vec![b'x'; limit + 1], ids(2), (), at(NOW));
    let mut entry = store.begin(SESSION, ids(3), (), at(NOW)).unwrap();
    entry.write_all(&vec![b'x'; limit]).unwrap();
    let streamed = entry.write_all(b"x");
    drop(entry);

    assert!(matches!(refused, Err(StoreError::TooLarge { .. })));
    assert!(matches!(streamed, Err(StoreError::TooLarge { .. })));
    assert!(
        StoreError::TooLarge {
            limit: MAX_ARTIFACT_BYTES
        }
        .to_string()
        .contains("25 MiB")
    );
    let shelf = path.join(SESSION_NAME);
    assert_eq!(
        MAX_ARTIFACT_BYTES,
        fs::metadata(shelf.join(artifact_id.to_string()))
            .unwrap()
            .len()
    );
    assert_eq!(vec![artifact_id.to_string()], names(&shelf).unwrap());
}

#[test]
fn an_entry_dropped_before_it_is_published_leaves_nothing_behind() {
    let scratch = Scratch::new("dropped").unwrap();
    let path = scratch.join("downloads");
    let mut store = ArtifactStore::<Downloads>::open(&path, at(NOW)).unwrap();

    let mut entry = store
        .begin(SESSION, ids(1), "a.txt".parse().unwrap(), at(NOW))
        .unwrap();
    entry.write_all(b"half").unwrap();
    assert_eq!(
        vec![format!(".{}.tmp", id(1))],
        names(&path.join(SESSION_NAME)).unwrap()
    );
    drop(entry);

    assert!(names(&path).unwrap().is_empty());
}

#[test]
fn a_symlink_swapped_in_for_the_temporary_is_refused_and_not_published() {
    let scratch = Scratch::new("temporary-link").unwrap();
    let path = scratch.join("captures");
    let mut store = ArtifactStore::<Captures>::open(&path, at(NOW)).unwrap();
    let target = scratch.join("outside");
    write_file(&target, b"keep", 0o600, None).unwrap();
    let temporary = path.join(SESSION_NAME).join(format!(".{}.tmp", id(1)));

    let mut entry = store.begin(SESSION, ids(1), (), at(NOW)).unwrap();
    entry.write_all(b"written").unwrap();
    fs::remove_file(&temporary).unwrap();
    symlink(&target, &temporary).unwrap();

    assert!(matches!(entry.publish(), Err(StoreError::UnsafeArtifact)));
    assert!(names(&path).unwrap().is_empty());
    assert_eq!(b"keep".as_slice(), fs::read(&target).unwrap());
}

#[test]
fn a_taken_id_moves_the_write_to_the_next_until_eight_are_spent() {
    let scratch = Scratch::new("taken").unwrap();
    let path = scratch.join("captures");
    let mut store = ArtifactStore::<Captures>::open(&path, at(NOW)).unwrap();
    let shelf = path.join(SESSION_NAME);
    fs::create_dir(&shelf).unwrap();
    write_file(&shelf.join(format!(".{}.tmp", id(1))), b"", 0o600, None).unwrap();
    write_file(&shelf.join(id(2).to_string()), b"older", 0o600, None).unwrap();

    assert_eq!(
        id(3),
        store.write(SESSION, b"new", ids(1), (), at(NOW)).unwrap()
    );
    assert_eq!(
        b"older".as_slice(),
        fs::read(shelf.join(id(2).to_string())).unwrap()
    );

    let taken = [1, 2, 3, 2, 3, 2, 3, 2].map(id);
    let refused = store.write(SESSION, b"x", taken.into_iter().chain(ids(9)), (), at(NOW));
    assert!(matches!(refused, Err(StoreError::NoFreeIdentifier)));
    assert_eq!(
        vec![
            format!(".{}.tmp", id(1)),
            id(2).to_string(),
            id(3).to_string()
        ],
        names(&shelf).unwrap()
    );
}

#[test]
fn the_directory_is_made_private_and_a_live_artifact_must_be_private() {
    let scratch = Scratch::new("modes").unwrap();
    let path = scratch.join("captures");
    fs::create_dir(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    let mut store = ArtifactStore::<Captures>::open(&path, at(NOW)).unwrap();
    assert_eq!(0o700, mode(&path).unwrap());

    let artifact_id = store.write(SESSION, b"x", ids(1), (), at(NOW)).unwrap();
    let artifact = store.path_of(SESSION, &artifact_id, &());
    let shelf = path.join(SESSION_NAME);
    for directory in [&path, &shelf] {
        fs::set_permissions(directory, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::set_permissions(&artifact, fs::Permissions::from_mode(0o644)).unwrap();

    assert!(matches!(
        store.until_next_expiry(at(NOW)),
        Err(StoreError::UnsafeArtifact)
    ));
    assert_eq!(0o700, mode(&path).unwrap());
    assert_eq!(0o700, mode(&shelf).unwrap());
    assert!(matches!(
        store.expire(at(NOW)),
        Err(StoreError::UnsafeArtifact)
    ));
    assert!(matches!(
        ArtifactStore::<Captures>::open(&path, at(NOW)),
        Err(StoreError::UnsafeArtifact)
    ));
    assert_eq!(1, store.expire(at(NOW + DAY)).unwrap());
}

#[test]
fn a_symlink_in_place_of_the_directory_is_refused() {
    let scratch = Scratch::new("directory-link").unwrap();
    let target = scratch.join("actual");
    fs::create_dir(&target).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).unwrap();
    let link = scratch.join("captures");
    symlink(&target, &link).unwrap();

    assert!(matches!(
        ArtifactStore::<Captures>::open(&link, at(NOW)),
        Err(StoreError::Unavailable(_))
    ));
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    assert!(names(&target).unwrap().is_empty());

    let path = scratch.join("looks");
    let mut store = ArtifactStore::<Looks>::open(&path, at(NOW)).unwrap();
    fs::rename(&path, scratch.join("moved")).unwrap();
    symlink(&target, &path).unwrap();
    assert!(matches!(
        store.write(SESSION, b"x", ids(1), (), at(NOW)),
        Err(StoreError::Unavailable(_))
    ));
    assert!(names(&target).unwrap().is_empty());
    assert!(names(&scratch.join("moved")).unwrap().is_empty());
}

#[test]
fn the_store_follows_its_path_when_the_directory_is_replaced_or_removed() {
    let scratch = Scratch::new("replaced").unwrap();
    let path = scratch.join("captures");
    let mut store = ArtifactStore::<Captures>::open(&path, at(NOW)).unwrap();
    fs::rename(&path, scratch.join("old")).unwrap();

    assert!(matches!(
        store.write(SESSION, b"x", ids(1), (), at(NOW)),
        Err(StoreError::Unavailable(_))
    ));

    fs::create_dir(&path).unwrap();
    let artifact_id = store.write(SESSION, b"x", ids(1), (), at(NOW)).unwrap();
    assert_eq!(
        vec![artifact_id.to_string()],
        names(&path.join(SESSION_NAME)).unwrap()
    );
    assert_eq!(0o700, mode(&path).unwrap());
    assert!(names(&scratch.join("old")).unwrap().is_empty());
}

#[test]
fn a_symlink_in_place_of_an_artifact_is_refused_and_its_target_kept() {
    let scratch = Scratch::new("artifact-link").unwrap();
    let path = scratch.join("captures");
    let mut store = ArtifactStore::<Captures>::open(&path, at(NOW)).unwrap();
    let target = scratch.join("outside");
    write_file(&target, b"keep", 0o600, None).unwrap();
    let shelf = path.join(SESSION_NAME);
    fs::create_dir(&shelf).unwrap();
    let link = shelf.join("a".repeat(32));
    symlink(&target, &link).unwrap();

    assert!(matches!(store.purge(), Err(StoreError::UnsafeArtifact)));
    assert!(matches!(
        store.expire(at(NOW + 2 * DAY)),
        Err(StoreError::UnsafeArtifact)
    ));
    assert!(matches!(
        store.artifacts(at(NOW)),
        Err(StoreError::UnsafeArtifact)
    ));

    assert_eq!(b"keep".as_slice(), fs::read(&target).unwrap());
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
}

#[test]
fn each_session_keeps_its_artifacts_in_its_own_directory() {
    let scratch = Scratch::new("sessions").unwrap();
    let path = scratch.join("looks");
    let mut store = ArtifactStore::<Looks>::open(&path, at(NOW)).unwrap();
    let other = session("agent-7").unwrap();

    let mine = store.write(SESSION, b"mine", ids(1), (), at(NOW)).unwrap();
    let theirs = store.write(other, b"theirs", ids(2), (), at(NOW)).unwrap();

    for (session, id) in [(SESSION, mine), (other, theirs)] {
        let shelf = path.join(session.to_string());
        assert_eq!(
            Some(shelf.as_path()),
            store.path_of(session, &id, &()).parent()
        );
        assert_eq!(vec![format!("{id}.png")], names(&shelf).unwrap());
        assert_eq!(0o700, mode(&shelf).unwrap());
    }
    let mut shelves = vec![SESSION_NAME.to_owned(), other.to_string()];
    shelves.sort();
    assert_eq!(shelves, names(&path).unwrap());
    assert_eq!(
        vec![
            Artifact {
                session: Some(SESSION),
                id: mine,
                name: ()
            },
            Artifact {
                session: Some(other),
                id: theirs,
                name: ()
            },
        ],
        store.artifacts(at(NOW)).unwrap()
    );
}

#[test]
fn a_session_directory_goes_with_its_last_artifact_and_leaves_other_sessions_alone() {
    let scratch = Scratch::new("session-expiry").unwrap();
    let path = scratch.join("captures");
    let mut store = ArtifactStore::<Captures>::open(&path, at(NOW)).unwrap();
    let other = session("agent-7").unwrap();
    store.write(SESSION, b"old", ids(1), (), at(NOW)).unwrap();
    let kept = store
        .write(other, b"new", ids(2), (), at(NOW + HOUR))
        .unwrap();

    assert_eq!(
        Some(Duration::from_secs(23 * 60 * 60)),
        store.until_next_expiry(at(NOW + HOUR)).unwrap()
    );
    assert_eq!(1, store.expire(at(NOW + DAY)).unwrap());
    assert_eq!(vec![other.to_string()], names(&path).unwrap());
    assert_eq!(
        vec![kept.to_string()],
        names(&path.join(other.to_string())).unwrap()
    );

    store
        .write(SESSION, b"back", ids(3), (), at(NOW + DAY))
        .unwrap();
    assert_eq!(2, store.purge().unwrap());
    assert!(names(&path).unwrap().is_empty());
    assert_eq!(None, store.until_next_expiry(at(NOW + DAY)).unwrap());
}

#[test]
fn a_session_directory_with_a_foreign_file_outlives_its_artifacts() {
    let scratch = Scratch::new("session-foreign").unwrap();
    let path = scratch.join("captures");
    let mut store = ArtifactStore::<Captures>::open(&path, at(NOW)).unwrap();
    store.write(SESSION, b"old", ids(1), (), at(NOW)).unwrap();
    let foreign = path.join(SESSION_NAME).join("unrelated");
    write_file(&foreign, b"leave alone", 0o644, None).unwrap();

    assert_eq!(1, store.expire(at(NOW + DAY)).unwrap());

    assert_eq!(vec!["unrelated"], names(&path.join(SESSION_NAME)).unwrap());
}

#[test]
fn artifacts_an_older_betake_stored_without_a_session_still_expire_and_purge() {
    let scratch = Scratch::new("unpartitioned").unwrap();
    let path = scratch.join("looks");
    let mut store = ArtifactStore::<Looks>::open(&path, at(NOW)).unwrap();
    let place = |digit: u8, modified: i64| {
        let look = path.join(format!("{}.png", id(digit)));
        write_file(&look, b"older layout", 0o600, Some(modified)).unwrap();
        look
    };
    let older = place(1, NOW);
    let newer = place(2, NOW + HOUR);

    assert_eq!(
        vec![None, None],
        store
            .artifacts(at(NOW + HOUR))
            .unwrap()
            .into_iter()
            .map(|artifact| artifact.session)
            .collect::<Vec<_>>()
    );
    assert_eq!(1, store.expire(at(NOW + DAY)).unwrap());
    assert!(!older.exists());
    assert!(newer.exists());
    assert_eq!(1, store.purge().unwrap());
    assert!(!newer.exists());
}

#[test]
fn a_symlink_in_place_of_a_session_directory_is_refused_and_its_target_kept() {
    let scratch = Scratch::new("session-link").unwrap();
    let path = scratch.join("downloads");
    let mut store = ArtifactStore::<Captures>::open(&path, at(NOW)).unwrap();
    let target = scratch.join("outside");
    fs::create_dir(&target).unwrap();
    let kept = target.join(id(1).to_string());
    write_file(&kept, b"keep", 0o600, Some(NOW)).unwrap();
    symlink(&target, path.join(SESSION_NAME)).unwrap();

    assert!(matches!(
        store.write(SESSION, b"x", ids(2), (), at(NOW)),
        Err(StoreError::Unavailable(_))
    ));
    assert!(matches!(
        store.expire(at(NOW + 2 * DAY)),
        Err(StoreError::Unavailable(_))
    ));
    assert!(matches!(store.purge(), Err(StoreError::Unavailable(_))));
    assert_eq!(vec![id(1).to_string()], names(&target).unwrap());
}
