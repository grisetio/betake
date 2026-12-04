use std::io;
use std::path::{Path, PathBuf};

use betake_core::ErrorCode;
use betake_firefox::launch::{
    Addons, LaunchError, LaunchFailureCause, Platform, Release, addon_manifest,
    classify_launch_failure, enabled_addons,
};
use betake_machine::{MachineIdentity, MachineSetup, MachineSetupError};
use betake_private_fs::{PrivateDir, PrivateFsError};

use crate::patched::{PatchedBuildError, PatchedRelease, check_patched_build};
use crate::python;
use crate::settings::{AddonDir, FirefoxSettings};

#[derive(Debug, thiserror::Error)]
pub enum PrepareError {
    #[error("the add-on at {} is missing or invalid", .addon.display())]
    AddonMissing { addon: PathBuf },
    #[error("{}", python::os_error(.source, .path))]
    AddonUnreadable {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(transparent)]
    Addons(LaunchError),
    #[error("installation directory is missing, unsafe, or incompatible")]
    Installation(#[source] PrivateFsError),
    #[error(transparent)]
    PatchedBuild(#[from] PatchedBuildError),
    #[error(transparent)]
    Machine(MachineSetupError),
}

impl PrepareError {
    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            Self::AddonMissing { .. } => Some(ErrorCode::BrowserCrashed),
            Self::Addons(error) => match error {
                LaunchError::MissingAttribute { .. } => None,
                LaunchError::Os(_)
                | LaunchError::OsAt { .. }
                | LaunchError::Check { .. }
                | LaunchError::Refused { .. }
                | LaunchError::TimedOut
                | LaunchError::Failed { .. } => Some(ErrorCode::BrowserCrashed),
            },
            Self::AddonUnreadable { .. } => None,
            Self::Installation(_) => Some(ErrorCode::IdentityIncompatible),
            Self::PatchedBuild(error) => error.code(),
            Self::Machine(_) => Some(ErrorCode::IdentityIncompatible),
        }
    }

    pub fn cause(&self) -> LaunchFailureCause {
        match self {
            Self::AddonMissing { .. } => LaunchFailureCause::Unclassified,
            Self::AddonUnreadable { source, .. } => {
                source
                    .raw_os_error()
                    .map_or(LaunchFailureCause::OsError, |number| {
                        classify_launch_failure(&LaunchError::Os(io::Error::from_raw_os_error(
                            number,
                        )))
                    })
            }
            Self::Addons(error) => classify_launch_failure(error),
            Self::Installation(_) => LaunchFailureCause::IdentityIncompatible,
            Self::PatchedBuild(error) => error.cause(),
            Self::Machine(_) => LaunchFailureCause::IdentityIncompatible,
        }
    }
}

#[derive(Debug)]
pub struct LaunchPermit {
    data_dir: PrivateDir,
    runtime_dir: PrivateDir,
    profile_dir: PrivateDir,
    build: PatchedRelease,
    addons: Addons,
    identity: MachineIdentity,
}

impl LaunchPermit {
    pub fn data_dir(&self) -> &PrivateDir {
        &self.data_dir
    }

    pub fn runtime_dir(&self) -> &PrivateDir {
        &self.runtime_dir
    }

    pub fn profile_dir(&self) -> &PrivateDir {
        &self.profile_dir
    }

    pub fn build(&self) -> &PatchedRelease {
        &self.build
    }

    pub fn addons(&self) -> &Addons {
        &self.addons
    }

    pub fn identity(&self) -> &MachineIdentity {
        &self.identity
    }
}

pub fn prepare<Identity>(
    settings: &FirefoxSettings<Identity>,
    release: &Release,
    platform: Platform,
    host: Platform,
    machine: &mut MachineSetup,
) -> Result<LaunchPermit, PrepareError> {
    let addons = if settings.disable_addons {
        Addons::default()
    } else {
        check_addon_directories(&settings.addons)?;
        enabled_addons(settings.addons.iter().map(|addon| {
            let path = addon.path().to_path_buf();
            let manifest = std::fs::read(addon_manifest(&path));
            (path, manifest)
        }))
        .map_err(PrepareError::Addons)?
    };
    let private = |path: &Path| PrivateDir::ensure(path).map_err(PrepareError::Installation);
    let data_dir = private(settings.data_dir.path())?;
    let runtime_dir = private(settings.runtime_dir.path())?;
    let profile_dir = private(&settings.data_dir.firefox_profile_dir())?;
    let build = check_patched_build(
        &settings.browser_dir,
        platform,
        host,
        release,
        settings.release_line,
    )?;
    let report = machine.apply().map_err(PrepareError::Machine)?;
    Ok(LaunchPermit {
        data_dir,
        runtime_dir,
        profile_dir,
        build,
        addons,
        identity: report.identity().clone(),
    })
}

