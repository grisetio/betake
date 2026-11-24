use std::io;
use std::path::{Path, PathBuf};

use betake_protocol::{JsonString, Value};

use super::addons::Addons;
use super::failure::LaunchError;
use super::json::{ReadError, is_bool, is_text, loaded_object, object};
use super::policies::PolicyArgument;

pub const UBLOCK_ID: &str = "uBlock0@raymondhill.net";
pub const PHISHING_FILTER_LIST: &str = "curben-phishing";
pub const USER_FILTERS: &str = "user-filters";
pub const MAX_POLICY_INDEX: usize = 50;
const ASSETS_DIRECTORY: &str = "assets";
const ASSETS_FILE: &str = "assets.json";

pub fn ublock_assets(ublock: &Path) -> PathBuf {
    ublock.join(ASSETS_DIRECTORY).join(ASSETS_FILE)
}

fn unreadable(ublock: &Path) -> String {
    format!(
        "uBlock Origin's asset list at {} is unreadable",
        ublock_assets(ublock).display()
    )
}

pub fn shipped_filter_lists(
    ublock: &Path,
    assets: io::Result<Vec<u8>>,
) -> Result<Vec<JsonString>, LaunchError> {
    let assets = loaded_object(assets).map_err(|error| match error {
        ReadError::Io(error) => LaunchError::failed_by(unreadable(ublock), error),
        ReadError::Malformed(_) => LaunchError::failed(unreadable(ublock)),
        ReadError::NotAnObject(_) => LaunchError::failed(format!(
            "uBlock Origin at {} lists no assets",
            ublock.display()
        )),
    })?;
    Ok(std::iter::once(JsonString::from(USER_FILTERS))
        .chain(
            assets
                .iter()
                .filter(|(_, asset)| is_selected(asset))
                .map(|(key, _)| key.clone()),
        )
        .collect())
}

fn is_selected(asset: &Value) -> bool {
    object(asset).is_some_and(|asset| {
        asset
            .get("content")
            .is_some_and(|content| is_text(content, "filters"))
            && !is_bool(asset.get("off"), true)
    })
}

pub fn selected_filter_lists(shipped: &[JsonString]) -> Vec<JsonString> {
    let mut selected = shipped.to_vec();
    let phishing = JsonString::from(PHISHING_FILTER_LIST);
    if !selected.contains(&phishing) {
        selected.push(phishing);
    }
    selected
}

pub fn ublock_policy_arguments(addons: &Addons) -> Result<Vec<PolicyArgument>, LaunchError> {
    let Some(ublock) = addons.get(UBLOCK_ID) else {
        return Ok(Vec::new());
    };
    let shipped = addons
        .ublock_filter_lists()
        .ok_or_else(|| LaunchError::failed(unreadable(ublock)))?;
    let selected = selected_filter_lists(shipped);
    if selected.len() > MAX_POLICY_INDEX + 1 {
        return Err(LaunchError::failed(
            "uBlock Origin selects more lists than a policy can carry".to_owned(),
        ));
    }
    Ok(selected
        .into_iter()
        .enumerate()
        .map(|(index, filter_list)| {
            PolicyArgument::new(
                format!("3rdparty__Extensions__{UBLOCK_ID}__toOverwrite__filterLists__{index}"),
                filter_list,
            )
        })
        .collect())
}
