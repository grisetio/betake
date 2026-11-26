use std::fs::{self, DirBuilder, Metadata, Permissions};
use std::io::{self, ErrorKind};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{SocketAddr, UnixStream as ProbeStream};
use std::path::{Path, PathBuf};

use thiserror::Error;
use tokio::net::UnixListener;

const DIRECTORY_MODE: u32 = 0o700;
const SOCKET_MODE: u32 = 0o600;
const STAGING_DIRECTORY_BYTES: usize = 9;
const STAGING_ATTEMPTS: usize = 16;
const STAGED_NAME: &str = "s";
const NAME_ALPHABET: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
const SHARED_WRITE_BITS: u32 = 0o022;
const STICKY_BIT: u32 = 0o1000;
const ROOT_UID: u32 = 0;

#[derive(Debug, Error)]
pub enum SocketError {
    #[error(
        "BETAKE_SOCKET_PATH must hold a path where the broker can create its socket: {}",
        .0.display()
    )]
    InUse(PathBuf),
    #[error(
        "BETAKE_SOCKET_PATH must hold a path where the broker can create its socket: {}",
        .path.display()
    )]
    Unavailable { path: PathBuf, source: io::Error },
}

fn create_directory(directory: &Path) -> io::Result<()> {
    if let Some(parent) = directory.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    match DirBuilder::new().mode(DIRECTORY_MODE).create(directory) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists => Err(error),
        Ok(()) | Err(_) => Ok(()),
    }
}

fn remove_dead_socket(path: &Path) {
    let is_socket =
        fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_socket());
    if !is_socket {
        return;
    }
    if let Err(error) = ProbeStream::connect(path)
        && error.kind() == ErrorKind::ConnectionRefused
    {
        let _ = fs::remove_file(path);
    }
}

pub fn claim(path: &Path) -> Result<(), SocketError> {
    let unavailable = |source| SocketError::Unavailable {
        path: path.to_owned(),
        source,
    };
    addressable(path).map_err(unavailable)?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        create_directory(parent).map_err(unavailable)?;
    }
    remove_dead_socket(path);
    if path.exists() {
        return Err(SocketError::InUse(path.to_owned()));
    }
    Ok(())
}

fn addressable(path: &Path) -> io::Result<()> {
    SocketAddr::from_pathname(path).map(drop)
}

fn room(directory: &Path) -> usize {
    (1..)
        .take_while(|&bytes| addressable(&directory.join("x".repeat(bytes))).is_ok())
        .last()
        .unwrap_or(0)
}

fn staging_name(bytes: usize) -> io::Result<String> {
    let mut drawn = vec![0; bytes];
    getrandom::fill(&mut drawn).map_err(io::Error::other)?;
    let mut name: String = drawn
        .iter()
        .filter_map(|byte| {
            NAME_ALPHABET
                .get(usize::from(*byte) % NAME_ALPHABET.len())
                .copied()
                .map(char::from)
        })
        .collect();
    if bytes > 1 {
        name.replace_range(..1, ".");
    }
    Ok(name)
}

fn existing(directory: &Path) -> &Path {
    if directory.as_os_str().is_empty() {
        Path::new(".")
    } else {
        directory
    }
}

fn shields_entries(metadata: &Metadata) -> bool {
    let euid = rustix::process::geteuid().as_raw();
    let mode = metadata.mode();
    let trusted_owner = metadata.uid() == euid || metadata.uid() == ROOT_UID;
    let closed_or_sticky = mode & SHARED_WRITE_BITS == 0 || mode & STICKY_BIT != 0;
    metadata.is_dir() && trusted_owner && closed_or_sticky
}

fn shielded(anchor: &Path, device: u64) -> Option<PathBuf> {
    let anchor = existing(anchor);
    if fs::symlink_metadata(anchor).ok()?.is_symlink() {
        return None;
    }
    let resolved = fs::canonicalize(anchor).ok()?;
    let on_device = fs::symlink_metadata(&resolved).is_ok_and(|metadata| metadata.dev() == device);
    let every_step_shields = resolved
        .ancestors()
        .all(|step| fs::symlink_metadata(step).is_ok_and(|metadata| shields_entries(&metadata)));
    (on_device && every_step_shields).then_some(resolved)
}

