use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use betake_adapter_protocol::ops;
use betake_core::browser::Lifecycle;
use betake_core::tabs::Tabs;
use betake_core::{
    AdmissionError, BrowserGeneration, Command, Deadline, ErrorCode, NotBuilt, OutcomeError,
    SessionId, Span, SupervisionPolicy, TabId, TabKind, TabLimit, Wall,
};
use betake_journal::{
    Context, DiagnosticStage, Kind, NonNegative, SanitizedCause, Scope, SiteBreaker, Uuid,
};
use betake_protocol::{
    EncodeError, Message, Object, OperationError, Outcome, RequestId, TerminalResult, Value,
    Warning, encode_frame,
};
use betake_registry::{AfterHandoff, Audience, Operation};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, oneshot, watch};

use crate::adapter_client::EngineLink;
use crate::capture::{CAPTURE_WARNING, Capture, Change, Start};
use crate::clock::Clock;
use crate::engine::{Engine, EngineFailure, Launcher, call};
use crate::failure::{EXECUTION_TIMEOUT, RequestFailure};
use crate::identity::random_uuid;
use crate::json::text;
use crate::race::{First, first};
use crate::recorder::Recorder;
use crate::reports::DetectionRequest;
use crate::requests::{Progress, Recorded, RequestRegistry, SESSION_FORGET, SESSION_TABS_RECLAIM};
use crate::security::Security;
use crate::tasks::Tasks;
use crate::trace::{Queued, Running, Trace};
use crate::turns::SessionTurns;
use crate::usage::{ClientUsage, UsageTracker};
use crate::workspace::TabLoad;
use crate::{logs, reports};

pub const MAX_CONNECTIONS: usize = 64;
pub const MAX_REQUESTS_IN_FLIGHT: usize = 256;
const MODAL_EXPLANATION: Span = Span::from_millis(1_500);
const SNAPSHOT_UNBUILT: &str = "operation 'page.snapshot' is unavailable";

const NODE_NOT_SET_UP: &str = "the live view opens only on betake's tailnet node, which is not \
    set up; the person must run betake setup once at a terminal to put the live view on their \
    tailnet";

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

pub struct BrowserSetup {
    pub launcher: Option<Launcher>,
    pub security: Security,
    pub capture_storage: bool,
    pub policy: SupervisionPolicy,
    pub start_browser: bool,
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
    turns: RefCell<SessionTurns>,
    breakers: Vec<SiteBreaker>,
    known: RefCell<Vec<SessionId>>,
    pub engine: Engine,
    pub lifecycle: RefCell<Lifecycle<EngineLink>>,
    pub lifecycle_changes: watch::Sender<u64>,
    pub lifecycle_tasks: Tasks,
    pub released: Notify,
    pub tabs: RefCell<Tabs<EngineFailure>>,
    pub modal_checked: RefCell<HashMap<SessionId, TabId>>,
    pub restart_pending: Cell<bool>,
    pub closes_finished: Notify,
    pub creating: Semaphore,
    pub policy: SupervisionPolicy,
    pub warnings: RefCell<HashMap<SessionId, Vec<Warning>>>,
    capture: RefCell<Capture>,
    security: RefCell<Security>,
    start_browser: bool,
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
    request_id: &'a RequestId,
    operation: Operation,
    command: &'a Command,
    queue_deadline: &'a Deadline,
    execution_timeout_ms: Option<u64>,
}

struct Sealed {
    terminal: TerminalResult,
    frame: Vec<u8>,
}

