pub use betake_registry::{SecretKind, SecretKindError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SignInStatus {
    Filled,
    TotpMissing,
    NeedsApproval,
    Denied,
    OriginMismatch,
    UnsafeForm,
    NotSignIn,
    AmbiguousItem,
    VaultLocked,
    VaultUnavailable,
}

impl SignInStatus {
    pub const ALL: [Self; 10] = [
        Self::Filled,
        Self::TotpMissing,
        Self::NeedsApproval,
        Self::Denied,
        Self::OriginMismatch,
        Self::UnsafeForm,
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
            Self::UnsafeForm => "unsafe_form",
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
            Self::UnsafeForm => "do not enter secrets here; use another sign-in form",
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaptureStatus {
    Captured,
    Revealed,
    Ended,
    Empty,
    Masked,
    InvalidValue,
    QuotaReached,
    OriginMismatch,
    NotCapturable,
    VaultLocked,
    VaultUnavailable,
    CaptureUnknown,
    Denied,
}

impl CaptureStatus {
    pub const ALL: [Self; 13] = [
        Self::Captured,
        Self::Revealed,
        Self::Ended,
        Self::Empty,
        Self::Masked,
        Self::InvalidValue,
        Self::QuotaReached,
        Self::OriginMismatch,
        Self::NotCapturable,
        Self::VaultLocked,
        Self::VaultUnavailable,
        Self::CaptureUnknown,
        Self::Denied,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Captured => "captured",
            Self::Revealed => "revealed",
            Self::Ended => "ended",
            Self::Empty => "empty",
            Self::Masked => "masked",
            Self::InvalidValue => "invalid_value",
            Self::QuotaReached => "quota_reached",
            Self::OriginMismatch => "origin_mismatch",
            Self::NotCapturable => "not_capturable",
            Self::VaultLocked => "vault_locked",
            Self::VaultUnavailable => "vault_unavailable",
            Self::CaptureUnknown => "capture_unknown",
            Self::Denied => "denied",
        }
    }

    pub const fn is_success(self) -> bool {
        match self {
            Self::Captured | Self::Revealed | Self::Ended => true,
            Self::Empty
            | Self::Masked
            | Self::InvalidValue
            | Self::QuotaReached
            | Self::OriginMismatch
            | Self::NotCapturable
            | Self::VaultLocked
            | Self::VaultUnavailable
            | Self::CaptureUnknown
            | Self::Denied => false,
        }
    }

    pub fn next(self, capture_id: Option<&str>) -> Option<String> {
        let line = match self {
            Self::Captured => {
                let id = capture_id.unwrap_or("ID");
                return Some(format!(
                    "use with latch run --capture {id} --env NAME -- CMD or latch capture save \
                     {id} --name NAME"
                ));
            }
            Self::Ended => return None,
            Self::Revealed => {
                "run betake capture @REF with one of the listed candidates, or betake capture end \
                 when done"
            }
            Self::Empty => {
                "nothing was read or copied from this element; pick the copy button or secret \
                 element, or retry with --via clipboard or --via dom"
            }
            Self::Masked => {
                "this element displays masked placeholders; capture the copy button instead"
            }
            Self::InvalidValue => {
                "the element does not hold a valid secret; pick the secret element or copy button \
                 instead of a surrounding snippet"
            }
            Self::QuotaReached => {
                "this session reached its latch capture limit; run latch capture list and save or \
                 drop one, then retry"
            }
            Self::OriginMismatch => {
                "secret capture requires a same-origin https page without a sandboxed frame; check \
                 the address before going on"
            }
            Self::NotCapturable => {
                "this element cannot be captured; pick a visible copy button or secret element \
                 from a fresh snapshot"
            }
            Self::VaultLocked => "ask the user to unlock latch, then run betake capture to retry",
            Self::VaultUnavailable => {
                "latch is not reachable; ask the user to start it, then run betake capture to retry"
            }
            Self::CaptureUnknown => {
                "latch did not confirm after submission; run latch capture list before retrying"
            }
            Self::Denied => {
                "latch refused this capture; check the session and vault policy before retrying"
            }
        };
        Some(line.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::{CaptureStatus, SignInStatus};

    #[test]
    fn every_capture_status_has_a_distinct_name_and_only_ended_needs_no_next_step() {
        let mut names: Vec<&str> = CaptureStatus::ALL
            .iter()
            .map(|status| status.name())
            .collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(CaptureStatus::ALL.len(), names.len());
        for status in CaptureStatus::ALL {
            let quiet = status == CaptureStatus::Ended;
            assert_eq!(quiet, status.next(None).is_none(), "{}", status.name());
        }
        let successes: Vec<CaptureStatus> = CaptureStatus::ALL
            .into_iter()
            .filter(|status| status.is_success())
            .collect();
        assert_eq!(
            vec![
                CaptureStatus::Captured,
                CaptureStatus::Revealed,
                CaptureStatus::Ended
            ],
            successes
        );
        assert_eq!(
            Some(
                "use with latch run --capture c_7 --env NAME -- CMD or latch capture save c_7 \
                 --name NAME"
                    .to_owned()
            ),
            CaptureStatus::Captured.next(Some("c_7"))
        );
    }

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
