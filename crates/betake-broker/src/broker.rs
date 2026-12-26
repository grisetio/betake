use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use betake_adapter_protocol::ops;
use betake_artifacts::MAX_ARTIFACT_BYTES;
use betake_classifier::PageClassifier;
use betake_core::actions::{Imaging, Input};
use betake_core::browser::{Browser, Lifecycle};
use betake_core::modal::{Modal, describe_modal};
use betake_core::modal_notices::{modal_notice, unanswered_dialog_notice};
use betake_core::refs::{ObservationRefusal, WorkspaceRefs};
use betake_core::tabs::Tabs;
use betake_core::{
    AdmissionError, BrowserGeneration, Command, Deadline, ErrorCode, NotBuilt, OutcomeError,
    SessionId, SessionValue, Span, SupervisionPolicy, TabId, TabKind, TabLimit, Wall,
};
use betake_journal::{
    CapturePhase, Context, DiagnosticStage, Kind, NonNegative, SanitizedCause, Scope, SiteBreaker,
    Uuid,
};
use betake_observation::{
    DEFAULT_CONTENT_BYTES, Extent, Mode, Scope as SnapshotScope, SnapshotRequest,
};
use betake_protocol::{
    EncodeError, Integer, JsonString, Message, Object, OperationError, Outcome, RequestId,
    TerminalResult, Value, Warning, encode_frame,
};
use betake_registry::{AfterHandoff, Audience, CommandKind, CommonOption, InputLane, Operation};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, oneshot, watch};

use crate::adapter_client::EngineLink;
use crate::capture::{CAPTURE_WARNING, Capture, Change, Start};
use crate::clock::Clock;
use crate::credentials::{BlindAct, BlindRefusal, Secrets, VaultClient, VaultSettings};
use crate::dialogs::DialogBaselines;
use crate::downloads::DownloadClaims;
use crate::downloads::{LATE_DOWNLOADS_KEY, late_downloads_value};
use crate::engine::{Engine, EngineFailure, Launcher, call};
use crate::failure::{EXECUTION_TIMEOUT, RequestFailure};
use crate::handoff::driver::EngineHandoffDriver;
use crate::handoff::loopback::LoopbackView;
use crate::handoff::{HandoffManager, HandoffView};
use crate::identity::random_uuid;
use crate::input::{Acting, InputLocks, InputRefusal, Registered};
use crate::json::text;
use crate::lab::{Lab, LabSettings};
use crate::look::LookFrames;
use crate::machine_setup::MachineManager;
use crate::modals::ModalGuard;
use crate::modals::Spot;
use crate::navigation::Pacing;
use crate::observation::{At, FindAsk, InspectAsk, Pending, SnapshotAsk, Wait};
use crate::page_data::DataAsk;
use crate::page_read::ReadAsk;
use crate::race::{First, first};
use crate::recorder::Recorder;
use crate::reports::DetectionRequest;
use crate::requests::{Progress, Recorded, RequestRegistry, SESSION_FORGET, SESSION_TABS_RECLAIM};
use crate::security::{Security, Token};
use crate::tailnet_view::{
    BitrateCaps, HelperSpawner, TailnetAwaitingSetup, TailnetNotSetUp, TailnetView,
};
use crate::tasks::Tasks;
use crate::trace::{Noted, Queued, Running, Trace};
use crate::turns::SessionTurns;
use crate::usage::{ClientUsage, UsageTracker, late_download_actions, result_flags};
use crate::web_reader::{FetchAsk, SearchAsk, WebReaderState};
use crate::workspace::TabLoad;
use crate::{logs, reports};

pub const MAX_CONNECTIONS: usize = 64;
pub const MAX_REQUESTS_IN_FLIGHT: usize = 256;
const MODAL_EXPLANATION: Span = Span::from_millis(1_500);

pub enum HandoffViewSetup {
    NotSetUp,
    Loopback,
    Tailnet {
        spawner: HelperSpawner,
        caps: BitrateCaps,
    },
    TailnetAwaitingSetup {
        spawner: HelperSpawner,
        caps: BitrateCaps,
        state_dir: PathBuf,
    },
    #[cfg(test)]
    Custom(Rc<dyn HandoffView>),
}

#[derive(Debug)]
pub enum Admitted {
    Unknown(OperationError),
    NotBuilt(NotBuilt),
    Ready {
        operation: Operation,
        command: Command,
        queue_deadline: Deadline,
        execution_timeout_ms: Option<u64>,
    },
}

impl Admitted {
    fn operation(&self) -> Option<Operation> {
        match self {
            Self::Unknown(_) => None,
            Self::NotBuilt(refusal) => Some(refusal.0),
            Self::Ready { operation, .. } => Some(*operation),
        }
    }
}

pub use crate::capture::ArtifactStores;

pub struct BrowserSetup {
    pub launcher: Option<Launcher>,
    pub stores: ArtifactStores,
    pub security: Security,
    pub policy: SupervisionPolicy,
    pub start_browser: bool,
    pub classifier: Rc<PageClassifier>,
    pub account_sites: Vec<String>,
    pub handoff_view: HandoffViewSetup,
    pub machine_setup: Option<betake_machine::MachineSetup>,
    pub search_engines: Vec<betake_installation::SearchEnginePlace>,
    pub harness_control: bool,
    pub lab: LabSettings,
    pub vault: VaultSettings,
}

pub struct Broker {
    pub clock: Clock,
    pub instance: Uuid,
    pub effective_uid: u32,
    pub closing: watch::Sender<bool>,
    pub connections: Tasks,
    requests_running: Tasks,
    housekeeping: Tasks,
    connection_slots: Arc<Semaphore>,
    request_slots: Arc<Semaphore>,
    pub session_wake: Notify,
    pub recorder: RefCell<Recorder>,
    usage: RefCell<UsageTracker>,
    pub requests: RefCell<RequestRegistry>,
    pub turns: RefCell<SessionTurns>,
    pub pacing: RefCell<Pacing>,
    pub refs: RefCell<HashMap<SessionId, WorkspaceRefs>>,
    known: RefCell<Vec<SessionId>>,
    pub engine: Rc<Engine>,
    pub lifecycle: RefCell<Lifecycle<EngineLink>>,
    pub lifecycle_changes: watch::Sender<u64>,
    pub lifecycle_tasks: Tasks,
    pub abandoned_temporary_tabs: RefCell<Vec<(TabId, EngineLink)>>,
    pub released: Notify,
    pub tabs: RefCell<Tabs<EngineFailure>>,
    pub web_reader: RefCell<WebReaderState>,
    pub modal_checked: RefCell<HashMap<SessionId, (TabId, Option<Modal>)>>,
    pub modal_guard: RefCell<ModalGuard>,
    pub acting: RefCell<HashMap<SessionId, Rc<Acting>>>,
    pub input_locks: InputLocks,
    pub dialog_baselines: RefCell<DialogBaselines>,
    pub claims: RefCell<DownloadClaims>,
    pub late_downloads: Tasks,
    pub retention_changed: Notify,
    pub(crate) stores: RefCell<ArtifactStores>,
    pub look_frames: RefCell<LookFrames>,
    pub protected_paths: Vec<PathBuf>,
    pub restart_pending: Cell<bool>,
    pub closes_finished: Notify,
    pub creating: Semaphore,
    pub policy: SupervisionPolicy,
    pub warnings: RefCell<HashMap<SessionId, Vec<Warning>>>,
    capture: RefCell<Capture>,
    security: RefCell<Security>,
    pub handoffs: HandoffManager,
    pub machine: MachineManager,
    start_browser: bool,
    pub harness_control: bool,
    pub lab: Lab,
    pub vault: VaultClient,
    pub vault_settings: VaultSettings,
    pub secrets: RefCell<Secrets>,
}

#[derive(Debug)]
pub struct AcceptedWritten(oneshot::Sender<()>);

impl AcceptedWritten {
    pub fn confirm(self) {
        let _ = self.0.send(());
    }
}

#[derive(Debug)]
pub struct Submitted {
    pub progress: watch::Receiver<Progress>,
    pub written: Option<AcceptedWritten>,
}

pub struct Delivery<'broker> {
    pub frame: Vec<u8>,
    pub claim: Option<SecurityClaim<'broker>>,
}

pub struct SecurityClaim<'broker> {
    broker: &'broker Broker,
    session: SessionId,
    token: Option<Token>,
}

impl SecurityClaim<'_> {
    pub fn delivered(mut self) {
        if let Some(token) = self.token.take() {
            let now = self.broker.clock.wall();
            self.broker
                .security
                .borrow_mut()
                .delivered(self.session, token, now);
        }
    }
}

impl Drop for SecurityClaim<'_> {
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            self.broker
                .security
                .borrow_mut()
                .release(self.session, &token);
        }
    }
}

pub struct Presence<'broker> {
    broker: &'broker Broker,
    session: SessionId,
}

impl Drop for Presence<'_> {
    fn drop(&mut self) {
        self.broker
            .requests
            .borrow_mut()
            .leave(self.session, self.broker.clock.monotonic());
    }
}

struct Job<'a> {
    session: SessionId,
    vault_session: Option<&'a SessionValue>,
    request_id: &'a RequestId,
    operation: Operation,
    command: &'a Command,
    queue_deadline: &'a Deadline,
    execution_timeout_ms: Option<u64>,
}

#[derive(Clone, Copy)]
struct Asked<'a> {
    session: SessionId,
    vault_session: Option<&'a SessionValue>,
    request_id: &'a RequestId,
}

struct Sealed {
    terminal: TerminalResult,
    frame: Vec<u8>,
}

fn seal(
    request_id: &RequestId,
    outcome: Outcome,
    warnings: &[Warning],
    secrets: &Secrets,
) -> Result<Sealed, EncodeError> {
    let mut terminal = TerminalResult::new(request_id.clone(), secrets.scrub_outcome(outcome));
    terminal.warnings = secrets.scrub_warnings(warnings);
    let frame = encode_frame(&terminal.to_object())?;
    Ok(Sealed { terminal, frame })
}

struct Concluded {
    sealed: Sealed,
    failure: Option<RequestFailure>,
    bounded: bool,
}

