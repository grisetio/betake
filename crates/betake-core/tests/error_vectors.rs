mod vectors;

use std::collections::{BTreeSet, HashSet};
use std::num::{NonZeroU32, NonZeroU64, NonZeroUsize};

use betake_core::{
    AdmissionError, ChallengeKind, ErrorCode, GateError, HandoffError, LaunchFailureCause,
    NavigationFailureReason, OutcomeError, PageError, PauseReason, RequestId, RequestedTab,
    SessionValue, SiteRefusal, TabError, TabId, TabLimit, UtcSecond,
};
use serde_json::Value;

fn text(params: &Value, key: &str) -> Option<String> {
    params[key].as_str().map(str::to_owned)
}

fn number<T: TryFrom<u64>>(params: &Value, key: &str) -> Option<T> {
    T::try_from(params[key].as_u64()?).ok()
}

fn minors(params: &Value, key: &str) -> Option<BTreeSet<u32>> {
    params[key]
        .as_array()?
        .iter()
        .map(|minor| u32::try_from(minor.as_u64()?).ok())
        .collect()
}

fn reopens_at(params: &Value) -> Option<UtcSecond> {
    UtcSecond::new(params["reopens_at"].as_i64()?)
}

macro_rules! shown {
    ($error:expr) => {{
        let error = $error;
        Some((error.code(), error.to_string()))
    }};
}

fn constructed(variant: &str, params: &Value) -> Option<(ErrorCode, String)> {
    match variant {
        "AdmissionError::AuthenticationFailed" => shown!(AdmissionError::AuthenticationFailed),
        "AdmissionError::NotCommandRole" => shown!(AdmissionError::NotCommandRole),
        "AdmissionError::MajorMismatch" => shown!(AdmissionError::MajorMismatch {
            client: number(params, "client")?,
            broker: number(params, "broker")?,
        }),
        "AdmissionError::NoCommonMinor" => shown!(AdmissionError::NoCommonMinor {
            client: minors(params, "client")?,
            broker: minors(params, "broker")?,
        }),
        "AdmissionError::OperationMissing" => shown!(AdmissionError::OperationMissing {
            operation: text(params, "operation")?,
            negotiated: number(params, "negotiated")?,
        }),
        "AdmissionError::OperationTooNew" => shown!(AdmissionError::OperationTooNew {
            operation: text(params, "operation")?,
            introduced: number(params, "introduced")?,
            negotiated: number(params, "negotiated")?,
        }),
        "AdmissionError::JournalFailed" => shown!(AdmissionError::JournalFailed),
        "AdmissionError::QueueTimeout" => shown!(AdmissionError::QueueTimeout),
        "SessionError::Empty" => shown!(SessionValue::new("").err()?),
        "RequestIdError::Empty" => shown!(RequestId::new("").err()?),
        "RequestIdError::TooLong" => shown!(RequestId::new(&"x".repeat(4_097)).err()?),
        "GateError::NotRunning" => shown!(GateError::NotRunning),
        "GateError::Restarting" => shown!(GateError::Restarting {
            retry_in_seconds: NonZeroU64::new(number(params, "retry_in_seconds")?)?,
        }),
        "GateError::CannotStart" => shown!(GateError::CannotStart {
            cause: LaunchFailureCause::parse(params["cause"].as_str()?)?,
            failures: NonZeroU32::new(number(params, "failures")?)?,
        }),
        "GateError::SecurityUpdatePending" => shown!(GateError::SecurityUpdatePending {
            newest: text(params, "newest")?,
            reason: PauseReason::parse(params["reason"].as_str()?)?,
        }),
        "GateError::TransitionConflict" => shown!(GateError::TransitionConflict),
        "GateError::ChangedDuringRequest" => shown!(GateError::ChangedDuringRequest),
        "GateError::ProfileInUse" => shown!(GateError::ProfileInUse),
        "GateError::IdentityIncompatible" => shown!(GateError::IdentityIncompatible),
        "GateError::ImportRecoveryRequired" => shown!(GateError::ImportRecoveryRequired),
        "TabError::NotFound" => shown!(TabError::NotFound),
        "TabError::LimitReached" => shown!(TabError::LimitReached {
            limit: TabLimit::new(NonZeroUsize::new(number(params, "limit")?)?),
        }),
        "TabError::ContextChanged" => shown!(TabError::ContextChanged),
        "OutcomeError::TimedOut" => shown!(OutcomeError::TimedOut),
        "OutcomeError::TimedOutAfterInput" => shown!(OutcomeError::TimedOutAfterInput),
        "OutcomeError::FailedUnexpectedly" => shown!(OutcomeError::FailedUnexpectedly),
        "OutcomeError::FailedAfterInput" => shown!(OutcomeError::FailedAfterInput),
        "OutcomeError::FrameTooLarge" => shown!(OutcomeError::FrameTooLarge),
        "OutcomeError::RequestNotFound" => shown!(OutcomeError::RequestNotFound),
        "PageError::BrowserPage" => shown!(PageError::BrowserPage),
        "PageError::StaleRef" => shown!(PageError::StaleRef),
        "PageError::InvalidInspection" => shown!(PageError::InvalidInspection),
        "PageError::SensitiveInspection" => shown!(PageError::SensitiveInspection),
        "PageError::ProtectedUpload" => shown!(PageError::ProtectedUpload),
        "PageError::NavigationFailed" => shown!(PageError::NavigationFailed {
            reason: NavigationFailureReason::parse(params["reason"].as_str()?)?,
        }),
        "PageError::CoveredByModal" => shown!(PageError::CoveredByModal {
            target: text(params, "target")?,
            notice: text(params, "notice")?,
        }),
        "PageError::NoDialogOpen" => shown!(PageError::NoDialogOpen),
        "PageError::TextForPromptOnly" => shown!(PageError::TextForPromptOnly),
        "SiteRefusal::CoolingDown" => shown!(SiteRefusal::CoolingDown {
            site: text(params, "site")?,
            reopens_at: reopens_at(params)?,
            caused_by_this_load: params["caused_by_this_load"].as_bool()?,
        }),
        "SiteRefusal::Blocked" => shown!(SiteRefusal::Blocked {
            site: text(params, "site")?,
            reopens_at: reopens_at(params)?,
        }),
        "SiteRefusal::PacingTimeout" => shown!(SiteRefusal::PacingTimeout {
            site: text(params, "site")?,
        }),
        "SiteRefusal::ChallengeNeedsHuman" => shown!(SiteRefusal::ChallengeNeedsHuman {
            vendor: text(params, "vendor"),
            kind: ChallengeKind::parse(params["kind"].as_str()?)?,
            site: text(params, "site")?,
            reopens_at: reopens_at(params)?,
        }),
        "HandoffError::PersonStillActive" => shown!(HandoffError::PersonStillActive {
            tab: TabId::parse(params["tab"].as_str()?)?,
            active_seconds: number(params, "active_seconds")?,
        }),
        "HandoffError::HandedBack" => shown!(HandoffError::HandedBack),
        "HandoffError::NothingToTakeBack" => shown!(HandoffError::NothingToTakeBack {
            tab: params["tab"].as_str().map(RequestedTab::parse),
        }),
        _ => None,
    }
}

