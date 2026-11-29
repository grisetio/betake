use std::io;
use std::path::{Path, PathBuf};

use betake_protocol::JsonString;

use super::failure::{LaunchError, LaunchFailureCause, os_cause};
use super::policies::PolicyArgument;
use super::ublock::{UBLOCK_ID, shipped_filter_lists};
use crate::python_json::{self, Json};

const MANIFEST: &str = "manifest.json";
const SETTINGS_KEYS: [&str; 2] = ["browser_specific_settings", "applications"];

#[derive(Debug, thiserror::Error)]
pub enum AddonError {
    #[error("the add-on at {} is missing", .0.display())]
    Missing(PathBuf),
    #[error("the add-on at {} is not a directory", .0.display())]
    NotADirectory(PathBuf),
    #[error("the add-on at {} has no manifest.json", .0.display())]
    NoManifest(PathBuf),
    #[error("the add-on at {} cannot be read: {source}", .path.display())]
    Unreadable {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("the manifest.json of the add-on at {} cannot be read: {source}", .path.display())]
    ManifestUnreadable {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("the manifest.json of the add-on at {} is not JSON", .0.display())]
    NotJson(PathBuf),
    #[error("the manifest.json of the add-on at {} is not a JSON object", .0.display())]
    NotAnObject(PathBuf),
    #[error("the manifest.json of the add-on at {} names no Gecko ID", .0.display())]
    NoGeckoId(PathBuf),
    #[error(
        "the add-ons at {} and {} share the Gecko ID {id}",
        .first.display(),
        .second.display()
    )]
    SharedId {
        id: String,
        first: PathBuf,
        second: PathBuf,
    },
}

impl AddonError {
    pub fn cause(&self) -> LaunchFailureCause {
        match self {
            Self::Missing(_) => LaunchFailureCause::FileMissing,
            Self::Unreadable { source, .. } | Self::ManifestUnreadable { source, .. } => {
                os_cause(source).unwrap_or(LaunchFailureCause::InvalidAddon)
            }
            Self::NotADirectory(_)
            | Self::NoManifest(_)
            | Self::NotJson(_)
            | Self::NotAnObject(_)
            | Self::NoGeckoId(_)
            | Self::SharedId { .. } => LaunchFailureCause::InvalidAddon,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Addons {
    enabled: Vec<(String, PathBuf)>,
    ublock_filter_lists: Option<Vec<JsonString>>,
}

impl Addons {
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.enabled.iter().map(|(id, _)| id.as_str())
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Path)> {
        self.enabled
            .iter()
            .map(|(id, path)| (id.as_str(), path.as_path()))
    }

    pub fn get(&self, id: &str) -> Option<&Path> {
        self.iter()
            .find_map(|(known, path)| (known == id).then_some(path))
    }

    pub fn is_empty(&self) -> bool {
        self.enabled.is_empty()
    }

    pub fn with_ublock_assets(mut self, assets: io::Result<Vec<u8>>) -> Result<Self, LaunchError> {
        if let Some(ublock) = self.get(UBLOCK_ID) {
            self.ublock_filter_lists = Some(shipped_filter_lists(ublock, assets)?);
        }
        Ok(self)
    }

    pub fn ublock_filter_lists(&self) -> Option<&[JsonString]> {
        self.ublock_filter_lists.as_deref()
    }
}

pub fn addon_manifest(addon_path: &Path) -> PathBuf {
    addon_path.join(MANIFEST)
}

pub fn addon_id(addon_path: &Path, manifest: &[u8]) -> Result<String, AddonError> {
    let manifest = match python_json::loads(manifest) {
        Some(manifest @ Json::Object(_)) => manifest,
        Some(_) => return Err(AddonError::NotAnObject(addon_path.to_path_buf())),
        None => return Err(AddonError::NotJson(addon_path.to_path_buf())),
    };
    let [first, second] = SETTINGS_KEYS.map(|key| manifest.member(key));
    first
        .filter(|settings| settings.is_truthy())
        .or(second)
        .and_then(gecko_id)
        .ok_or_else(|| AddonError::NoGeckoId(addon_path.to_path_buf()))
}

fn gecko_id(settings: &Json) -> Option<String> {
    let Json::Text(id) = settings.member("gecko")?.member("id")? else {
        return None;
    };
    id.to_utf8().filter(|id| !id.is_empty())
}

pub fn enabled_addons(
    manifests: impl IntoIterator<Item = (PathBuf, Result<Vec<u8>, AddonError>)>,
) -> Result<Addons, AddonError> {
    let mut addons = Addons::default();
    for (addon_path, manifest) in manifests {
        let id = addon_id(&addon_path, &manifest?)?;
        if let Some(first) = addons.get(&id) {
            return Err(AddonError::SharedId {
                id,
                first: first.to_path_buf(),
                second: addon_path,
            });
        }
        addons.enabled.push((id, addon_path));
    }
    Ok(addons)
}

pub fn addon_policy_arguments<'a>(ids: impl IntoIterator<Item = &'a str>) -> Vec<PolicyArgument> {
    ids.into_iter()
        .map(|id| PolicyArgument::new(format!("ExtensionSettings__{id}__updates_disabled"), "true"))
        .collect()
}
