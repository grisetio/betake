use std::path::PathBuf;

use crate::launch::{
    Addons, LaunchError, UBLOCK_ID, addon_manifest, enabled_addons, ublock_assets,
};

pub fn read_addons(addon_paths: &[PathBuf], disabled: bool) -> Result<Addons, LaunchError> {
    if disabled {
        return Ok(Addons::default());
    }
    let addons = enabled_addons(addon_paths.iter().map(|addon_path| {
        (
            addon_path.clone(),
            std::fs::read(addon_manifest(addon_path)),
        )
    }))?;
    match addons.get(UBLOCK_ID).map(ublock_assets) {
        Some(assets) => addons.with_ublock_assets(std::fs::read(assets)),
        None => Ok(addons),
    }
}