const NOT_RAISED_AS_OPERATION_ERRORS: [ErrorCode; 2] =
    [ErrorCode::WrongTabKind, ErrorCode::InvalidRequest];

#[test]
fn every_error_shows_python_detail_text_under_its_code() {
    let recorded = vectors::load("errors.json").unwrap();
    let errors = vectors::entries(&recorded, "errors");
    assert!(!errors.is_empty());
    let mut produced = HashSet::new();
    for entry in errors {
        let variant = entry["variant"].as_str().unwrap();
        let (code, detail) = constructed(variant, &entry["params"])
            .unwrap_or_else(|| panic!("{variant} cannot be built from {}", entry["params"]));
        assert_eq!(entry["code"].as_str(), Some(code.as_str()), "{variant}");
        assert_eq!(entry["detail"].as_str(), Some(detail.as_str()), "{variant}");
        produced.insert(code);
    }
    let codes: HashSet<&str> = vectors::entries(&recorded, "codes")
        .iter()
        .map(|code| code.as_str().unwrap())
        .collect();
    let raised_by_python: HashSet<ErrorCode> = ErrorCode::ALL
        .into_iter()
        .filter(|code| !NOT_RAISED_AS_OPERATION_ERRORS.contains(code))
        .collect();
    let all: HashSet<&str> = raised_by_python.iter().map(|code| code.as_str()).collect();
    assert_eq!(codes, all);
    assert_eq!(raised_by_python, produced);
}
