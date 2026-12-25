use sha2::{Digest, Sha256};

use crate::cell::{Cell, Value};
use crate::error::Invalid;
use crate::text::{
    Addon, BrowserBuild, ErrorCode, FlagName, IdentityDigest, LaunchId, NonNegative, Operation,
    RequestOperation, RuleName, Site, Uuid, Vendor, WorkspaceId,
};
use crate::time::Timestamp;
use crate::usage::{RequestUsage, USAGE_COLUMNS, optional_non_negative};
use crate::vocabulary::{
    BrokerPhase, BrowserMode, BrowserPhase, CapturePhase, ChallengeOutcome, CredentialAction,
    DiagnosticStage, EventOutcome, HandoffPhase, IdentityField, OwnershipKind, PageClass,
    RequestPhase, SanitizedCause, ScopeKind, StateDomain, StateValue, WarningKind,
};

pub const MAX_EVENT_BYTES: i64 = 4096;
const ENVELOPE_BYTES: usize = 64;
const MIN_HTTP_STATUS: i64 = 100;
const MAX_HTTP_STATUS: i64 = 599;

pub(crate) const FIELDS: [&str; 33] = [
    "operation",
    "outcome",
    "error_code",
    "queue_duration_us",
    "execution_duration_us",
    "state_domain",
    "state_from",
    "state_to",
    "diagnostic_stage",
    "sanitized_cause",
    "event_count",
    "artifact_id",
    "page_class",
    "vendor",
    "rule",
    "http_status",
    "page_flags",
    "launch_config",
    "browser_mode",
    "browser_build",
    "addons",
    "identity_digest",
    "challenge_outcome",
    "usage_tab",
    "ref_origin",
    "ref_age",
    "result_flags",
    "late_download_after",
    "hint_tags",
    "hint_followed",
    "gap_ms",
    "stderr_discarded",
    "skill_hash",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    System,
    Workspace(WorkspaceId),
}

impl Scope {
    #[must_use]
    pub fn kind(&self) -> ScopeKind {
        match self {
            Scope::System => ScopeKind::System,
            Scope::Workspace(_) => ScopeKind::Workspace,
        }
    }

