use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::ops::Deref;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags};
use rustix::io::Errno;

const STAGED_SUFFIX: &str = ".staged";
const STAGED_FILE_ATTEMPTS: u32 = 100;
const LOCK_OPEN_ATTEMPTS: u32 = 16;
const MADE_DIRECTORY_MODE: Mode = Mode::RWXU.union(Mode::RWXG).union(Mode::RWXO);
const MADE_FILE_MODE: Mode = Mode::RUSR
    .union(Mode::WUSR)
    .union(Mode::RGRP)
    .union(Mode::WGRP)
    .union(Mode::ROTH)
    .union(Mode::WOTH);

static STAGED_FILES: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy)]
enum Made {
    Exactly(Mode),
    UnderUmask,
}

impl Made {
    fn created(self) -> Mode {
        match self {
            Self::Exactly(mode) => mode,
            Self::UnderUmask => MADE_FILE_MODE,
        }
    }
}

#[derive(Debug)]
pub struct Directory {
    path: PathBuf,
    handle: OwnedFd,
}

impl Directory {
    pub fn open(path: &Path) -> io::Result<Self> {
        let handle = rustix::fs::open(
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Ok(Self {
            path: path.to_path_buf(),
            handle,
        })
    }

    pub fn open_in(&self, name: &OsStr) -> io::Result<Self> {
        let handle = rustix::fs::openat(
            &self.handle,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Ok(Self {
            path: self.join(name),
            handle,
        })
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            path: self.path.clone(),
            handle: self.handle.try_clone()?,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn join(&self, name: impl AsRef<OsStr>) -> PathBuf {
        self.path.join(name.as_ref())
    }

    pub(crate) fn open_or_make_in(&self, name: &OsStr) -> io::Result<Self> {
        match rustix::fs::mkdirat(&self.handle, name, MADE_DIRECTORY_MODE) {
            Ok(()) | Err(Errno::EXIST) => self.open_in(name),
            Err(error) => Err(error.into()),
        }
    }

    pub(crate) fn kind_of(&self, name: &OsStr) -> io::Result<Option<FileType>> {
        match rustix::fs::statat(&self.handle, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(found) => Ok(Some(FileType::from_raw_mode(found.st_mode))),
            Err(Errno::NOENT) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub(crate) fn read_file(&self, name: &OsStr) -> io::Result<Option<Vec<u8>>> {
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let handle = match rustix::fs::openat(&self.handle, name, flags, Mode::empty()) {
            Ok(handle) => handle,
            Err(Errno::NOENT | Errno::LOOP) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if FileType::from_raw_mode(rustix::fs::fstat(&handle)?.st_mode) != FileType::RegularFile {
            return Ok(None);
        }
        let mut content = Vec::new();
        File::from(handle).read_to_end(&mut content)?;
        Ok(Some(content))
    }

    pub(crate) fn write_new(&self, name: &OsStr, payload: &[u8], mode: Mode) -> io::Result<()> {
        self.write_new_as(name, payload, Made::Exactly(mode))
    }

    pub(crate) fn write_new_under_umask(&self, name: &OsStr, payload: &[u8]) -> io::Result<()> {
        self.write_new_as(name, payload, Made::UnderUmask)
    }

    pub(crate) fn replace(&self, name: &OsStr, payload: &[u8], mode: Mode) -> io::Result<()> {
        self.replace_as(name, payload, Made::Exactly(mode))
    }

    pub(crate) fn replace_under_umask(&self, name: &OsStr, payload: &[u8]) -> io::Result<()> {
        self.replace_as(name, payload, Made::UnderUmask)
    }

    pub(crate) fn rename(&self, from: &OsStr, to: &OsStr) -> io::Result<()> {
        Ok(rustix::fs::renameat(&self.handle, from, &self.handle, to)?)
    }

    pub(crate) fn remove_file(&self, name: &OsStr) -> io::Result<()> {
        match rustix::fs::unlinkat(&self.handle, name, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    pub(crate) fn remove(&self, name: &OsStr) -> io::Result<()> {
        if self.kind_of(name)? != Some(FileType::Directory) {
            return self.remove_file(name);
        }
        let opened = self.open_in(name)?;
        for entry in opened.names()? {
            opened.remove(&entry)?;
        }
        self.remove_directory(name)
    }

    pub(crate) fn remove_what_it_can(&self, name: &OsStr) {
        if self.kind_of(name).ok().flatten() == Some(FileType::Directory) {
            self.remove_tree_keeping_what_resists(name);
        }
    }

    pub(crate) fn remove_held(&self, name: &OsStr, held: &Directory) {
        held.empty_keeping_what_resists();
        if self.holds(name, held) {
            let _ = self.remove_directory(name);
        }
    }

    pub(crate) fn rename_held(&self, from: &OsStr, held: &Directory, to: &OsStr) -> bool {
        self.holds(from, held) && self.rename(from, to).is_ok()
    }

    pub(crate) fn holds(&self, name: &OsStr, held: &Directory) -> bool {
        match (
            rustix::fs::statat(&self.handle, name, AtFlags::SYMLINK_NOFOLLOW),
            rustix::fs::fstat(&held.handle),
        ) {
            (Ok(found), Ok(opened)) => same_file(&found, &opened),
            (Err(_), _) | (_, Err(_)) => false,
        }
    }

    pub(crate) fn encloses(&self, path: &Path) -> io::Result<bool> {
        let opened = rustix::fs::fstat(&self.handle)?;
        for ancestor in path.ancestors() {
            match rustix::fs::stat(ancestor) {
                Ok(found) if same_file(&found, &opened) => return Ok(true),
                Ok(_) | Err(Errno::NOENT | Errno::NOTDIR) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(false)
    }

    pub(crate) fn encloses_directory(&self, candidate: &Directory) -> io::Result<bool> {
        let opened = rustix::fs::fstat(&self.handle)?;
        let mut current = candidate.try_clone()?;
        let mut current_stat = rustix::fs::fstat(&current.handle)?;
        loop {
            if same_file(&current_stat, &opened) {
                return Ok(true);
            }
            let parent = current.open_in(OsStr::new(".."))?;
            let parent_stat = rustix::fs::fstat(&parent.handle)?;
            if same_file(&parent_stat, &current_stat) {
                return Ok(false);
            }
            current = parent;
            current_stat = parent_stat;
        }
    }

    pub(crate) fn link(&self, target: &Path, name: &OsStr) -> io::Result<()> {
        Ok(rustix::fs::symlinkat(target, &self.handle, name)?)
    }

    pub(crate) fn read_link(&self, name: &OsStr) -> io::Result<PathBuf> {
        let target = rustix::fs::readlinkat(&self.handle, name, Vec::new())?;
        Ok(PathBuf::from(OsString::from_vec(target.into_bytes())))
    }

    pub(crate) fn names(&self) -> io::Result<Vec<OsString>> {
        let mut names = Vec::new();
        for entry in Dir::read_from(&self.handle)? {
            let name = entry?.file_name().to_bytes().to_vec();
            if name != b"." && name != b".." {
                names.push(OsString::from_vec(name));
            }
        }
        Ok(names)
    }

    pub(crate) fn lock(&self, name: &OsStr, mode: Mode) -> io::Result<File> {
        let create =
            OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let open = OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut opened = None;
        for _ in 0..LOCK_OPEN_ATTEMPTS {
            match rustix::fs::openat(&self.handle, name, create, mode) {
                Ok(descriptor) => {
                    opened = Some(descriptor);
                    break;
                }
                Err(Errno::EXIST) => {
                    match rustix::fs::openat(&self.handle, name, open, Mode::empty()) {
                        Ok(descriptor) => {
                            opened = Some(descriptor);
                            break;
                        }
                        Err(Errno::NOENT) => {}
                        Err(error) => return Err(error.into()),
                    }
                }
                Err(error) => return Err(error.into()),
            }
        }
        let held = File::from(opened.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?);
        held.lock()?;
        Ok(held)
    }

    pub(crate) fn copy_file(&self, source: &Path, name: &OsStr) -> io::Result<()> {
        let from = open_source(source)?;
        if !clone_file(&from, self, name)? {
            write_copy(from, self, name)?;
        }
        Ok(())
    }

    fn write_new_as(&self, name: &OsStr, payload: &[u8], made: Made) -> io::Result<()> {
        let file = self.create_file(name, made.created())?;
        write_made(File::from(file), payload, made)
    }

    fn replace_as(&self, name: &OsStr, payload: &[u8], made: Made) -> io::Result<()> {
        let (staged, file) = self.stage_file(name, made)?;
        let replaced = write_made(file, payload, made).and_then(|()| self.rename(&staged, name));
        if replaced.is_err() {
            let _ = self.remove_file(&staged);
        }
        replaced
    }

    fn stage_file(&self, name: &OsStr, made: Made) -> io::Result<(OsString, File)> {
        for _ in 0..STAGED_FILE_ATTEMPTS {
            let staged = staged_file_name(name);
            match self.create_file(&staged, made.created()) {
                Ok(file) => return Ok((staged, File::from(file))),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::from(io::ErrorKind::AlreadyExists))
    }

    fn remove_directory(&self, name: &OsStr) -> io::Result<()> {
        match rustix::fs::unlinkat(&self.handle, name, AtFlags::REMOVEDIR) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    fn remove_tree_keeping_what_resists(&self, name: &OsStr) {
        if let Ok(opened) = self.open_in(name) {
            opened.empty_keeping_what_resists();
        }
        let _ = self.remove_directory(name);
    }

    fn empty_keeping_what_resists(&self) {
        for entry in self.names().unwrap_or_default() {
            if self.kind_of(&entry).ok().flatten() == Some(FileType::Directory) {
                self.remove_tree_keeping_what_resists(&entry);
            } else {
                let _ = self.remove_file(&entry);
            }
        }
    }

    fn create_file(&self, name: &OsStr, mode: Mode) -> io::Result<OwnedFd> {
        Ok(rustix::fs::openat(
            &self.handle,
            name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            mode,
        )?)
    }
}

impl AsFd for Directory {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.handle.as_fd()
    }
}

#[derive(Debug)]
pub struct PrivateDirectory(Directory);

impl PrivateDirectory {
    pub fn checked(directory: Directory) -> io::Result<Self> {
        let found = rustix::fs::fstat(&directory)?;
        let owner_only = FileType::from_raw_mode(found.st_mode) == FileType::Directory
            && Mode::from_raw_mode(found.st_mode) == Mode::RWXU;
        if owner_only {
            Ok(Self(directory))
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "protected directory must have mode 0700: {}",
                    directory.path().display()
                ),
            ))
        }
    }
}

impl Deref for PrivateDirectory {
    type Target = Directory;

    fn deref(&self) -> &Directory {
        &self.0
    }
}

pub(crate) fn staged_name(name: &OsStr) -> OsString {
    let mut staged = OsString::from(".");
    staged.push(name);
    staged.push(STAGED_SUFFIX);
    staged
}

fn staged_file_name(name: &OsStr) -> OsString {
    let mut staged = OsString::from(".");
    staged.push(name);
    staged.push(format!(
        ".{}-{}",
        std::process::id(),
        STAGED_FILES.fetch_add(1, Ordering::Relaxed)
    ));
    staged.push(STAGED_SUFFIX);
    staged
}

fn same_file(found: &rustix::fs::Stat, other: &rustix::fs::Stat) -> bool {
    (found.st_dev, found.st_ino) == (other.st_dev, other.st_ino)
}

fn write_made(mut file: File, payload: &[u8], made: Made) -> io::Result<()> {
    file.write_all(payload)?;
    match made {
        Made::Exactly(mode) => Ok(rustix::fs::fchmod(&file, mode)?),
        Made::UnderUmask => Ok(()),
    }
}

fn open_source(source: &Path) -> io::Result<OwnedFd> {
    Ok(rustix::fs::open(
        source,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?)
}

#[cfg(target_vendor = "apple")]
fn clone_file(from: &OwnedFd, parent: &Directory, name: &OsStr) -> io::Result<bool> {
    match rustix::fs::fclonefileat(from, parent, name, rustix::fs::CloneFlags::NOFOLLOW) {
        Ok(()) => Ok(true),
        Err(Errno::XDEV | Errno::NOTSUP) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

#[cfg(not(target_vendor = "apple"))]
fn clone_file(_from: &OwnedFd, _parent: &Directory, _name: &OsStr) -> io::Result<bool> {
    Ok(false)
}

fn write_copy(from: OwnedFd, parent: &Directory, name: &OsStr) -> io::Result<()> {
    let mode = Mode::from_raw_mode(rustix::fs::fstat(&from)?.st_mode);
    let to = parent.create_file(name, mode)?;
    let mut to = File::from(to);
    io::copy(&mut File::from(from), &mut to)?;
    rustix::fs::fchmod(&to, mode)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::fs;
    use std::io;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use rustix::fs::Mode;

    use super::{Directory, clone_file, open_source, write_copy};

    struct Temporary(PathBuf);

    impl Temporary {
        fn new(name: &str) -> io::Result<Self> {
            let path = fs::canonicalize(std::env::temp_dir())?
                .join(format!("betake-directory-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir(&path)?;
            Ok(Self(path))
        }
    }

    impl Drop for Temporary {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn signed_executable(directory: &Path) -> io::Result<PathBuf> {
        let executable = directory.join("signed");
        if cfg!(target_os = "macos") {
            fs::copy("/usr/bin/true", &executable)?;
        } else {
            fs::write(&executable, "#!/bin/sh\nexit 0\n")?;
        }
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))?;
        if cfg!(target_os = "macos") {
            let signed = Command::new("codesign")
                .args(["--force", "--sign", "-"])
                .arg(&executable)
                .status()?;
            assert!(signed.success());
        }
        Ok(executable)
    }

    fn verified(executable: &Path) -> bool {
        !cfg!(target_os = "macos")
            || Command::new("codesign")
                .args(["--verify", "--strict"])
                .arg(executable)
                .status()
                .is_ok_and(|status| status.success())
    }

    #[test]
    fn a_written_copy_keeps_the_bytes_the_mode_and_the_signature() {
        let temporary = Temporary::new("written").unwrap();
        let source = signed_executable(&temporary.0).unwrap();
        let target = Directory::open(&temporary.0).unwrap();

        write_copy(open_source(&source).unwrap(), &target, OsStr::new("copy")).unwrap();

        let copy = temporary.0.join("copy");
        assert_eq!(fs::read(&source).unwrap(), fs::read(&copy).unwrap());
        assert_eq!(
            fs::metadata(&source).unwrap().permissions().mode(),
            fs::metadata(&copy).unwrap().permissions().mode()
        );
        assert!(verified(&source));
        assert!(verified(&copy));
    }

    #[test]
    fn a_clone_is_made_where_the_volume_takes_one() {
        let temporary = Temporary::new("cloned").unwrap();
        let source = signed_executable(&temporary.0).unwrap();
        let target = Directory::open(&temporary.0).unwrap();

        let cloned =
            clone_file(&open_source(&source).unwrap(), &target, OsStr::new("clone")).unwrap();

        assert_eq!(cfg!(target_vendor = "apple"), cloned);
        if cloned {
            let clone = temporary.0.join("clone");
            assert_eq!(fs::read(&source).unwrap(), fs::read(&clone).unwrap());
            assert_eq!(
                fs::metadata(&source).unwrap().permissions().mode(),
                fs::metadata(&clone).unwrap().permissions().mode()
            );
            assert!(verified(&clone));
        }
    }

    #[test]
    fn a_link_in_place_of_a_staged_or_replaced_file_is_not_followed() {
        let temporary = Temporary::new("staged").unwrap();
        let outside = temporary.0.join("outside");
        fs::write(&outside, "kept").unwrap();
        symlink(&outside, temporary.0.join(".prefs.js.staged")).unwrap();
        symlink(&outside, temporary.0.join("prefs.js")).unwrap();
        let directory = Directory::open(&temporary.0).unwrap();

        assert_eq!(None, directory.read_file(OsStr::new("prefs.js")).unwrap());
        directory
            .replace(OsStr::new("prefs.js"), b"written", Mode::RUSR | Mode::WUSR)
            .unwrap();

        assert_eq!("kept", fs::read_to_string(&outside).unwrap());
        let replaced = temporary.0.join("prefs.js");
        assert!(!replaced.is_symlink());
        assert_eq!("written", fs::read_to_string(&replaced).unwrap());
        assert_eq!(
            0o600,
            fs::metadata(&replaced).unwrap().permissions().mode() & 0o7777
        );
        assert_eq!(
            outside,
            fs::read_link(temporary.0.join(".prefs.js.staged")).unwrap()
        );
        let mut names = directory.names().unwrap();
        names.sort();
        assert_eq!(
            vec![".prefs.js.staged", "outside", "prefs.js"],
            names
                .iter()
                .map(|name| name.to_str().unwrap())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn concurrent_replacements_each_stage_their_own_file() {
        let temporary = Temporary::new("concurrent").unwrap();
        let directory = Directory::open(&temporary.0).unwrap();
        let payloads: Vec<Vec<u8>> = (0..8).map(|writer| vec![b'a' + writer; 4096]).collect();

        std::thread::scope(|scope| {
            for payload in &payloads {
                let directory = &directory;
                scope.spawn(move || {
                    for _ in 0..50 {
                        directory
                            .replace(OsStr::new("prefs.js"), payload, Mode::RUSR | Mode::WUSR)
                            .unwrap();
                    }
                });
            }
        });

        assert!(payloads.contains(&fs::read(temporary.0.join("prefs.js")).unwrap()));
        assert_eq!(vec![OsStr::new("prefs.js")], directory.names().unwrap());
    }

    #[test]
    fn a_file_linked_from_outside_is_replaced_not_truncated() {
        let temporary = Temporary::new("hard-linked").unwrap();
        let outside = temporary.0.join("outside");
        fs::write(&outside, "kept").unwrap();
        fs::create_dir(temporary.0.join("staging")).unwrap();
        for name in ["replaced", "created"] {
            fs::hard_link(&outside, temporary.0.join("staging").join(name)).unwrap();
        }
        let staging = Directory::open(&temporary.0.join("staging")).unwrap();

        staging
            .replace_under_umask(OsStr::new("replaced"), b"written")
            .unwrap();
        let created = staging.write_new_under_umask(OsStr::new("created"), b"written");

        assert_eq!(io::ErrorKind::AlreadyExists, created.unwrap_err().kind());
        assert_eq!("kept", fs::read_to_string(&outside).unwrap());
        assert_eq!(
            "written",
            fs::read_to_string(temporary.0.join("staging/replaced")).unwrap()
        );
    }

    #[test]
    fn a_tree_is_removed_from_the_directory_that_was_opened_not_its_former_path() {
        let temporary = Temporary::new("moved").unwrap();
        let (opened, moved) = (temporary.0.join("opened"), temporary.0.join("moved"));
        for name in ["strict", "lenient"] {
            fs::create_dir_all(opened.join(name).join("deeper")).unwrap();
            fs::write(opened.join(name).join("deeper/file"), "opened").unwrap();
        }
        let directory = Directory::open(&opened).unwrap();
        fs::rename(&opened, &moved).unwrap();
        for name in ["strict", "lenient"] {
            fs::create_dir_all(opened.join(name)).unwrap();
            fs::write(opened.join(name).join("kept"), "unrelated").unwrap();
        }

        directory.remove(OsStr::new("strict")).unwrap();
        directory.remove_what_it_can(OsStr::new("lenient"));

        assert_eq!(0, fs::read_dir(&moved).unwrap().count());
        for name in ["strict", "lenient"] {
            assert_eq!(
                "unrelated",
                fs::read_to_string(opened.join(name).join("kept")).unwrap()
            );
        }
    }

    #[test]
    fn a_linked_directory_is_not_opened() {
        let temporary = Temporary::new("linked").unwrap();
        fs::create_dir(temporary.0.join("real")).unwrap();
        symlink(temporary.0.join("real"), temporary.0.join("linked")).unwrap();
        let directory = Directory::open(&temporary.0).unwrap();

        assert!(directory.open_in(OsStr::new("real")).is_ok());
        assert!(directory.open_in(OsStr::new("linked")).is_err());
        assert!(directory.open_or_make_in(OsStr::new("linked")).is_err());
    }

    #[test]
    fn concurrent_locks_create_the_lock_file_without_missing_it() {
        let temporary = Temporary::new("concurrent-lock").unwrap();
        let mode = Mode::RUSR.union(Mode::WUSR);
        for round in 0..200 {
            let round_dir = temporary.0.join(format!("r{round}"));
            fs::create_dir(&round_dir).unwrap();
            let directory = Directory::open(&round_dir).unwrap();
            let barrier = std::sync::Barrier::new(4);
            std::thread::scope(|scope| {
                for _ in 0..4 {
                    let directory = &directory;
                    let barrier = &barrier;
                    scope.spawn(move || {
                        barrier.wait();
                        let _held = directory.lock(OsStr::new(".app.lock"), mode).unwrap();
                    });
                }
            });
            assert!(round_dir.join(".app.lock").is_file());
        }
    }

    #[test]
    fn a_linked_lock_file_is_not_followed() {
        let temporary = Temporary::new("linked-lock").unwrap();
        let outside = temporary.0.join("outside");
        fs::write(&outside, "kept").unwrap();
        symlink(&outside, temporary.0.join(".app.lock")).unwrap();
        let directory = Directory::open(&temporary.0).unwrap();

        assert!(
            directory
                .lock(OsStr::new(".app.lock"), Mode::RUSR.union(Mode::WUSR))
                .is_err()
        );
        assert_eq!("kept", fs::read_to_string(&outside).unwrap());
    }
}