fn check_addon_directories(addons: &[AddonDir]) -> Result<(), PrepareError> {
    let unreadable = |path: &Path| {
        let path = path.to_path_buf();
        move |source| PrepareError::AddonUnreadable { path, source }
    };
    for addon in addons {
        let path = addon.path();
        let manifest = addon_manifest(path);
        let present = python::is_dir(path).map_err(unreadable(path))?
            && python::is_file(&manifest).map_err(unreadable(&manifest))?;
        if !present {
            return Err(PrepareError::AddonMissing {
                addon: path.to_path_buf(),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use betake_core::ErrorCode;
    use betake_firefox::launch::{LaunchFailureCause, Platform, Release};
    use betake_machine::{MachineIdentityError, MachineMeasureError, MachineSetupError};

    use super::{PrepareError, check_addon_directories};
    use crate::environment::Environment;
    use crate::patched::check_patched_build;
    use crate::settings::{FirefoxSettings, ReleaseLine, Sources};

    pub(crate) fn settings_under(root: &std::path::Path, addons: &str) -> FirefoxSettings<()> {
        let environment: Environment = [
            ("BETAKE_DATA_DIR", root.join("data").into_os_string()),
            ("BETAKE_RUNTIME_DIR", root.join("runtime").into_os_string()),
            (
                "BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
                root.join("firefox-patched").into_os_string(),
            ),
            ("BETAKE_ADDON_PATHS", addons.into()),
        ]
        .into_iter()
        .collect();
        let sources = Sources {
            registrable_site: &|_| None,
            read_file: &|path| fs::read(path),
            load_identity: &|_| Err(String::new()),
            search_engines: &[],
        };
        FirefoxSettings::from_env(&environment, &sources).unwrap()
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let root =
            std::env::temp_dir().join(format!("betake-prepare-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root.canonicalize().unwrap()
    }

    #[test]
    fn an_add_on_behind_an_unsearchable_directory_escapes_as_python_s_permission_error() {
        let root = scratch("unsearchable-addon");
        let addon = root.join("shut").join("ublock");
        fs::create_dir_all(&addon).unwrap();
        fs::write(addon.join("manifest.json"), b"{}").unwrap();
        fs::set_permissions(root.join("shut"), fs::Permissions::from_mode(0o600)).unwrap();
        let reachable = fs::metadata(&addon).is_ok();

        let settings = settings_under(&root, &addon.to_string_lossy());

        let checked = check_addon_directories(&settings.addons);

        fs::set_permissions(root.join("shut"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::remove_dir_all(&root).unwrap();
        if reachable {
            return;
        }
        let refused = checked.unwrap_err();
        assert!(matches!(refused, PrepareError::AddonUnreadable { .. }));
        assert_eq!(
            format!("[Errno 13] Permission denied: '{}'", addon.display()),
            refused.to_string()
        );
        assert_eq!(None::<ErrorCode>, refused.code());
        assert_eq!(LaunchFailureCause::PermissionDenied, refused.cause());
    }

    #[test]
    fn a_browser_directory_without_search_permission_escapes_with_its_os_cause() {
        let root = scratch("unsearchable-browser");
        let browser_dir = root.join("firefox-patched");
        fs::create_dir_all(&browser_dir).unwrap();
        fs::write(browser_dir.join("firefox"), b"").unwrap();
        fs::set_permissions(&browser_dir, fs::Permissions::from_mode(0o600)).unwrap();
        let reachable = fs::metadata(browser_dir.join("firefox")).is_ok();
        let release = Release {
            version: "159.0".to_owned(),
            build_id: "20261101031749".to_owned(),
        };

        let checked = check_patched_build(
            &browser_dir,
            Platform::Linux,
            Platform::Linux,
            &release,
            ReleaseLine::Rapid,
        );

        fs::set_permissions(&browser_dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::remove_dir_all(&root).unwrap();
        if reachable {
            return;
        }
        let refused = PrepareError::from(checked.unwrap_err());
        assert_eq!(
            format!(
                "[Errno 13] Permission denied: '{}'",
                browser_dir.join("firefox").display()
            ),
            refused.to_string()
        );
        assert_eq!(None::<ErrorCode>, refused.code());
        assert_eq!(LaunchFailureCause::PermissionDenied, refused.cause());
    }

    #[test]
    fn a_machine_that_cannot_be_measured_refuses_as_an_incompatible_identity() {
        for fault in [
            MachineSetupError::Measure(MachineMeasureError::NotInstalled("xrandr")),
            MachineSetupError::Measure(MachineMeasureError::DidNotAnswer("system_profiler")),
            MachineSetupError::Measure(MachineMeasureError::Identity(
                MachineIdentityError::Malformed,
            )),
            MachineSetupError::Identity(MachineIdentityError::Malformed),
        ] {
            let refused = PrepareError::Machine(fault);
            assert_eq!(Some(ErrorCode::IdentityIncompatible), refused.code());
            assert_eq!(LaunchFailureCause::IdentityIncompatible, refused.cause());
        }
        assert_eq!(
            "xrandr is not installed, so betake cannot measure this machine; install it, then run betake machine identity",
            PrepareError::Machine(MachineSetupError::Measure(
                MachineMeasureError::NotInstalled("xrandr")
            ))
            .to_string()
        );
    }
}
