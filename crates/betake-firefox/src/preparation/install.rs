use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use super::error::{At, PrepareError, ensure_directory, replace_file};
use super::paths::{normalized, parent, resolved, sibling, text_units};
use super::platform::{DISTRIBUTION_DIRECTORY, Platform};
use super::policies::Policies;
use super::private_files::PrivateFiles;
use super::python_json::{Json, dumps};

const POLICIES_FILE: &str = "policies.json";
const LAUNCH_INSTALL_DIRECTORY: &str = "install";
const APP_COPY_DIRECTORY: &str = "app";
const INSTALL_SOURCE_SUFFIX: &str = ".source";
const STAGED_SUFFIX: &str = ".staged";
const LOCK_SUFFIX: &str = ".lock";
const OWNER_ONLY_DIRECTORY: u32 = 0o700;
const OWNER_ONLY_FILE: u32 = 0o600;
const EXECUTABLE_MODE: u32 = 0o700;

pub fn launch_install(browser_home: &Path) -> PathBuf {
    browser_home.join(LAUNCH_INSTALL_DIRECTORY)
}

pub fn app_copy(browser_home: &Path) -> PathBuf {
    browser_home.join(APP_COPY_DIRECTORY)
}

pub fn prepare_launch_install<F: PrivateFiles>(
    files: &F,
    app: &Path,
    install: &Path,
    policies: &Policies,
    platform: Platform,
    copy: Option<&Path>,
) -> Result<PathBuf, PrepareError> {
    match (platform.copies_app(), copy) {
        (false, _) => link_app(files, app, install, platform)?,
        (true, None) => copy_app(files, app, install, &app_identity(app, platform)?)?,
        (true, Some(copy)) => {
            let identity = app_identity(app, platform)?;
            let _locked = lock(files, copy)?;
            copy_app(files, app, copy, &identity)?;
            copy_app(files, copy, install, &identity)?;
        }
    }
    let distribution = install.join(platform.distribution());
    ensure_directory(files, &distribution)?;
    write_policies(files, &distribution.join(POLICIES_FILE), policies)?;
    Ok(install.join(platform.executable()))
}

pub(crate) fn is_directory_itself(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|found| found.is_dir())
}

pub(crate) fn is_file_itself(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|found| found.is_file())
}

pub(crate) fn remove_file_if_present(path: &Path) -> Result<(), PrepareError> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error).at(path),
        Ok(()) | Err(_) => Ok(()),
    }
}

pub(crate) fn remove(path: &Path) -> Result<(), PrepareError> {
    if is_directory_itself(path) {
        fs::remove_dir_all(path).at(path)
    } else {
        remove_file_if_present(path)
    }
}

pub(crate) fn replace_with_staged(
    path: &Path,
    payload: &[u8],
    mode: u32,
) -> Result<(), PrepareError> {
    let staged = sibling(path, ".", STAGED_SUFFIX);
    fs::write(&staged, payload).at(&staged)?;
    fs::set_permissions(&staged, Permissions::from_mode(mode)).at(&staged)?;
    fs::rename(&staged, path).at(&staged)
}

fn entries(directory: &Path) -> Result<Vec<(OsString, PathBuf)>, PrepareError> {
    fs::read_dir(directory)
        .at(directory)?
        .map(|entry| {
            let name = entry.at(directory)?.file_name();
            let path = directory.join(&name);
            Ok((name, path))
        })
        .collect()
}

fn link(target: &Path, link: &Path) -> Result<(), PrepareError> {
    if fs::read_link(link).is_ok_and(|found| found.as_os_str() == target.as_os_str()) {
        return Ok(());
    }
    remove(link)?;
    symlink(target, link).at(link)
}

fn copy_executable(source: &Path, target: &Path) -> Result<(), PrepareError> {
    let payload = fs::read(source).at(source)?;
    if is_file_itself(target) && fs::read(target).at(target)? == payload {
        return Ok(());
    }
    let staged = sibling(target, ".", STAGED_SUFFIX);
    remove_file_if_present(&staged)?;
    replace_with_staged(target, &payload, EXECUTABLE_MODE)
}

fn write_policies<F: PrivateFiles>(
    files: &F,
    path: &Path,
    policies: &Policies,
) -> Result<(), PrepareError> {
    let payload = policies.payload();
    if is_file_itself(path) && fs::read(path).at(path)? == payload {
        return Ok(());
    }
    replace_file(files, path, &payload)
}

