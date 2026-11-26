use std::fs::{self, DirBuilder, Metadata, Permissions};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;

const PRIVATE_DIRECTORY_MODE: u32 = 0o700;
const PRIVATE_FILE_MODE: u32 = 0o600;
const MODE_BITS: u32 = 0o7777;

pub(crate) fn ensure_private_directory(path: &Path) -> bool {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && fs::create_dir_all(parent).is_err()
    {
        return false;
    }
    match DirBuilder::new().mode(PRIVATE_DIRECTORY_MODE).create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::AlreadyExists && path.is_dir() => {}
        Err(_) => return false,
    }
    is_directory(path)
        && fs::set_permissions(path, Permissions::from_mode(PRIVATE_DIRECTORY_MODE)).is_ok()
        && is_private_directory(path)
}

pub(crate) fn verify_private_file(path: &Path) -> Option<Metadata> {
    let metadata = fs::symlink_metadata(path).ok()?;
    (metadata.is_file() && metadata.permissions().mode() & MODE_BITS == PRIVATE_FILE_MODE)
        .then_some(metadata)
}

fn is_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

fn is_private_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| {
        metadata.is_dir() && metadata.permissions().mode() & MODE_BITS == PRIVATE_DIRECTORY_MODE
    })
}
