use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::hash::{BuildHasher, RandomState};
use std::io::{Read, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Component, Path, PathBuf};

use rustix::fs::{
    AtFlags, FileType, Mode, OFlags, Stat, fchmod, fstat, fsync, linkat, lstat, mkdir, open,
    openat, renameat, stat, statat, unlinkat,
};
use rustix::io::Errno;
use rustix::process::geteuid;

use crate::error::PrivateFsError;

const DIRECTORY_MODE: Mode = Mode::RWXU;
const FILE_MODE: Mode = Mode::RUSR.union(Mode::WUSR);
const PARENT_MODE: Mode = Mode::RWXU.union(Mode::RWXG).union(Mode::RWXO);
const TEMPORARY_ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
const TEMPORARY_CHARACTERS: usize = 8;
const TEMPORARY_ATTEMPTS: usize = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteOnce {
    Installed,
    AlreadyPresent,
}

#[derive(Debug)]
pub struct PrivateDir {
    descriptor: OwnedFd,
    path: PathBuf,
}

impl PrivateDir {
    pub fn verify(path: impl Into<PathBuf>) -> Result<Self, PrivateFsError> {
        let path = without_dots(path.into());
        match open_directory(&path) {
            Ok(descriptor) => Self::checked(descriptor, path),
            Err(refused) => {
                let found = lstat(&path).map_err(|errno| PrivateFsError::os(errno, &path))?;
                if is_private(&found, FileType::Directory, DIRECTORY_MODE) {
                    Err(PrivateFsError::os(refused, &path))
                } else {
                    Err(PrivateFsError::DirectoryNotPrivate(path))
                }
            }
        }
    }

    pub fn ensure(path: impl Into<PathBuf>) -> Result<Self, PrivateFsError> {
        let path = without_dots(path.into());
        create_directory(&path, DIRECTORY_MODE)?;
        let os = |errno| PrivateFsError::os(errno, &path);
        let descriptor = match open_directory(&path) {
            Ok(descriptor) => descriptor,
            Err(_) => {
                chmod_unfollowed(&path, DIRECTORY_MODE)?;
                open_directory(&path).map_err(os)?
            }
        };
        owned_directory(&fstat(&descriptor).map_err(os)?, &path)?;
        fchmod(&descriptor, DIRECTORY_MODE).map_err(os)?;
        Self::checked(descriptor, path)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn open_file(&self, name: impl AsRef<Path>) -> Result<File, PrivateFsError> {
        let name = file_name(name.as_ref())?;
        let path = self.path.join(name);
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let os = |errno| PrivateFsError::os(errno, &path);
        let (found, opened) = match openat(&self.descriptor, name, flags, Mode::empty()) {
            Ok(descriptor) => (fstat(&descriptor).map_err(os)?, Ok(descriptor)),
            Err(refused) => {
                let found =
                    statat(&self.descriptor, name, AtFlags::SYMLINK_NOFOLLOW).map_err(os)?;
                (found, Err(refused))
            }
        };
        if !is_private(&found, FileType::RegularFile, FILE_MODE) {
            return Err(PrivateFsError::FileNotPrivate(path));
        }
        opened.map(File::from).map_err(os)
    }

    pub fn read(&self, name: impl AsRef<Path>) -> Result<Vec<u8>, PrivateFsError> {
        let name = name.as_ref();
        let mut content = Vec::new();
        match self.open_file(name)?.read_to_end(&mut content) {
            Ok(_) => Ok(content),
            Err(source) => Err(PrivateFsError::Os {
                path: self.path.join(name),
                source,
            }),
        }
    }

    pub fn write_once(
        &self,
        name: impl AsRef<Path>,
        payload: &[u8],
    ) -> Result<WriteOnce, PrivateFsError> {
        let name = file_name(name.as_ref())?;
        let temporary = self.stage(name, payload)?;
        let installed = match linkat(
            &self.descriptor,
            &temporary,
            &self.descriptor,
            name,
            AtFlags::empty(),
        ) {
            Ok(()) => self.sync().map(|()| WriteOnce::Installed),
            Err(Errno::EXIST) => Ok(WriteOnce::AlreadyPresent),
            Err(errno) => Err(PrivateFsError::os(errno, &self.path.join(name))),
        };
        let discarded = self.discard(&temporary);
        let installed = installed?;
        discarded.map(|()| installed)
    }

    pub fn replace(&self, name: impl AsRef<Path>, payload: &[u8]) -> Result<(), PrivateFsError> {
        let name = file_name(name.as_ref())?;
        let temporary = self.stage(name, payload)?;
        match renameat(&self.descriptor, &temporary, &self.descriptor, name) {
            Ok(()) => self.sync(),
            Err(errno) => {
                let discarded = self.discard(&temporary);
                Err(discarded
                    .err()
                    .unwrap_or_else(|| PrivateFsError::os(errno, &self.path.join(name))))
            }
        }
    }

    fn checked(descriptor: OwnedFd, path: PathBuf) -> Result<Self, PrivateFsError> {
        let found = fstat(&descriptor).map_err(|errno| PrivateFsError::os(errno, &path))?;
        if is_private(&found, FileType::Directory, DIRECTORY_MODE) {
            Ok(Self { descriptor, path })
        } else {
            Err(PrivateFsError::DirectoryNotPrivate(path))
        }
    }

    fn stage(&self, name: &OsStr, payload: &[u8]) -> Result<OsString, PrivateFsError> {
        let (temporary, descriptor) = self.create_temporary(name)?;
        let written = fchmod(&descriptor, FILE_MODE)
            .map_err(std::io::Error::from)
            .and_then(|()| {
                let mut file = File::from(descriptor);
                file.write_all(payload)?;
                fsync(&file).map_err(std::io::Error::from)
            });
        match written {
            Ok(()) => Ok(temporary),
            Err(source) => {
                let path = self.path.join(&temporary);
                let _ = self.discard(&temporary);
                Err(PrivateFsError::Os { path, source })
            }
        }
    }

    fn create_temporary(&self, name: &OsStr) -> Result<(OsString, OwnedFd), PrivateFsError> {
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        for _ in 0..TEMPORARY_ATTEMPTS {
            let temporary = temporary_name(name);
            match openat(&self.descriptor, &temporary, flags, FILE_MODE) {
                Ok(descriptor) => return Ok((temporary, descriptor)),
                Err(Errno::EXIST) => {}
                Err(errno) => return Err(PrivateFsError::os(errno, &self.path.join(temporary))),
            }
        }
        Err(PrivateFsError::os(
            Errno::EXIST,
            &self.path.join(temporary_name(name)),
        ))
    }

    fn discard(&self, temporary: &OsStr) -> Result<(), PrivateFsError> {
        match unlinkat(&self.descriptor, temporary, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(errno) => Err(PrivateFsError::os(errno, &self.path.join(temporary))),
        }
    }

    fn sync(&self) -> Result<(), PrivateFsError> {
        fsync(&self.descriptor).map_err(|errno| PrivateFsError::os(errno, &self.path))
    }
}

impl AsFd for PrivateDir {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.descriptor.as_fd()
    }
}