fn conclude(
    request_id: &RequestId,
    outcome: Result<Object, RequestFailure>,
    warnings: &[Warning],
    secrets: &Secrets,
) -> Option<Concluded> {
    let (wire, failure) = match outcome {
        Ok(result) => (Outcome::Succeeded(result), None),
        Err(failure) => (Outcome::Failed(failure.to_wire()?), Some(failure)),
    };
    match seal(request_id, wire, warnings, secrets) {
        Ok(sealed) => Some(Concluded {
            sealed,
            failure,
            bounded: false,
        }),
        Err(EncodeError::FrameTooLarge { .. } | EncodeError::NestingTooDeep { .. }) => {
            let failure = RequestFailure::from(OutcomeError::FrameTooLarge);
            let sealed = seal(
                request_id,
                Outcome::Failed(failure.to_wire()?),
                &[],
                secrets,
            )
            .ok()?;
            Some(Concluded {
                sealed,
                failure: Some(failure),
                bounded: true,
            })
        }
    }
}

fn journal_failure_allowed(operation: Operation) -> bool {
    [Operation::LogsList, Operation::LogsExport].contains(&operation)
}

fn generation_value(generation: BrowserGeneration) -> Option<NonNegative> {
    i64::try_from(generation.get())
        .ok()
        .and_then(|generation| NonNegative::new(generation, "browser generation").ok())
}

fn suspected_crash(failure: &RequestFailure) -> bool {
    if let RequestFailure::Input(refusal) = failure {
        return refusal.recovers();
    }
    matches!(
        failure,
        RequestFailure::Engine(_)
            | RequestFailure::Observation(_)
            | RequestFailure::InspectionFailed
    ) && failure.code() == ErrorCode::BrowserCrashed
}

fn action_may_have_started(operation: Operation, started: bool) -> bool {
    let command = operation.command();
    command.kind == CommandKind::Action
        && (started
            || command
                .session()
                .is_none_or(|session| session.input_lane != InputLane::Required))
}

fn collects_downloads(operation: Operation, command: &Command) -> bool {
    matches!(command, Command::TabNew { .. })
        || operation
            .command()
            .session()
            .is_some_and(|session| session.targets_existing_tab)
}

fn deadline_failure(operation: Operation, started: bool) -> RequestFailure {
    if action_may_have_started(operation, started) {
        return OutcomeError::TimedOutAfterInput.into();
    }
    RequestFailure::TimedOut(
        operation
            .command()
            .timeout
            .and_then(|timeout| timeout.expiry_detail)
            .unwrap_or(EXECUTION_TIMEOUT),
    )
}

fn unexpected_failure(
    operation: Operation,
    failure: RequestFailure,
    started: bool,
) -> RequestFailure {
    if failure == RequestFailure::Engine(EngineFailure::Unexpected)
        && action_may_have_started(operation, started)
    {
        return OutcomeError::FailedAfterInput.into();
    }
    failure
}

fn has_tab(operation: Operation) -> bool {
    match operation.command().audience {
        Audience::Model(session) => session.after_handoff != AfterHandoff::NoTab,
        Audience::Maintenance => false,
    }
}

fn requested_tab_json(command: &Command) -> Option<&JsonString> {
    match command {
        Command::PageGetUrl { tab }
        | Command::PageGetTitle { tab }
        | Command::PageSnapshot { tab, .. }
        | Command::PageRead { tab, .. }
        | Command::PageData { tab, .. }
        | Command::PageSave { tab, .. }
        | Command::PageOpen { tab, .. }
        | Command::PageReload { tab }
        | Command::PageTraverse { tab, .. }
        | Command::PageFind { tab, .. }
        | Command::PageInspect { tab, .. }
        | Command::PageWaitUrl { tab, .. }
        | Command::PageWaitText { tab, .. }
        | Command::PageWaitIdle { tab }
        | Command::PageWaitRef { tab, .. }
        | Command::TabHandoff { tab, .. }
        | Command::TabTakeBack { tab }
        | Command::PageInput { tab, .. }
        | Command::PageNamedInput { tab, .. }
        | Command::PageFillSecret { tab, .. }
        | Command::PageCaptureSecret { tab, .. }
        | Command::PageCaptureReveal { tab, .. }
        | Command::PageCaptureEnd { tab }
        | Command::DialogAnswer { tab, .. }
        | Command::PageImage { tab, .. } => tab.as_ref(),
        Command::TabSelect { tab } | Command::TabClose { tab } => Some(tab),
        Command::RequestStatus { .. }
        | Command::LogsList(_)
        | Command::LogsExport(_)
        | Command::UsageReport(_)
        | Command::DetectionReport { .. }
        | Command::ViewStatus
        | Command::ViewSetup
        | Command::CaptureStart { .. }
        | Command::CaptureStop
        | Command::CaptureStatus
        | Command::CapturePurge
        | Command::SecurityStatus
        | Command::LabOpen { .. }
        | Command::MachineSetup
        | Command::TabList
        | Command::TabNew { .. }
        | Command::PageWaitDownload
        | Command::WebSearch { .. }
        | Command::WebFetch { .. } => None,
    }
}

fn ref_without_point(command: &Command) -> bool {
    let Command::PageInput { input, .. } = command else {
        return false;
    };
    match input {
        Input::Click { reference, at } => reference.is_some() && at.is_none(),
        Input::Drag(drag) => {
            (drag.reference.is_some() || drag.to_ref.is_some())
                && drag.from_point.is_none()
                && drag.to_point.is_none()
        }
        Input::Hover { .. }
        | Input::Check { .. }
        | Input::Uncheck { .. }
        | Input::Fill { .. }
        | Input::Type { .. }
        | Input::Press { .. }
        | Input::Select { .. }
        | Input::Scroll { .. }
        | Input::Upload { .. } => input.reference().is_some(),
    }
}

fn requested_tab_ref(command: &Command) -> Option<&JsonString> {
    requested_tab_json(command)
}

fn requested_tab(command: &Command) -> Option<String> {
    requested_tab_json(command).and_then(JsonString::to_utf8)
}

fn requested_ref(command: &Command) -> Option<String> {
    match command {
        Command::PageInspect { reference, .. }
        | Command::PageWaitRef { reference, .. }
        | Command::PageSnapshot {
            scope: Some(reference),
            ..
        }
        | Command::PageRead {
            scope: Some(reference),
            ..
        }
        | Command::PageSave {
            reference: Some(reference),
            ..
        } => reference.to_utf8(),
        Command::PageInput { input, .. } => input
            .reference()
            .and_then(betake_protocol::JsonString::to_utf8),
        Command::PageFillSecret { sign_in, .. } => sign_in.reference.to_utf8(),
        Command::PageCaptureSecret { capture, .. } => {
            capture.reference.as_ref().and_then(JsonString::to_utf8)
        }
        Command::PageCaptureReveal { reveal, .. } => {
            reveal.reference.as_ref().and_then(JsonString::to_utf8)
        }
        Command::PageImage {
            imaging:
                Imaging::Look {
                    reference: Some(reference),
                    ..
                },
            ..
        } => reference.to_utf8(),
        Command::PageImage { .. }
        | Command::PageNamedInput { .. }
        | Command::PageCaptureEnd { .. }
        | Command::DialogAnswer { .. }
        | Command::PageWaitDownload
        | Command::RequestStatus { .. }
        | Command::LogsList(_)
        | Command::LogsExport(_)
        | Command::UsageReport(_)
        | Command::DetectionReport { .. }
        | Command::ViewStatus
        | Command::ViewSetup
        | Command::CaptureStart { .. }
        | Command::CaptureStatus
        | Command::CaptureStop
        | Command::CapturePurge
        | Command::SecurityStatus
        | Command::LabOpen { .. }
        | Command::MachineSetup
        | Command::PageGetUrl { .. }
        | Command::PageGetTitle { .. }
        | Command::PageSnapshot { .. }
        | Command::PageRead { .. }
        | Command::PageData { .. }
        | Command::PageSave { .. }
        | Command::PageOpen { .. }
        | Command::PageReload { .. }
        | Command::PageTraverse { .. }
        | Command::PageFind { .. }
        | Command::PageWaitUrl { .. }
        | Command::PageWaitText { .. }
        | Command::PageWaitIdle { .. }
        | Command::TabList
        | Command::TabNew { .. }
        | Command::TabSelect { .. }
        | Command::TabClose { .. }
        | Command::TabHandoff { .. }
        | Command::TabTakeBack { .. }
        | Command::WebSearch { .. }
        | Command::WebFetch { .. } => None,
    }
}

#[derive(Debug, Clone, Copy)]
enum BlindPolicy<'a> {
    Allow,
    Discover,
    Act(BlindAct<'a>),
    Refuse(BlindRefusal),
}

fn blind_policy(command: &Command) -> BlindPolicy<'_> {
    match command {
        Command::PageSnapshot { .. } | Command::PageRead { .. } => BlindPolicy::Discover,
        Command::PageInput { input, .. } => BlindPolicy::Act(BlindAct::Input(input)),
        Command::DialogAnswer { answer, .. } => BlindPolicy::Act(BlindAct::Dialog(answer)),
        Command::PageGetUrl { .. }
        | Command::PageGetTitle { .. }
        | Command::PageData { .. }
        | Command::PageSave { .. }
        | Command::PageOpen { .. }
        | Command::PageReload { .. }
        | Command::PageTraverse { .. }
        | Command::PageFind { .. }
        | Command::PageInspect { .. }
        | Command::PageWaitUrl { .. }
        | Command::PageWaitText { .. }
        | Command::PageWaitIdle { .. }
        | Command::PageWaitRef { .. }
        | Command::PageImage { .. }
        | Command::TabHandoff { .. }
        | Command::TabTakeBack { .. } => BlindPolicy::Refuse(BlindRefusal::BlindTab),
        Command::PageNamedInput { .. } => BlindPolicy::Refuse(BlindRefusal::NamedElement),
        Command::PageFillSecret { .. }
        | Command::PageCaptureSecret { .. }
        | Command::PageCaptureReveal { .. }
        | Command::PageCaptureEnd { .. }
        | Command::PageWaitDownload
        | Command::TabList
        | Command::TabNew { .. }
        | Command::TabSelect { .. }
        | Command::TabClose { .. }
        | Command::LabOpen { .. }
        | Command::WebSearch { .. }
        | Command::WebFetch { .. }
        | Command::RequestStatus { .. }
        | Command::LogsList(_)
        | Command::LogsExport(_)
        | Command::UsageReport(_)
        | Command::DetectionReport { .. }
        | Command::ViewStatus
        | Command::ViewSetup
        | Command::CaptureStart { .. }
        | Command::CaptureStop
        | Command::CaptureStatus
        | Command::CapturePurge
        | Command::SecurityStatus
        | Command::MachineSetup => BlindPolicy::Allow,
    }
}

fn result_with(name: &str, value: Value) -> Object {
    let mut result = Object::new();
    result.insert(name, value);
    result
}

