use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};

use rustix::io::Errno;

use crate::launch::{
    AddonError, Addons, LaunchError, UBLOCK_ID, addon_manifest, enabled_addons, ublock_assets,
};

const ABSENT_ERRORS: [Errno; 4] = [Errno::NOENT, Errno::NOTDIR, Errno::BADF, Errno::LOOP];

pub fn read_addons(addon_paths: &[PathBuf], disabled: bool) -> Result<Addons, LaunchError> {
    if disabled {
        return Ok(Addons::default());
    }
    let addons = enabled_addons(
        addon_paths
            .iter()
            .map(|addon_path| (addon_path.clone(), read_manifest(addon_path))),
    )?;
    match addons.get(UBLOCK_ID).map(ublock_assets) {
        Some(assets) => addons.with_ublock_assets(fs::read(assets)),
        None => Ok(addons),
    }
}

pub fn read_manifest(addon_path: &Path) -> Result<Vec<u8>, AddonError> {
    let unreadable = |path: &Path| {
        let path = path.to_path_buf();
        move |source| AddonError::Unreadable { path, source }
    };
    match present(addon_path).map_err(unreadable(addon_path))? {
        None => return Err(AddonError::Missing(addon_path.to_path_buf())),
        Some(metadata) if !metadata.is_dir() => {
            return Err(AddonError::NotADirectory(addon_path.to_path_buf()));
        }
        Some(_) => {}
    }
    let manifest_unreadable = |source| AddonError::ManifestUnreadable {
        path: addon_path.to_path_buf(),
        source,
    };
    let manifest = addon_manifest(addon_path);
    if !present(&manifest)
        .map_err(manifest_unreadable)?
        .is_some_and(|metadata| metadata.is_file())
    {
        return Err(AddonError::NoManifest(addon_path.to_path_buf()));
    }
    fs::read(&manifest).map_err(manifest_unreadable)
}

fn present(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error)
            if error.raw_os_error().is_some_and(|number| {
                ABSENT_ERRORS
                    .iter()
                    .any(|absent| absent.raw_os_error() == number)
            }) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::read_addons;
    use crate::launch::{AddonError, LaunchError, LaunchFailureCause, classify_launch_failure};

    const UBLOCK: &str = r#"{"browser_specific_settings": {"gecko": {"id": "one@a.invalid"}}}"#;

    fn scratch(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("betake-addon-files-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn addon(root: &Path, name: &str, manifest: Option<&str>) -> PathBuf {
        let path = root.join(name);
        fs::create_dir_all(&path).unwrap();
        if let Some(manifest) = manifest {
            fs::write(path.join("manifest.json"), manifest).unwrap();
        }
        path
    }

    fn refused(name: &str, build: impl FnOnce(&Path) -> Vec<PathBuf>) -> (LaunchError, PathBuf) {
        let root = scratch(name);
        let paths = build(&root);
        let error = read_addons(&paths, false).unwrap_err();
        fs::remove_dir_all(&root).unwrap();
        (error, root)
    }

    #[test]
    fn a_missing_add_on_directory_is_a_missing_file() {
        let (error, root) = refused("missing", |root| vec![root.join("gone")]);
        assert!(matches!(error, LaunchError::Addon(AddonError::Missing(_))));
        assert_eq!(
            LaunchFailureCause::FileMissing,
            classify_launch_failure(&error)
        );
        assert_eq!(
            format!("the add-on at {} is missing", root.join("gone").display()),
            error.to_string()
        );
    }

    #[test]
    fn a_regular_file_at_an_add_on_path_is_invalid() {
        let (error, root) = refused("file", |root| {
            let file = root.join("addon.xpi");
            fs::write(&file, b"zip").unwrap();
            vec![file]
        });
        assert!(matches!(
            error,
            LaunchError::Addon(AddonError::NotADirectory(_))
        ));
        assert_eq!(
            LaunchFailureCause::InvalidAddon,
            classify_launch_failure(&error)
        );
        assert_eq!(
            format!(
                "the add-on at {} is not a directory",
                root.join("addon.xpi").display()
            ),
            error.to_string()
        );
    }

    #[test]
    fn an_add_on_without_a_manifest_is_invalid() {
        let (error, root) = refused("bare", |root| vec![addon(root, "bare", None)]);
        assert_eq!(
            LaunchFailureCause::InvalidAddon,
            classify_launch_failure(&error)
        );
        assert_eq!(
            format!(
                "the add-on at {} has no manifest.json",
                root.join("bare").display()
            ),
            error.to_string()
        );
    }

    #[test]
    fn an_add_on_whose_manifest_names_no_gecko_id_is_invalid() {
        let (error, root) = refused("anonymous", |root| {
            vec![addon(root, "anonymous", Some(r#"{"manifest_version": 3}"#))]
        });
        assert_eq!(
            LaunchFailureCause::InvalidAddon,
            classify_launch_failure(&error)
        );
        assert_eq!(
            format!(
                "the manifest.json of the add-on at {} names no Gecko ID",
                root.join("anonymous").display()
            ),
            error.to_string()
        );
    }

    #[test]
    fn two_add_ons_that_share_a_gecko_id_are_invalid() {
        let (error, root) = refused("twins", |root| {
            vec![
                addon(root, "first", Some(UBLOCK)),
                addon(root, "second", Some(UBLOCK)),
            ]
        });
        assert_eq!(
            LaunchFailureCause::InvalidAddon,
            classify_launch_failure(&error)
        );
        assert_eq!(
            format!(
                "the add-ons at {} and {} share the Gecko ID one@a.invalid",
                root.join("first").display(),
                root.join("second").display()
            ),
            error.to_string()
        );
    }
}
