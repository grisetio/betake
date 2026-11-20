use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use super::failure::LaunchError;

const APP_SUFFIX: &str = ".app";
const DISTRIBUTION_DIRECTORY: &str = "distribution";
const EXECUTABLE: &str = "firefox";
pub(crate) const APPLICATION_INI: &str = "application.ini";
pub(crate) const PATCH_MANIFEST: &str = "betake-patches.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Platform {
    MacOs,
    Linux,
}

impl Platform {
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Linux
        }
    }

    pub fn executable(self, app: &Path) -> PathBuf {
        match self {
            Self::MacOs => app.join("Contents").join("MacOS").join(EXECUTABLE),
            Self::Linux => app.join(EXECUTABLE),
        }
    }

    pub fn resources(self, app: &Path) -> PathBuf {
        match self {
            Self::MacOs => app.join("Contents").join("Resources"),
            Self::Linux => app.to_path_buf(),
        }
    }

    pub fn distribution(self, app: &Path) -> PathBuf {
        self.resources(app).join(DISTRIBUTION_DIRECTORY)
    }

    pub fn application_ini(self, app: &Path) -> PathBuf {
        self.resources(app).join(APPLICATION_INI)
    }

    pub fn patch_manifest(self, app: &Path) -> PathBuf {
        self.resources(app).join(PATCH_MANIFEST)
    }

    pub const fn user_defaults_in_arguments(self) -> bool {
        match self {
            Self::MacOs => true,
            Self::Linux => false,
        }
    }

    pub const fn copies_app(self) -> bool {
        match self {
            Self::MacOs => true,
            Self::Linux => false,
        }
    }

    pub const fn frame_rate_pref(self) -> Option<&'static str> {
        match self {
            Self::MacOs => None,
            Self::Linux => Some("layout.frame_rate"),
        }
    }

    fn names_an_app(self, name: &OsStr) -> bool {
        match self {
            Self::MacOs => name.as_encoded_bytes().ends_with(APP_SUFFIX.as_bytes()),
            Self::Linux => true,
        }
    }
}

pub fn find_app(browser_dir: &Path, platform: Platform) -> Result<PathBuf, LaunchError> {
    if platform.executable(browser_dir).is_file() {
        return Ok(browser_dir.to_path_buf());
    }
    let mut apps = std::fs::read_dir(browser_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| platform.names_an_app(&entry.file_name()))
        .map(|entry| entry.path())
        .filter(|candidate| platform.executable(candidate).is_file());
    match (apps.next(), apps.next()) {
        (Some(app), None) => Ok(app),
        (None, _) | (Some(_), Some(_)) => Err(LaunchError::failed(format!(
            "expected one Firefox app in {}",
            browser_dir.display()
        ))),
    }
}