fn anchors(parent: &Path) -> Vec<PathBuf> {
    let temp = std::env::temp_dir();
    let temp = fs::canonicalize(&temp).unwrap_or(temp);
    parent
        .ancestors()
        .map(Path::to_owned)
        .chain([temp])
        .collect()
}

fn folded_components(path: &Path) -> impl Iterator<Item = Vec<u8>> + '_ {
    path.components()
        .map(|component| component.as_os_str().as_bytes().to_ascii_lowercase())
}

fn same_path_ignoring_ascii_case(first: &Path, second: &Path) -> bool {
    folded_components(first).eq(folded_components(second))
}

struct Staging {
    directory: PathBuf,
    socket: PathBuf,
}

impl Staging {
    fn bind(beside: &Path) -> io::Result<(Self, UnixListener)> {
        let parent = beside.parent().unwrap_or_else(|| Path::new(""));
        let resolved_parent = fs::canonicalize(existing(parent))?;
        Self::bind_among(beside, anchors(&resolved_parent), staging_name)
    }

    fn bind_among(
        beside: &Path,
        anchors: impl IntoIterator<Item = PathBuf>,
        mut name: impl FnMut(usize) -> io::Result<String>,
    ) -> io::Result<(Self, UnixListener)> {
        let parent = beside.parent().unwrap_or_else(|| Path::new(""));
        let resolved_parent = fs::canonicalize(existing(parent))?;
        let device = fs::metadata(&resolved_parent)?.dev();
        let public = beside
            .file_name()
            .map_or_else(|| beside.to_owned(), |name| resolved_parent.join(name));
        let mut refused = None;
        for anchor in anchors {
            let Some(anchor) = shielded(&anchor, device) else {
                continue;
            };
            let Some(bytes) = room(&anchor)
                .checked_sub(STAGED_NAME.len() + 1)
                .filter(|&bytes| bytes > 0)
            else {
                continue;
            };
            let bytes = bytes.min(STAGING_DIRECTORY_BYTES);
            match Self::create_directory(&anchor, bytes, &public, &mut name) {
                Ok(directory) => return Self::bind_inside(directory),
                Err(error) => refused = Some(error),
            }
        }
        Err(refused.unwrap_or_else(|| {
            io::Error::other(
                "no directory on the socket's filesystem is closed to other users and can hold a private staging directory",
            )
        }))
    }

    fn create_directory(
        anchor: &Path,
        bytes: usize,
        beside: &Path,
        name: &mut impl FnMut(usize) -> io::Result<String>,
    ) -> io::Result<PathBuf> {
        let mut attempts = 1;
        loop {
            let directory = anchor.join(name(bytes)?);
            let created = if same_path_ignoring_ascii_case(&directory, beside) {
                Err(io::Error::from(ErrorKind::AlreadyExists))
            } else {
                DirBuilder::new().mode(DIRECTORY_MODE).create(&directory)
            };
            match created {
                Err(error)
                    if attempts < STAGING_ATTEMPTS && error.kind() == ErrorKind::AlreadyExists =>
                {
                    attempts += 1;
                }
                created => return created.map(|()| directory),
            }
        }
    }

    fn bind_inside(directory: PathBuf) -> io::Result<(Self, UnixListener)> {
        let staging = Self {
            socket: directory.join(STAGED_NAME),
            directory,
        };
        let listener = UnixListener::bind(&staging.socket)?;
        Ok((staging, listener))
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket);
        let _ = fs::remove_dir(&self.directory);
    }
}

#[derive(Debug)]
pub struct SocketFile {
    path: PathBuf,
    device: u64,
    inode: u64,
}

#[derive(Debug)]
pub struct Listening {
    listener: UnixListener,
    file: SocketFile,
}

impl Listening {
    pub fn bind(path: &Path) -> Result<Self, SocketError> {
        Self::bind_then(path, |path| {
            fs::set_permissions(path, Permissions::from_mode(SOCKET_MODE))
        })
    }

