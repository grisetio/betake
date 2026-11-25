use std::path::Path;

use super::directory::{Directory, PrivateDirectory};
use super::error::{PrepareError, ensure_directory};
use super::private_files::PrivateFiles;

#[derive(Debug)]
pub struct CheckedProfile(PrivateDirectory);

impl CheckedProfile {
    pub fn path(&self) -> &Path {
        self.0.path()
    }

    pub(crate) fn directory(&self) -> &Directory {
        &self.0
    }
}

#[derive(Debug)]
pub struct PreparedInstallation {
    profile: CheckedProfile,
}

impl PreparedInstallation {
    pub fn profile(&self) -> &CheckedProfile {
        &self.profile
    }

    pub(crate) fn into_profile(self) -> PrivateDirectory {
        self.profile.0
    }

    pub(crate) fn with_profile(self, profile: PrivateDirectory) -> Self {
        Self {
            profile: CheckedProfile(profile),
        }
    }
}

pub fn prepare<F: PrivateFiles>(
    files: &F,
    profile: &Path,
) -> Result<PreparedInstallation, PrepareError> {
    Ok(PreparedInstallation {
        profile: CheckedProfile(ensure_directory(files, profile)?),
    })
}
