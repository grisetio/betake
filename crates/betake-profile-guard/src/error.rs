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

#[derive(Debug, thiserror::Error)]
pub enum ReleaseError {
    #[error("the exit proof is for another claim")]
    ForeignProof,
    #[error("the profile authority record could not be removed")]
    Unlink(#[source] std::io::Error),
}
