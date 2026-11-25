use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rustix::fs::{FileType, Mode};
use sha2::{Digest, Sha256};

use super::directory::{Directory, PrivateDirectory, staged_name};
use super::error::{At, PrepareError, create_directory_in, ensure_directory_in};
use super::install::file_name;
use super::paths::{absolute, parent, resolved, text_units};
use super::private_files::PrivateFiles;
use super::python_json::{Json, dumps, loads, set, units};
use super::python_text::{read_text, strip_bytes};

pub const UBLOCK_ID: &str = "uBlock0@raymondhill.net";
const EXTENSIONS_DIRECTORY: &str = "extensions";
const ARCHIVE_SUFFIX: &str = ".xpi";
const PHISHING_FILTER_LIST: &str = "curben-phishing";
const CONTENT_URL: &str = "contentURL";
const ASSETS_IN_ADDON: &str = "assets/assets.json";
const SHIPPED_PHISHING_LIST: &str = "assets/thirdparties/phishing-filter/phishing-filter.txt";
const SHIPPED_STAMP: &str = "betake-shipped.json";
const ADDONS_IN_HOME: &str = "addons";
const OWNER_ONLY_FILE: Mode = Mode::RUSR.union(Mode::WUSR);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddonId(String);

impl AddonId {
    pub fn new(id: impl Into<String>) -> Result<Self, PrepareError> {
        let id = id.into();
        let one_name = !matches!(id.as_str(), "" | "." | "..") && !id.contains(['/', '\0']);
        if one_name {
            Ok(Self(id))
        } else {
            Err(PrepareError::AddonIdNotAFileName(id))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Addon {
    pub id: AddonId,
    pub directory: PathBuf,
}

pub fn install_addons<F: PrivateFiles>(
    files: &F,
    profile: &PrivateDirectory,
    addons: &[Addon],
) -> Result<(), PrepareError> {
    let directory = ensure_directory_in(files, profile, OsStr::new(EXTENSIONS_DIRECTORY))?;
    for name in directory.names().at(directory.path())? {
        let path = directory.join(&name);
        let named = |addon: &Addon| addon.id.as_str() == name;
        if suffix(name.as_encoded_bytes()) != ARCHIVE_SUFFIX.as_bytes()
            && directory.kind_of(&name).at(&path)? == Some(FileType::RegularFile)
            && !addons.iter().any(named)
        {
            directory.remove_file(&name).at(&path)?;
        }
    }
    for addon in addons {
        let name = OsStr::new(addon.id.as_str());
        let target = absolute(&addon.directory).at(&addon.directory)?;
        let target = target
            .to_str()
            .ok_or_else(|| PrepareError::PathNotUnicode(target.clone()))?;
        let found = directory.read_file(name).ok().flatten().and_then(read_text);
        if found.as_deref() != Some(target) {
            directory
                .replace(name, target.as_bytes(), OWNER_ONLY_FILE)
                .at(&directory.join(name))?;
        }
    }
    Ok(())
}

fn suffix(name: &[u8]) -> &[u8] {
    match name.iter().rposition(|byte| *byte == b'.') {
        Some(dot) if 0 < dot && dot < name.len() - 1 => name.get(dot..).unwrap_or(&[]),
        Some(_) | None => &[],
    }
}

pub fn installed_addons<F: PrivateFiles>(
    files: &F,
    addons: &[Addon],
    phishing_list: Option<&Path>,
    browser_home: &PrivateDirectory,
) -> Result<Vec<Addon>, PrepareError> {
    let mut installed = addons.to_vec();
    let ublock = installed
        .iter_mut()
        .find(|addon| addon.id.as_str() == UBLOCK_ID);
    if let (Some(ublock), Some(phishing_list)) = (ublock, phishing_list) {
        ublock.directory =
            ublock_shipping_phishing_list(files, &ublock.directory, phishing_list, browser_home)?;
    }
    Ok(installed)
}

fn ublock_shipping_phishing_list<F: PrivateFiles>(
    files: &F,
    ublock: &Path,
    phishing_list: &Path,
    browser_home: &PrivateDirectory,
) -> Result<PathBuf, PrepareError> {
    let content =
        fs::read(phishing_list).map_err(|source| PrepareError::PhishingListUnreadable {
            path: phishing_list.to_path_buf(),
            source,
        })?;
    if strip_bytes(&content).is_empty() {
        return Err(PrepareError::PhishingListEmpty(phishing_list.to_path_buf()));
    }
    let digest: String = Sha256::digest(&content)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let stamp = dumps(&Json::Dict(vec![
        (
            units("ublock"),
            Json::Text(text_units(&resolved(ublock).at(ublock)?)),
        ),
        (units("phishing_list"), Json::text(&digest)),
    ]));
    let destination = browser_home.join(ADDONS_IN_HOME).join(UBLOCK_ID);
    let shipped = fs::read(destination.join(SHIPPED_STAMP))
        .ok()
        .and_then(read_text);
    if shipped.as_deref() == Some(stamp.as_str()) {
        return Ok(destination);
    }
    let directory = ensure_directory_in(files, browser_home, OsStr::new(ADDONS_IN_HOME))?;
    let staged = staged_name(OsStr::new(UBLOCK_ID));
    remove_what_it_can(&directory.join(&staged));
    if let Err(error) = ship(files, ublock, &content, &stamp, &directory, &staged) {
        remove_what_it_can(&directory.join(&staged));
        return Err(match error {
            PrepareError::Io { .. }
            | PrepareError::NotJson(_)
            | PrepareError::PathNotUnicode(_) => PrepareError::PhishingListNotTaken {
                ublock: ublock.to_path_buf(),
                source: Box::new(error),
            },
            PrepareError::PhishingListUnreadable { .. }
            | PrepareError::PhishingListEmpty(_)
            | PrepareError::PhishingListUnlisted(_)
            | PrepareError::PhishingListWithoutSources
            | PrepareError::PhishingListNotTaken { .. }
            | PrepareError::AddonIdNotAFileName(_)
            | PrepareError::PrivateProfileInsidePersistent
            | PrepareError::PrivateFiles(_) => error,
        });
    }
    remove_what_it_can(&destination);
    directory
        .rename(&staged, OsStr::new(UBLOCK_ID))
        .at(&directory.join(&staged))?;
    Ok(destination)
}

fn ship<F: PrivateFiles>(
    files: &F,
    ublock: &Path,
    content: &[u8],
    stamp: &str,
    parent: &PrivateDirectory,
    staged: &OsStr,
) -> Result<(), PrepareError> {
    let root = copy_contents(files, ublock, parent, staged)?;
    let assets_path = root.join(ASSETS_IN_ADDON);
    let not_json = || PrepareError::NotJson(assets_path.clone());
    let (assets_directory, assets_name) = open_parent(&root, ASSETS_IN_ADDON, false)?;
    let found = assets_directory
        .read_file(assets_name)
        .at(&assets_path)?
        .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
        .at(&assets_path)?;
    let text = read_text(found).ok_or_else(not_json)?;
    let mut assets = loads(&text).map_err(|_| not_json())?;
    let unlisted = || PrepareError::PhishingListUnlisted(ublock.to_path_buf());
    let Json::Dict(listed) = &mut assets else {
        return Err(unlisted());
    };
    let phishing = units(PHISHING_FILTER_LIST);
    let asset = listed
        .iter_mut()
        .find_map(|(name, asset)| (*name == phishing).then_some(asset));
    let Some(Json::Dict(asset)) = asset else {
        return Err(unlisted());
    };
    let mut urls = content_urls(asset)?;
    urls.push(Json::text(SHIPPED_PHISHING_LIST));
    set(asset, units(CONTENT_URL), Json::List(urls));
    assets_directory
        .write_under_umask(assets_name, dumps(&assets).as_bytes())
        .at(&assets_path)?;
    let (list_directory, list_name) = open_parent(&root, SHIPPED_PHISHING_LIST, true)?;
    list_directory
        .write_under_umask(list_name, content)
        .at(&root.join(SHIPPED_PHISHING_LIST))?;
    root.write_under_umask(OsStr::new(SHIPPED_STAMP), stamp.as_bytes())
        .at(&root.join(SHIPPED_STAMP))
}

fn open_parent<'a>(
    root: &Directory,
    relative: &'a str,
    make: bool,
) -> Result<(Directory, &'a OsStr), PrepareError> {
    let relative = Path::new(relative);
    let name = file_name(relative)?;
    let mut opened = root.try_clone().at(root.path())?;
    for component in parent(relative) {
        let path = opened.join(component);
        opened = if make {
            opened.open_or_make_in(component)
        } else {
            opened.open_in(component)
        }
        .at(&path)?;
    }
    Ok((opened, name))
}

fn content_urls(asset: &[(Vec<u16>, Json)]) -> Result<Vec<Json>, PrepareError> {
    let key = units(CONTENT_URL);
    let urls = asset
        .iter()
        .find_map(|(name, urls)| (*name == key).then_some(urls));
    let listed = match urls {
        None => Vec::new(),
        Some(url @ Json::Text(_)) => vec![url.clone()],
        Some(Json::List(urls)) => urls.clone(),
        Some(Json::Null | Json::Bool(_) | Json::Integer(_) | Json::Float(_) | Json::Dict(_)) => {
            return Err(PrepareError::PhishingListWithoutSources);
        }
    };
    let shipped = Json::text(SHIPPED_PHISHING_LIST);
    if listed.iter().any(|url| !matches!(url, Json::Text(_))) {
        return Err(PrepareError::PhishingListWithoutSources);
    }
    Ok(listed.into_iter().filter(|url| *url != shipped).collect())
}

fn copy_contents<F: PrivateFiles>(
    files: &F,
    source: &Path,
    parent: &Directory,
    name: &OsStr,
) -> Result<PrivateDirectory, PrepareError> {
    let target = parent.join(name);
    let made = create_directory_in(files, parent, name)?
        .ok_or_else(|| io::Error::from(io::ErrorKind::AlreadyExists))
        .at(&target)?;
    for entry in fs::read_dir(source).at(source)? {
        let entry_name = entry.at(source)?.file_name();
        let from = source.join(&entry_name);
        if from.is_dir() {
            copy_contents(files, &from, &made, &entry_name)?;
        } else {
            let payload = fs::read(&from).at(&from)?;
            made.write_under_umask(&entry_name, &payload)
                .at(&made.join(&entry_name))?;
        }
    }
    Ok(made)
}

pub(crate) fn remove_what_it_can(path: &Path) {
    if fs::symlink_metadata(path).is_ok_and(|found| found.is_dir()) {
        remove_tree_keeping_what_resists(path);
    }
}

fn remove_tree_keeping_what_resists(directory: &Path) {
    if let Ok(entries) = fs::read_dir(directory) {
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                remove_tree_keeping_what_resists(&path);
            } else {
                let _ = fs::remove_file(&path);
            }
        }
    }
    let _ = fs::remove_dir(directory);
}
