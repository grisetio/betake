use std::error::Error;
use std::io;
use std::path::PathBuf;

use rustix::io::Errno;

macro_rules! launch_failure_causes {
    ($($variant:ident => $name:literal,)+) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum LaunchFailureCause {
            $($variant,)+
        }

        impl LaunchFailureCause {
            pub const ALL: &[Self] = &[$(Self::$variant,)+];

            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)+
                }
            }
        }
    };
}

launch_failure_causes! {
    ReadOnlyFilesystem => "read_only_filesystem",
    PermissionDenied => "permission_denied",
    FileMissing => "file_missing",
    NoSpace => "no_space",
    ResourcesExhausted => "resources_exhausted",
    AddressInUse => "address_in_use",
    ProfileInUse => "profile_in_use",
    IdentityIncompatible => "identity_incompatible",
    SecurityUpdatePending => "security_update_pending",
    Timeout => "timeout",
    ExperimentUnavailable => "experiment_unavailable",
    ExperimentsDisabled => "experiments_disabled",
    UpdaterEnabled => "updater_enabled",
    RemoteProtocolActive => "remote_protocol_active",
    AutomationFlagged => "automation_flagged",
    NotHeadless => "not_headless",
    PatchManifestMismatch => "patch_manifest_mismatch",
    BrowserVersionMismatch => "browser_version_mismatch",
    ChannelRefused => "channel_refused",
    DriverProtocolIncompatible => "driver_protocol_incompatible",
    OsError => "os_error",
    Unclassified => "unclassified",
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    ProfileInUse,
    IdentityIncompatible,
    SecurityUpdatePending,
}

impl Refusal {
    pub const fn cause(self) -> LaunchFailureCause {
        match self {
            Self::ProfileInUse => LaunchFailureCause::ProfileInUse,
            Self::IdentityIncompatible => LaunchFailureCause::IdentityIncompatible,
            Self::SecurityUpdatePending => LaunchFailureCause::SecurityUpdatePending,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LaunchError {
    #[error("{detail}")]
    Check {
        cause: LaunchFailureCause,
        detail: String,
    },
    #[error("{detail}")]
    Refused { refusal: Refusal, detail: String },
    #[error("the launch ran out of time")]
    TimedOut,
    #[error(transparent)]
    Os(#[from] io::Error),
    #[error("{}: {source}", .path.display())]
    OsAt {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{detail}")]
    Failed {
        detail: String,
        #[source]
        source: Option<Box<LaunchError>>,
    },
    #[error("'{python_type}' object has no attribute '{attribute}'")]
    MissingAttribute {
        python_type: &'static str,
        attribute: &'static str,
    },
}

impl LaunchError {
    pub(crate) fn check(cause: LaunchFailureCause, detail: &str) -> Self {
        Self::Check {
            cause,
            detail: detail.to_owned(),
        }
    }

    pub(crate) fn failed(detail: String) -> Self {
        Self::Failed {
            detail,
            source: None,
        }
    }

    pub(crate) fn failed_by(detail: String, source: impl Into<LaunchError>) -> Self {
        Self::Failed {
            detail,
            source: Some(Box::new(source.into())),
        }
    }
}

const CHAIN_LIMIT: usize = 16;

enum Link<'a> {
    Launch(&'a LaunchError),
    Os(&'a io::Error),
    Other(&'a (dyn Error + 'static)),
}

impl<'a> Link<'a> {
    fn of(error: &'a (dyn Error + 'static)) -> Self {
        if let Some(launch) = error.downcast_ref::<LaunchError>() {
            Self::Launch(launch)
        } else if let Some(os) = error.downcast_ref::<io::Error>() {
            Self::Os(os)
        } else {
            Self::Other(error)
        }
    }
}

pub fn classify_launch_failure(error: &LaunchError) -> LaunchFailureCause {
    let mut fallback = LaunchFailureCause::Unclassified;
    let mut link = Some(Link::Launch(error));
    for _ in 0..CHAIN_LIMIT {
        link = match link {
            None => break,
            Some(Link::Launch(LaunchError::Check { cause, .. })) => return *cause,
            Some(Link::Launch(LaunchError::Refused { refusal, .. })) => return refusal.cause(),
            Some(Link::Launch(LaunchError::TimedOut)) => return LaunchFailureCause::Timeout,
            Some(Link::Launch(LaunchError::Failed { source, .. })) => {
                source.as_deref().map(Link::Launch)
            }
            Some(Link::Launch(LaunchError::MissingAttribute { .. })) => None,
            Some(
                Link::Launch(LaunchError::Os(os) | LaunchError::OsAt { source: os, .. })
                | Link::Os(os),
            ) => {
                if let Some(cause) = os_cause(os) {
                    return cause;
                }
                fallback = LaunchFailureCause::OsError;
                os.get_ref().map(|inner| Link::of(inner))
            }
            Some(Link::Other(other)) => other.source().map(Link::of),
        };
    }
    fallback
}

fn os_cause(error: &io::Error) -> Option<LaunchFailureCause> {
    match error.raw_os_error() {
        Some(number) => errno_cause(number),
        None => kind_cause(error.kind()),
    }
}

fn errno_cause(number: i32) -> Option<LaunchFailureCause> {
    let named = |errno: Errno| errno.raw_os_error() == number;
    if named(Errno::ROFS) {
        Some(LaunchFailureCause::ReadOnlyFilesystem)
    } else if named(Errno::ACCESS) || named(Errno::PERM) {
        Some(LaunchFailureCause::PermissionDenied)
    } else if named(Errno::NOENT) || named(Errno::NOTDIR) {
        Some(LaunchFailureCause::FileMissing)
    } else if named(Errno::NOSPC) || named(Errno::DQUOT) {
        Some(LaunchFailureCause::NoSpace)
    } else if named(Errno::MFILE)
        || named(Errno::NFILE)
        || named(Errno::NOMEM)
        || named(Errno::AGAIN)
    {
        Some(LaunchFailureCause::ResourcesExhausted)
    } else if named(Errno::ADDRINUSE) {
        Some(LaunchFailureCause::AddressInUse)
    } else if named(Errno::TIMEDOUT) {
        Some(LaunchFailureCause::Timeout)
    } else {
        None
    }
}

fn kind_cause(kind: io::ErrorKind) -> Option<LaunchFailureCause> {
    if kind == io::ErrorKind::PermissionDenied {
        Some(LaunchFailureCause::PermissionDenied)
    } else if kind == io::ErrorKind::NotFound || kind == io::ErrorKind::NotADirectory {
        Some(LaunchFailureCause::FileMissing)
    } else if kind == io::ErrorKind::TimedOut {
        Some(LaunchFailureCause::Timeout)
    } else {
        None
    }
}
