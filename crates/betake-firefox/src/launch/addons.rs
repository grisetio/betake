use std::path::{Path, PathBuf};

use betake_protocol::Value;

use super::failure::LaunchError;
use super::json::{ReadError, object, python_truthy, read_object, string};
use super::policies::PolicyArgument;

const MANIFEST: &str = "manifest.json";
const SETTINGS_KEYS: [&str; 2] = ["browser_specific_settings", "applications"];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Addons(Vec<(String, PathBuf)>);

impl Addons {
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|(id, _)| id.as_str())
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Path)> {
        self.0
            .iter()
            .map(|(id, path)| (id.as_str(), path.as_path()))
    }

    pub fn get(&self, id: &str) -> Option<&Path> {
        self.iter()
            .find_map(|(known, path)| (known == id).then_some(path))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

pub fn addon_id(addon_path: &Path) -> Result<String, LaunchError> {
    let nameless = || format!("the add-on at {} names no Gecko ID", addon_path.display());
    let manifest = read_object(&addon_path.join(MANIFEST)).map_err(|error| match error {
        ReadError::Io(error) => LaunchError::failed_by(nameless(), error),
        ReadError::NotAnObject(_) | ReadError::Malformed(_) => LaunchError::failed(nameless()),
    })?;
    let [first, second] = SETTINGS_KEYS.map(|key| manifest.get(key));
    first
        .filter(|settings| python_truthy(settings))
        .or(second)
        .and_then(gecko_id)
        .ok_or_else(|| LaunchError::failed(nameless()))
}

fn gecko_id(settings: &Value) -> Option<String> {
    let id = object(object(settings)?.get("gecko")?)?.get("id")?;
    string(id)?.to_utf8().filter(|id| !id.is_empty())
}

pub fn enabled_addons(addon_paths: &[PathBuf], disabled: bool) -> Result<Addons, LaunchError> {
    let mut addons = Addons::default();
    if disabled {
        return Ok(addons);
    }
    for addon_path in addon_paths {
        let id = addon_id(addon_path)?;
        if addons.get(&id).is_some() {
            return Err(LaunchError::failed(format!(
                "two add-ons share the Gecko ID {id}"
            )));
        }
        addons.0.push((id, addon_path.clone()));
    }
    Ok(addons)
}

pub fn addon_policy_arguments<'a>(ids: impl IntoIterator<Item = &'a str>) -> Vec<PolicyArgument> {
    ids.into_iter()
        .map(|id| PolicyArgument::new(format!("ExtensionSettings__{id}__updates_disabled"), "true"))
        .collect()
}