fn open_directory(path: &Path) -> Result<OwnedFd, Errno> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    open(path, flags, Mode::empty())
}

fn without_dots(path: PathBuf) -> PathBuf {
    let kept: PathBuf = path
        .components()
        .filter(|component| *component != Component::CurDir)
        .collect();
    if kept.as_os_str().is_empty() && !path.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        kept
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn chmod_unfollowed(path: &Path, mode: Mode) -> Result<(), PrivateFsError> {
    use std::os::fd::AsRawFd;
    let os = |errno| PrivateFsError::os(errno, path);
    let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let descriptor = open(path, flags, Mode::empty()).map_err(os)?;
    owned_directory(&fstat(&descriptor).map_err(os)?, path)?;
    rustix::fs::chmod(format!("/proc/self/fd/{}", descriptor.as_raw_fd()), mode).map_err(os)
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn chmod_unfollowed(path: &Path, mode: Mode) -> Result<(), PrivateFsError> {
    let os = |errno| PrivateFsError::os(errno, path);
    owned_directory(&lstat(path).map_err(os)?, path)?;
    rustix::fs::chmodat(rustix::fs::CWD, path, mode, AtFlags::SYMLINK_NOFOLLOW).map_err(os)
}

fn owned_directory(found: &Stat, path: &Path) -> Result<(), PrivateFsError> {
    if FileType::from_raw_mode(found.st_mode) != FileType::Directory {
        Err(PrivateFsError::NotADirectory(path.to_path_buf()))
    } else if owned(found) {
        Ok(())
    } else {
        Err(PrivateFsError::DirectoryNotPrivate(path.to_path_buf()))
    }
}

fn owned(found: &Stat) -> bool {
    found.st_uid == geteuid().as_raw()
}

fn is_private(found: &Stat, kind: FileType, mode: Mode) -> bool {
    FileType::from_raw_mode(found.st_mode) == kind
        && Mode::from_raw_mode(found.st_mode) == mode
        && owned(found)
}

fn file_name(name: &Path) -> Result<&OsStr, PrivateFsError> {
    match name.file_name() {
        Some(component) if component == name.as_os_str() => Ok(component),
        Some(_) | None => Err(PrivateFsError::NotAFileName(name.to_path_buf())),
    }
}

fn temporary_name(name: &OsStr) -> OsString {
    let radix = TEMPORARY_ALPHABET.len() as u64;
    let mut drawn = RandomState::new().hash_one(name);
    let mut suffix = String::from(".");
    for _ in 0..TEMPORARY_CHARACTERS {
        suffix.push(char::from(TEMPORARY_ALPHABET[(drawn % radix) as usize]));
        drawn /= radix;
    }
    suffix.push_str(".tmp");
    let mut temporary = OsString::from(".");
    temporary.push(name);
    temporary.push(suffix);
    temporary
}

fn create_directory(path: &Path, mode: Mode) -> Result<(), PrivateFsError> {
    match mkdir(path, mode) {
        Ok(()) => Ok(()),
        Err(Errno::NOENT) => {
            let parent = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .ok_or_else(|| PrivateFsError::os(Errno::NOENT, path))?;
            create_directory(parent, PARENT_MODE)?;
            mkdir(path, mode).or_else(|errno| existing_directory(path, errno))
        }
        Err(errno) => existing_directory(path, errno),
    }
}

fn existing_directory(path: &Path, refused: Errno) -> Result<(), PrivateFsError> {
    match stat(path) {
        Ok(found) if FileType::from_raw_mode(found.st_mode) == FileType::Directory => Ok(()),
        Ok(_) | Err(_) => Err(PrivateFsError::os(refused, path)),
    }
}
