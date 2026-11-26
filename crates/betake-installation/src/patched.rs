use std::path::{Path, PathBuf};

use betake_core::ErrorCode;
use betake_firefox::app_files::find_app;
use betake_firefox::launch::{
    LaunchError, LaunchFailureCause, Platform, Release, classify_launch_failure,
};
use betake_firefox::python_json::{self as json, JsonContainer, Member, TopLevel, Unloadable};

use crate::python;
use crate::settings::ReleaseLine;
use crate::version::{FirefoxVersion, VersionError, tag_release};

const PYTHON_NESTING: usize = 9994;
const FORMAT: &str = "format";
const PATCHES: &str = "patches";
const TAG: &str = "tag";

#[derive(Debug, thiserror::Error)]
pub enum PatchedBuildError {
    #[error("the patched build at {} is missing", .browser_dir.display())]
    Missing {
        browser_dir: PathBuf,
        #[source]
        source: LaunchError,
    },
    #[error("{}", python_os_error(.0))]
    Unsearchable(LaunchError),
    #[error("the patched build at {} carries no readable patch manifest", .app.display())]
    NoReadableManifest { app: PathBuf },
    #[error(
        "maximum recursion depth exceeded while decoding a JSON {} from a unicode string",
        .0.name()
    )]
    ManifestTooDeep(JsonContainer),
    #[error(transparent)]
    Release(#[from] VersionError),
    #[error(
        "the patch manifest at {} does not describe Firefox {version} on the {} line",
        .app.display(),
        .line.as_str()
    )]
    Mismatch {
        app: PathBuf,
        version: String,
        line: ReleaseLine,
    },
}

impl PatchedBuildError {
    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            Self::Missing { .. } | Self::NoReadableManifest { .. } | Self::Mismatch { .. } => {
                Some(ErrorCode::BrowserCrashed)
            }
            Self::Unsearchable(_) | Self::ManifestTooDeep(_) | Self::Release(_) => None,
        }
    }

    pub fn cause(&self) -> LaunchFailureCause {
        match self {
            Self::Missing { .. } => LaunchFailureCause::FileMissing,
            Self::NoReadableManifest { .. } | Self::Mismatch { .. } => {
                LaunchFailureCause::PatchManifestMismatch
            }
            Self::Unsearchable(error) => classify_launch_failure(error),
            Self::ManifestTooDeep(_) | Self::Release(_) => LaunchFailureCause::Unclassified,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchedRelease {
    app: PathBuf,
    version: FirefoxVersion,
    line: ReleaseLine,
}

impl PatchedRelease {
    pub fn app(&self) -> &Path {
        &self.app
    }

    pub fn version(&self) -> &FirefoxVersion {
        &self.version
    }

    pub fn line(&self) -> ReleaseLine {
        self.line
    }
}

pub fn check_patched_build(
    browser_dir: &Path,
    platform: Platform,
    host: Platform,
    release: &Release,
    line: ReleaseLine,
) -> Result<PatchedRelease, PatchedBuildError> {
    let app = find_app(browser_dir, platform).map_err(|error| match error {
        LaunchError::Os(_) | LaunchError::OsAt { .. } => PatchedBuildError::Unsearchable(error),
        LaunchError::Check { .. }
        | LaunchError::Refused { .. }
        | LaunchError::TimedOut
        | LaunchError::Failed { .. }
        | LaunchError::MissingAttribute { .. } => PatchedBuildError::Missing {
            browser_dir: browser_dir.to_path_buf(),
            source: error,
        },
    })?;
    let top = match std::fs::read(host.patch_manifest(&app)) {
        Ok(bytes) => json::top_level(&bytes, PYTHON_NESTING, [FORMAT, PATCHES, TAG]),
        Err(_) => Err(Unloadable::Malformed),
    };
    let [format, patches, tag] = match top {
        Ok(TopLevel::Object(fields)) => fields,
        Ok(TopLevel::Other) => [None, None, None],
        Err(Unloadable::Malformed) => return Err(PatchedBuildError::NoReadableManifest { app }),
        Err(Unloadable::TooDeep(container)) => {
            return Err(PatchedBuildError::ManifestTooDeep(container));
        }
    };
    let expected = FirefoxVersion::parse(&release.version)?;
    if format.as_ref().is_some_and(is_one) && matches!(patches, Some(Member::Array)) {
        let tagged = match tag {
            Some(Member::Text(tag)) => tag.to_utf8(),
            Some(_) | None => None,
        };
        if let Some((version, tagged_line)) =
            tagged.as_deref().map(tag_release).transpose()?.flatten()
            && version == expected
            && tagged_line == line
        {
            return Ok(PatchedRelease { app, version, line });
        }
    }
    Err(PatchedBuildError::Mismatch {
        app,
        version: release.version.clone(),
        line,
    })
}

fn python_os_error(error: &LaunchError) -> String {
    match error {
        LaunchError::OsAt { path, source } => python::os_error(source, path),
        LaunchError::Os(_)
        | LaunchError::Check { .. }
        | LaunchError::Refused { .. }
        | LaunchError::TimedOut
        | LaunchError::Failed { .. }
        | LaunchError::MissingAttribute { .. } => error.to_string(),
    }
}

fn is_one(value: &Member) -> bool {
    match value {
        Member::Bool(held) => *held,
        Member::Integer(digits) => digits == "1",
        Member::Float(number) => *number == 1.0,
        Member::Null | Member::Text(_) | Member::Array | Member::Object => false,
    }
}