impl Broker {
    pub fn new(
        clock: Clock,
        recorder: Recorder,
        breakers: Vec<SiteBreaker>,
        setup: BrowserSetup,
    ) -> Self {
        let engine = Rc::new(Engine::new(setup.launcher, clock.clone()));
        let view: Rc<dyn HandoffView> = match setup.handoff_view {
            HandoffViewSetup::NotSetUp => Rc::new(TailnetNotSetUp),
            HandoffViewSetup::Loopback => Rc::new(LoopbackView::new(
                Rc::new(EngineHandoffDriver::new(Rc::clone(&engine))),
                clock.clone(),
            )),
            HandoffViewSetup::Tailnet { spawner, caps } => Rc::new(TailnetView::new(
                Rc::new(EngineHandoffDriver::new(Rc::clone(&engine))),
                spawner,
                caps,
                clock.clone(),
            )),
            HandoffViewSetup::TailnetAwaitingSetup {
                spawner,
                caps,
                state_dir,
            } => Rc::new(TailnetAwaitingSetup::new(
                state_dir,
                TailnetView::new(
                    Rc::new(EngineHandoffDriver::new(Rc::clone(&engine))),
                    spawner,
                    caps,
                    clock.clone(),
                ),
                clock.clone(),
            )),
            #[cfg(test)]
            HandoffViewSetup::Custom(view) => view,
        };
        Self {
            instance: recorder.instance(),
            effective_uid: rustix::process::geteuid().as_raw(),
            closing: watch::Sender::new(false),
            connections: Tasks::default(),
            requests_running: Tasks::default(),
            housekeeping: Tasks::default(),
            connection_slots: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
            request_slots: Arc::new(Semaphore::new(MAX_REQUESTS_IN_FLIGHT)),
            session_wake: Notify::new(),
            recorder: RefCell::new(recorder),
            usage: RefCell::new(UsageTracker::new(env!("CARGO_PKG_VERSION"))),
            requests: RefCell::new(RequestRegistry::default()),
            turns: RefCell::new(SessionTurns::default()),
            pacing: RefCell::new(Pacing::new(
                Rc::clone(&setup.classifier),
                setup.account_sites,
                &breakers,
            )),
            refs: RefCell::new(HashMap::new()),
            known: RefCell::new(Vec::new()),
            engine,
            lifecycle: RefCell::new(Lifecycle::new(setup.policy)),
            lifecycle_changes: watch::Sender::new(0),
            lifecycle_tasks: Tasks::default(),
            abandoned_temporary_tabs: RefCell::new(Vec::new()),
            released: Notify::new(),
            tabs: RefCell::new(Tabs::new(TabLimit::WORKSPACE)),
            web_reader: RefCell::new(WebReaderState::new(&setup.search_engines)),
            modal_checked: RefCell::new(HashMap::new()),
            modal_guard: RefCell::new(ModalGuard::default()),
            acting: RefCell::new(HashMap::new()),
            input_locks: InputLocks::default(),
            dialog_baselines: RefCell::new(DialogBaselines::default()),
            claims: RefCell::new(DownloadClaims::default()),
            late_downloads: Tasks::default(),
            retention_changed: Notify::new(),
            protected_paths: setup.stores.protected.clone(),
            stores: RefCell::new(setup.stores),
            look_frames: RefCell::new(LookFrames::default()),
            restart_pending: Cell::new(false),
            closes_finished: Notify::new(),
            creating: Semaphore::new(1),
            policy: setup.policy,
            warnings: RefCell::new(HashMap::new()),
            capture: RefCell::new(Capture::new()),
            security: RefCell::new(setup.security),
            handoffs: HandoffManager::new(view, setup.classifier),
            machine: MachineManager::new(setup.machine_setup),
            start_browser: setup.start_browser,
            harness_control: setup.harness_control,
            lab: Lab::new(setup.lab, clock.clone()),
            vault: VaultClient::new(setup.vault.socket.clone(), clock.clone()),
            vault_settings: setup.vault,
            secrets: RefCell::new(Secrets::new(clock.clone())),
            clock,
        }
    }

    pub fn context(
        &self,
        scope: Scope,
        base: Option<&Context>,
        generation: Option<BrowserGeneration>,
    ) -> Context {
        let trace = base
            .filter(|base| base.scope == scope)
            .and_then(|base| base.trace);
        let generation = match (generation, base) {
            (Some(generation), _) => generation_value(generation),
            (None, Some(base)) => base.generation,
            (None, None) => generation_value(self.lifecycle.borrow().generation()),
        };
        Context {
            broker: self.instance,
            scope,
            trace,
            generation,
        }
    }

    pub fn system_context(
        &self,
        base: Option<&Context>,
        generation: Option<BrowserGeneration>,
    ) -> Context {
        self.context(Scope::System, base, generation)
    }

    pub fn workspace_context(
        &self,
        owner: SessionId,
        base: Option<&Context>,
        generation: Option<BrowserGeneration>,
    ) -> Option<Context> {
        Some(self.context(Self::workspace_scope(owner)?, base, generation))
    }

    pub fn append(&self, context: Context, kind: Kind) {
        let _ = self
            .recorder
            .borrow_mut()
            .append(context, kind, &[], self.clock.wall());
    }

    pub fn record_shared(
        &self,
        base: Option<&Context>,
        generation: BrowserGeneration,
        kind: &Kind,
    ) {
        self.append(self.system_context(base, Some(generation)), kind.clone());
        let known = self.known.borrow().clone();
        for session in known {
            if let Some(context) = self.workspace_context(session, base, Some(generation)) {
                self.append(context, kind.clone());
            }
        }
    }