fn seal(
    request_id: &RequestId,
    outcome: Outcome,
    warnings: &[Warning],
) -> Result<Sealed, EncodeError> {
    let mut terminal = TerminalResult::new(request_id.clone(), outcome);
    terminal.warnings = warnings.to_vec();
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
) -> Option<Concluded> {
    let (wire, failure) = match outcome {
        Ok(result) => (Outcome::Succeeded(result), None),
        Err(failure) => (Outcome::Failed(failure.to_wire()?), Some(failure)),
    };
    match seal(request_id, wire, warnings) {
        Ok(sealed) => Some(Concluded {
            sealed,
            failure,
            bounded: false,
        }),
        Err(EncodeError::FrameTooLarge { .. } | EncodeError::NestingTooDeep { .. }) => {
            let failure = RequestFailure::from(OutcomeError::FrameTooLarge);
            let sealed = seal(request_id, Outcome::Failed(failure.to_wire()?), warnings).ok()?;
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
    matches!(failure, RequestFailure::Engine(_)) && failure.code() == ErrorCode::BrowserCrashed
}

fn has_tab(operation: Operation) -> bool {
    match operation.command().audience {
        Audience::Model(session) => session.after_handoff != AfterHandoff::NoTab,
        Audience::Maintenance => false,
    }
}

fn requested_tab(command: &Command) -> Option<String> {
    match command {
        Command::PageGetUrl { tab }
        | Command::PageGetTitle { tab }
        | Command::PageSnapshot { tab } => {
            tab.as_ref().and_then(betake_protocol::JsonString::to_utf8)
        }
        Command::TabSelect { tab } | Command::TabClose { tab } => tab.to_utf8(),
        Command::RequestStatus { .. }
        | Command::LogsList(_)
        | Command::LogsExport(_)
        | Command::UsageReport(_)
        | Command::DetectionReport { .. }
        | Command::ViewStatus
        | Command::CaptureStart { .. }
        | Command::CaptureStop
        | Command::CaptureStatus
        | Command::SecurityStatus
        | Command::TabList
        | Command::TabNew { .. } => None,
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
        let engine = Engine::new(setup.launcher, clock.clone());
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
            breakers,
            known: RefCell::new(Vec::new()),
            engine,
            lifecycle: RefCell::new(Lifecycle::new(setup.policy)),
            lifecycle_changes: watch::Sender::new(0),
            lifecycle_tasks: Tasks::default(),
            released: Notify::new(),
            tabs: RefCell::new(Tabs::new(TabLimit::WORKSPACE)),
            modal_checked: RefCell::new(HashMap::new()),
            restart_pending: Cell::new(false),
            closes_finished: Notify::new(),
            creating: Semaphore::new(1),
            policy: setup.policy,
            warnings: RefCell::new(HashMap::new()),
            capture: RefCell::new(Capture::new(setup.capture_storage)),
            security: RefCell::new(setup.security),
            start_browser: setup.start_browser,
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

    pub fn enter(&self, session: SessionId) {
        let new = self
            .requests
            .borrow_mut()
            .enter(session, self.clock.monotonic());
        self.note_session(session, new);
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
        let broker = Rc::clone(self);
        self.housekeeping
            .spawn(async move { broker.reap_sessions().await });
        let broker = Rc::clone(self);
        self.housekeeping
            .spawn(async move { broker.supervise().await });
        let broker = Rc::clone(self);
        self.housekeeping
            .spawn(async move { broker.watch_pages().await });
        if self.start_browser {
            let broker = Rc::clone(self);
            self.lifecycle_tasks.spawn(async move {
                let _ = broker.use_browser().await;
            });
        }
    }

    fn drop_session(&self, session: SessionId) {
        self.warnings.borrow_mut().remove(&session);
        self.usage.borrow_mut().forget(session);
        self.modal_checked.borrow_mut().remove(&session);
        if self.requests.borrow().is_busy(session) {
            return;
        }
        self.security.borrow_mut().forget(session);
        self.turns.borrow_mut().forget(session);
        self.known.borrow_mut().retain(|known| *known != session);
        self.requests.borrow_mut().drop_session(session);
    }

    fn tabs_can_be_closed(&self) -> bool {
        !*self.closing.borrow()
            && matches!(
                self.lifecycle.borrow().browser(),
                betake_core::browser::Browser::Running { .. }
            )
    }

    async fn reap_idle_sessions(&self) -> Option<betake_core::Monotonic> {
        let now = self.clock.monotonic();
        let loaded = self.tabs.borrow().loaded_workspaces();
        let mut reaping = self.requests.borrow().reap(now, &loaded);
        let known = self.known.borrow().clone();
        let order = |session: &SessionId| known.iter().position(|known| known == session);
        reaping.forget.sort_by_key(|(session, _)| order(session));
        reaping.reclaim.sort_by_key(order);
        for (session, has_loaded) in reaping.forget {
            if has_loaded && !self.tabs_can_be_closed() {
                continue;
            }
            if !self
                .requests
                .borrow()
                .is_idle_for(session, SESSION_FORGET, self.clock.monotonic())
            {
                continue;
            }
            let turns = self.turns.borrow_mut().of(session);
            let Ok(_turn) = turns.acquire_owned().await else {
                continue;
            };
            if self.forget_tabs(session, has_loaded).await {
                self.drop_session(session);
            }
        }
        for session in reaping.reclaim {
            if !self.tabs_can_be_closed()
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
            broker
                .complete(session, &request_id, admitted, trace, &sender, accepted)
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
        self.connections.drain().await;
        self.requests_running.drain().await;
        self.housekeeping.drain().await;
        self.lifecycle_tasks.drain().await;
        self.shut_down_browser().await;
        self.lifecycle_tasks.drain().await;
        let stopped = self.capture.borrow_mut().stop();
        if let Some(change) = stopped {
            self.record_capture(change);
        }
        self.recorder.borrow_mut().stop(self.clock.wall());
    }

    async fn complete(
        self: &Rc<Self>,
        session: SessionId,
        request_id: &RequestId,
        admitted: Admitted,
        trace: Trace<Queued>,
        progress: &watch::Sender<Progress>,
        accepted: oneshot::Receiver<()>,
    ) {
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
        let concluded = conclude(request_id, Err(failure), &[])?;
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
        })
    }

    fn record_capture(&self, change: Change) {
        let Ok(operation) = betake_journal::Operation::new(change.operation.name()) else {
            return;
        };
        if let Ok(capture) = betake_journal::Capture::new(change.phase, operation, None) {
            self.append(self.system_context(None, None), Kind::Capture(capture));
        }
    }

    fn expire_capture(&self) {
        let expired = self.capture.borrow_mut().expire(self.clock.monotonic());
        if let Some(change) = expired {
            self.record_capture(change);
        }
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

    fn drain_warnings(&self, session: SessionId) -> Vec<Warning> {
        self.warnings
            .borrow_mut()
            .remove(&session)
            .unwrap_or_default()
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

    async fn name_blocking_modal(&self, session: SessionId) {
        let checked = self.modal_checked.borrow().get(&session).copied();
        let Some(tab) = checked else {
            return;
        };
        let link = self.lifecycle.borrow().engine().cloned();
        let Some(link) = link else {
            return;
        };
        let deadline = Deadline::new(
            self.clock.monotonic(),
            MODAL_EXPLANATION.as_micros() / 1_000,
        );
        let inspected = call(
            &link,
            ops::Inertness {
                tab_id: betake_adapter_protocol::TabId::new(tab.to_string()),
                dialogs: Vec::new(),
            },
            Some(&deadline),
        );
        let _ = self.within(Some(&deadline), inspected).await;
    }

    async fn run(self: &Rc<Self>, job: &Job<'_>, trace: Trace<Queued>) -> Option<Recorded> {
        let Job {
            session,
            request_id,
            operation,
            command,
            queue_deadline,
            execution_timeout_ms,
        } = *job;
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
        let deadline = execution_timeout_ms.map(|ms| Deadline::new(self.clock.monotonic(), ms));
        let executed = self
            .within(
                deadline.as_ref(),
                self.execute(session, command, &mut trace, deadline.as_ref()),
            )
            .await;
        let mut unhealthy = None;
        let outcome = match executed {
            None => {
                self.record_driver_failure(
                    &base,
                    operation,
                    DiagnosticStage::Deadline,
                    SanitizedCause::DeadlineExpired,
                );
                Err(RequestFailure::TimedOut(
                    operation
                        .command()
                        .timeout
                        .and_then(|timeout| timeout.expiry_detail)
                        .unwrap_or(EXECUTION_TIMEOUT),
                ))
            }
            Some(Ok(result)) => Ok(result),
            Some(Err(failure)) => {
                if suspected_crash(&failure) {
                    unhealthy = self.confirm_suspect(&base, operation, &failure).await;
                } else if let RequestFailure::Engine(EngineFailure::Driver {
                    stage, cause, ..
                }) = &failure
                {
                    self.record_driver_failure(&base, operation, *stage, *cause);
                }
                Err(failure)
            }
        };
        if matches!(&outcome, Err(failure) if failure.code() == ErrorCode::WaitTimeout)
            && unhealthy.is_none()
            && has_tab(operation)
        {
            self.name_blocking_modal(session).await;
        }
        let warnings = self.drain_warnings(session);
        let warning_codes = warnings
            .iter()
            .filter_map(|warning| warning.code.text().to_utf8())
            .collect();
        trace.note_usage(self.usage_tab(session, operation, command), warning_codes);
        let concluded = conclude(request_id, outcome, &warnings)?;
        if concluded.bounded {
            trace.output_limit_exceeded(&mut self.recorder.borrow_mut(), self.clock.wall());
        }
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
        let mut sealed = concluded.sealed;
        if command.uses_browser()
            && let Some(security) = self.security.borrow_mut().claim(session, self.clock.wall())
        {
            let mut terminal = sealed.terminal.clone();
            terminal.warnings.push(security);
            if let Ok(frame) = encode_frame(&terminal.to_object()) {
                sealed = Sealed { terminal, frame };
            }
        }
        Some(Recorded {
            terminal: sealed.terminal,
            frame: sealed.frame,
            debug,
        })
    }

    async fn execute(
        self: &Rc<Self>,
        session: SessionId,
        command: &Command,
        trace: &mut Trace<Running>,
        deadline: Option<&Deadline>,
    ) -> Result<Object, RequestFailure> {
        if command.uses_browser() {
            return self.browse(session, command, trace, deadline).await;
        }
        let now: Wall = self.clock.wall();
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
            Command::LogsList(selection) => {
                logs::list(&mut self.recorder.borrow_mut(), session, selection, now)
            }
            Command::LogsExport(selection) => {
                logs::export(&mut self.recorder.borrow_mut(), session, selection, now)
            }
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
                    breakers: &self.breakers,
                },
                now,
            ),
            Command::ViewStatus => {
                let mut result = Object::new();
                result.insert("mode", text("tailnet"));
                result.insert("node", text("not_set_up"));
                result.insert("unavailable", text(NODE_NOT_SET_UP));
                result.insert(
                    "report",
                    text(format!(
                        "mode: tailnet\nnode: not_set_up\nunavailable: {NODE_NOT_SET_UP}"
                    )),
                );
                Ok(result)
            }
            Command::CaptureStart {
                operation,
                duration_ms,
                next_failure,
            } => {
                let changes = self.capture.borrow_mut().start(&Start {
                    operation,
                    duration_ms,
                    next_failure: *next_failure,
                    now: self.clock.monotonic(),
                })?;
                for change in changes {
                    self.record_capture(change);
                }
                Ok(result_with("warning", text(CAPTURE_WARNING)))
            }
            Command::CaptureStop => {
                let stopped = self.capture.borrow_mut().stop();
                if let Some(change) = stopped {
                    self.record_capture(change);
                }
                Ok(result_with("active", Value::Bool(false)))
            }
            Command::CaptureStatus => {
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
            Command::PageGetUrl { .. }
            | Command::PageGetTitle { .. }
            | Command::PageSnapshot { .. }
            | Command::TabList
            | Command::TabNew { .. }
            | Command::TabSelect { .. }
            | Command::TabClose { .. } => Err(EngineFailure::Unexpected.into()),
        }
    }

    async fn browse(
        self: &Rc<Self>,
        session: SessionId,
        command: &Command,
        trace: &Trace<Running>,
        deadline: Option<&Deadline>,
    ) -> Result<Object, RequestFailure> {
        let (link, _in_use) = self.use_browser().await?;
        let base = trace.context();
        let engine_tab = |tab: TabId| betake_adapter_protocol::TabId::new(tab.to_string());
        match command {
            Command::PageGetUrl { tab } => {
                let tab = self
                    .resolve(session, tab.as_ref(), TabLoad::Restored, &link, None)
                    .await?;
                let url = call(
                    &link,
                    ops::GetUrl {
                        tab_id: engine_tab(tab.id),
                    },
                    None,
                )
                .await?;
                Ok(result_with("url", text(url)))
            }
            Command::PageGetTitle { tab } => {
                let tab = self
                    .resolve(session, tab.as_ref(), TabLoad::Restored, &link, None)
                    .await?;
                let title = call(
                    &link,
                    ops::GetTitle {
                        tab_id: engine_tab(tab.id),
                    },
                    None,
                )
                .await?;
                Ok(result_with("title", text(title)))
            }
            Command::PageSnapshot { tab } => {
                let tab = self
                    .resolve(session, tab.as_ref(), TabLoad::Restored, &link, deadline)
                    .await?;
                call(
                    &link,
                    ops::Inertness {
                        tab_id: engine_tab(tab.id),
                        dialogs: Vec::new(),
                    },
                    deadline,
                )
                .await?;
                self.modal_checked.borrow_mut().insert(session, tab.id);
                call(
                    &link,
                    ops::Capture {
                        tab_id: engine_tab(tab.id),
                        target: None,
                    },
                    deadline,
                )
                .await?;
                Err(EngineFailure::Failed {
                    code: ErrorCode::UnsupportedOperation,
                    detail: SNAPSHOT_UNBUILT.to_owned(),
                }
                .into())
            }
            Command::TabList => self.list_tabs(session, &link, None).await,
            Command::TabNew { private } => {
                let kind = if *private {
                    TabKind::Private
                } else {
                    TabKind::SignedIn
                };
                let tab = self.create_tab(session, kind, &link, None).await?;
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
                    .resolve(session, Some(tab), TabLoad::Deferred, &link, None)
                    .await?;
                Ok(self.select_tab(session, tab.id, Some(base)))
            }
            Command::TabClose { tab } => {
                let tab = self
                    .resolve(session, Some(tab), TabLoad::Deferred, &link, None)
                    .await?;
                self.close_tab(session, tab.id, &link, Some(base)).await
            }
            Command::RequestStatus { .. }
            | Command::LogsList(_)
            | Command::LogsExport(_)
            | Command::UsageReport(_)
            | Command::DetectionReport { .. }
            | Command::ViewStatus
            | Command::CaptureStart { .. }
            | Command::CaptureStop
            | Command::CaptureStatus
            | Command::SecurityStatus => Err(EngineFailure::Unexpected.into()),
        }
    }
}

#[cfg(test)]
pub mod tests {
    use std::future::Future;
    use std::path::PathBuf;
    use std::rc::Rc;

    use betake_core::{Command, Deadline, ErrorCode, SessionId};
    use betake_protocol::{
        JsonString, MAX_FRAME_BYTES, Minor, Outcome, RequestId, Status, ensure_operation_available,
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
    use crate::security::Security;
    use crate::usage::ClientUsage;

    pub fn on_broker<Done: Future<Output = ()>>(
        name: &str,
        test: impl FnOnce(Rc<Broker>, PathBuf) -> Done,
    ) {
        let directory =
            std::env::temp_dir().join(format!("betake-broker-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("scratch directory");
        let clock = Clock::system();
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
            security: Security::new(directory, None),
            capture_storage: false,
            policy: SupervisionPolicy::default(),
            start_browser: false,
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
}
