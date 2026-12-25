use std::fs::{DirBuilder, File};
use std::io::{self, Read as _};
use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};

use betake_adapter_protocol::Bytes;
use rustix::fs::{AtFlags, FileType, Mode, OFlags};

pub(crate) struct DownloadFolder {
    path: PathBuf,
    handle: OwnedFd,
}

fn named(uuid: &str) -> io::Result<&str> {
    let named = !uuid.is_empty()
        && uuid
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    if named {
        Ok(uuid)
    } else {
        Err(io::Error::from(io::ErrorKind::InvalidInput))
    }
}

impl DownloadFolder {
    pub(crate) fn create(path: PathBuf) -> io::Result<Self> {
        DirBuilder::new().mode(0o700).create(&path)?;
        let handle = rustix::fs::open(
            &path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Ok(Self { path, handle })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn exceeds(&self, uuid: &str, limit: usize) -> io::Result<bool> {
        let descriptor = rustix::fs::openat(
            &self.handle,
            named(uuid)?,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let stat = rustix::fs::fstat(&descriptor)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        Ok(usize::try_from(stat.st_size).map_or(true, |size| size > limit))
    }

    pub(crate) fn read(&self, uuid: &str, limit: usize) -> io::Result<Option<Bytes>> {
        let descriptor = rustix::fs::openat(
            &self.handle,
            named(uuid)?,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let stat = rustix::fs::fstat(&descriptor)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        let Ok(size) = usize::try_from(stat.st_size) else {
            return Ok(None);
        };
        if size > limit {
            return Ok(None);
        }
        let mut content = Vec::with_capacity(size.saturating_add(1));
        File::from(descriptor)
            .take((limit as u64).saturating_add(1))
            .read_to_end(&mut content)?;
        Ok((content.len() <= limit).then(|| Bytes::from(content)))
    }

    pub(crate) fn remove(&self, uuid: &str) {
        let Ok(uuid) = named(uuid) else {
            return;
        };
        rustix::fs::unlinkat(&self.handle, uuid, AtFlags::empty()).unwrap_or_default();
    }
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;
    use std::path::PathBuf;

    use super::DownloadFolder;

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.0));
        }
    }

    fn folder(name: &str) -> (Scratch, DownloadFolder) {
        let scratch = std::env::temp_dir().join(format!(
            "betake-webkit-download-folder-{}-{name}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&scratch));
        std::fs::create_dir(&scratch).unwrap();
        let folder = DownloadFolder::create(scratch.join("downloads")).unwrap();
        (Scratch(scratch), folder)
    }

    #[test]
    fn a_saved_download_is_read_checked_for_limit_and_removed() {
        let (_scratch, folder) = folder("regular");
        std::fs::write(folder.path().join("D1"), b"%PDF").unwrap();
        assert!(!folder.exceeds("D1", 4).unwrap());
        assert!(folder.exceeds("D1", 3).unwrap());
        assert_eq!(folder.read("D1", 4).unwrap().as_deref(), Some(&b"%PDF"[..]));
        assert_eq!(folder.read("D1", 3).unwrap(), None);
        folder.remove("D1");
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
    }

    #[test]
    fn special_files_and_path_traversal_names_are_refused() {
        let (scratch, folder) = folder("special");
        std::fs::create_dir(folder.path().join("dir")).unwrap();
        std::fs::write(scratch.0.join("outside"), b"secret").unwrap();
        std::os::unix::fs::symlink(scratch.0.join("outside"), folder.path().join("link")).unwrap();
        for uuid in ["dir", "link", "../outside", ""] {
            assert!(folder.read(uuid, 16).is_err(), "{uuid}");
        }
        assert_eq!(
            folder.read("absent", 16).map_err(|error| error.kind()),
            Err(ErrorKind::NotFound)
        );
    }
}