fn prune(directory: &Path, keep: &HashSet<&OsStr>) -> Result<(), PrepareError> {
    for (name, entry) in entries(directory)? {
        if keep.contains(name.as_os_str()) {
            continue;
        }
        if is_directory_itself(&entry) {
            fs::remove_dir_all(&entry).at(&entry)?;
        } else {
            fs::remove_file(&entry).at(&entry)?;
        }
    }
    Ok(())
}

fn link_app<F: PrivateFiles>(
    files: &F,
    app: &Path,
    install: &Path,
    platform: Platform,
) -> Result<(), PrepareError> {
    ensure_directory(files, install)?;
    let app = normalized(app);
    let executable = platform.executable().file_name();
    let found = entries(&app)?;
    let mut keep: HashSet<&OsStr> = found.iter().map(|(name, _)| name.as_os_str()).collect();
    keep.insert(OsStr::new(DISTRIBUTION_DIRECTORY));
    prune(install, &keep)?;
    for (name, entry) in &found {
        if Some(name.as_os_str()) == executable {
            copy_executable(entry, &install.join(name))?;
        } else if name.as_os_str() != OsStr::new(DISTRIBUTION_DIRECTORY) {
            link(entry, &install.join(name))?;
        }
    }
    let distribution = install.join(DISTRIBUTION_DIRECTORY);
    if distribution.is_symlink() {
        fs::remove_file(&distribution).at(&distribution)?;
    }
    ensure_directory(files, &distribution)?;
    let shipped = app.join(DISTRIBUTION_DIRECTORY);
    let mut shipped_entries = if shipped.is_dir() {
        entries(&shipped)?
    } else {
        Vec::new()
    };
    shipped_entries.retain(|(name, _)| name.as_os_str() != OsStr::new(POLICIES_FILE));
    let mut keep: HashSet<&OsStr> = shipped_entries
        .iter()
        .map(|(name, _)| name.as_os_str())
        .collect();
    keep.insert(OsStr::new(POLICIES_FILE));
    prune(&distribution, &keep)?;
    for (name, entry) in &shipped_entries {
        link(entry, &distribution.join(name))?;
    }
    Ok(())
}

fn app_identity(app: &Path, platform: Platform) -> Result<Vec<u8>, PrepareError> {
    let executable = app.join(platform.executable());
    let found = fs::metadata(&executable).at(&executable)?;
    let modified = i128::from(found.mtime()) * 1_000_000_000 + i128::from(found.mtime_nsec());
    let identity = Json::List(vec![
        Json::Text(text_units(&resolved(app).at(app)?)),
        Json::Integer(found.ino().to_string()),
        Json::Integer(found.size().to_string()),
        Json::Integer(modified.to_string()),
    ]);
    Ok(dumps(&identity).into_bytes())
}

fn copy_tree(source: &Path, target: &Path) -> Result<(), PrepareError> {
    let found = fs::symlink_metadata(source).at(source)?;
    if found.is_symlink() {
        symlink(fs::read_link(source).at(source)?, target).at(target)
    } else if found.is_dir() {
        DirBuilder::new()
            .mode(OWNER_ONLY_DIRECTORY)
            .create(target)
            .at(target)?;
        fs::set_permissions(target, Permissions::from_mode(OWNER_ONLY_DIRECTORY)).at(target)?;
        for (name, entry) in entries(source)? {
            copy_tree(&entry, &target.join(name))?;
        }
        Ok(())
    } else {
        fs::copy(source, target).map(drop).at(source)
    }
}

fn copy_app<F: PrivateFiles>(
    files: &F,
    source: &Path,
    target: &Path,
    identity: &[u8],
) -> Result<(), PrepareError> {
    let record = sibling(target, "", INSTALL_SOURCE_SUFFIX);
    if is_directory_itself(target) && record.is_file() && fs::read(&record).at(&record)? == identity
    {
        return ensure_directory(files, target);
    }
    ensure_directory(files, parent(target))?;
    remove(target)?;
    let staged = sibling(target, ".", STAGED_SUFFIX);
    remove(&staged)?;
    copy_tree(source, &staged)?;
    fs::rename(&staged, target).at(&staged)?;
    ensure_directory(files, target)?;
    replace_file(files, &record, identity)
}

fn lock<F: PrivateFiles>(files: &F, path: &Path) -> Result<File, PrepareError> {
    ensure_directory(files, parent(path))?;
    let lock = sibling(path, ".", LOCK_SUFFIX);
    let held = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(OWNER_ONLY_FILE)
        .open(&lock)
        .at(&lock)?;
    held.lock().at(&lock)?;
    Ok(held)
}
