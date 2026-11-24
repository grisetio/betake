use std::io;
use std::marker::PhantomData;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rustix::fs::{self as fs, AtFlags, FileType, Mode, OFlags, Stat, Timespec, Timestamps};
use rustix::io::Errno;

use crate::identity::ArtifactId;
use crate::layout::{self, Layout, Owned};

pub const MAX_ARTIFACT_BYTES: u64 = 25 * 1024 * 1024;
pub const RETENTION: Duration = Duration::from_secs(24 * 60 * 60);
pub const ID_ATTEMPTS: usize = 8;

const NANOS_PER_SECOND: i128 = 1_000_000_000;
const RETENTION_NANOS: i128 = 24 * 60 * 60 * NANOS_PER_SECOND;
const DIRECTORY_MODE: Mode = Mode::RWXU;
const FILE_MODE: Mode = Mode::RUSR.union(Mode::WUSR);
const PERMISSION_BITS: u32 = 0o7777;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("capture storage is unavailable")]
    Unavailable(#[source] io::Error),
    #[error("capture directory is unsafe")]
    UnsafeDirectory,
    #[error("capture store contains an unsafe artifact")]
    UnsafeArtifact,
    #[error("could not allocate an artifact identifier")]
    NoFreeIdentifier,
    #[error("capture candidate exceeds 25 MiB")]
    TooLarge,
}

