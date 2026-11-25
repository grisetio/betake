use std::fmt;

macro_rules! named {
    ($(#[$meta:meta])* $name:ident { $($variant:ident = $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum $name {
            $($variant),+
        }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $($name::$variant => $text),+
                }
            }

            #[must_use]
            pub fn parse(text: &str) -> Option<$name> {
                match text {
                    $($text => Some($name::$variant),)+
                    _ => None,
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(self.as_str())
            }
        }
    };
}

named!(ScopeKind {
    System = "system",
    Workspace = "workspace",
});

named!(EventOutcome {
    Succeeded = "succeeded",
    Failed = "failed",
    Rejected = "rejected",
    Unknown = "unknown",
});

named!(RequestPhase {
    Accepted = "accepted",
    Queued = "queued",
    ExecutionStarted = "execution_started",
    Terminal = "terminal",
});

named!(BrokerPhase {
    Started = "started",
    CleanStopped = "clean_stopped",
    JournalFailed = "journal_failed",
});

named!(BrowserPhase {
    Starting = "starting",
    Started = "started",
    Stopping = "stopping",
    Stopped = "stopped",
    Failed = "failed",
    RecoveryStarted = "recovery_started",
    Recovered = "recovered",
});

named!(HandoffPhase {
    Started = "started",
    TakenBack = "taken_back",
    Done = "done",
    Cancelled = "cancelled",
    TimedOut = "timed_out",
    Closed = "closed",
});

named!(OwnershipKind {
    WorkspaceCreated = "workspace_created",
    WorkspaceClosed = "workspace_closed",
    TabOpened = "tab_opened",
    TabSelected = "tab_selected",
    TabClosed = "tab_closed",
});

named!(CredentialAction {
    Created = "created",
    Rotated = "rotated",
    Closed = "closed",
});

named!(WarningKind {
    PopupLimit = "popup_limit",
    OutputBound = "output_bound",
    OutputTruncated = "output_truncated",
});

named!(CapturePhase {
    Armed = "armed",
    Stopped = "stopped",
    Completed = "completed",
    Expired = "expired",
    Purged = "purged",
    Failed = "failed",
});

named!(StateDomain {
    Broker = "broker",
    Browser = "browser",
    Handoff = "handoff",
    Workspace = "workspace",
    Tab = "tab",
    Capture = "capture",
});

named!(StateValue {
    Absent = "absent",
    Active = "active",
    Armed = "armed",
    Closed = "closed",
    Completed = "completed",
    Expired = "expired",
    Failed = "failed",
    Inactive = "inactive",
    JournalFailed = "journal_failed",
    Owned = "owned",
    Recovering = "recovering",
    Running = "running",
    Starting = "starting",
    Stopped = "stopped",
    Stopping = "stopping",
});

named!(ResultFlag {
    NoEffect = "no_effect",
    Downloads = "downloads",
    LateDownload = "late_download",
    Loading = "loading",
});

named!(GapBucket {
    First = "first",
    Under1s = "<1s",
    Under5s = "1-5s",
    Under30s = "5-30s",
    Under2m = "30s-2m",
    Under10m = "2-10m",
    Longer = "10m+",
});

named!(CountBucket {
    Unknown = "unknown",
    None = "0",
    One = "1",
    Two = "2",
    Few = "3-5",
    Several = "6-10",
    Many = "11-30",
    Most = "31+",
});

named!(Answer {
    Yes = "yes",
    No = "no",
    Unknown = "unknown",
    NotApplicable = "n/a",
});

named!(ValueKind {
    Day = "day",
    Version = "version",
    Skill = "skill",
    Operation = "operation",
    ErrorCode = "error_code",
    Outcome = "outcome",
    CommandKind = "command_kind",
    ResultFlag = "result_flag",
    GapBucket = "gap_bucket",
    CountBucket = "count_bucket",
    Answer = "answer",
    Count = "count",
    Site = "site",
});

named!(UsageTable {
    Commands = "usage_command_daily",
    Flags = "usage_flag_daily",
    Refs = "usage_ref_daily",
    AfterError = "usage_after_error_daily",
    Recovery = "usage_recovery_daily",
    Loops = "usage_loop_daily",
    Handoff = "usage_handoff_daily",
    Sites = "usage_site_daily",
});

named!(UsageSection {
    Loops = "loops",
    AfterError = "after_error",
    Recovery = "recovery",
    Flags = "flags",
    Handoff = "handoff",
    Refs = "refs",
    Sites = "sites",
    Gaps = "gaps",
    Skills = "skills",
});

named!(CommandKind {
    Observation = "observation",
    Action = "action",
});

