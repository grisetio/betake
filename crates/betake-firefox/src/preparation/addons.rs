use std::fs::{self, Permissions};
use std::io::{self, Write as _};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::error::{At, PrepareError, ensure_directory};
use super::install::{is_file_itself, replace_with_staged};
use super::paths::{absolute, parent, resolved, sibling, text_units};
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
const OWNER_ONLY_DIRECTORY: u32 = 0o700;
const OWNER_ONLY_FILE: u32 = 0o600;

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
    profile: &Path,
    addons: &[Addon],
) -> Result<(), PrepareError> {
    let directory = profile.join(EXTENSIONS_DIRECTORY);
    ensure_directory(files, &directory)?;
    for entry in fs::read_dir(&directory).at(&directory)? {
        let name = entry.at(&directory)?.file_name();
        let path = directory.join(&name);
        let named = |addon: &Addon| addon.id.as_str() == name;
        if suffix(name.as_encoded_bytes()) != ARCHIVE_SUFFIX.as_bytes()
            && is_file_itself(&path)
            && !addons.iter().any(named)
        {
            fs::remove_file(&path).at(&path)?;
        }
    }
    for addon in addons {
        let pointer = directory.join(addon.id.as_str());
        let target = absolute(&addon.directory).at(&addon.directory)?;
        let target = target
            .to_str()
            .ok_or_else(|| PrepareError::PathNotUnicode(target.clone()))?;
        let found = fs::read(&pointer).ok().and_then(read_text);
        if found.as_deref() != Some(target) {
            replace_with_staged(&pointer, target.as_bytes(), OWNER_ONLY_FILE)?;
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
    directory: &Path,
) -> Result<Vec<Addon>, PrepareError> {
    let mut installed = addons.to_vec();
    let ublock = installed.iter_mut().find(|addon| addon.id.as_str() == UBLOCK_ID);
    if let (Some(ublock), Some(phishing_list)) = (ublock, phishing_list) {
        ublock.directory = ublock_shipping_phishing_list(
            files,
            &ublock.directory,
            phishing_list,
            &directory.join(UBLOCK_ID),
        )?;
    }
    Ok(installed)
}

fn ublock_shipping_phishing_list<F: PrivateFiles>(
    files: &F,
    ublock: &Path,
    phishing_list: &Path,
    destination: &Path,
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
    let shipped = fs::read(destination.join(SHIPPED_STAMP))
        .ok()
        .and_then(read_text);
    if shipped.as_deref() == Some(stamp.as_str()) {
        return Ok(destination.to_path_buf());
    }
    ensure_directory(files, parent(destination))?;
    let staged = sibling(destination, ".", ".staged");
    remove_what_it_can(&staged);
    if let Err(error) = ship(ublock, &content, &stamp, &staged) {
        remove_what_it_can(&staged);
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
    remove_what_it_can(destination);
    fs::rename(&staged, destination).at(&staged)?;
    Ok(destination.to_path_buf())
}

fn ship(ublock: &Path, content: &[u8], stamp: &str, staged: &Path) -> Result<(), PrepareError> {
    copy_contents(ublock, staged)?;
    let assets_path = staged.join(ASSETS_IN_ADDON);
    let not_json = || PrepareError::NotJson(assets_path.clone());
    let text = read_text(fs::read(&assets_path).at(&assets_path)?).ok_or_else(not_json)?;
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
    fs::write(&assets_path, dumps(&assets)).at(&assets_path)?;
    let shipped = staged.join(SHIPPED_PHISHING_LIST);
    fs::create_dir_all(parent(&shipped)).at(&shipped)?;
    fs::write(&shipped, content).at(&shipped)?;
    let stamp_path = staged.join(SHIPPED_STAMP);
    fs::write(&stamp_path, stamp).at(&stamp_path)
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

fn copy_contents(source: &Path, target: &Path) -> Result<(), PrepareError> {
    fs::create_dir(target).at(target)?;
    for entry in fs::read_dir(source).at(source)? {
        let name = entry.at(source)?.file_name();
        let (from, to) = (source.join(&name), target.join(&name));
        if from.is_dir() {
            copy_contents(&from, &to)?;
        } else {
            let mut reader = fs::File::open(&from).at(&from)?;
            let mut writer = fs::File::create(&to).at(&to)?;
            io::copy(&mut reader, &mut writer).at(&from)?;
            writer.flush().at(&to)?;
        }
    }
    fs::set_permissions(target, Permissions::from_mode(OWNER_ONLY_DIRECTORY)).at(target)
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