impl From<Errno> for StoreError {
    fn from(errno: Errno) -> Self {
        Self::Unavailable(errno.into())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Wall {
    micros: i64,
}

impl Wall {
    #[must_use]
    pub const fn from_micros(micros: i64) -> Self {
        Self { micros }
    }

    fn nanos(self) -> i128 {
        i128::from(self.micros) * 1_000
    }

    fn timespec(self) -> Timespec {
        Timespec {
            tv_sec: self.micros.div_euclid(1_000_000),
            tv_nsec: self.micros.rem_euclid(1_000_000) * 1_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact<N> {
    pub id: ArtifactId,
    pub name: N,
}

#[derive(Debug)]
pub struct ArtifactStore<L: Layout> {
    path: PathBuf,
    directory: OwnedFd,
    layout: PhantomData<L>,
}

struct Checked<N> {
    expired: Vec<Listed<N>>,
    live: Vec<Listed<N>>,
}

struct Listed<N> {
    file_name: String,
    owned: Owned<N>,
    metadata: Stat,
}

fn permissions(metadata: &Stat) -> u32 {
    u32::from(metadata.st_mode) & PERMISSION_BITS
}

fn bits(mode: Mode) -> u32 {
    u32::from(mode.bits())
}

fn is_regular(metadata: &Stat) -> bool {
    FileType::from_raw_mode(metadata.st_mode) == FileType::RegularFile
}

fn owned_by_us(metadata: &Stat) -> bool {
    metadata.st_uid == rustix::process::geteuid().as_raw()
}

fn modified_nanos(metadata: &Stat) -> i128 {
    i128::from(metadata.st_mtime) * NANOS_PER_SECOND + i128::from(metadata.st_mtime_nsec)
}

fn is_private_artifact(metadata: &Stat) -> bool {
    permissions(metadata) == bits(FILE_MODE)
        && owned_by_us(metadata)
        && u64::try_from(metadata.st_size).is_ok_and(|size| size <= MAX_ARTIFACT_BYTES)
}

fn same_object(first: &Stat, second: &Stat) -> bool {
    first.st_dev == second.st_dev && first.st_ino == second.st_ino
}

fn secure_directory(directory: BorrowedFd<'_>) -> Result<(), StoreError> {
    let metadata = fs::fstat(directory)?;
    if FileType::from_raw_mode(metadata.st_mode) != FileType::Directory || !owned_by_us(&metadata) {
        return Err(StoreError::UnsafeDirectory);
    }
    fs::fchmod(directory, DIRECTORY_MODE)?;
    Ok(())
}

fn open_directory(path: &Path) -> Result<OwnedFd, StoreError> {
    let directory = fs::open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    secure_directory(directory.as_fd())?;
    Ok(directory)
}

fn create_directory(path: &Path) -> Result<(), StoreError> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::DirBuilder::new()
            .recursive(true)
            .create(parent)
            .map_err(StoreError::Unavailable)?;
    }
    match fs::mkdir(path, DIRECTORY_MODE) {
        Ok(()) | Err(Errno::EXIST) => Ok(()),
        Err(errno) => Err(errno.into()),
    }
}

fn remaining(expiry: i128, now: Wall) -> Duration {
    let nanos = (expiry - now.nanos()).max(0);
    let seconds = u64::try_from(nanos / NANOS_PER_SECOND).unwrap_or(u64::MAX);
    let subsecond = u32::try_from(nanos % NANOS_PER_SECOND).unwrap_or_default();
    Duration::new(seconds, subsecond)
}

impl<L: Layout> ArtifactStore<L> {
    pub fn open(path: impl Into<PathBuf>, now: Wall) -> Result<Self, StoreError> {
        let path = path.into();
        create_directory(&path)?;
        let mut store = Self {
            directory: open_directory(&path)?,
            path,
            layout: PhantomData,
        };
        store.expire(now)?;
        Ok(store)
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub fn path_of(&self, id: &ArtifactId, name: &L::Name) -> PathBuf {
        self.path.join(layout::file_name::<L>(id, name))
    }

    fn directory(&mut self) -> Result<BorrowedFd<'_>, StoreError> {
        if same_object(&fs::lstat(&self.path)?, &fs::fstat(&self.directory)?) {
            secure_directory(self.directory.as_fd())?;
        } else {
            self.directory = open_directory(&self.path)?;
        }
        Ok(self.directory.as_fd())
    }

    fn listing(directory: BorrowedFd<'_>) -> Result<Vec<Listed<L::Name>>, StoreError> {
        let mut listed = Vec::new();
        for entry in fs::Dir::read_from(directory)? {
            let entry = entry?;
            let Ok(file_name) = entry.file_name().to_str() else {
                continue;
            };
            let Some(owned) = layout::owned::<L>(file_name) else {
                continue;
            };
            let metadata = fs::statat(directory, file_name, AtFlags::SYMLINK_NOFOLLOW)?;
            if !is_regular(&metadata) {
                return Err(StoreError::UnsafeArtifact);
            }
            listed.push(Listed {
                file_name: file_name.to_owned(),
                owned,
                metadata,
            });
        }
        Ok(listed)
    }

    fn checked_listing(
        directory: BorrowedFd<'_>,
        now: Wall,
    ) -> Result<Checked<L::Name>, StoreError> {
        let cutoff = now.nanos() - RETENTION_NANOS;
        let (expired, live): (Vec<_>, Vec<_>) = Self::listing(directory)?
            .into_iter()
            .partition(|listed| modified_nanos(&listed.metadata) <= cutoff);
        if live
            .iter()
            .all(|listed| is_private_artifact(&listed.metadata))
        {
            Ok(Checked { expired, live })
        } else {
            Err(StoreError::UnsafeArtifact)
        }
    }

    pub fn expire(&mut self, now: Wall) -> Result<usize, StoreError> {
        let directory = self.directory()?;
        let Checked { expired, .. } = Self::checked_listing(directory, now)?;
        for listed in &expired {
            fs::unlinkat(directory, listed.file_name.as_str(), AtFlags::empty())?;
        }
        if !expired.is_empty() {
            fs::fsync(directory)?;
        }
        Ok(expired.len())
    }

    pub fn until_next_expiry(&mut self, now: Wall) -> Result<Option<Duration>, StoreError> {
        let Checked { expired, live } = Self::checked_listing(self.directory()?, now)?;
        Ok(expired
            .iter()
            .chain(&live)
            .map(|listed| modified_nanos(&listed.metadata) + RETENTION_NANOS)
            .min()
            .map(|expiry| remaining(expiry, now)))
    }

    pub fn artifacts(&mut self, now: Wall) -> Result<Vec<Artifact<L::Name>>, StoreError> {
        let Checked { live, .. } = Self::checked_listing(self.directory()?, now)?;
        let mut artifacts: Vec<_> = live
            .into_iter()
            .filter_map(|listed| match listed.owned {
                Owned::Artifact(id, name) => Some(Artifact { id, name }),
                Owned::Temporary => None,
            })
            .collect();
        artifacts.sort_by_key(|artifact| artifact.id);
        Ok(artifacts)
    }

    pub fn purge(&mut self) -> Result<usize, StoreError> {
        let directory = self.directory()?;
        let mut removed = 0;
        for listed in Self::listing(directory)? {
            match fs::unlinkat(directory, listed.file_name.as_str(), AtFlags::empty()) {
                Ok(()) => {}
                Err(Errno::NOENT) => continue,
                Err(errno) => return Err(errno.into()),
            }
            match listed.owned {
                Owned::Artifact(..) => removed += 1,
                Owned::Temporary => {}
            }
        }
        if removed > 0 {
            fs::fsync(directory)?;
        }
        Ok(removed)
    }

    pub fn begin(
        &mut self,
        ids: impl IntoIterator<Item = ArtifactId>,
        name: L::Name,
        now: Wall,
    ) -> Result<Entry<'_, L>, StoreError> {
        let directory = self.directory()?;
        let mut ids = ids.into_iter().take(ID_ATTEMPTS);
        for id in ids.by_ref() {
            let temporary = layout::temporary_name(&id);
            let file = match fs::openat(
                directory,
                temporary.as_str(),
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                FILE_MODE,
            ) {
                Ok(file) => file,
                Err(Errno::EXIST) => continue,
                Err(errno) => return Err(errno.into()),
            };
            let entry = Entry {
                directory,
                file,
                temporary: Some(temporary),
                spare_ids: ids.collect(),
                id,
                name,
                written: 0,
                created: now,
                layout: PhantomData,
            };
            fs::fchmod(&entry.file, FILE_MODE)?;
            return Ok(entry);
        }
        Err(StoreError::NoFreeIdentifier)
    }

    pub fn write(
        &mut self,
        candidate: &[u8],
        ids: impl IntoIterator<Item = ArtifactId>,
        name: L::Name,
        now: Wall,
    ) -> Result<ArtifactId, StoreError> {
        if exceeds_limit(0, candidate.len()) {
            return Err(StoreError::TooLarge);
        }
        let mut entry = self.begin(ids, name, now)?;
        entry.write_all(candidate)?;
        entry.publish()
    }
}

fn exceeds_limit(written: u64, more: usize) -> bool {
    u64::try_from(more)
        .ok()
        .and_then(|more| written.checked_add(more))
        .is_none_or(|total| total > MAX_ARTIFACT_BYTES)
}

#[derive(Debug)]
pub struct Entry<'store, L: Layout> {
    directory: BorrowedFd<'store>,
    file: OwnedFd,
    temporary: Option<String>,
    spare_ids: Vec<ArtifactId>,
    id: ArtifactId,
    name: L::Name,
    written: u64,
    created: Wall,
    layout: PhantomData<L>,
}

impl<L: Layout> Entry<'_, L> {
    pub fn write_all(&mut self, mut bytes: &[u8]) -> Result<(), StoreError> {
        if exceeds_limit(self.written, bytes.len()) {
            return Err(StoreError::TooLarge);
        }
        while !bytes.is_empty() {
            let written = rustix::io::write(&self.file, bytes)?;
            if written == 0 {
                return Err(StoreError::Unavailable(io::ErrorKind::WriteZero.into()));
            }
            bytes = bytes.get(written..).unwrap_or_default();
            self.written += u64::try_from(written).unwrap_or(u64::MAX);
        }
        Ok(())
    }