    fn bind_then(
        path: &Path,
        restrict: impl FnOnce(&Path) -> io::Result<()>,
    ) -> Result<Self, SocketError> {
        let unavailable = |source| SocketError::Unavailable {
            path: path.to_owned(),
            source,
        };
        addressable(path).map_err(unavailable)?;
        let (staging, listener) = Staging::bind(path).map_err(unavailable)?;
        let staged = &staging.socket;
        restrict(staged).map_err(unavailable)?;
        let metadata = fs::symlink_metadata(staged).map_err(unavailable)?;
        fs::hard_link(staged, path).map_err(|error| {
            if error.kind() == ErrorKind::AlreadyExists {
                SocketError::InUse(path.to_owned())
            } else {
                unavailable(error)
            }
        })?;
        drop(staging);
        let file = SocketFile {
            path: path.to_owned(),
            device: metadata.dev(),
            inode: metadata.ino(),
        };
        Ok(Self { listener, file })
    }

    pub fn split(self) -> (UnixListener, SocketFile) {
        (self.listener, self.file)
    }
}

impl Drop for SocketFile {
    fn drop(&mut self) {
        let ours = fs::symlink_metadata(&self.path)
            .is_ok_and(|metadata| metadata.dev() == self.device && metadata.ino() == self.inode);
        if ours {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::fs::{self, Permissions};
    use std::io;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};

    use tokio::runtime::Builder;

    use super::{
        Listening, STAGED_NAME, STAGING_DIRECTORY_BYTES, SocketError, Staging, claim, room,
        same_path_ignoring_ascii_case, staging_name,
    };

    fn scratch(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("betake-socket-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("scratch directory");
        fs::set_permissions(&directory, Permissions::from_mode(0o700)).expect("scratch mode");
        fs::canonicalize(&directory).expect("scratch resolved")
    }

    fn entries(directory: &Path) -> Vec<PathBuf> {
        fs::read_dir(directory)
            .expect("listing")
            .map(|entry| entry.expect("entry").path())
            .collect()
    }

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777
    }

    #[test]
    fn a_failed_mode_change_after_the_bind_leaves_no_socket() {
        let directory = scratch("mode");
        let path = directory.join("broker.sock");
        let runtime = Builder::new_current_thread()
            .enable_io()
            .build()
            .expect("runtime");
        let bound = runtime.block_on(async {
            Listening::bind_then(&path, |_| {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            })
        });
        assert!(matches!(bound, Err(SocketError::Unavailable { .. })));
        assert!(entries(&directory).is_empty());
        std::fs::remove_dir_all(&directory).expect("cleanup");
    }

    #[test]
    fn a_bound_socket_answers_at_its_path_with_only_the_owner_allowed() {
        let directory = scratch("bound");
        let path = directory.join("broker.sock");
        let runtime = Builder::new_current_thread()
            .enable_io()
            .build()
            .expect("runtime");
        let (listener, file) = runtime
            .block_on(async { Listening::bind(&path) })
            .expect("bound")
            .split();
        assert_eq!(vec![path.clone()], entries(&directory));
        assert_eq!(0o600, mode(&path));
        UnixStream::connect(&path).expect("connected");
        drop(listener);
        drop(file);
        assert!(entries(&directory).is_empty());
        std::fs::remove_dir_all(&directory).expect("cleanup");
    }

    #[test]
    fn a_file_that_takes_the_path_while_binding_is_neither_changed_nor_removed() {
        let directory = scratch("taken");
        let path = directory.join("broker.sock");
        let runtime = Builder::new_current_thread()
            .enable_io()
            .build()
            .expect("runtime");
        let bound = runtime.block_on(async {
            Listening::bind_then(&path, |staged| {
                fs::write(&path, b"other")?;
                fs::set_permissions(&path, Permissions::from_mode(0o644))?;
                fs::set_permissions(staged, Permissions::from_mode(0o600))
            })
        });
        assert!(matches!(bound, Err(SocketError::InUse(_))));
        assert_eq!(vec![path.clone()], entries(&directory));
        assert_eq!(0o644, mode(&path));
        assert_eq!(
            b"other".as_slice(),
            fs::read(&path).expect("kept").as_slice()
        );
        std::fs::remove_dir_all(&directory).expect("cleanup");
    }

    #[test]
    fn a_stopped_listener_removes_only_its_own_socket() {
        let directory = scratch("own");
        let path = directory.join("broker.sock");
        let runtime = Builder::new_current_thread()
            .enable_io()
            .build()
            .expect("runtime");
        let (listener, file) = runtime
            .block_on(async { Listening::bind(&path) })
            .expect("bound")
            .split();
        drop(listener);
        std::fs::remove_file(&path).expect("unlink");
        std::fs::write(&path, b"other").expect("replacement");
        drop(file);
        assert_eq!(
            b"other".as_slice(),
            std::fs::read(&path).expect("kept").as_slice()
        );
        std::fs::remove_dir_all(&directory).expect("cleanup");
    }

    #[test]
    fn a_path_too_long_for_clients_is_refused_before_anything_is_made() {
        let directory = scratch("long");
        let parent = directory.join("nested");
        let name = "x".repeat(room(&parent) + 1);
        assert!(name.len() > STAGING_DIRECTORY_BYTES + 1 + STAGED_NAME.len());
        let path = parent.join(name);
        assert!(matches!(claim(&path), Err(SocketError::Unavailable { .. })));
        let runtime = Builder::new_current_thread()
            .enable_io()
            .build()
            .expect("runtime");
        let bound = runtime.block_on(async { Listening::bind(&path) });
        assert!(matches!(bound, Err(SocketError::Unavailable { .. })));
        assert!(entries(&directory).is_empty());
        std::fs::remove_dir_all(&directory).expect("cleanup");
    }

    #[test]
    fn a_path_at_the_client_limit_binds_and_answers_whatever_its_name() {
        let directory = scratch("limit");
        let runtime = Builder::new_current_thread()
            .enable_io()
            .build()
            .expect("runtime");
        for name in ["s", "ab", "abc", "broker.socket"] {
            let parent = directory.join("d".repeat(room(&directory) - 1 - name.len()));
            fs::create_dir(&parent).expect("parent");
            let path = parent.join(name);
            assert_eq!(name.len(), room(&parent));
            claim(&path).expect("claimed");
            let (listener, file) = runtime
                .block_on(async { Listening::bind(&path) })
                .expect("bound")
                .split();
            assert_eq!(vec![parent.clone()], entries(&directory));
            assert_eq!(vec![path.clone()], entries(&parent));
            assert_eq!(0o600, mode(&path));
            UnixStream::connect(&path).expect("connected");
            drop(listener);
            drop(file);
            assert!(entries(&parent).is_empty());
            fs::remove_dir(&parent).expect("parent removed");
        }
        std::fs::remove_dir_all(&directory).expect("cleanup");
    }

    #[test]
    fn no_writable_directory_on_the_socket_filesystem_leaves_nothing_made() {
        let directory = scratch("locked");
        let locked = directory.join("locked");
        fs::create_dir(&locked).expect("locked");
        let parent = locked.join("d".repeat(room(&locked) - 1 - "ab".len()));
        fs::create_dir(&parent).expect("parent");
        let path = parent.join("ab");
        fs::set_permissions(&locked, Permissions::from_mode(0o500)).expect("locked mode");
        let writable = fs::create_dir(locked.join("probe")).is_ok();
        let runtime = Builder::new_current_thread()
            .enable_io()
            .build()
            .expect("runtime");
        let staged = runtime.block_on(async {
            Staging::bind_among(&path, [parent.clone(), locked.clone()], staging_name)
        });
        if !writable {
            assert!(staged.is_err());
            assert!(entries(&parent).is_empty());
            assert_eq!(vec![parent.clone()], entries(&locked));
        }
        drop(staged);
        fs::set_permissions(&locked, Permissions::from_mode(0o700)).expect("unlocked mode");
        std::fs::remove_dir_all(&directory).expect("cleanup");
    }

    #[test]
    fn only_a_directory_where_no_other_user_can_move_our_entries_anchors_staging() {
        let directory = scratch("anchors");
        let runtime = Builder::new_current_thread()
            .enable_io()
            .build()
            .expect("runtime");
        let target = directory.join("target");
        fs::create_dir(&target).expect("target");
        let linked = directory.join("linked");
        std::os::unix::fs::symlink(&target, &linked).expect("symlink");
        for (name, anchor_mode, accepted) in [
            ("shared", 0o777, false),
            ("group", 0o770, false),
            ("others", 0o703, false),
            ("sticky", 0o1777, true),
            ("private", 0o700, true),
            ("readable", 0o755, true),
        ] {
            let anchor = directory.join(name);
            fs::create_dir(&anchor).expect("anchor");
            fs::set_permissions(&anchor, Permissions::from_mode(anchor_mode)).expect("mode");
            let path = anchor.join("broker.sock");
            let staged = runtime
                .block_on(async { Staging::bind_among(&path, [anchor.clone()], staging_name) });
            assert_eq!(accepted, staged.is_ok(), "{name}");
            if let Ok((staging, _listener)) = &staged {
                assert_eq!(Some(anchor.as_path()), staging.directory.parent());
            } else {
                assert!(entries(&anchor).is_empty(), "{name}");
            }
            drop(staged);
            assert!(entries(&anchor).is_empty(), "{name}");
        }
        let path = linked.join("broker.sock");
        let staged =
            runtime.block_on(async { Staging::bind_among(&path, [linked.clone()], staging_name) });
        assert!(staged.is_err());
        assert!(entries(&target).is_empty());
        let inner = target.join("inner");
        fs::create_dir(&inner).expect("inner");
        fs::set_permissions(&inner, Permissions::from_mode(0o700)).expect("inner mode");
        let through = linked.join("inner");
        let path = through.join("broker.sock");
        let (staging, listener) = runtime
            .block_on(async { Staging::bind_among(&path, [through.clone()], staging_name) })
            .expect("staged");
        assert_eq!(Some(inner.as_path()), staging.directory.parent());
        drop(staging);
        drop(listener);
        assert!(entries(&inner).is_empty());
        std::fs::remove_dir_all(&directory).expect("cleanup");
    }

    #[test]
    fn a_private_anchor_inside_a_directory_other_users_can_write_is_refused() {
        let directory = scratch("ancestor");
        let runtime = Builder::new_current_thread()
            .enable_io()
            .build()
            .expect("runtime");
        for (name, parent_mode, accepted) in [
            ("shared", 0o777, false),
            ("group", 0o770, false),
            ("sticky", 0o1777, true),
            ("private", 0o700, true),
        ] {
            let parent = directory.join(name);
            let anchor = parent.join("anchor");
            fs::create_dir_all(&anchor).expect("anchor");
            fs::set_permissions(&anchor, Permissions::from_mode(0o700)).expect("anchor mode");
            fs::set_permissions(&parent, Permissions::from_mode(parent_mode)).expect("mode");
            let path = anchor.join("broker.sock");
            let staged = runtime
                .block_on(async { Staging::bind_among(&path, [anchor.clone()], staging_name) });
            assert_eq!(accepted, staged.is_ok(), "{name}");
            drop(staged);
            assert!(entries(&anchor).is_empty(), "{name}");
        }
        std::fs::remove_dir_all(&directory).expect("cleanup");
    }

    #[test]
    fn a_staging_name_that_matches_the_public_name_is_drawn_again() {
        let directory = scratch("public");
        let parent = directory.join("d".repeat(room(&directory) - 1 - 3));
        fs::create_dir(&parent).expect("parent");
        fs::set_permissions(&parent, Permissions::from_mode(0o700)).expect("parent mode");
        assert_eq!(3, room(&parent));
        let path = parent.join("s");
        let mut drawn = ["s", "t"].into_iter();
        let runtime = Builder::new_current_thread()
            .enable_io()
            .build()
            .expect("runtime");
        let (staging, listener) = runtime
            .block_on(async {
                Staging::bind_among(&path, [parent.clone()], |bytes| {
                    assert_eq!(1, bytes);
                    Ok(drawn.next().expect("name").to_owned())
                })
            })
            .expect("staged");
        assert_eq!(parent.join("t"), staging.directory);
        fs::hard_link(&staging.socket, &path).expect("linked");
        drop(staging);
        assert_eq!(vec![path.clone()], entries(&parent));
        drop(listener);
        std::fs::remove_dir_all(&directory).expect("cleanup");
    }

    #[test]
    fn a_staging_name_that_matches_the_public_name_in_another_case_is_drawn_again() {
        let directory = scratch("case");
        let parent = directory.join("d".repeat(room(&directory) - 1 - 3));
        fs::create_dir(&parent).expect("parent");
        fs::set_permissions(&parent, Permissions::from_mode(0o700)).expect("parent mode");
        let path = parent.join("S");
        let mut drawn = ["s", "t"].into_iter();
        let runtime = Builder::new_current_thread()
            .enable_io()
            .build()
            .expect("runtime");
        let (staging, listener) = runtime
            .block_on(async {
                Staging::bind_among(&path, [parent.clone()], |bytes| {
                    assert_eq!(1, bytes);
                    Ok(drawn.next().expect("name").to_owned())
                })
            })
            .expect("staged");
        assert_eq!(parent.join("t"), staging.directory);
        assert_eq!(None, drawn.next());
        fs::hard_link(&staging.socket, &path).expect("linked");
        drop(staging);
        assert_eq!(vec![path.clone()], entries(&parent));
        drop(listener);
        std::fs::remove_dir_all(&directory).expect("cleanup");
    }

    #[test]
    fn paths_match_by_component_whatever_their_separators_and_ascii_case() {
        for (first, second, same) in [
            ("/parent/s", "/parent//s", true),
            ("/parent/s", "/parent//S", true),
            ("parent//S/", "parent/s", true),
            ("/parent/s", "/parent/t", false),
            ("/parent/s", "/parent/s/t", false),
            ("/parent/s", "parent/s", false),
        ] {
            assert_eq!(
                same,
                same_path_ignoring_ascii_case(Path::new(first), Path::new(second)),
                "{first} {second}"
            );
        }
    }

    #[test]
    fn a_staging_name_that_matches_the_public_name_behind_a_doubled_separator_is_drawn_again() {
        let directory = scratch("separator");
        let parent = directory.join("d".repeat(room(&directory) - 1 - 3));
        fs::create_dir(&parent).expect("parent");
        fs::set_permissions(&parent, Permissions::from_mode(0o700)).expect("parent mode");
        for public in ["s", "S"] {
            let mut doubled = OsString::from(parent.as_os_str());
            doubled.push("//");
            doubled.push(public);
            let path = PathBuf::from(doubled);
            let mut drawn = ["s", "t"].into_iter();
            let runtime = Builder::new_current_thread()
                .enable_io()
                .build()
                .expect("runtime");
            let (staging, listener) = runtime
                .block_on(async {
                    Staging::bind_among(&path, [parent.clone()], |bytes| {
                        assert_eq!(1, bytes);
                        Ok(drawn.next().expect("name").to_owned())
                    })
                })
                .expect("staged");
            assert_eq!(parent.join("t"), staging.directory, "{public}");
            assert_eq!(None, drawn.next(), "{public}");
            fs::hard_link(&staging.socket, &path).expect("linked");
            drop(staging);
            assert_eq!(vec![parent.join(public)], entries(&parent), "{public}");
            drop(listener);
            fs::remove_file(&path).expect("public removed");
        }
        std::fs::remove_dir_all(&directory).expect("cleanup");
    }

    #[test]
    fn a_socket_inside_a_symlinked_parent_binds_through_its_resolved_anchor() {
        let directory = scratch("symlink-parent-bind");
        let target = directory.join("target");
        let link = directory.join("link");
        fs::create_dir(&target).expect("target");
        fs::set_permissions(&target, Permissions::from_mode(0o700)).expect("target mode");
        std::os::unix::fs::symlink(&target, &link).expect("symlink");
        let path = link.join("broker.sock");
        let runtime = Builder::new_current_thread()
            .enable_io()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let (staging, listener) = Staging::bind(&path).expect("staged through resolved target");
            assert_eq!(Some(target.as_path()), staging.directory.parent());
            drop(staging);
            drop(listener);
        });
        let listening = runtime
            .block_on(async {
                claim(&path)?;
                Listening::bind(&path)
            })
            .expect("bound through symlinked parent");
        assert!(super::ProbeStream::connect(&path).is_ok());
        drop(listening);
        assert!(entries(&target).is_empty());
        std::fs::remove_dir_all(&directory).expect("cleanup");
    }

    #[test]
    fn claim_accepts_a_single_component_relative_socket_path() {
        let path = Path::new("betake-claim-single-component-probe.sock");
        assert!(!path.exists());
        claim(path).expect("single-component relative path claimed");
        assert!(!path.exists());
    }
}
