use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_CLAIM: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ClaimId(u64);

impl ClaimId {
    pub(crate) fn next() -> Self {
        Self(NEXT_CLAIM.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Debug)]
#[must_use]
pub struct ExitProof {
    profile: String,
    claim: ClaimId,
}

impl ExitProof {
    pub(crate) const fn of(profile: String, claim: ClaimId) -> Self {
        Self { profile, claim }
    }

    pub(crate) fn covers(&self, profile: &str, claim: ClaimId) -> bool {
        self.profile == profile && self.claim == claim
    }
}

#[derive(Debug)]
#[must_use]
pub struct LeftoversCleared {
    profile: String,
    claim: ClaimId,
}

impl LeftoversCleared {
    pub(crate) const fn of(profile: String, claim: ClaimId) -> Self {
        Self { profile, claim }
    }

    pub(crate) fn covers(&self, profile: &str, claim: ClaimId) -> bool {
        self.profile == profile && self.claim == claim
    }
}