    pub fn publish(mut self) -> Result<ArtifactId, StoreError> {
        let created = self.created.timespec();
        fs::futimens(
            &self.file,
            &Timestamps {
                last_access: created,
                last_modification: created,
            },
        )?;
        fs::fsync(&self.file)?;
        let temporary = self.temporary.clone().unwrap_or_default();
        let mut spare_ids = std::mem::take(&mut self.spare_ids).into_iter();
        let published = loop {
            let published = layout::file_name::<L>(&self.id, &self.name);
            match fs::linkat(
                self.directory,
                temporary.as_str(),
                self.directory,
                published.as_str(),
                AtFlags::empty(),
            ) {
                Ok(()) => break published,
                Err(Errno::EXIST) => {
                    self.id = spare_ids.next().ok_or(StoreError::NoFreeIdentifier)?;
                }
                Err(errno) => return Err(errno.into()),
            }
        };
        if let Err(error) = self.settle(&temporary, &published) {
            let _ = fs::unlinkat(self.directory, published.as_str(), AtFlags::empty());
            return Err(error);
        }
        Ok(self.id)
    }

    fn settle(&mut self, temporary: &str, published: &str) -> Result<(), StoreError> {
        let held = fs::fstat(&self.file)?;
        let linked = fs::statat(self.directory, published, AtFlags::SYMLINK_NOFOLLOW)?;
        if !is_regular(&linked) || !same_object(&linked, &held) {
            return Err(StoreError::UnsafeArtifact);
        }
        fs::unlinkat(self.directory, temporary, AtFlags::empty())?;
        self.temporary = None;
        fs::fsync(self.directory)?;
        Ok(())
    }
}

impl<L: Layout> Drop for Entry<'_, L> {
    fn drop(&mut self) {
        if let Some(temporary) = self.temporary.take() {
            let _ = fs::unlinkat(self.directory, temporary.as_str(), AtFlags::empty());
        }
    }
}