    fn workspace(&self) -> Option<&str> {
        match self {
            Scope::System => None,
            Scope::Workspace(workspace) => Some(workspace.as_str()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Context {
    pub broker: Uuid,
    pub scope: Scope,
    pub trace: Option<Uuid>,
    pub generation: Option<NonNegative>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Conclusion {
    outcome: EventOutcome,
    error_code: Option<ErrorCode>,
}

impl Conclusion {
    pub const SUCCEEDED: Conclusion = Conclusion {
        outcome: EventOutcome::Succeeded,
        error_code: None,
    };

    pub fn new(
        outcome: EventOutcome,
        error_code: Option<ErrorCode>,
    ) -> Result<Conclusion, Invalid> {
        if outcome == EventOutcome::Succeeded && error_code.is_some() {
            return Err(Invalid::SucceededWithError);
        }
        Ok(Conclusion {
            outcome,
            error_code,
        })
    }

    #[must_use]
    pub const fn outcome(self) -> EventOutcome {
        self.outcome
    }

    #[must_use]
    pub const fn error_code(self) -> Option<ErrorCode> {
        self.error_code
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Terminal {
    pub conclusion: Conclusion,
    pub queue_duration_us: Option<NonNegative>,
    pub execution_duration_us: Option<NonNegative>,
    pub usage: Option<RequestUsage>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestStage {
    Accepted,
    Queued,
    ExecutionStarted {
        queue_duration_us: Option<NonNegative>,
    },
    Terminal(Box<Terminal>),
}

impl RequestStage {
    pub fn new(
        phase: RequestPhase,
        conclusion: Option<(EventOutcome, Option<ErrorCode>)>,
        queue_duration_us: Option<NonNegative>,
        execution_duration_us: Option<NonNegative>,
        usage: Option<RequestUsage>,
    ) -> Result<RequestStage, Invalid> {
        if phase != RequestPhase::Terminal && (conclusion.is_some() || usage.is_some()) {
            return Err(Invalid::NotTerminal);
        }
        match phase {
            RequestPhase::Accepted | RequestPhase::Queued
                if queue_duration_us.is_some() || execution_duration_us.is_some() =>
            {
                Err(Invalid::Duration)
            }
            RequestPhase::Accepted => Ok(RequestStage::Accepted),
            RequestPhase::Queued => Ok(RequestStage::Queued),
            RequestPhase::ExecutionStarted if execution_duration_us.is_some() => {
                Err(Invalid::Duration)
            }
            RequestPhase::ExecutionStarted => {
                Ok(RequestStage::ExecutionStarted { queue_duration_us })
            }
            RequestPhase::Terminal => {
                let (outcome, error_code) = conclusion.ok_or(Invalid::Outcome)?;
                Ok(RequestStage::Terminal(Box::new(Terminal {
                    conclusion: Conclusion::new(outcome, error_code)?,
                    queue_duration_us,
                    execution_duration_us,
                    usage,
                })))
            }
        }
    }

    #[must_use]
    pub fn phase(&self) -> RequestPhase {
        match self {
            RequestStage::Accepted => RequestPhase::Accepted,
            RequestStage::Queued => RequestPhase::Queued,
            RequestStage::ExecutionStarted { .. } => RequestPhase::ExecutionStarted,
            RequestStage::Terminal(_) => RequestPhase::Terminal,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub operation: RequestOperation,
    pub stage: RequestStage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DriverFailure {
    pub operation: Operation,
    pub stage: DiagnosticStage,
    pub cause: SanitizedCause,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Browser {
    phase: BrowserPhase,
    conclusion: Conclusion,
    previous: Option<StateValue>,
}

impl Browser {
    pub fn new(
        phase: BrowserPhase,
        conclusion: Conclusion,
        previous: Option<StateValue>,
    ) -> Result<Browser, Invalid> {
        let failed = phase == BrowserPhase::Failed;
        if failed == (conclusion.outcome == EventOutcome::Succeeded)
            || (!failed && conclusion != Conclusion::SUCCEEDED)
        {
            return Err(Invalid::BrowserFailure);
        }
        let usual = browser_transition(phase).1;
        let allowed: &[StateValue] = match phase {
            BrowserPhase::Starting => &[StateValue::Stopped, StateValue::Failed],
            BrowserPhase::Failed => &[
                StateValue::Running,
                StateValue::Starting,
                StateValue::Stopping,
                StateValue::Recovering,
            ],
            BrowserPhase::Started
            | BrowserPhase::Stopping
            | BrowserPhase::Stopped
            | BrowserPhase::RecoveryStarted
            | BrowserPhase::Recovered => &[usual],
        };
        if previous.is_some_and(|previous| !allowed.contains(&previous)) {
            return Err(Invalid::BrowserPrevious);
        }
        Ok(Browser {
            phase,
            conclusion,
            previous: previous.filter(|previous| *previous != usual),
        })
    }

    #[must_use]
    pub const fn phase(&self) -> BrowserPhase {
        self.phase
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Credential {
    pub action: CredentialAction,
    pub conclusion: Conclusion,
}

impl Credential {
    fn operation(self) -> &'static str {
        match self.action {
            CredentialAction::Created => "admin.workspace.create",
            CredentialAction::Rotated => "admin.workspace.rotate",
            CredentialAction::Closed => "admin.workspace.close",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capture {
    phase: CapturePhase,
    operation: Operation,
    artifact: Option<Uuid>,
}

impl Capture {
    pub fn new(
        phase: CapturePhase,
        operation: Operation,
        artifact: Option<Uuid>,
    ) -> Result<Capture, Invalid> {
        if phase != CapturePhase::Completed && artifact.is_some() {
            return Err(Invalid::Artifact);
        }
        Ok(Capture {
            phase,
            operation,
            artifact,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    pub vendor: Vendor,
    pub rule: RuleName,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageLoadParts {
    pub site: Site,
    pub page_class: PageClass,
    pub matched: Option<Match>,
    pub http_status: Option<i64>,
    pub flags: Vec<FlagName>,
    pub launch_config: LaunchId,
    pub challenge_outcome: Option<ChallengeOutcome>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageLoad {
    site: Option<Site>,
    page_class: PageClass,
    matched: Option<Match>,
    http_status: Option<i64>,
    flags: Vec<FlagName>,
    launch_config: LaunchId,
    challenge_outcome: Option<ChallengeOutcome>,
}

impl PageLoad {
    pub fn new(parts: PageLoadParts) -> Result<PageLoad, Invalid> {
        PageLoad::checked(PageLoad {
            site: Some(parts.site),
            page_class: parts.page_class,
            matched: parts.matched,
            http_status: parts.http_status,
            flags: parts.flags,
            launch_config: parts.launch_config,
            challenge_outcome: parts.challenge_outcome,
        })
    }

    fn checked(load: PageLoad) -> Result<PageLoad, Invalid> {
        if load.page_class.is_scored() != load.matched.is_some() {
            return Err(Invalid::Match);
        }
        if load
            .http_status
            .is_some_and(|status| !(MIN_HTTP_STATUS..=MAX_HTTP_STATUS).contains(&status))
        {
            return Err(Invalid::HttpStatus);
        }
        let unique = load
            .flags
            .iter()
            .enumerate()
            .all(|(index, flag)| !load.flags.iter().take(index).any(|earlier| earlier == flag));
        if !unique {
            return Err(Invalid::PageFlags);
        }
        if load.challenge_outcome.is_some() && load.page_class != PageClass::Challenge {
            return Err(Invalid::Challenge);
        }
        Ok(load)
    }

    #[must_use]
    pub fn site(&self) -> Option<&Site> {
        self.site.as_ref()
    }

    pub(crate) fn page_class(&self) -> PageClass {
        self.page_class
    }

    pub(crate) fn vendor(&self) -> &str {
        self.matched
            .as_ref()
            .map_or("", |matched| matched.vendor.as_str())
    }

    pub(crate) fn launch_config(&self) -> &str {
        self.launch_config.as_str()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchConfiguration {
    pub browser_mode: BrowserMode,
    pub browser_build: BrowserBuild,
    pub addons: Vec<Addon>,
    pub identity_digest: IdentityDigest,
}

impl LaunchConfiguration {
    #[must_use]
    pub fn config_id(&self) -> String {
        config_id(
            self.browser_mode,
            self.browser_build.as_str(),
            self.addons.iter().map(Addon::as_str),
            self.identity_digest.as_str(),
        )
    }

    pub(crate) fn addons(&self) -> String {
        self.addons
            .iter()
            .map(Addon::as_str)
            .collect::<Vec<_>>()
            .join(",")
    }
}

pub(crate) fn config_id<'a>(
    browser_mode: BrowserMode,
    browser_build: &'a str,
    addons: impl Iterator<Item = &'a str>,
    identity_digest: &'a str,
) -> String {
    let material = [browser_mode.as_str(), browser_build]
        .into_iter()
        .chain(addons)
        .chain([identity_digest])
        .collect::<Vec<_>>()
        .join("\0");
    Sha256::digest(material.as_bytes())
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineIdentity {
    pub field: IdentityField,
    pub old: Option<String>,
    pub new: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Request(Request),
    DriverFailure(DriverFailure),
    Broker(BrokerPhase),
    Browser(Browser),
    Handoff(HandoffPhase),
    Ownership(OwnershipKind),
    Credential(Credential),
    Warning(WarningKind),
    Retention(NonNegative),
    Capture(Capture),
    PageLoad(PageLoad),
    Launch(LaunchConfiguration),
    MachineIdentity(MachineIdentity),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    context: Context,
    kind: Kind,
    record_bytes: i64,
}

type Transition = (StateDomain, StateValue, StateValue);

fn browser_transition(phase: BrowserPhase) -> Transition {
    let (from, to) = match phase {
        BrowserPhase::Starting => (StateValue::Stopped, StateValue::Starting),
        BrowserPhase::Started => (StateValue::Starting, StateValue::Running),
        BrowserPhase::Stopping => (StateValue::Running, StateValue::Stopping),
        BrowserPhase::Stopped => (StateValue::Stopping, StateValue::Stopped),
        BrowserPhase::Failed => (StateValue::Running, StateValue::Failed),
        BrowserPhase::RecoveryStarted => (StateValue::Failed, StateValue::Recovering),
        BrowserPhase::Recovered => (StateValue::Recovering, StateValue::Running),
    };
    (StateDomain::Browser, from, to)
}

struct Encoded([Option<Value>; 33]);

impl Default for Encoded {
    fn default() -> Encoded {
        Encoded(std::array::from_fn(|_| None))
    }
}

impl Encoded {
    fn set(&mut self, name: &str, value: Option<Value>) {
        if let Some(slot) = FIELDS
            .iter()
            .position(|field| *field == name)
            .and_then(|index| self.0.get_mut(index))
        {
            *slot = value;
        }
    }

    fn text(&mut self, name: &str, value: &str) {
        self.set(name, Some(Value::Text(value.to_owned())));
    }

    fn transition(&mut self, (domain, from, to): Transition) {
        self.text("state_domain", domain.as_str());
        self.text("state_from", from.as_str());
        self.text("state_to", to.as_str());
    }

    fn conclusion(&mut self, conclusion: Conclusion) {
        self.text("outcome", conclusion.outcome.as_str());
        self.set(
            "error_code",
            conclusion
                .error_code
                .map(|code| Value::Text(code.as_str().to_owned())),
        );
    }
}

fn stringified(value: Option<&Value>) -> String {
    match value {
        None => String::new(),
        Some(Value::Integer(integer)) => integer.to_string(),
        Some(Value::Text(text)) => text.clone(),
    }
}

impl Event {
    pub fn new(context: Context, kind: Kind) -> Result<Event, Invalid> {
        match &kind {
            Kind::Request(_) | Kind::DriverFailure(_) if context.trace.is_none() => {
                return Err(Invalid::Trace);
            }
            Kind::Handoff(_) if context.scope.kind() != ScopeKind::Workspace => {
                return Err(Invalid::Handoff);
            }
            Kind::Request(_)
            | Kind::DriverFailure(_)
            | Kind::Broker(_)
            | Kind::Browser(_)
            | Kind::Handoff(_)
            | Kind::Ownership(_)
            | Kind::Credential(_)
            | Kind::Warning(_)
            | Kind::Retention(_)
            | Kind::Capture(_)
            | Kind::PageLoad(_)
            | Kind::Launch(_)
            | Kind::MachineIdentity(_) => {}
        }
        let mut event = Event {
            context,
            kind,
            record_bytes: 0,
        };
        let size = ENVELOPE_BYTES
            + event.event_type().len()
            + event.context.broker.to_string().len()
            + event
                .context
                .trace
                .map_or(0, |trace| trace.to_string().len())
            + event.context.scope.kind().as_str().len()
            + event.context.scope.workspace().map_or(0, str::len)
            + event.payload().iter().map(String::len).sum::<usize>();
        event.record_bytes = i64::try_from(size).map_err(|_| Invalid::TooLarge)?;
        if event.record_bytes > MAX_EVENT_BYTES {
            return Err(Invalid::TooLarge);
        }
        Ok(event)
    }

    #[must_use]
    pub fn context(&self) -> &Context {
        &self.context
    }

    #[must_use]
    pub fn kind(&self) -> &Kind {
        &self.kind
    }

    pub(crate) const fn record_bytes(&self) -> i64 {
        self.record_bytes
    }

    #[must_use]
    pub fn event_type(&self) -> String {
        match &self.kind {
            Kind::Request(request) => format!("request.{}", request.stage.phase()),
            Kind::DriverFailure(_) => "driver.failure".to_owned(),
            Kind::Broker(phase) => format!("broker.{phase}"),
            Kind::Browser(browser) => format!("browser.{}", browser.phase),
            Kind::Handoff(phase) => format!("handoff.{phase}"),
            Kind::Ownership(kind) => format!("ownership.{kind}"),
            Kind::Credential(credential) => format!("credential.{}", credential.action),
            Kind::Warning(kind) => format!("warning.{kind}"),
            Kind::Retention(_) => "retention".to_owned(),
            Kind::Capture(capture) => format!("capture.{}", capture.phase),
            Kind::PageLoad(_) => "page.load".to_owned(),
            Kind::Launch(_) => "launch.configured".to_owned(),
            Kind::MachineIdentity(identity) => format!("machine_identity.{}", identity.field),
        }
    }

    fn transition(&self) -> Option<Transition> {
        let (domain, from, to) = match &self.kind {
            Kind::Broker(phase) => match phase {
                BrokerPhase::Started => (
                    StateDomain::Broker,
                    StateValue::Starting,
                    StateValue::Running,
                ),
                BrokerPhase::CleanStopped => (
                    StateDomain::Broker,
                    StateValue::Running,
                    StateValue::Stopped,
                ),
                BrokerPhase::JournalFailed => (
                    StateDomain::Broker,
                    StateValue::Running,
                    StateValue::JournalFailed,
                ),
            },
            Kind::Browser(browser) => {
                let (domain, usual, to) = browser_transition(browser.phase);
                (domain, browser.previous.unwrap_or(usual), to)
            }
            Kind::Handoff(HandoffPhase::Started) => (
                StateDomain::Handoff,
                StateValue::Inactive,
                StateValue::Active,
            ),
            Kind::Handoff(
                HandoffPhase::TakenBack
                | HandoffPhase::Done
                | HandoffPhase::Cancelled
                | HandoffPhase::TimedOut
                | HandoffPhase::Closed,
            ) => (
                StateDomain::Handoff,
                StateValue::Active,
                StateValue::Inactive,
            ),
            Kind::Ownership(kind) => match kind {
                OwnershipKind::WorkspaceCreated => (
                    StateDomain::Workspace,
                    StateValue::Absent,
                    StateValue::Active,
                ),
                OwnershipKind::WorkspaceClosed => (
                    StateDomain::Workspace,
                    StateValue::Active,
                    StateValue::Closed,
                ),
                OwnershipKind::TabOpened => {
                    (StateDomain::Tab, StateValue::Absent, StateValue::Owned)
                }
                OwnershipKind::TabSelected => {
                    (StateDomain::Tab, StateValue::Owned, StateValue::Owned)
                }
                OwnershipKind::TabClosed => {
                    (StateDomain::Tab, StateValue::Owned, StateValue::Closed)
                }
            },
            Kind::Capture(capture) => {
                let (from, to) = match capture.phase {
                    CapturePhase::Armed => (StateValue::Inactive, StateValue::Armed),
                    CapturePhase::Stopped => (StateValue::Armed, StateValue::Inactive),
                    CapturePhase::Completed => (StateValue::Armed, StateValue::Completed),
                    CapturePhase::Expired => (StateValue::Armed, StateValue::Expired),
                    CapturePhase::Purged => (StateValue::Completed, StateValue::Inactive),
                    CapturePhase::Failed => (StateValue::Armed, StateValue::Failed),
                };
                (StateDomain::Capture, from, to)
            }
            Kind::Request(_)
            | Kind::DriverFailure(_)
            | Kind::Credential(_)
            | Kind::Warning(_)
            | Kind::Retention(_)
            | Kind::PageLoad(_)
            | Kind::Launch(_)
            | Kind::MachineIdentity(_) => return None,
        };
        Some((domain, from, to))
    }

    pub(crate) fn operation(&self) -> Option<&'static str> {
        match &self.kind {
            Kind::Request(request) => Some(request.operation.as_str()),
            Kind::DriverFailure(failure) => Some(failure.operation.as_str()),
            Kind::Credential(credential) => Some(credential.operation()),
            Kind::Capture(capture) => Some(capture.operation.as_str()),
            Kind::Broker(_)
            | Kind::Browser(_)
            | Kind::Handoff(_)
            | Kind::Ownership(_)
            | Kind::Warning(_)
            | Kind::Retention(_)
            | Kind::PageLoad(_)
            | Kind::Launch(_)
            | Kind::MachineIdentity(_) => None,
        }
    }

    fn encoded(&self) -> Encoded {
        let mut encoded = Encoded::default();
        if let Some(transition) = self.transition() {
            encoded.transition(transition);
        }
        if let Some(operation) = self.operation() {
            encoded.text("operation", operation);
        }
        match &self.kind {
            Kind::Request(request) => {
                let durations = match &request.stage {
                    RequestStage::Accepted | RequestStage::Queued => (None, None),
                    RequestStage::ExecutionStarted { queue_duration_us } => {
                        (*queue_duration_us, None)
                    }
                    RequestStage::Terminal(terminal) => {
                        encoded.conclusion(terminal.conclusion);
                        if let Some(usage) = &terminal.usage {
                            for (name, value) in USAGE_COLUMNS.iter().zip(usage.columns()) {
                                encoded.set(name, value);
                            }
                        }
                        (terminal.queue_duration_us, terminal.execution_duration_us)
                    }
                };
                let integer =
                    |value: Option<NonNegative>| value.map(|value| Value::Integer(value.get()));
                encoded.set("queue_duration_us", integer(durations.0));
                encoded.set("execution_duration_us", integer(durations.1));
            }
            Kind::DriverFailure(failure) => {
                encoded.text("outcome", EventOutcome::Failed.as_str());
                encoded.text("diagnostic_stage", failure.stage.as_str());
                encoded.text("sanitized_cause", failure.cause.as_str());
            }
            Kind::Browser(browser) => encoded.conclusion(browser.conclusion),
            Kind::Credential(credential) => encoded.conclusion(credential.conclusion),
            Kind::Retention(count) => encoded.set("event_count", Some(Value::Integer(count.get()))),
            Kind::Capture(capture) => encoded.set(
                "artifact_id",
                capture
                    .artifact
                    .map(|artifact| Value::Text(artifact.to_string())),
            ),
            Kind::PageLoad(load) => {
                encoded.text("page_class", load.page_class.as_str());
                if let Some(matched) = &load.matched {
                    encoded.text("vendor", matched.vendor.as_str());
                    encoded.text("rule", matched.rule.as_str());
                }
                encoded.set("http_status", load.http_status.map(Value::Integer));
                if !load.flags.is_empty() {
                    encoded.text("page_flags", &flags(&load.flags));
                }
                encoded.text("launch_config", load.launch_config.as_str());
                if let Some(outcome) = load.challenge_outcome {
                    encoded.text("challenge_outcome", outcome.as_str());
                }
            }
            Kind::Launch(launch) => {
                encoded.text("launch_config", &launch.config_id());
                encoded.text("browser_mode", launch.browser_mode.as_str());
                encoded.text("browser_build", launch.browser_build.as_str());
                encoded.text("addons", &launch.addons());
                encoded.text("identity_digest", launch.identity_digest.as_str());
            }
            Kind::MachineIdentity(identity) => {
                encoded.set("state_from", identity.old.clone().map(Value::Text));
                encoded.text("state_to", &identity.new);
            }
            Kind::Broker(_) | Kind::Handoff(_) | Kind::Ownership(_) | Kind::Warning(_) => {}
        }
        encoded
    }

    fn payload(&self) -> Vec<String> {
        let error = |conclusion: Conclusion| {
            conclusion
                .error_code
                .map_or(String::new(), |code| code.as_str().to_owned())
        };
        match &self.kind {
            Kind::Request(request) => {
                let mut payload = vec![request.operation.as_str().to_owned()];
                match &request.stage {
                    RequestStage::Accepted
                    | RequestStage::Queued
                    | RequestStage::ExecutionStarted { .. } => {
                        payload.extend([String::new(), String::new()]);
                    }
                    RequestStage::Terminal(terminal) => {
                        payload.push(terminal.conclusion.outcome.as_str().to_owned());
                        payload.push(error(terminal.conclusion));
                        if let Some(usage) = &terminal.usage {
                            payload.extend(
                                usage
                                    .columns()
                                    .iter()
                                    .map(|value| stringified(value.as_ref())),
                            );
                        }
                    }
                }
                payload
            }
            Kind::DriverFailure(failure) => vec![
                failure.operation.as_str().to_owned(),
                failure.stage.as_str().to_owned(),
                failure.cause.as_str().to_owned(),
            ],
            Kind::Broker(phase) => vec![phase.as_str().to_owned()],
            Kind::Browser(browser) => vec![
                browser.phase.as_str().to_owned(),
                browser.conclusion.outcome.as_str().to_owned(),
                error(browser.conclusion),
                self.transition()
                    .map_or(String::new(), |(_, from, _)| from.as_str().to_owned()),
            ],
            Kind::Handoff(phase) => vec![phase.as_str().to_owned()],
            Kind::Ownership(kind) => vec![kind.as_str().to_owned()],
            Kind::Credential(credential) => vec![
                credential.operation().to_owned(),
                credential.action.as_str().to_owned(),
                credential.conclusion.outcome.as_str().to_owned(),
                error(credential.conclusion),
            ],
            Kind::Warning(kind) => vec![kind.as_str().to_owned()],
            Kind::Retention(count) => vec![count.get().to_string()],
            Kind::Capture(capture) => vec![
                capture.operation.as_str().to_owned(),
                capture.phase.as_str().to_owned(),
                capture
                    .artifact
                    .map_or(String::new(), |artifact| artifact.to_string()),
            ],
            Kind::PageLoad(load) => vec![
                load.page_class.as_str().to_owned(),
                load.vendor().to_owned(),
                load.matched
                    .as_ref()
                    .map_or(String::new(), |matched| matched.rule.as_str().to_owned()),
                load.http_status
                    .map_or(String::new(), |status| status.to_string()),
                flags(&load.flags),
                load.launch_config.as_str().to_owned(),
                load.challenge_outcome
                    .map_or(String::new(), |outcome| outcome.as_str().to_owned()),
            ],
            Kind::Launch(launch) => vec![
                launch.config_id(),
                launch.browser_mode.as_str().to_owned(),
                launch.browser_build.as_str().to_owned(),
                launch.addons(),
                launch.identity_digest.as_str().to_owned(),
            ],
            Kind::MachineIdentity(identity) => {
                vec![
                    identity.old.clone().unwrap_or_default(),
                    identity.new.clone(),
                ]
            }
        }
    }

    pub(crate) fn columns(&self, stored: i64) -> Vec<(&'static str, Option<Value>)> {
        let text = |value: &str| Some(Value::Text(value.to_owned()));
        let context = &self.context;
        let mut columns = vec![
            ("timestamp_us", Some(Value::Integer(stored))),
            ("event_type", text(&self.event_type())),
            ("broker_instance_id", text(&context.broker.to_string())),
            (
                "trace_id",
                context.trace.and_then(|trace| text(&trace.to_string())),
            ),
            ("scope_kind", text(context.scope.kind().as_str())),
            ("workspace_id", context.scope.workspace().and_then(text)),
            (
                "browser_generation",
                context
                    .generation
                    .map(|generation| Value::Integer(generation.get())),
            ),
            ("record_bytes", Some(Value::Integer(self.record_bytes))),
        ];
        columns.extend(FIELDS.iter().copied().zip(self.encoded().0));
        columns
    }
}

fn flags(flags: &[FlagName]) -> String {
    flags
        .iter()
        .map(|flag| flag.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub sequence: i64,
    pub timestamp: Timestamp,
    pub event: Event,
}

impl Record {
    #[must_use]
    pub fn projection(&self) -> Vec<(&'static str, Value)> {
        let context = &self.event.context;
        let text = |value: String| Value::Text(value);
        let mut document = vec![
            ("sequence", Value::Integer(self.sequence)),
            ("timestamp", text(self.timestamp.to_string())),
            ("event_type", text(self.event.event_type())),
            ("broker_instance_id", text(context.broker.to_string())),
            (
                "scope_kind",
                text(
                    match context.scope {
                        Scope::System => "system",
                        Scope::Workspace(_) => "session",
                    }
                    .to_owned(),
                ),
            ),
        ];
        if let Some(trace) = context.trace {
            document.push(("trace_id", text(trace.to_string())));
        }
        if let Some(workspace) = context.scope.workspace() {
            document.push(("session_id", text(workspace.to_owned())));
        }
        if let Some(generation) = context.generation {
            document.push(("browser_generation", Value::Integer(generation.get())));
        }
        document.extend(
            FIELDS
                .iter()
                .copied()
                .zip(self.event.encoded().0)
                .filter_map(|(name, value)| value.map(|value| (name, value))),
        );
        document
    }
}

pub(crate) struct Row<'a> {
    names: &'a [&'a str],
    cells: Vec<Cell>,
}

static NULL: Cell = Cell::Null;

impl<'a> Row<'a> {
    pub(crate) fn new(names: &'a [&'a str], cells: Vec<Cell>) -> Row<'a> {
        Row { names, cells }
    }

    fn cell(&self, name: &str) -> &Cell {
        self.names
            .iter()
            .position(|candidate| *candidate == name)
            .and_then(|index| self.cells.get(index))
            .unwrap_or(&NULL)
    }

    fn text(&self, name: &'static str) -> Result<&str, Invalid> {
        self.cell(name).text().ok_or(Invalid::Undeclared(name))
    }

    fn optional<T>(
        &self,
        name: &'static str,
        parse: impl Fn(&str) -> Result<T, Invalid>,
    ) -> Result<Option<T>, Invalid> {
        if self.cell(name).is_null() {
            return Ok(None);
        }
        parse(self.text(name)?).map(Some)
    }

    fn pieces(&self, name: &'static str) -> Result<Vec<&str>, Invalid> {
        let cell = self.cell(name);
        if !cell.is_truthy() {
            return Ok(Vec::new());
        }
        Ok(self.text(name)?.split(',').collect())
    }

    pub(crate) fn decode(&self) -> Result<Record, Invalid> {
        let event_type = self.text("event_type")?;
        let scope = match ScopeKind::parse(self.text("scope_kind")?) {
            Some(ScopeKind::System) if self.cell("workspace_id").is_null() => Scope::System,
            Some(ScopeKind::Workspace) => {
                Scope::Workspace(WorkspaceId::new(self.text("workspace_id")?)?)
            }
            Some(ScopeKind::System) | None => return Err(Invalid::Workspace),
        };
        let context = Context {
            broker: uuid(self.text("broker_instance_id")?)?,
            scope,
            trace: self.optional("trace_id", uuid)?,
            generation: optional_non_negative(
                self.cell("browser_generation"),
                "browser generation",
            )?,
        };
        let event = Event::new(context, self.kind(event_type)?)?;
        let encoded = event.encoded();
        let faithful = FIELDS
            .iter()
            .zip(&encoded.0)
            .all(|(name, value)| self.cell(name).matches(value.as_ref()));
        let sequence = self
            .cell("sequence")
            .integer()
            .filter(|sequence| *sequence > 0);
        let stored = self.cell("timestamp_us").integer();
        let (Some(sequence), Some(stored), true, true) = (
            sequence,
            stored,
            faithful,
            self.cell("record_bytes").equals_integer(event.record_bytes),
        ) else {
            return Err(Invalid::Undeclared("journal envelope"));
        };
        let timestamp = Timestamp::from_stored(stored).ok_or(Invalid::Timestamp)?;
        Ok(Record {
            sequence,
            timestamp,
            event,
        })
    }

    fn kind(&self, event_type: &str) -> Result<Kind, Invalid> {
        let outcome =
            || EventOutcome::parse(self.text("outcome")?).ok_or(Invalid::Undeclared("outcome"));
        let error_code = || self.optional("error_code", ErrorCode::new);
        let operation = || Operation::stored(self.text("operation")?);
        match event_type {
            "driver.failure" => {
                return Ok(Kind::DriverFailure(DriverFailure {
                    operation: operation()?,
                    stage: declared(DiagnosticStage::parse(self.text("diagnostic_stage")?))?,
                    cause: declared(SanitizedCause::parse(self.text("sanitized_cause")?))?,
                }));
            }
            "retention" => {
                let count = self
                    .cell("event_count")
                    .integer()
                    .ok_or(Invalid::Negative("pruned record count"))?;
                return Ok(Kind::Retention(NonNegative::new(
                    count,
                    "pruned record count",
                )?));
            }
            "page.load" => return self.page_load().map(Kind::PageLoad),
            "launch.configured" => return self.launch().map(Kind::Launch),
            _ => {}
        }
        let (prefix, rest) = event_type
            .split_once('.')
            .ok_or(Invalid::Undeclared("event type"))?;
        Ok(match prefix {
            "request" => {
                let conclusion = match self.optional("outcome", |text| {
                    EventOutcome::parse(text).ok_or(Invalid::Undeclared("outcome"))
                })? {
                    Some(outcome) => Some((outcome, error_code()?)),
                    None if self.cell("error_code").is_null() => None,
                    None => return Err(Invalid::NotTerminal),
                };
                let usage_cells = USAGE_COLUMNS.map(|name| self.cell(name));
                Kind::Request(Request {
                    operation: RequestOperation::new(self.text("operation")?)?,
                    stage: RequestStage::new(
                        declared(RequestPhase::parse(rest))?,
                        conclusion,
                        optional_non_negative(self.cell("queue_duration_us"), "queue duration")?,
                        optional_non_negative(
                            self.cell("execution_duration_us"),
                            "execution duration",
                        )?,
                        RequestUsage::from_cells(usage_cells)?,
                    )?,
                })
            }
            "broker" => Kind::Broker(declared(BrokerPhase::parse(rest))?),
            "browser" => Kind::Browser(Browser::new(
                declared(BrowserPhase::parse(rest))?,
                Conclusion::new(outcome()?, error_code()?)?,
                Some(declared(StateValue::parse(self.text("state_from")?))?),
            )?),
            "handoff" => Kind::Handoff(declared(HandoffPhase::parse(rest))?),
            "ownership" => Kind::Ownership(declared(OwnershipKind::parse(rest))?),
            "credential" => Kind::Credential(Credential {
                action: declared(CredentialAction::parse(rest))?,
                conclusion: Conclusion::new(outcome()?, error_code()?)?,
            }),
            "warning" => Kind::Warning(declared(WarningKind::parse(rest))?),
            "capture" => Kind::Capture(Capture::new(
                declared(CapturePhase::parse(rest))?,
                operation()?,
                self.optional("artifact_id", uuid)?,
            )?),
            "machine_identity" => Kind::MachineIdentity(MachineIdentity {
                field: declared(IdentityField::parse(rest))?,
                old: self.optional("state_from", |text| Ok(text.to_owned()))?,
                new: self.text("state_to")?.to_owned(),
            }),
            _ => return Err(Invalid::Undeclared("event type")),
        })
    }

    fn page_load(&self) -> Result<PageLoad, Invalid> {
        let page_class = PageClass::parse(self.text("page_class")?).ok_or(Invalid::PageClass)?;
        let matched = if page_class.is_scored() {
            Some(Match {
                vendor: Vendor::new(self.text("vendor").map_err(|_| Invalid::Match)?)?,
                rule: RuleName::new(self.text("rule").map_err(|_| Invalid::Match)?)?,
            })
        } else if self.cell("vendor").is_null() && self.cell("rule").is_null() {
            None
        } else {
            return Err(Invalid::Match);
        };
        let http_status = match self.cell("http_status") {
            Cell::Null => None,
            Cell::Integer(status) => Some(*status),
            Cell::Real(_) | Cell::Text(_) | Cell::Blob(_) => return Err(Invalid::HttpStatus),
        };
        PageLoad::checked(PageLoad {
            site: None,
            page_class,
            matched,
            http_status,
            flags: self
                .pieces("page_flags")?
                .into_iter()
                .map(FlagName::new)
                .collect::<Result<_, _>>()?,
            launch_config: LaunchId::new(
                self.text("launch_config").map_err(|_| Invalid::LaunchId)?,
            )?,
            challenge_outcome: self.optional("challenge_outcome", |text| {
                ChallengeOutcome::parse(text).ok_or(Invalid::Challenge)
            })?,
        })
    }

    fn launch(&self) -> Result<LaunchConfiguration, Invalid> {
        Ok(LaunchConfiguration {
            browser_mode: BrowserMode::parse(self.text("browser_mode")?).ok_or(Invalid::Launch)?,
            browser_build: BrowserBuild::new(self.text("browser_build")?)?,
            addons: self
                .pieces("addons")?
                .into_iter()
                .map(Addon::new)
                .collect::<Result<_, _>>()?,
            identity_digest: IdentityDigest::new(self.text("identity_digest")?)?,
        })
    }
}

fn declared<T>(parsed: Option<T>) -> Result<T, Invalid> {
    parsed.ok_or(Invalid::Undeclared("event type"))
}

fn uuid(text: &str) -> Result<Uuid, Invalid> {
    Uuid::parse(text).ok_or(Invalid::Uuid("journal identifier"))
}
