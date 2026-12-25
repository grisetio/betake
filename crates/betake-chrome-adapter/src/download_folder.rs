use std::fs::{DirBuilder, File};
use std::io::{self, Read as _};
use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};

use betake_adapter_protocol::Bytes;
use rustix::fs::{AtFlags, FileType, Mode, OFlags};

const PARTIAL: &str = ".crdownload";

pub(crate) struct DownloadFolder {
    path: PathBuf,
    handle: OwnedFd,
}

fn named(guid: &str) -> io::Result<&str> {
    let named = !guid.is_empty()
        && guid
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    if named {
        Ok(guid)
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

    pub(crate) fn read(&self, guid: &str, limit: usize) -> io::Result<Option<Bytes>> {
        let descriptor = rustix::fs::openat(
            &self.handle,
            named(guid)?,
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

    pub(crate) fn remove(&self, guid: &str) {
        let Ok(guid) = named(guid) else {
            return;
        };
        for name in [guid.to_owned(), format!("{guid}{PARTIAL}")] {
            rustix::fs::unlinkat(&self.handle, name, AtFlags::empty()).unwrap_or_default();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;
    use std::path::PathBuf;
    use std::process::Command;

    use super::DownloadFolder;

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.0));
        }
    }

    fn folder(name: &str) -> (Scratch, DownloadFolder) {
        let scratch = std::env::temp_dir().join(format!(
            "betake-download-folder-{}-{name}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&scratch));
        std::fs::create_dir(&scratch).unwrap();
        let folder = DownloadFolder::create(scratch.join("downloads")).unwrap();
        (Scratch(scratch), folder)
    }

    #[test]
    fn a_saved_download_is_read_up_to_its_limit_and_removed_with_its_partial_file() {
        let (_scratch, folder) = folder("regular");
        std::fs::write(folder.path().join("G1"), b"%PDF").unwrap();
        std::fs::write(folder.path().join("G1.crdownload"), b"%P").unwrap();
        assert_eq!(folder.read("G1", 4).unwrap().as_deref(), Some(&b"%PDF"[..]));
        assert_eq!(folder.read("G1", 3).unwrap(), None);
        folder.remove("G1");
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_fifo_directory_link_or_odd_name_in_the_folder_is_refused_without_blocking() {
        let (scratch, folder) = folder("special");
        let made = Command::new("mkfifo")
            .arg(folder.path().join("fifo"))
            .status()
            .unwrap();
        assert!(made.success());
        std::fs::create_dir(folder.path().join("dir")).unwrap();
        std::fs::write(scratch.0.join("outside"), b"secret").unwrap();
        std::os::unix::fs::symlink(scratch.0.join("outside"), folder.path().join("link")).unwrap();
        for guid in ["fifo", "dir", "link", "../outside", ""] {
            assert!(folder.read(guid, 16).is_err(), "{guid}");
        }
        assert_eq!(
            folder.read("absent", 16).map_err(|error| error.kind()),
            Err(ErrorKind::NotFound)
        );
    }
}
