use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rustix::fs::{FileType, Mode};

use super::directory::{Directory, PrivateDirectory, staged_name};
use super::error::{
    At, PrepareError, create_directory_in, ensure_directory, ensure_directory_in, replace_file,
};
use super::paths::{normalized, parent, resolved, text_units};
use super::platform::{DISTRIBUTION_DIRECTORY, Platform};
use super::policies::Policies;
use super::private_files::PrivateFiles;
use super::python_json::{Json, dumps};

const POLICIES_FILE: &str = "policies.json";
const LAUNCH_INSTALL_DIRECTORY: &str = "install";
const APP_COPY_DIRECTORY: &str = "app";
const INSTALL_SOURCE_SUFFIX: &str = ".source";
const LOCK_SUFFIX: &str = ".lock";
const OWNER_ONLY_FILE: Mode = Mode::RUSR.union(Mode::WUSR);
const EXECUTABLE_MODE: Mode = Mode::RWXU;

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
    let installed = match (platform.copies_app(), copy) {
        (false, _) => link_app(files, app, install, platform)?,
        (true, None) => copy_app(files, app, install, &app_identity(app, platform)?)?,
        (true, Some(copy)) => {
            let identity = app_identity(app, platform)?;
            let _locked = lock(files, copy)?;
            copy_app(files, app, copy, &identity)?;
            copy_app(files, copy, install, &identity)?
        }
    };
    let distribution = distribution(files, &installed, platform)?;
    write_policies(files, &distribution, policies)?;
    Ok(install.join(platform.executable()))
}

pub(crate) fn is_directory_itself(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|found| found.is_dir())
}

pub(crate) fn is_file_itself(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|found| found.is_file())
}

pub(crate) fn file_name(path: &Path) -> Result<&OsStr, PrepareError> {
    path.file_name()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))
        .at(path)
}

pub(crate) fn write_if_changed(
    directory: &Directory,
    name: &OsStr,
    payload: &[u8],
    mode: Mode,
) -> Result<(), PrepareError> {
    let path = directory.join(name);
    if directory.read_file(name).at(&path)?.as_deref() == Some(payload) {
        return Ok(());
    }
    directory.replace(name, payload, mode).at(&path)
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

fn link(target: &Path, directory: &Directory, name: &OsStr) -> Result<(), PrepareError> {
    if directory
        .read_link(name)
        .is_ok_and(|found| found.as_os_str() == target.as_os_str())
    {
        return Ok(());
    }
    let path = directory.join(name);
    directory.remove(name).at(&path)?;
    directory.link(target, name).at(&path)
}

fn write_policies<F: PrivateFiles>(
    files: &F,
    distribution: &PrivateDirectory,
    policies: &Policies,
) -> Result<(), PrepareError> {
    let name = OsStr::new(POLICIES_FILE);
    let payload = policies.payload();
    let found = distribution.read_file(name).at(&distribution.join(name))?;
    if found.as_deref() == Some(payload.as_slice()) {
        return Ok(());
    }
    replace_file(files, distribution, name, &payload)
}

fn prune(directory: &Directory, keep: &HashSet<&OsStr>) -> Result<(), PrepareError> {
    for name in directory.names().at(directory.path())? {
        if !keep.contains(name.as_os_str()) {
            directory.remove(&name).at(&directory.join(&name))?;
        }
    }
    Ok(())
}

fn distribution<F: PrivateFiles>(
    files: &F,
    install: &PrivateDirectory,
    platform: Platform,
) -> Result<PrivateDirectory, PrepareError> {
    let mut resources: Option<Directory> = None;
    for component in platform.resources() {
        let opened = {
            let parent = resources.as_ref().unwrap_or(install);
            parent
                .open_or_make_in(component)
                .at(&parent.join(component))?
        };
        resources = Some(opened);
    }
    let parent = resources.as_ref().unwrap_or(install);
    ensure_directory_in(files, parent, OsStr::new(DISTRIBUTION_DIRECTORY))
}

fn link_app<F: PrivateFiles>(
    files: &F,
    app: &Path,
    install: &Path,
    platform: Platform,
) -> Result<PrivateDirectory, PrepareError> {
    let installed = ensure_directory(files, install)?;
    let app = normalized(app);
    let executable = platform.executable().file_name();
    let found = entries(&app)?;
    let mut keep: HashSet<&OsStr> = found.iter().map(|(name, _)| name.as_os_str()).collect();
    keep.insert(OsStr::new(DISTRIBUTION_DIRECTORY));
    prune(&installed, &keep)?;
    for (name, entry) in &found {
        if Some(name.as_os_str()) == executable {
            let payload = fs::read(entry).at(entry)?;
            write_if_changed(&installed, name, &payload, EXECUTABLE_MODE)?;
        } else if name.as_os_str() != OsStr::new(DISTRIBUTION_DIRECTORY) {
            link(entry, &installed, name)?;
        }
    }
    let name = OsStr::new(DISTRIBUTION_DIRECTORY);
    if installed.kind_of(name).at(&installed.join(name))? == Some(FileType::Symlink) {
        installed.remove_file(name).at(&installed.join(name))?;
    }
    let distribution = ensure_directory_in(files, &installed, name)?;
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
        link(entry, &distribution, name)?;
    }
    Ok(installed)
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

fn copy_tree<F: PrivateFiles>(
    files: &F,
    source: &Path,
    parent: &Directory,
    name: &OsStr,
) -> Result<(), PrepareError> {
    let target = parent.join(name);
    let found = fs::symlink_metadata(source).at(source)?;
    if found.is_symlink() {
        parent
            .link(&fs::read_link(source).at(source)?, name)
            .at(&target)
    } else if found.is_dir() {
        let made = create_directory_in(files, parent, name)?
            .ok_or_else(|| io::Error::from(io::ErrorKind::AlreadyExists))
            .at(&target)?;
        for (entry_name, entry) in entries(source)? {
            copy_tree(files, &entry, &made, &entry_name)?;
        }
        Ok(())
    } else {
        parent.copy_file(source, name).at(source)
    }
}

fn copy_app<F: PrivateFiles>(
    files: &F,
    source: &Path,
    target: &Path,
    identity: &[u8],
) -> Result<PrivateDirectory, PrepareError> {
    let name = file_name(target)?;
    let mut record = name.to_os_string();
    record.push(INSTALL_SOURCE_SUFFIX);
    let recorded = parent(target).join(&record);
    if is_directory_itself(target)
        && recorded.is_file()
        && fs::read(&recorded).at(&recorded)? == identity
    {
        return ensure_directory(files, target);
    }
    let home = ensure_directory(files, parent(target))?;
    home.remove(name).at(target)?;
    let staged = staged_name(name);
    home.remove(&staged).at(&home.join(&staged))?;
    copy_tree(files, source, &home, &staged)?;
    home.rename(&staged, name).at(&home.join(&staged))?;
    let copied = ensure_directory_in(files, &home, name)?;
    replace_file(files, &home, &record, identity)?;
    Ok(copied)
}

fn lock<F: PrivateFiles>(files: &F, path: &Path) -> Result<File, PrepareError> {
    let home = ensure_directory(files, parent(path))?;
    let mut name = OsString::from(".");
    name.push(file_name(path)?);
    name.push(LOCK_SUFFIX);
    home.lock(&name, OWNER_ONLY_FILE).at(&home.join(&name))
}
