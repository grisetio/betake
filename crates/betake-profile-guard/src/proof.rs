#[derive(Debug)]
#[must_use]
pub struct ExitProof {
    profile: String,
}

impl ExitProof {
    pub(crate) const fn of(profile: String) -> Self {
        Self { profile }
    }

    pub(crate) fn covers(&self, profile: &str) -> bool {
        self.profile == profile
    }
}

#[derive(Debug)]
#[must_use]
pub struct LeftoversCleared {
    profile: String,
}

impl LeftoversCleared {
    pub(crate) const fn of(profile: String) -> Self {
        Self { profile }
    }

    pub(crate) fn covers(&self, profile: &str) -> bool {
        self.profile == profile
    }
}
