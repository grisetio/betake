#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ProfileGuardError {
    #[error("browser profile is already in use or has an unsafe lock")]
    ProfileInUse,
}

impl ProfileGuardError {
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::ProfileInUse => "profile_in_use",
        }
    }
}