    pub async fn connection_slot(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.connection_slots)
            .acquire_owned()
            .await
            .ok()
    }

    pub async fn request_slot(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.request_slots).acquire_owned().await.ok()
    }

    fn note_session(&self, session: SessionId, new: bool) {
        if new {
            let mut known = self.known.borrow_mut();
            if !known.contains(&session) {
                known.push(session);
            }
            drop(known);
            self.session_wake.notify_one();
        }
    }

    pub fn enter(&self, session: SessionId, value: Option<&SessionValue>) {
        let new = self
            .requests
            .borrow_mut()
            .enter(session, value, self.clock.monotonic());
        self.note_session(session, new);
    }

    pub fn vault_session(&self, session: SessionId) -> String {
        self.requests
            .borrow()
            .value(session)
            .map_or_else(|| session.to_string(), |value| value.as_str().to_owned())
    }

    pub fn vault_session_of(&self, at: At<'_>) -> String {
        at.vault_session
            .map_or_else(|| self.vault_session(at.session), str::to_owned)
    }

    pub fn begin(&self, session: SessionId) -> Presence<'_> {
        let new = self
            .requests
            .borrow_mut()
            .begin(session, self.clock.monotonic());
        self.note_session(session, new);
        Presence {
            broker: self,
            session,
        }
    }

    pub fn start_housekeeping(self: &Rc<Self>) {
        self.handoffs.start();
        let broker = Rc::clone(self);
        self.housekeeping
            .spawn(async move { broker.reap_sessions().await });
        let broker = Rc::clone(self);
        self.housekeeping
            .spawn(async move { broker.supervise().await });
        let broker = Rc::clone(self);
        self.housekeeping
            .spawn(async move { broker.watch_pages().await });
        let broker = Rc::clone(self);
        self.housekeeping.spawn(async move {
            broker.lab.watch_quiet(broker.closing.subscribe()).await;
        });
        if self.artifact_stores_open() {
            let broker = Rc::clone(self);
            self.housekeeping
                .spawn(async move { broker.retain_artifacts().await });
        }
        if self.start_browser {
            let broker = Rc::clone(self);
            self.lifecycle_tasks.spawn(async move {
                let _ = broker.use_browser().await;
            });
        }
    }

    pub(crate) fn drop_session(&self, session: SessionId) {
        self.warnings.borrow_mut().remove(&session);
        self.usage.borrow_mut().forget(session);
        self.modal_checked.borrow_mut().remove(&session);
        self.dialog_baselines
            .borrow_mut()
            .forget(|key| key.0 == session);
        self.web_reader.borrow_mut().forget(session);
        self.forget_refs(session);
        self.handoffs.forget_session(session);
        self.look_frames.borrow_mut().forget(|key| key.0 == session);
        self.modal_guard.borrow_mut().forget_session(session);
        self.claims.borrow_mut().forget_session(session);
        self.lab.forget_session(session);
        if self.requests.borrow().is_busy(session) || self.handoffs.with_person_in(session) {
            return;
        }
        self.security.borrow_mut().forget(session);
        self.turns.borrow_mut().forget(session);
        self.known.borrow_mut().retain(|known| *known != session);
        self.requests.borrow_mut().drop_session(session);
    }

    pub(crate) fn tabs_can_be_closed(&self) -> bool {
        !*self.closing.borrow()
            && matches!(
                self.lifecycle.borrow().browser(),
                betake_core::browser::Browser::Running { .. }
            )
    }

    async fn reap_idle_sessions(&self) -> Option<betake_core::Monotonic> {
        let now = self.clock.monotonic();
        let loaded = self.tabs.borrow().loaded_workspaces();
        let held = self.handoffs.active_sessions();
        let mut reaping = self.requests.borrow().reap(now, &loaded, &held);
        let known = self.known.borrow().clone();
        let order = |session: &SessionId| known.iter().position(|known| known == session);
        reaping.forget.sort_by_key(|(session, _)| order(session));
        reaping.reclaim.sort_by_key(order);
        for (session, has_loaded) in reaping.forget {
            if has_loaded && !self.tabs_can_be_closed() {
                continue;
            }
            if self.handoffs.with_person_in(session)
                || !self.requests.borrow().is_idle_for(
                    session,
                    SESSION_FORGET,
                    self.clock.monotonic(),
                )
            {
                continue;
            }
            let turns = self.turns.borrow_mut().of(session);
            let Ok(_turn) = turns.acquire_owned().await else {
                continue;
            };
            if self.forget_tabs(session, has_loaded).await.is_ok() {
                self.drop_session(session);
            }
        }
        for session in reaping.reclaim {
            if !self.tabs_can_be_closed()
                || self.handoffs.with_person_in(session)
                || !self.requests.borrow().is_idle_for(
                    session,
                    SESSION_TABS_RECLAIM,
                    self.clock.monotonic(),
                )
            {
                continue;
            }
            let turns = self.turns.borrow_mut().of(session);
            let Ok(_turn) = turns.acquire_owned().await else {
                continue;
            };
            self.reclaim(session).await;
        }
        reaping.next
    }

    async fn reap_sessions(&self) {
        let mut closing = self.closing.subscribe();
        loop {
            let next = self.reap_idle_sessions().await;
            if *closing.borrow_and_update() {
                return;
            }
            let woken = async {
                match next {
                    Some(at) => {
                        first(self.clock.sleep_until(at), self.session_wake.notified()).await;
                    }
                    None => self.session_wake.notified().await,
                }
            };
            if let First::Right(_) = first(woken, closing.wait_for(|closing| *closing)).await {
                return;
            }
        }
    }

    pub fn submit(
        self: &Rc<Self>,
        session: SessionId,
        request_id: &RequestId,
        admitted: Admitted,
        client: ClientUsage,
        vault_session: Option<SessionValue>,
        slot: OwnedSemaphorePermit,
    ) -> Result<Submitted, AdmissionError> {
        let key = (session, request_id.clone());
        if let Some(progress) = self.requests.borrow().attach(&key) {
            return Ok(Submitted {
                progress,
                written: None,
            });
        }
        let trace = Trace::begin(
            &mut self.recorder.borrow_mut(),
            session,
            admitted.operation(),
            client,
            random_uuid().map_err(|_| AdmissionError::JournalFailed)?,
            self.clock.read(),
            self.lifecycle.borrow().generation(),
        )?;
        let (sender, receiver) = self.requests.borrow_mut().open(key, self.clock.monotonic());
        let (written, accepted) = oneshot::channel();
        let broker = Rc::clone(self);
        let request_id = request_id.clone();
        self.requests_running.spawn(async move {
            let asked = Asked {
                session,
                vault_session: vault_session.as_ref(),
                request_id: &request_id,
            };
            broker
                .complete(asked, admitted, trace, &sender, accepted)
                .await;
            broker
                .requests
                .borrow_mut()
                .touch(session, broker.clock.monotonic());
            drop(slot);
        });
        Ok(Submitted {
            progress: receiver,
            written: Some(AcceptedWritten(written)),
        })
    }

    pub async fn stop(&self) {
        self.closing.send_replace(true);
        self.handoffs.end_matching(|_, _| true);
        self.handoffs.settle().await;
        self.connections.drain().await;
        self.requests_running.drain().await;
        self.housekeeping.drain().await;
        self.lab.shutdown().await;
        self.late_downloads.abort();
        self.late_downloads.drain().await;
        self.close_abandoned_temporary_tabs().await;
        self.lifecycle_tasks.drain().await;
        self.handoffs.close().await;
        self.shut_down_browser().await;
        self.lifecycle_tasks.drain().await;
        let stopped = self.capture.borrow_mut().stop();
        if let Some(change) = stopped {
            self.record_capture(change, None);
        }
        self.recorder.borrow_mut().stop(self.clock.wall());
    }

    async fn complete(
        self: &Rc<Self>,
        asked: Asked<'_>,
        admitted: Admitted,
        trace: Trace<Queued>,
        progress: &watch::Sender<Progress>,
        accepted: oneshot::Receiver<()>,
    ) {
        let Asked {
            session,
            vault_session,
            request_id,
        } = asked;
        let mut turn = None;
        let recorded = match admitted {
            Admitted::Unknown(refusal) => self.reject(request_id, trace, refusal.into()),
            Admitted::NotBuilt(refusal) => self.reject(request_id, trace, refusal.into()),
            Admitted::Ready {
                operation,
                command,
                queue_deadline,
                execution_timeout_ms,
            } => {
                let turns = self.turns.borrow_mut().of(session);
                let granted = match queue_deadline.wake_at() {
                    Some(wake_at) => {
                        first(turns.acquire_owned(), self.clock.sleep_until(wake_at)).await
                    }
                    None => First::Left(turns.acquire_owned().await),
                };
                progress.send_replace(Progress::Running);
                let written = match queue_deadline.wake_at() {
                    Some(wake_at) => first(accepted, self.clock.sleep_until(wake_at)).await,
                    None => First::Left(accepted.await),
                };
                match (granted, written) {
                    (First::Left(Ok(permit)), First::Left(_)) => {
                        turn = Some(permit);
                        let job = Job {
                            session,
                            vault_session,
                            request_id,
                            operation,
                            command: &command,
                            queue_deadline: &queue_deadline,
                            execution_timeout_ms,
                        };
                        self.run(&job, trace).await
                    }
                    (First::Left(Err(_)) | First::Right(()), _) | (_, First::Right(())) => {
                        self.reject(request_id, trace, AdmissionError::QueueTimeout.into())
                    }
                }
            }
        };
        if let Some(recorded) = recorded {
            progress.send_replace(Progress::Terminal(Rc::new(recorded)));
        }
        drop(turn);
    }

    fn reject(
        &self,
        request_id: &RequestId,
        mut trace: Trace<Queued>,
        failure: RequestFailure,
    ) -> Option<Recorded> {
        let concluded = conclude(request_id, Err(failure), &[], &self.secrets.borrow())?;
        if concluded.bounded {
            trace.output_limit_exceeded(&mut self.recorder.borrow_mut(), self.clock.wall());
        }
        let debug = trace.reject(
            &mut self.recorder.borrow_mut(),
            &mut self.usage.borrow_mut(),
            self.clock.read(),
            concluded.failure.as_ref()?.code(),
        );
        Some(Recorded {
            terminal: concluded.sealed.terminal,
            frame: concluded.sealed.frame,
            debug,
            eligible_for_security_warning: false,
        })
    }

    fn record_capture(&self, change: Change, artifact_id: Option<Uuid>) {
        let Ok(operation) = betake_journal::Operation::new(change.operation.name()) else {
            return;
        };
        if let Ok(capture) = betake_journal::Capture::new(change.phase, operation, artifact_id) {
            self.append(self.system_context(None, None), Kind::Capture(capture));
        }
    }

    pub(crate) fn capture_storage_failed(&self) {
        let failed = self.capture.borrow_mut().storage_failed();
        if let Some(change) = failed {
            self.record_capture(change, None);
        }
    }

    pub(crate) fn expire_capture(&self) {
        let expired = self.capture.borrow_mut().expire(self.clock.monotonic());
        if let Some(change) = expired {
            self.record_capture(change, None);
        }
        self.expire_artifacts();
    }

    async fn capture_failure(
        self: &Rc<Self>,
        session: SessionId,
        operation: Operation,
        command: &Command,
        mut candidate: Option<Vec<u8>>,
        deadline: Option<&Deadline>,
        browsed: bool,
    ) {
        self.expire_capture();
        if !self.capture.borrow_mut().take_matching(operation) {
            return;
        }
        if candidate.is_none()
            && browsed
            && command.uses_browser()
            && matches!(self.lifecycle.borrow().browser(), Browser::Running { .. })
        {
            let fallback = async {
                let (link, _in_use) = self.use_browser().await.ok()?;
                let tab = self
                    .resolve(
                        session,
                        requested_tab_json(command),
                        TabLoad::Restored,
                        &link,
                        deadline,
                    )
                    .await
                    .ok()?;
                if !self.tabs.borrow().is_public(session, tab.id)
                    || self.secrets.borrow().is_pixel_redacted(tab.id)
                {
                    return None;
                }
                let at = At {
                    session,
                    generation: self.lifecycle.borrow().generation(),
                    link: &link,
                    acting: None,
                    vault_session: None,
                };
                let request = SnapshotRequest {
                    mode: Mode::All,
                    scope: SnapshotScope::Page,
                    extent: Extent::Bounded(
                        NonZeroUsize::new(DEFAULT_CONTENT_BYTES).unwrap_or(NonZeroUsize::MIN),
                    ),
                };
                let prepared = self
                    .prepare_snapshot(at, tab.id, None, request)
                    .await
                    .ok()?;
                Some(prepared.view().content.as_bytes().to_vec())
            };
            candidate = self.within(deadline, fallback).await.flatten();
        }
        let stored = candidate
            .map(|bytes| self.secrets.borrow().scrub_bytes(bytes))
            .filter(|bytes| u64::try_from(bytes.len()).is_ok_and(|len| len <= MAX_ARTIFACT_BYTES))
            .and_then(|bytes| {
                self.stores
                    .borrow_mut()
                    .write_capture(session, &bytes, self.clock.wall())
                    .ok()
            });
        match stored {
            Some(artifact_id) => {
                self.artifacts_stored();
                self.record_capture(
                    Change {
                        operation,
                        phase: CapturePhase::Completed,
                    },
                    Uuid::parse(&artifact_id.to_string()),
                );
            }
            None => {
                self.record_capture(
                    Change {
                        operation,
                        phase: CapturePhase::Failed,
                    },
                    None,
                );
            }
        }
        self.expire_artifacts();
    }

    fn usage_tab(
        &self,
        session: SessionId,
        operation: Operation,
        command: &Command,
    ) -> Option<String> {
        if !matches!(operation.command().audience, Audience::Model(_)) {
            return None;
        }
        requested_tab(command).or_else(|| {
            self.tabs
                .borrow()
                .current_tab(session)
                .map(|tab| tab.to_string())
        })
    }

    fn usage_site(&self, session: SessionId, tab: Option<&str>) -> Option<String> {
        let tab = TabId::parse(tab?)?;
        if !self.tabs.borrow().is_public(session, tab) {
            return None;
        }
        self.pacing.borrow().recorded_site(tab).map(str::to_owned)
    }

    fn drain_warnings(&self, session: SessionId) -> Vec<Warning> {
        let mut fallback = self.handoffs.queue_fallback_warnings(session);
        let mut warnings = self
            .warnings
            .borrow_mut()
            .remove(&session)
            .unwrap_or_default();
        warnings.append(&mut fallback);
        warnings
    }

    fn requeue_warnings(&self, session: SessionId, mut warnings: Vec<Warning>) {
        if warnings.is_empty() {
            return;
        }
        let mut queued = self.warnings.borrow_mut();
        let queue = queued.entry(session).or_default();
        warnings.append(queue);
        *queue = warnings;
    }

    async fn confirm_suspect(
        &self,
        base: &Context,
        operation: Operation,
        failure: &RequestFailure,
    ) -> Option<BrowserGeneration> {
        let (stage, cause) =
            if let RequestFailure::Engine(EngineFailure::Driver { stage, cause, .. }) = failure {
                (*stage, *cause)
            } else {
                (
                    DiagnosticStage::Transport,
                    SanitizedCause::EngineTransportFailure,
                )
            };
        let (unhealthy, generation) = self.failure_confirmed().await;
        if unhealthy {
            self.record_driver_failure(base, operation, stage, cause);
            Some(generation)
        } else {
            self.record_driver_failure(
                base,
                operation,
                DiagnosticStage::Transport,
                SanitizedCause::EnginePageFailure,
            );
            None
        }
    }

    async fn name_blocking_modal(&self, session: SessionId) -> Option<String> {
        let (tab, checked) = self.modal_checked.borrow().get(&session).cloned()?;
        if self.secrets.borrow().is_pixel_redacted(tab) {
            return None;
        }
        let running = if let Browser::Running { engine, .. } = self.lifecycle.borrow().browser() {
            Some(engine.clone())
        } else {
            None
        };
        let link = running?;
        let engine_tab = betake_adapter_protocol::TabId::new(tab.to_string());
        if link.with_mirrors(|mirrors| mirrors.open_dialog(&engine_tab).is_some()) {
            return None;
        }
        let deadline = Deadline::new(
            self.clock.monotonic(),
            MODAL_EXPLANATION.as_micros() / 1_000,
        );
        let explaining = Registered::new(self, session, Acting::new(Some(deadline), false, None));
        let spot = Spot {
            session,
            tab,
            link: &link,
        };
        let mut modal = checked;
        let mut close = None;
        if let Some(Ok(inspected)) = self
            .within_acting(&explaining.acting, self.inspect_modal(spot))
            .await
        {
            modal = inspected;
            if let Some(modal) = &modal {
                close = self
                    .within_acting(&explaining.acting, self.close_ref(spot, modal))
                    .await
                    .and_then(Result::ok)
                    .flatten();
            }
        }
        drop(explaining);
        modal.map(|modal| modal_notice(&describe_modal(&modal, close)).to_string_lossy())
    }

    async fn run(self: &Rc<Self>, job: &Job<'_>, trace: Trace<Queued>) -> Option<Recorded> {
        let Job {
            session,
            vault_session,
            request_id,
            operation,
            command,
            queue_deadline,
            execution_timeout_ms,
        } = *job;
        self.lifecycle
            .borrow_mut()
            .note_activity(self.clock.monotonic());
        self.expire_capture();
        if self.recorder.borrow().is_latched() && !journal_failure_allowed(operation) {
            return self.reject(request_id, trace, AdmissionError::JournalFailed.into());
        }
        if queue_deadline.check(self.clock.monotonic()).is_err() {
            return self.reject(request_id, trace, AdmissionError::QueueTimeout.into());
        }
        let started = trace.start(&mut self.recorder.borrow_mut(), self.clock.read());
        let mut trace = match started {
            Ok(trace) => trace,
            Err(trace) => {
                return self.reject(request_id, *trace, AdmissionError::JournalFailed.into());
            }
        };
        let base = trace.context().clone();
        let next_ref = matches!(operation.command().audience, Audience::Model(_))
            .then(|| self.with_refs(session, |refs| refs.next_number().get()));
        let deadline = execution_timeout_ms.map(|ms| Deadline::new(self.clock.monotonic(), ms));
        let mut pending = None;
        let registered = Registered::new(
            self,
            session,
            Acting::new(
                deadline,
                collects_downloads(operation, command),
                Some(operation),
            ),
        );
        let acting = Rc::clone(&registered.acting);
        let executed = self
            .within_acting(
                &acting,
                self.execute(
                    (session, vault_session),
                    operation,
                    command,
                    &mut trace,
                    deadline.as_ref(),
                    &mut pending,
                ),
            )
            .await;
        let started = acting.started();
        let windows = acting.windows.take();
        self.close_download_windows(windows);
        let dismissed = acting.dismissed.take();
        self.close_abandoned_temporary_tabs().await;
        let mut unhealthy = None;
        let outcome = match executed {
            None
            | Some(Err(
                RequestFailure::Deadline | RequestFailure::Engine(EngineFailure::DeadlineExpired),
            )) => {
                self.record_driver_failure(
                    &base,
                    operation,
                    DiagnosticStage::Deadline,
                    SanitizedCause::DeadlineExpired,
                );
                Err(deadline_failure(operation, started))
            }
            Some(Ok(result)) => Ok(result),
            Some(Err(mut failure)) => {
                if suspected_crash(&failure) && trace.browser_admitted() {
                    unhealthy = self.confirm_suspect(&base, operation, &failure).await;
                    if let (Some(_), RequestFailure::Input(refusal)) = (&unhealthy, &failure) {
                        failure = refusal.clone().in_a_crashed_browser().into();
                    }
                } else if let RequestFailure::Engine(EngineFailure::Driver {
                    stage, cause, ..
                }) = &failure
                {
                    self.record_driver_failure(&base, operation, *stage, *cause);
                } else if matches!(
                    failure,
                    RequestFailure::Input(InputRefusal::Obstructed(_))
                        | RequestFailure::Engine(EngineFailure::Covered(_))
                ) {
                    self.record_driver_failure(
                        &base,
                        operation,
                        DiagnosticStage::TargetValidation,
                        SanitizedCause::InvalidTarget,
                    );
                } else if failure == RequestFailure::Observation(ObservationRefusal::NotObservable)
                {
                    self.record_driver_failure(
                        &base,
                        operation,
                        DiagnosticStage::SnapshotCapture,
                        SanitizedCause::EnginePageFailure,
                    );
                }
                Err(unexpected_failure(operation, failure, started))
            }
        };
        let named = if matches!(&outcome, Err(failure) if failure.code() == ErrorCode::WaitTimeout)
            && unhealthy.is_none()
            && has_tab(operation)
            && trace.browser_admitted()
        {
            self.name_blocking_modal(session).await
        } else {
            None
        };
        let mut outcome = match (outcome, named) {
            (Err(failure), Some(notice)) => Err(failure.noted(vec![notice])),
            (outcome, _) => outcome,
        };
        drop(registered);
        drop(acting);
        outcome = match outcome {
            Ok(result) if !dismissed.is_empty() => {
                let mut shown = Object::new();
                shown.insert(
                    "dialogs_dismissed",
                    Value::Array(dismissed.into_iter().map(Value::Object).collect()),
                );
                for (key, value) in result.iter() {
                    shown.insert(key.clone(), value.clone());
                }
                Ok(shown)
            }
            Err(failure) if !dismissed.is_empty() => Err(failure.noted(
                dismissed
                    .iter()
                    .map(|dialog| unanswered_dialog_notice(dialog).to_string_lossy())
                    .collect(),
            )),
            outcome => outcome,
        };
        let mut late = Vec::new();
        if let Ok(result) = &mut outcome {
            late = self.deliver_downloads(session);
            if !late.is_empty() {
                result.insert(LATE_DOWNLOADS_KEY, late_downloads_value(&late));
            }
        }
        if command.uses_browser() && unhealthy.is_none() && !self.recorder.borrow().is_latched() {
            let running = if let Browser::Running { engine, .. } = self.lifecycle.borrow().browser()
            {
                Some(engine.clone())
            } else {
                None
            };
            if let Some(link) = running {
                self.record_page_loads(session, &base, &link, deadline.as_ref())
                    .await;
            }
        }
        let warnings = self.drain_warnings(session);
        let (flags, late_after) = match &outcome {
            Ok(result) => (result_flags(result), late_download_actions(result)),
            Err(_) => (Vec::new(), Vec::new()),
        };
        let mut concluded = conclude(request_id, outcome, &warnings, &self.secrets.borrow())?;
        let capture_candidate = pending
            .as_ref()
            .filter(|_| self.capture.borrow().operation() == Some(operation))
            .and_then(|prepared| prepared.snapshot_capture_bytes(&self.tabs.borrow()));
        let published = pending
            .filter(|_| concluded.failure.is_none())
            .map(|prepared| self.publish(prepared));
        if let Some(Err(failure)) = published {
            if suspected_crash(&failure) && unhealthy.is_none() && trace.browser_admitted() {
                unhealthy = self.confirm_suspect(&base, operation, &failure).await;
            }
            concluded = conclude(request_id, Err(failure), &warnings, &self.secrets.borrow())?;
        }
        if concluded.failure.is_some() {
            self.undeliver_downloads(session, late);
            self.capture_failure(
                session,
                operation,
                command,
                capture_candidate,
                deadline.as_ref(),
                trace.browser_admitted(),
            )
            .await;
        }
        if concluded.bounded {
            trace.output_limit_exceeded(&mut self.recorder.borrow_mut(), self.clock.wall());
            self.requeue_warnings(session, warnings);
        }
        if command.uses_browser()
            || matches!(
                command,
                Command::LabOpen { .. } | Command::TabTakeBack { .. }
            )
        {
            self.claims
                .borrow_mut()
                .remember_saved(session, &concluded.sealed.terminal.outcome);
        }
        let warning_codes = concluded
            .sealed
            .terminal
            .warnings
            .iter()
            .filter_map(|warning| warning.code.text().to_utf8())
            .collect();
        let tab = self.usage_tab(session, operation, command);
        let minted = next_ref.map_or(0..0, |first| {
            first..self.with_refs(session, |refs| refs.next_number().get())
        });
        trace.note_usage(Noted {
            site: self.usage_site(session, tab.as_deref()),
            tab,
            reference: requested_ref(command),
            minted,
            warning_codes,
            flags: if concluded.failure.is_none() {
                flags
            } else {
                Vec::new()
            },
            late_after: if concluded.failure.is_none() {
                late_after
            } else {
                Vec::new()
            },
        });
        let eligible_for_security_warning =
            command.uses_browser() && trace.browser_admitted() && !concluded.bounded;
        let failed_code = concluded.failure.as_ref().map(RequestFailure::code);
        let debug = trace.finish(
            &mut self.recorder.borrow_mut(),
            &mut self.usage.borrow_mut(),
            self.clock.read(),
            failed_code,
        );
        if let Some(generation) = unhealthy {
            let effects =
                self.mark_unhealthy(generation, failed_code.unwrap_or(ErrorCode::BrowserCrashed));
            self.apply(effects, Some(&base)).await;
            self.restart_now(&base, operation).await;
        }
        Some(Recorded {
            terminal: concluded.sealed.terminal,
            frame: concluded.sealed.frame,
            debug,
            eligible_for_security_warning,
        })
    }

    pub fn deliver(&self, session: SessionId, recorded: &Recorded, debug: bool) -> Delivery<'_> {
        let mut terminal = recorded.terminal.clone();
        let mut frame = recorded.frame.clone();
        if let Some(trace) = recorded.debug.as_ref().filter(|_| debug) {
            let mut traced = terminal.clone();
            traced.debug = Some(trace.clone());
            if let Ok(encoded) = encode_frame(&traced.to_object()) {
                terminal = traced;
                frame = encoded;
            }
        }
        let unclaimed = |frame| Delivery { frame, claim: None };
        if !recorded.eligible_for_security_warning {
            return unclaimed(frame);
        }
        let claimed = self.security.borrow_mut().claim(session, self.clock.wall());
        let Some((token, warning)) = claimed else {
            return unclaimed(frame);
        };
        let claim = SecurityClaim {
            broker: self,
            session,
            token: Some(token),
        };
        terminal.warnings.push(warning);
        match encode_frame(&terminal.to_object()) {
            Ok(frame) => Delivery {
                frame,
                claim: Some(claim),
            },
            Err(_) => unclaimed(frame),
        }
    }

    async fn execute(
        self: &Rc<Self>,
        (session, vault_session): (SessionId, Option<&SessionValue>),
        operation: Operation,
        command: &Command,
        trace: &mut Trace<Running>,
        deadline: Option<&Deadline>,
        pending: &mut Option<Pending>,
    ) -> Result<Object, RequestFailure> {
        if operation
            .command()
            .session()
            .is_some_and(|session_cmd| session_cmd.input_lane == InputLane::Required)
        {
            self.web_reader.borrow_mut().forget(session);
        }
        if let Command::LabOpen { url, engine } = command {
            return self.lab_open(session, url, *engine, deadline).await;
        }
        let requested = requested_tab(command);
        if self.lab.aims_at(session, operation, requested.as_deref()) {
            return self
                .lab
                .on_tab(session, operation, command, requested.as_deref(), deadline)
                .await;
        }
        if command.uses_browser() {
            let browsed = self
                .browse(
                    (session, vault_session),
                    operation,
                    command,
                    trace,
                    deadline,
                    pending,
                )
                .await?;
            return Ok(match command {
                Command::TabList => self.lab.listed(session, browsed),
                Command::TabNew { .. } | Command::TabSelect { .. } => {
                    self.lab.left_for_a_signed_in_tab(session);
                    browsed
                }
                Command::PageGetUrl { .. }
                | Command::PageGetTitle { .. }
                | Command::PageSnapshot { .. }
                | Command::PageRead { .. }
                | Command::PageData { .. }
                | Command::PageSave { .. }
                | Command::PageOpen { .. }
                | Command::PageReload { .. }
                | Command::PageTraverse { .. }
                | Command::PageFind { .. }
                | Command::PageInspect { .. }
                | Command::PageWaitUrl { .. }
                | Command::PageWaitText { .. }
                | Command::PageWaitIdle { .. }
                | Command::PageWaitRef { .. }
                | Command::PageWaitDownload
                | Command::TabClose { .. }
                | Command::TabHandoff { .. }
                | Command::TabTakeBack { .. }
                | Command::LabOpen { .. }
                | Command::PageInput { .. }
                | Command::PageNamedInput { .. }
                | Command::PageFillSecret { .. }
                | Command::PageCaptureSecret { .. }
                | Command::PageCaptureReveal { .. }
                | Command::PageCaptureEnd { .. }
                | Command::DialogAnswer { .. }
                | Command::PageImage { .. }
                | Command::WebSearch { .. }
                | Command::WebFetch { .. }
                | Command::RequestStatus { .. }
                | Command::LogsList(_)
                | Command::LogsExport(_)
                | Command::UsageReport(_)
                | Command::DetectionReport { .. }
                | Command::ViewStatus
                | Command::ViewSetup
                | Command::CaptureStart { .. }
                | Command::CaptureStatus
                | Command::CaptureStop
                | Command::CapturePurge
                | Command::SecurityStatus
                | Command::MachineSetup => browsed,
            });
        }
        let now: Wall = self.clock.wall();
        let base = trace.context().clone();
        match command {
            Command::RequestStatus { request_id } => {
                let status = RequestId::new(request_id)
                    .ok()
                    .and_then(|id| self.requests.borrow().status(&(session, id)))
                    .ok_or(OutcomeError::RequestNotFound)?;
                let mut result = Object::new();
                result.insert("request_id", Value::String(request_id.clone()));
                result.insert("status", Value::from(status));
                Ok(result)
            }
            Command::LogsList(selection) => logs::list(
                &mut self.recorder.borrow_mut(),
                session,
                selection,
                now,
                self.lab.installed(),
            ),
            Command::LogsExport(selection) => logs::export(
                &mut self.recorder.borrow_mut(),
                session,
                selection,
                now,
                self.lab.installed(),
            ),
            Command::UsageReport(window) => {
                reports::usage(&mut self.recorder.borrow_mut(), *window, now)
            }
            Command::DetectionReport {
                window,
                by_launch,
                full,
            } => reports::detection(
                &mut self.recorder.borrow_mut(),
                trace,
                &DetectionRequest {
                    window: *window,
                    by_launch: *by_launch,
                    full: *full,
                    breakers: &self.pacing.borrow().cooldowns(now),
                },
                now,
            ),
            Command::ViewStatus => Ok(self.handoffs.view_status()),
            Command::MachineSetup => {
                self.refused_machine_relaunched().await;
                let applies = self.lifecycle.borrow().takes_identity();
                let report = self.machine.report(applies).await?;
                if applies {
                    let generation = self.lifecycle.borrow().generation();
                    self.machine.record_reports(self, None, generation, false);
                    self.refused_machine_relaunched().await;
                    let cleared = self.lifecycle.borrow_mut().identity_applied();
                    self.apply(cleared, Some(&base)).await;
                }
                Ok(result_with("report", text(report)))
            }
            Command::TabTakeBack { tab } => {
                self.take_back(session, tab.as_ref(), &base, deadline).await
            }
            Command::ViewSetup => Err(RequestFailure::NotImplemented(Operation::ViewSetup)),
            Command::CaptureStart {
                operation,
                duration_ms,
                next_failure,
            } => {
                let has_storage = self.stores.borrow().has_capture_storage();
                let changes = self.capture.borrow_mut().start(&Start {
                    operation,
                    duration_ms,
                    next_failure: *next_failure,
                    now: self.clock.monotonic(),
                    has_storage,
                })?;
                for change in changes {
                    self.record_capture(change, None);
                }
                Ok(result_with("warning", text(CAPTURE_WARNING)))
            }
            Command::CaptureStop => {
                let stopped = self.capture.borrow_mut().stop();
                if let Some(change) = stopped {
                    self.record_capture(change, None);
                }
                Ok(result_with("active", Value::Bool(false)))
            }
            Command::CapturePurge => {
                let stopped = self.capture.borrow_mut().stop();
                if let Some(change) = stopped {
                    self.record_capture(change, None);
                }
                let removed = self.stores.borrow_mut().purge_captures()?;
                self.record_capture(
                    Change {
                        operation: Operation::DiagnosticsCapturePurge,
                        phase: CapturePhase::Purged,
                    },
                    None,
                );
                Ok(result_with(
                    "purged",
                    Value::Integer(Integer::from(u64::try_from(removed).unwrap_or(u64::MAX))),
                ))
            }
            Command::CaptureStatus => {
                self.expire_capture();
                let operation = self.capture.borrow().operation();
                let mut result = Object::new();
                result.insert("active", Value::Bool(operation.is_some()));
                result.insert(
                    "operation",
                    operation.map_or(Value::Null, |operation| text(operation.name())),
                );
                Ok(result)
            }
            Command::SecurityStatus => Ok(self.security.borrow_mut().status(now)),
            Command::PageWaitDownload => self.wait_download(session).await,
            Command::PageInput { .. }
            | Command::PageNamedInput { .. }
            | Command::PageFillSecret { .. }
            | Command::PageCaptureSecret { .. }
            | Command::PageCaptureReveal { .. }
            | Command::PageCaptureEnd { .. }
            | Command::DialogAnswer { .. }
            | Command::PageImage { .. }
            | Command::PageGetUrl { .. }
            | Command::PageGetTitle { .. }
            | Command::PageSnapshot { .. }
            | Command::PageRead { .. }
            | Command::PageData { .. }
            | Command::PageSave { .. }
            | Command::PageOpen { .. }
            | Command::PageReload { .. }
            | Command::PageTraverse { .. }
            | Command::PageFind { .. }
            | Command::PageInspect { .. }
            | Command::PageWaitUrl { .. }
            | Command::PageWaitText { .. }
            | Command::PageWaitIdle { .. }
            | Command::PageWaitRef { .. }
            | Command::TabList
            | Command::TabNew { .. }
            | Command::TabSelect { .. }
            | Command::TabClose { .. }
            | Command::TabHandoff { .. }
            | Command::LabOpen { .. }
            | Command::WebSearch { .. }
            | Command::WebFetch { .. } => Err(EngineFailure::Unexpected.into()),
        }
    }

    fn note_tab_action(&self, session: SessionId, command: &Command) {
        let Some(operation) = self.acting(session).and_then(|acting| acting.operation) else {
            return;
        };
        let spec = operation.command();
        if spec.kind != CommandKind::Action || !spec.accepts(CommonOption::Tab) {
            return;
        }
        let tab = requested_tab(command)
            .as_deref()
            .and_then(TabId::parse)
            .or_else(|| self.tabs.borrow().current_tab(session));
        if let Some(tab) = tab {
            self.claims
                .borrow_mut()
                .acted(session, tab, spec.path.join(" "));
        }
    }

    fn blind_tab(&self, session: SessionId, command: &Command) -> Option<TabId> {
        let tabs = self.tabs.borrow();
        let tab = match requested_tab(command) {
            Some(requested) => {
                TabId::parse(&requested).filter(|&tab| tabs.owner_of(tab) == Some(session))?
            }
            None => tabs.current_tab(session)?,
        };
        self.secrets.borrow().is_blind(tab).then_some(tab)
    }

    async fn browse(
        self: &Rc<Self>,
        (session, vault_session): (SessionId, Option<&SessionValue>),
        operation: Operation,
        command: &Command,
        trace: &mut Trace<Running>,
        deadline: Option<&Deadline>,
        pending: &mut Option<Pending>,
    ) -> Result<Object, RequestFailure> {
        let (link, _in_use) = self.use_browser().await?;
        trace.admit_browser();
        self.machine.deliver_notices(session, &self.warnings);
        let requested = requested_tab_ref(command);
        let target_tab = self.handoff_target_tab(session, operation, requested);
        self.check_handed_over(session, operation, requested)?;
        self.note_tab_action(session, command);
        if !matches!(command, Command::DialogAnswer { .. }) {
            let dismissed = self.dismiss_open_dialogs(session, &link).await;
            if let Some(acting) = self.acting(session) {
                acting.dismissed.borrow_mut().extend(dismissed);
            }
        }
        if let Some(tab) = target_tab {
            self.check_after_handoff(session, tab, operation, ref_without_point(command))?;
        }
        let base = &trace.context().clone();
        let acting = self.acting(session);
        let at = At {
            session,
            generation: self.lifecycle.borrow().generation(),
            link: &link,
            acting: acting.as_deref(),
            vault_session: vault_session.map(SessionValue::as_str),
        };
        let engine_tab = |tab: TabId| betake_adapter_protocol::TabId::new(tab.to_string());
        let policy = blind_policy(command);
        let blind = match policy {
            BlindPolicy::Allow => None,
            BlindPolicy::Discover | BlindPolicy::Act(_) | BlindPolicy::Refuse(_) => {
                self.blind_tab(session, command)
            }
        };
        if let Some(tab) = blind {
            return match policy {
                BlindPolicy::Discover => self.blind_discovery(at, tab).await,
                BlindPolicy::Act(act) => self.blind_action(at, tab, act).await,
                BlindPolicy::Allow => Err(BlindRefusal::BlindTab.into()),
                BlindPolicy::Refuse(refusal) => Err(refusal.into()),
            };
        }
        let result = match command {
            Command::PageGetUrl { tab } => {
                let tab = self
                    .resolve(session, tab.as_ref(), TabLoad::Restored, &link, deadline)
                    .await?;
                let url = call(
                    &link,
                    ops::GetUrl {
                        tab_id: engine_tab(tab.id),
                    },
                    deadline,
                )
                .await?;
                Ok(result_with("url", text(url)))
            }
            Command::PageGetTitle { tab } => {
                let tab = self
                    .resolve(session, tab.as_ref(), TabLoad::Restored, &link, deadline)
                    .await?;
                let title = call(
                    &link,
                    ops::GetTitle {
                        tab_id: engine_tab(tab.id),
                    },
                    deadline,
                )
                .await?;
                Ok(result_with("title", text(title)))
            }
            Command::PageOpen { tab, url } => {
                self.open_page(session, tab.as_ref(), url, &link, deadline, Some(base))
                    .await
            }
            Command::PageReload { tab } => {
                self.revisit_page(session, tab.as_ref(), None, &link, deadline, Some(base))
                    .await
            }
            Command::PageTraverse { tab, direction } => {
                self.revisit_page(
                    session,
                    tab.as_ref(),
                    Some(*direction),
                    &link,
                    deadline,
                    Some(base),
                )
                .await
            }
            Command::PageSnapshot {
                tab,
                scope,
                interactive,
                full,
            } => {
                let ask = SnapshotAsk {
                    tab: tab.as_ref(),
                    scope: scope.as_ref(),
                    interactive: *interactive,
                    full: *full,
                };
                self.page_snapshot(at, ask, trace, pending).await
            }
            Command::PageRead { tab, scope, full } => {
                let ask = ReadAsk {
                    tab: tab.as_ref(),
                    scope: scope.as_ref(),
                    full: *full,
                };
                self.page_read(at, ask, trace).await
            }
            Command::PageData {
                tab,
                source,
                find,
                path,
                full,
            } => {
                let ask = DataAsk {
                    tab: tab.as_ref(),
                    source: source.as_deref(),
                    find: find.as_deref(),
                    path: path.as_deref(),
                    full: *full,
                };
                self.page_data(at, ask, trace).await
            }
            Command::PageSave { tab, reference } => {
                self.page_save(at, tab.as_ref(), reference.as_ref()).await
            }
            Command::PageFind {
                tab,
                lookup,
                extent,
                with_url,
            } => {
                let ask = FindAsk {
                    tab: tab.as_ref(),
                    lookup,
                    extent: *extent,
                    with_url: *with_url,
                };
                self.page_find(at, ask, trace, pending).await
            }
            Command::PageInspect {
                tab,
                reference,
                inspection,
                full,
            } => {
                let ask = InspectAsk {
                    tab: tab.as_ref(),
                    reference,
                    inspection,
                    full: *full,
                };
                self.page_inspect(at, ask, trace).await
            }
            Command::PageWaitUrl {
                tab,
                url_glob,
                timeout_ms,
            } => {
                let wait = Wait::Url {
                    glob: url_glob,
                    timeout_ms: *timeout_ms,
                };
                self.page_wait(at, tab.as_ref(), wait).await
            }
            Command::PageWaitText {
                tab,
                text,
                timeout_ms,
            } => {
                let wait = Wait::Text {
                    text,
                    timeout_ms: *timeout_ms,
                };
                self.page_wait(at, tab.as_ref(), wait).await
            }
            Command::PageWaitIdle { tab } => self.page_wait(at, tab.as_ref(), Wait::Idle).await,
            Command::PageWaitRef {
                tab,
                reference,
                state,
                timeout_ms,
            } => {
                let wait = Wait::Ref {
                    reference,
                    state: *state,
                    timeout_ms: *timeout_ms,
                };
                self.page_wait(at, tab.as_ref(), wait).await
            }
            Command::TabList => self.list_tabs(session, &link, deadline).await,
            Command::TabNew { private, url } => {
                let kind = if *private {
                    TabKind::Private
                } else {
                    TabKind::SignedIn
                };
                if let Some(url) = url {
                    return self
                        .open_tab_at(session, kind, url, &link, deadline, Some(base))
                        .await;
                }
                let tab = self.create_tab(session, kind, &link, deadline).await?;
                self.record_ownership(
                    betake_journal::OwnershipKind::TabOpened,
                    session,
                    Some(base),
                );
                let mut result = Object::new();
                result.insert("tab_id", text(tab.id.to_string()));
                result.insert("url", text(tab.page.url));
                result.insert("title", text(tab.page.title));
                Ok(result)
            }
            Command::TabSelect { tab } => {
                let tab = self
                    .resolve(session, Some(tab), TabLoad::Deferred, &link, deadline)
                    .await?;
                Ok(self.select_tab(session, tab.id, Some(base)))
            }
            Command::TabClose { tab } => {
                let tab = self
                    .resolve(session, Some(tab), TabLoad::Deferred, &link, deadline)
                    .await?;
                self.close_tab(session, tab.id, &link, Some(base)).await
            }
            Command::TabHandoff {
                tab,
                reason,
                timeout_ms,
            } => {
                let tab = self
                    .resolve(session, tab.as_ref(), TabLoad::Restored, &link, deadline)
                    .await?;
                let reason = reason
                    .to_utf8()
                    .unwrap_or_else(|| String::from_utf16_lossy(reason.units()));
                let timeout_ms = timeout_ms
                    .as_i64()
                    .and_then(|value| u64::try_from(value).ok())
                    .unwrap_or(3_600_000);
                self.hand_off(
                    session,
                    tab.id,
                    crate::handoff::HandoffRequest {
                        reason: &reason,
                        timeout_ms,
                    },
                    &link,
                    base,
                    deadline,
                )
                .await
            }
            Command::PageInput { tab, input } => {
                self.page_input(session, tab.as_ref(), input, &link).await
            }
            Command::PageNamedInput { tab, named } => {
                self.page_named_input(at, tab.as_ref(), named).await
            }
            Command::PageFillSecret { tab, sign_in } => {
                self.page_fill_secret(at, tab.as_ref(), sign_in).await
            }
            Command::PageCaptureSecret { tab, capture } => {
                self.page_capture_secret(at, tab.as_ref(), capture).await
            }
            Command::PageCaptureReveal { tab, reveal } => {
                self.page_capture_reveal(at, tab.as_ref(), reveal).await
            }
            Command::PageCaptureEnd { tab } => self.page_capture_end(at, tab.as_ref()).await,
            Command::DialogAnswer { tab, answer } => {
                self.answer_dialog(session, tab.as_ref(), answer, &link)
                    .await
            }
            Command::PageImage { tab, imaging } => {
                self.page_image(session, tab.as_ref(), imaging, &link).await
            }
            Command::WebSearch {
                query,
                limit,
                private,
            } => {
                let ask = SearchAsk {
                    query,
                    limit: *limit,
                    private: *private,
                };
                self.web_search(session, ask, &link, deadline, base).await
            }
            Command::WebFetch {
                urls,
                from_byte,
                full,
                find,
                private,
            } => {
                let ask = FetchAsk {
                    urls: urls.clone(),
                    from_byte: *from_byte,
                    full: *full,
                    find: find.clone(),
                    private: *private,
                };
                self.web_fetch(session, &ask, &link, deadline, base).await
            }
            Command::PageWaitDownload
            | Command::RequestStatus { .. }
            | Command::LogsList(_)
            | Command::LogsExport(_)
            | Command::UsageReport(_)
            | Command::DetectionReport { .. }
            | Command::ViewStatus
            | Command::ViewSetup
            | Command::CaptureStart { .. }
            | Command::CaptureStop
            | Command::CaptureStatus
            | Command::CapturePurge
            | Command::SecurityStatus
            | Command::TabTakeBack { .. }
            | Command::LabOpen { .. }
            | Command::MachineSetup => Err(EngineFailure::Unexpected.into()),
        }?;
        if let Some(tab) = target_tab {
            let partial_view = matches!(
                command,
                Command::PageSnapshot { scope: Some(_), .. }
                    | Command::PageRead { scope: Some(_), .. }
                    | Command::PageImage {
                        imaging: Imaging::Look {
                            reference: Some(_),
                            ..
                        } | Imaging::Look {
                            region: Some(_),
                            ..
                        },
                        ..
                    }
            );
            self.note_page_seen(session, tab, operation, partial_view);
        }
        Ok(result)
    }
}

