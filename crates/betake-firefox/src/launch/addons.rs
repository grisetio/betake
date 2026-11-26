use std::io;
use std::path::{Path, PathBuf};

use betake_protocol::JsonString;

use super::failure::LaunchError;
use super::policies::PolicyArgument;
use super::ublock::{UBLOCK_ID, shipped_filter_lists};
use crate::python_json::{self, Json};

const MANIFEST: &str = "manifest.json";
const SETTINGS_KEYS: [&str; 2] = ["browser_specific_settings", "applications"];
const MANIFEST_LOOKUP: &str = "get";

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

pub fn addon_id(addon_path: &Path, manifest: io::Result<Vec<u8>>) -> Result<String, LaunchError> {
    let nameless = || format!("the add-on at {} names no Gecko ID", addon_path.display());
    let manifest = manifest.map_err(|error| LaunchError::failed_by(nameless(), error))?;
    let manifest = match python_json::loads(&manifest) {
        Some(manifest @ Json::Object(_)) => manifest,
        Some(other) => {
            return Err(LaunchError::MissingAttribute {
                python_type: other.python_type(),
                attribute: MANIFEST_LOOKUP,
            });
        }
        None => return Err(LaunchError::failed(nameless())),
    };
    let [first, second] = SETTINGS_KEYS.map(|key| manifest.member(key));
    first
        .filter(|settings| settings.is_truthy())
        .or(second)
        .and_then(gecko_id)
        .ok_or_else(|| LaunchError::failed(nameless()))
}

fn gecko_id(settings: &Json) -> Option<String> {
    let Json::Text(id) = settings.member("gecko")?.member("id")? else {
        return None;
    };
    id.to_utf8().filter(|id| !id.is_empty())
}

pub fn enabled_addons(
    manifests: impl IntoIterator<Item = (PathBuf, io::Result<Vec<u8>>)>,
) -> Result<Addons, LaunchError> {
    let mut addons = Addons::default();
    for (addon_path, manifest) in manifests {
        let id = addon_id(&addon_path, manifest)?;
        if addons.get(&id).is_some() {
            return Err(LaunchError::failed(format!(
                "two add-ons share the Gecko ID {id}"
            )));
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
