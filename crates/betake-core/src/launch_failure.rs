use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LaunchFailureCause {
    ReadOnlyFilesystem,
    PermissionDenied,
    FileMissing,
    InvalidAddon,
    NoSpace,
    ResourcesExhausted,
    AddressInUse,
    ProfileInUse,
    IdentityIncompatible,
    SecurityUpdatePending,
    Timeout,
    ExperimentUnavailable,
    ExperimentsDisabled,
    UpdaterEnabled,
    RemoteProtocolActive,
    AutomationFlagged,
    NotHeadless,
    PatchManifestMismatch,
    BrowserVersionMismatch,
    ChannelRefused,
    DriverProtocolIncompatible,
    OsError,
    Unclassified,
}

impl LaunchFailureCause {
    pub const ALL: [Self; 23] = [
        Self::ReadOnlyFilesystem,
        Self::PermissionDenied,
        Self::FileMissing,
        Self::InvalidAddon,
        Self::NoSpace,
        Self::ResourcesExhausted,
        Self::AddressInUse,
        Self::ProfileInUse,
        Self::IdentityIncompatible,
        Self::SecurityUpdatePending,
        Self::Timeout,
        Self::ExperimentUnavailable,
        Self::ExperimentsDisabled,
        Self::UpdaterEnabled,
        Self::RemoteProtocolActive,
        Self::AutomationFlagged,
        Self::NotHeadless,
        Self::PatchManifestMismatch,
        Self::BrowserVersionMismatch,
        Self::ChannelRefused,
        Self::DriverProtocolIncompatible,
        Self::OsError,
        Self::Unclassified,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnlyFilesystem => "read_only_filesystem",
            Self::PermissionDenied => "permission_denied",
            Self::FileMissing => "file_missing",
            Self::InvalidAddon => "invalid_addon",
            Self::NoSpace => "no_space",
            Self::ResourcesExhausted => "resources_exhausted",
            Self::AddressInUse => "address_in_use",
            Self::ProfileInUse => "profile_in_use",
            Self::IdentityIncompatible => "identity_incompatible",
            Self::SecurityUpdatePending => "security_update_pending",
            Self::Timeout => "timeout",
            Self::ExperimentUnavailable => "experiment_unavailable",
            Self::ExperimentsDisabled => "experiments_disabled",
            Self::UpdaterEnabled => "updater_enabled",
            Self::RemoteProtocolActive => "remote_protocol_active",
            Self::AutomationFlagged => "automation_flagged",
            Self::NotHeadless => "not_headless",
            Self::PatchManifestMismatch => "patch_manifest_mismatch",
            Self::BrowserVersionMismatch => "browser_version_mismatch",
            Self::ChannelRefused => "channel_refused",
            Self::DriverProtocolIncompatible => "driver_protocol_incompatible",
            Self::OsError => "os_error",
            Self::Unclassified => "unclassified",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|value| value.as_str() == text)
    }
}

impl fmt::Display for LaunchFailureCause {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}