#[cfg(test)]
pub mod tests {
    use std::future::Future;
    use std::path::PathBuf;
    use std::rc::Rc;

    use betake_core::{Command, Deadline, ErrorCode, SessionId};
    use betake_protocol::{
        ClockCommand, JsonString, MAX_FRAME_BYTES, Message, Microseconds, Minor, Object, Outcome,
        RequestId, Status, TerminalResult, Value, encode_frame, ensure_operation_available,
    };
    use betake_registry::Operation;
    use tokio::runtime::Builder;
    use tokio::task::LocalSet;

    use betake_core::Span;

    use betake_core::SupervisionPolicy;

    use super::{Admitted, Broker, BrowserSetup, MAX_REQUESTS_IN_FLIGHT, Submitted};
    use crate::clock::Clock;
    use crate::failure::wire_code;
    use crate::identity::random_uuid;
    use crate::race::{First, first};
    use crate::recorder::Recorder;
    use crate::requests::Recorded;
    use crate::security::{self, Security};
    use crate::usage::ClientUsage;
    use crate::workspace;

    pub fn on_broker<Done: Future<Output = ()>>(
        name: &str,
        test: impl FnOnce(Rc<Broker>, PathBuf) -> Done,
    ) {
        on_broker_with(name, Clock::system(), test);
    }

