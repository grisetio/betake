pub use betake_registry::{SecretKind, SecretKindError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SignInStatus {
    Filled,
    TotpMissing,
    NeedsApproval,
    Denied,
    OriginMismatch,
    NotSignIn,
    AmbiguousItem,
    VaultLocked,
    VaultUnavailable,
}

impl SignInStatus {
    pub const ALL: [Self; 9] = [
        Self::Filled,
        Self::TotpMissing,
        Self::NeedsApproval,
        Self::Denied,
        Self::OriginMismatch,
        Self::NotSignIn,
        Self::AmbiguousItem,
        Self::VaultLocked,
        Self::VaultUnavailable,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Filled => "filled",
            Self::TotpMissing => "needs_2fa/totp_missing",
            Self::NeedsApproval => "needs_approval",
            Self::Denied => "denied",
            Self::OriginMismatch => "origin_mismatch",
            Self::NotSignIn => "not_sign_in",
            Self::AmbiguousItem => "ambiguous_item",
            Self::VaultLocked => "vault_locked",
            Self::VaultUnavailable => "vault_unavailable",
        }
    }

    pub fn next(self, request_id: Option<&str>) -> Option<String> {
        let line = match self {
            Self::Filled => return None,
            Self::TotpMissing => {
                "the vault holds no authenticator code for this login; ask the user for the code"
            }
            Self::NeedsApproval => {
                return Some(match request_id {
                    Some(id) => format!("run latch wait {id}, then run this command again"),
                    None => {
                        "ask the user to approve the sign-in in latch, then run this command again"
                            .to_owned()
                    }
                });
            }
            Self::Denied => "the user or the vault policy refused this sign-in; do not retry it",
            Self::OriginMismatch => {
                "no saved login is allowed on this page's origin; check the address before going on"
            }
            Self::NotSignIn => {
                "the field cannot take this secret; pick the matching field from a fresh snapshot"
            }
            Self::AmbiguousItem => "run this command again with --item and one of the candidates",
            Self::VaultLocked => "ask the user to unlock latch, then run this command again",
            Self::VaultUnavailable => "latch is not reachable; ask the user to start it",
        };
        Some(line.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::SignInStatus;

    #[test]
    fn every_status_has_a_distinct_name_and_only_a_fill_needs_no_next_step() {
        let mut names: Vec<&str> = SignInStatus::ALL
            .iter()
            .map(|status| status.name())
            .collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(SignInStatus::ALL.len(), names.len());
        for status in SignInStatus::ALL {
            let quiet = status == SignInStatus::Filled;
            assert_eq!(quiet, status.next(None).is_none(), "{}", status.name());
        }
        assert_eq!(
            Some("run latch wait r_1, then run this command again".to_owned()),
            SignInStatus::NeedsApproval.next(Some("r_1"))
        );
    }
}
