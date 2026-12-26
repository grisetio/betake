use crate::argument::ArgumentName;
use crate::command::{Audience, Command, commands};
use crate::named::named;
use crate::operation::Operation;

named! {
    pub enum RecoveryTag {
        ConfirmUrl = "confirm_url",
        FreshLook = "fresh_look",
        FreshRead = "fresh_read",
        FreshSnapshot = "fresh_snapshot",
        GoForward = "go_forward",
        HandOff = "hand_off",
        InteractiveSnapshot = "interactive_snapshot",
        OpenUrl = "open_url",
        RequestStatus = "request_status",
        SemanticLookup = "semantic_lookup",
    }
}

impl RecoveryTag {
    pub const fn arguments(self) -> &'static [ArgumentName] {
        match self {
            Self::ConfirmUrl => &[],
            Self::FreshLook => &[],
            Self::FreshRead => &[],
            Self::FreshSnapshot => &[],
            Self::GoForward => &[],
            Self::HandOff => &[],
            Self::InteractiveSnapshot => &[ArgumentName::Interactive],
            Self::OpenUrl => &[],
            Self::RequestStatus => &[],
            Self::SemanticLookup => &[],
        }
    }

    pub fn commands(self) -> impl Iterator<Item = &'static Command> {
        commands().filter(move |command| match command.audience {
            Audience::Model(session) => session.recovery_tags.contains(&self),
            Audience::Maintenance => false,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryRule {
    pub code: &'static str,
    pub operation: Option<Operation>,
    pub tags: &'static [RecoveryTag],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WarningRule {
    pub code: &'static str,
    pub tags: &'static [RecoveryTag],
}

pub static RECOVERY_RULES: [RecoveryRule; 23] = [
    RecoveryRule {
        code: "output_too_large",
        operation: Some(Operation::PageSnapshot),
        tags: &[
            RecoveryTag::InteractiveSnapshot,
            RecoveryTag::SemanticLookup,
        ],
    },
    RecoveryRule {
        code: "not_found",
        operation: Some(Operation::PageFindRole),
        tags: &[RecoveryTag::InteractiveSnapshot],
    },
    RecoveryRule {
        code: "not_found",
        operation: Some(Operation::PageFindLabel),
        tags: &[RecoveryTag::InteractiveSnapshot],
    },
    RecoveryRule {
        code: "not_found",
        operation: Some(Operation::PageFindText),
        tags: &[RecoveryTag::InteractiveSnapshot],
    },
    RecoveryRule {
        code: "unknown_outcome",
        operation: None,
        tags: &[RecoveryTag::RequestStatus],
    },
    RecoveryRule {
        code: "queue_timeout",
        operation: None,
        tags: &[RecoveryTag::RequestStatus],
    },
    RecoveryRule {
        code: "browser_state_changed",
        operation: None,
        tags: &[RecoveryTag::FreshRead, RecoveryTag::ConfirmUrl],
    },
    RecoveryRule {
        code: "stale_ref",
        operation: None,
        tags: &[RecoveryTag::FreshRead, RecoveryTag::SemanticLookup],
    },
    RecoveryRule {
        code: "navigation_failed",
        operation: None,
        tags: &[RecoveryTag::ConfirmUrl],
    },
    RecoveryRule {
        code: "invalid_target",
        operation: Some(Operation::PageDrag),
        tags: &[RecoveryTag::FreshLook],
    },
    RecoveryRule {
        code: "invalid_target",
        operation: Some(Operation::PageLook),
        tags: &[RecoveryTag::FreshLook],
    },
    RecoveryRule {
        code: "invalid_target",
        operation: Some(Operation::PageMatch),
        tags: &[RecoveryTag::FreshLook],
    },
    RecoveryRule {
        code: "invalid_target",
        operation: Some(Operation::PageMeasure),
        tags: &[RecoveryTag::FreshLook],
    },
    RecoveryRule {
        code: "invalid_target",
        operation: Some(Operation::PageOrient),
        tags: &[RecoveryTag::FreshLook],
    },
    RecoveryRule {
        code: "invalid_target",
        operation: None,
        tags: &[
            RecoveryTag::InteractiveSnapshot,
            RecoveryTag::SemanticLookup,
        ],
    },
    RecoveryRule {
        code: "browser_unavailable",
        operation: None,
        tags: &[RecoveryTag::ConfirmUrl, RecoveryTag::FreshSnapshot],
    },
    RecoveryRule {
        code: "browser_page",
        operation: None,
        tags: &[RecoveryTag::OpenUrl, RecoveryTag::GoForward],
    },
    RecoveryRule {
        code: "browser_cannot_start",
        operation: None,
        tags: &[],
    },
    RecoveryRule {
        code: "security_update_pending",
        operation: None,
        tags: &[],
    },
    RecoveryRule {
        code: "site_blocked",
        operation: None,
        tags: &[],
    },
    RecoveryRule {
        code: "challenge_needs_human",
        operation: Some(Operation::WebFetch),
        tags: &[],
    },
    RecoveryRule {
        code: "challenge_needs_human",
        operation: None,
        tags: &[RecoveryTag::HandOff],
    },
    RecoveryRule {
        code: "tab_handed_over",
        operation: None,
        tags: &[],
    },
];

pub static WARNING_RULES: [WarningRule; 2] = [
    WarningRule {
        code: "browser_restarted",
        tags: &[RecoveryTag::ConfirmUrl, RecoveryTag::FreshSnapshot],
    },
    WarningRule {
        code: "tabs_reclaimed",
        tags: &[RecoveryTag::ConfirmUrl, RecoveryTag::FreshSnapshot],
    },
];

pub fn error_recovery_tags(code: &str, operation: Option<Operation>) -> &'static [RecoveryTag] {
    let rule = |operation: Option<Operation>| {
        RECOVERY_RULES
            .iter()
            .find(|rule| rule.code == code && rule.operation == operation)
    };
    operation
        .and_then(|operation| rule(Some(operation)))
        .or_else(|| rule(None))
        .map_or(&[], |rule| rule.tags)
}

pub fn warning_recovery_tags(code: &str) -> &'static [RecoveryTag] {
    WARNING_RULES
        .iter()
        .find(|rule| rule.code == code)
        .map_or(&[], |rule| rule.tags)
}

#[cfg(test)]
mod tests {
    use super::{RecoveryTag, error_recovery_tags};
    use crate::operation::Operation;

    #[test]
    fn an_operation_rule_wins_over_the_code_rule() {
        assert_eq!(
            &[RecoveryTag::FreshLook],
            error_recovery_tags("invalid_target", Some(Operation::PageDrag))
        );
        assert_eq!(
            &[
                RecoveryTag::InteractiveSnapshot,
                RecoveryTag::SemanticLookup
            ],
            error_recovery_tags("invalid_target", Some(Operation::PageRead))
        );
        assert_eq!(
            &[
                RecoveryTag::InteractiveSnapshot,
                RecoveryTag::SemanticLookup
            ],
            error_recovery_tags("invalid_target", None)
        );
        assert!(error_recovery_tags("not_a_code", Some(Operation::PageDrag)).is_empty());
    }
}