    fn on_broker_with<Done: Future<Output = ()>>(
        name: &str,
        clock: Clock,
        test: impl FnOnce(Rc<Broker>, PathBuf) -> Done,
    ) {
        let directory =
            std::env::temp_dir().join(format!("betake-broker-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("scratch directory");
        let recorder = Recorder::open(
            &directory.join("journal"),
            random_uuid().expect("uuid"),
            clock.wall(),
        )
        .expect("journal");
        let broker = Rc::new(Broker::new(
            clock,
            recorder,
            Vec::new(),
            without_browser(&directory),
        ));
        let runtime = Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .expect("runtime");
        LocalSet::new().block_on(&runtime, async {
            broker.start_housekeeping();
            test(Rc::clone(&broker), directory.clone()).await;
        });
        drop(broker);
        std::fs::remove_dir_all(&directory).expect("cleanup");
    }

    pub fn without_browser(directory: &std::path::Path) -> BrowserSetup {
        BrowserSetup {
            launcher: None,
            stores: super::ArtifactStores::default(),
            security: Security::new(directory, None),
            policy: SupervisionPolicy::default(),
            start_browser: false,
            classifier: Rc::new(betake_classifier::PageClassifier::load().expect("classifier")),
            account_sites: Vec::new(),
            handoff_view: super::HandoffViewSetup::NotSetUp,
            machine_setup: None,
            search_engines: Vec::new(),
            harness_control: false,
            lab: crate::lab::LabSettings::signed_in_only(),
            vault: crate::credentials::VaultSettings::absent(),
        }
    }

    pub fn request_id(text: &str) -> RequestId {
        RequestId::new(&JsonString::from(text)).expect("request id")
    }

    pub async fn terminal(broker: &Rc<Broker>, id: &RequestId, admitted: Admitted) -> Rc<Recorded> {
        let slot = broker.request_slot().await.expect("slot");
        let Submitted { mut progress, .. } = broker
            .submit(
                SessionId::DEFAULT,
                id,
                admitted,
                ClientUsage::default(),
                None,
                slot,
            )
            .expect("submitted");
        let progress = progress
            .wait_for(|progress| progress.terminal().is_some())
            .await
            .expect("a terminal result");
        progress.terminal().cloned().expect("terminal")
    }

    fn view_status(broker: &Broker) -> Admitted {
        Admitted::Ready {
            operation: Operation::ViewStatus,
            command: Command::ViewStatus,
            queue_deadline: Deadline::new(broker.clock.monotonic(), 60_000),
            execution_timeout_ms: None,
        }
    }

    #[test]
    fn a_request_past_the_in_flight_limit_waits_for_a_slot() {
        on_broker("request-limit", |broker, _| async move {
            let turns = broker.turns.borrow_mut().of(SessionId::DEFAULT);
            let turn = turns.acquire_owned().await.expect("turn");
            let mut queued = Vec::new();
            for index in 0..MAX_REQUESTS_IN_FLIGHT {
                let slot = broker.request_slot().await.expect("slot");
                let id = request_id(&format!("queued-{index}"));
                queued.push(
                    broker
                        .submit(
                            SessionId::DEFAULT,
                            &id,
                            view_status(&broker),
                            ClientUsage::default(),
                            None,
                            slot,
                        )
                        .expect("submitted")
                        .progress,
                );
            }
            let soon = broker
                .clock
                .monotonic()
                .saturating_add(Span::from_millis(200));
            let early = first(broker.request_slot(), broker.clock.sleep_until(soon)).await;
            assert!(matches!(early, First::Right(())));
            drop(turn);
            let patience = broker.clock.monotonic().saturating_add(Span::from_secs(10));
            let late = first(broker.request_slot(), broker.clock.sleep_until(patience)).await;
            assert!(matches!(late, First::Left(Some(_))));
        });
    }

    #[test]
    fn a_request_holding_its_turn_executes_only_once_accepted_is_written() {
        on_broker("accepted-first", |broker, _| async move {
            let admitted = view_status(&broker);
            let slot = broker.request_slot().await.expect("slot");
            let Submitted {
                mut progress,
                written,
            } = broker
                .submit(
                    SessionId::DEFAULT,
                    &request_id("accepted-first"),
                    admitted,
                    ClientUsage::default(),
                    None,
                    slot,
                )
                .expect("submitted");
            progress
                .wait_for(|progress| !progress.is_queued())
                .await
                .expect("started");
            let soon = broker
                .clock
                .monotonic()
                .saturating_add(Span::from_millis(200));
            assert!(matches!(
                first(
                    progress.wait_for(|progress| progress.terminal().is_some()),
                    broker.clock.sleep_until(soon)
                )
                .await,
                First::Right(())
            ));
            written.expect("the submitter writes accepted").confirm();
            progress
                .wait_for(|progress| progress.terminal().is_some())
                .await
                .expect("a terminal result");
        });
    }

    #[test]
    fn a_stop_before_housekeeping_first_runs_still_ends_it() {
        on_broker("immediate-stop", |broker, _| async move {
            let patience = broker.clock.monotonic().saturating_add(Span::from_secs(5));
            let stopped = first(broker.stop(), broker.clock.sleep_until(patience)).await;
            assert_eq!(First::Left(()), stopped);
        });
    }

    #[test]
    fn an_error_too_large_for_a_frame_is_recorded_as_output_too_large() {
        on_broker("oversized-error", |broker, _| async move {
            let emoji = "\u{1F600}".encode_utf16().collect::<Vec<u16>>();
            let operation = JsonString::from_units(emoji.repeat(MAX_FRAME_BYTES / 12 + 1));
            let refusal = ensure_operation_available(&operation, &Minor::new(0), |_| None)
                .expect_err("unknown operation");
            let id = request_id("oversized");
            let recorded = terminal(&broker, &id, Admitted::Unknown(refusal)).await;
            let Outcome::Failed(failure) = &recorded.terminal.outcome else {
                panic!("a failed result");
            };
            assert_eq!(wire_code(ErrorCode::OutputTooLarge), failure.code);
            assert!(recorded.frame.len() < 1024);
            assert_eq!(
                Some(Status::Failed),
                broker.requests.borrow().status(&(SessionId::DEFAULT, id))
            );
        });
    }

    fn browser_result(id: &str, result: Object, eligible: bool) -> Recorded {
        let terminal = TerminalResult::new(request_id(id), Outcome::Succeeded(result));
        Recorded {
            frame: encode_frame(&terminal.to_object()).expect("a frame"),
            terminal,
            debug: None,
            eligible_for_security_warning: eligible,
        }
    }

    fn carries_warning(frame: &[u8]) -> bool {
        String::from_utf8_lossy(frame).contains("security_update_pending")
    }

    #[test]
    fn a_security_warning_rides_on_a_written_browser_result_that_has_room_for_it() {
        on_broker_with(
            "security-delivery",
            Clock::controllable(),
            |broker, directory| async move {
                *broker.security.borrow_mut() = security::tests::behind(&directory);
                let wall_us =
                    Microseconds::new(security::tests::WARNS_AT.as_micros().unsigned_abs())
                        .expect("a wall time");
                broker
                    .clock
                    .controls()
                    .expect("a controllable clock")
                    .answer(ClockCommand::SetWall { wall_us })
                    .await;
                let session = SessionId::DEFAULT;
                let small = browser_result("small", Object::new(), true);
                let maintenance = browser_result("maintenance", Object::new(), false);
                assert!(!carries_warning(
                    &broker.deliver(session, &maintenance, false).frame
                ));
                let mut full = Object::new();
                full.insert(
                    "text",
                    Value::String(JsonString::from("x".repeat(MAX_FRAME_BYTES - 200))),
                );
                let full = browser_result("full", full, true);
                let crowded = broker.deliver(session, &full, false);
                assert!(crowded.claim.is_none());
                assert!(!carries_warning(&crowded.frame));
                let unwritten = broker.deliver(session, &small, false);
                assert!(carries_warning(&unwritten.frame));
                drop(unwritten);
                let written = broker.deliver(session, &small, false);
                assert!(carries_warning(&written.frame));
                written.claim.expect("a claim").delivered();
                assert!(!carries_warning(
                    &broker.deliver(session, &small, false).frame
                ));
            },
        );
    }

    #[test]
    fn warnings_on_a_result_too_large_for_a_frame_wait_for_the_next_one_in_order() {
        on_broker("requeued", |broker, _| async move {
            let warning = |code: &str| {
                workspace::warning(code, format!("{code} happened"), Vec::new()).expect("warning")
            };
            let mut huge = Object::new();
            huge.insert(
                "text",
                Value::String(JsonString::from("x".repeat(MAX_FRAME_BYTES))),
            );
            let warnings = vec![warning("browser_restarted"), warning("tabs_reclaimed")];
            let concluded = super::conclude(
                &request_id("huge"),
                Ok(huge),
                &warnings,
                &crate::credentials::Secrets::default(),
            )
            .expect("concluded");
            assert!(concluded.bounded);
            assert!(concluded.sealed.terminal.warnings.is_empty());
            broker.queue_warning(SessionId::DEFAULT, warning("popup_closed_tab_limit"));
            broker.requeue_warnings(SessionId::DEFAULT, warnings);
            let codes: Vec<String> = broker
                .drain_warnings(SessionId::DEFAULT)
                .iter()
                .filter_map(|warning| warning.code.text().to_utf8())
                .collect();
            assert_eq!(
                vec![
                    "browser_restarted",
                    "tabs_reclaimed",
                    "popup_closed_tab_limit"
                ],
                codes
            );
        });
    }

    #[test]
    fn a_scoped_snapshot_names_the_ref_it_was_given_for_usage() {
        let scoped = Command::PageSnapshot {
            tab: None,
            scope: Some(JsonString::from("@e1")),
            interactive: false,
            full: false,
        };
        let whole = Command::PageSnapshot {
            tab: None,
            scope: None,
            interactive: false,
            full: false,
        };
        assert_eq!(
            (Some("@e1".to_owned()), None),
            (super::requested_ref(&scoped), super::requested_ref(&whole))
        );
    }
}
