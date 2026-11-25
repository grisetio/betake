#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ProfileGuardError {
    #[error("browser profile is already in use or has an unsafe lock")]
    ProfileInUse,
    #[error("a browser outside this broker's control is using the profile")]
    OutsideBrowser,
}

impl ProfileGuardError {
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::ProfileInUse | Self::OutsideBrowser => "profile_in_use",
        }
    }
}