named!(DiagnosticStage {
    SnapshotCapture = "snapshot_capture",
    Parsing = "parsing",
    FrameResolution = "frame_resolution",
    ElementRefResolution = "element_ref_resolution",
    Transport = "transport",
    RequestOutputBounding = "request_output_bounding",
    BrowserRecovery = "browser_recovery",
    Navigation = "navigation",
    TargetValidation = "target_validation",
    Deadline = "deadline",
});

named!(SanitizedCause {
    InvalidLineShape = "invalid_line_shape",
    InvalidStringEscape = "invalid_string_escape",
    OrphanIndentation = "orphan_indentation",
    MissingFrameRef = "missing_frame_ref",
    UnresolvedFrame = "unresolved_frame",
    UnresolvedTarget = "unresolved_target",
    EngineTransportFailure = "engine_transport_failure",
    EnginePageFailure = "engine_page_failure",
    NavigationFailure = "navigation_failure",
    InvalidTarget = "invalid_target",
    DeadlineExpired = "deadline_expired",
    OutputLimitExceeded = "output_limit_exceeded",
    RecoveryFailure = "recovery_failure",
});

named!(PageClass {
    Ok = "ok",
    Challenge = "challenge",
    Blocked = "blocked",
    Consent = "consent",
    Verification = "verification",
    Error = "error",
    Unclassified = "unclassified",
});

named!(ChallengeOutcome {
    ClearedAutomatically = "cleared_automatically",
    ClearedByClick = "cleared_by_click",
    Unresolved = "unresolved",
});

named!(BrowserMode {
    Headed = "headed",
    Headless = "headless",
});

named!(IdentityField {
    Screen = "screen",
    Available = "available",
    PixelRatio = "pixel_ratio",
    ColourDepth = "colour_depth",
    Hdr = "hdr",
    RefreshRate = "refresh_rate",
    Graphics = "graphics",
    Fonts = "fonts",
    LogicalCores = "logical_cores",
    TimeZone = "time_zone",
    Languages = "languages",
});

named!(HealthState {
    Healthy = "healthy",
    Failed = "failed",
});

impl PageClass {
    #[must_use]
    pub const fn is_scored(self) -> bool {
        match self {
            PageClass::Ok | PageClass::Unclassified => false,
            PageClass::Challenge
            | PageClass::Blocked
            | PageClass::Consent
            | PageClass::Verification
            | PageClass::Error => true,
        }
    }
}

pub(crate) fn listed(list: &'static [&'static str], text: &str) -> Option<&'static str> {
    list.iter().copied().find(|entry| *entry == text)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::event::MAX_EVENT_BYTES;
    use crate::journal::{MAX_QUERY_RECORDS, MAX_REPORT_DAYS};
    use crate::lists::{
        DECIMAL_DIGITS, ERROR_CODES, FLAG_NAMES, OPERATIONS, PYTHON_WHITESPACE, RECOVERY_TAGS,
        RULE_NAMES,
    };
    use crate::schema::SCHEMA_VERSION;
    use crate::text::MAX_SITE_LENGTH;

    fn names<T: Copy>(all: &[T], name: fn(T) -> &'static str) -> Value {
        all.iter().map(|value| name(*value)).collect()
    }

    #[test]
    fn the_vocabulary_is_the_python_journals() {
        let recorded: Value =
            serde_json::from_str(include_str!("../../../fixtures/journal/vocabulary.json"))
                .unwrap();
        let current = json!({
            "max_event_bytes": MAX_EVENT_BYTES,
            "max_query_records": MAX_QUERY_RECORDS,
            "max_report_days": MAX_REPORT_DAYS,
            "max_site_length": MAX_SITE_LENGTH,
            "operations": OPERATIONS,
            "error_codes": ERROR_CODES,
            "recovery_tags": RECOVERY_TAGS,
            "command_kinds": names(CommandKind::ALL, CommandKind::as_str),
            "rule_names": RULE_NAMES,
            "flag_names": FLAG_NAMES,
            "diagnostic_stages": names(DiagnosticStage::ALL, DiagnosticStage::as_str),
            "sanitized_causes": names(SanitizedCause::ALL, SanitizedCause::as_str),
            "page_classes": names(PageClass::ALL, PageClass::as_str),
            "challenge_outcomes": names(ChallengeOutcome::ALL, ChallengeOutcome::as_str),
            "browser_modes": names(BrowserMode::ALL, BrowserMode::as_str),
            "identity_fields": names(IdentityField::ALL, IdentityField::as_str),
            "python_whitespace": PYTHON_WHITESPACE,
            "decimal_digits": DECIMAL_DIGITS.iter().map(|(first, last)| json!([first, last])).collect::<Value>(),
        });
        for (key, value) in current.as_object().unwrap() {
            assert_eq!(&recorded[key], value, "{key}");
        }
        assert_eq!(
            recorded["schema_versions"].as_array().unwrap().last(),
            Some(&json!(SCHEMA_VERSION))
        );
    }
}
