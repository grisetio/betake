use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use betake_core::{AdmissionError, Command, Deadline, NotBuilt, OutcomeError, SessionId, Wall};
use betake_journal::{SiteBreaker, Uuid};
use betake_protocol::{
    EncodeError, Object, OperationError, Outcome, RequestId, TerminalResult, Value, encode_frame,
};
use betake_registry::Operation;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, oneshot, watch};

use crate::clock::Clock;
use crate::failure::RequestFailure;
use crate::identity::random_uuid;
use crate::json::text;
use crate::race::{First, first};
use crate::recorder::Recorder;
use crate::reports::DetectionRequest;
use crate::requests::{Progress, Recorded, RequestRegistry};
use crate::tasks::Tasks;
use crate::trace::{Queued, Running, Trace};
use crate::turns::SessionTurns;
use crate::usage::{ClientUsage, UsageTracker};
use crate::{logs, reports};

pub const MAX_CONNECTIONS: usize = 64;
pub const MAX_REQUESTS_IN_FLIGHT: usize = 256;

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
    session_wake: Notify,
    recorder: RefCell<Recorder>,
    usage: RefCell<UsageTracker>,
    pub requests: RefCell<RequestRegistry>,
    turns: RefCell<SessionTurns>,
    breakers: Vec<SiteBreaker>,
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

struct Sealed {
    terminal: TerminalResult,
    frame: Vec<u8>,
}

fn seal(request_id: &RequestId, outcome: Outcome) -> Result<Sealed, EncodeError> {
    use betake_protocol::Message;
    let terminal = TerminalResult::new(request_id.clone(), outcome);
    let frame = encode_frame(&terminal.to_object())?;
    Ok(Sealed { terminal, frame })
}

struct Concluded {
    sealed: Sealed,
    failure: Option<RequestFailure>,
    bounded: bool,
}

fn conclude(request_id: &RequestId, outcome: Result<Object, RequestFailure>) -> Option<Concluded> {
    let (wire, failure) = match outcome {
        Ok(result) => (Outcome::Succeeded(result), None),
        Err(failure) => (Outcome::Failed(failure.to_wire()?), Some(failure)),
    };
    match seal(request_id, wire) {
        Ok(sealed) => Some(Concluded {
            sealed,
            failure,
            bounded: false,
        }),
        Err(EncodeError::FrameTooLarge { .. } | EncodeError::NestingTooDeep { .. }) => {
            let failure = RequestFailure::from(OutcomeError::FrameTooLarge);
            let sealed = seal(request_id, Outcome::Failed(failure.to_wire()?)).ok()?;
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

impl Broker {
    pub fn new(clock: Clock, recorder: Recorder, breakers: Vec<SiteBreaker>) -> Self {
        Self {
            clock,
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

    pub fn enter(&self, session: SessionId) {
        let new = self
            .requests
            .borrow_mut()
            .enter(session, self.clock.monotonic());
        if new {
            self.session_wake.notify_one();
        }
    }

    pub fn begin(&self, session: SessionId) -> Presence<'_> {
        let new = self
            .requests
            .borrow_mut()
            .begin(session, self.clock.monotonic());
        if new {
            self.session_wake.notify_one();
        }
        Presence {
            broker: self,
            session,
        }
    }

    pub fn start_housekeeping(self: &Rc<Self>) {
        let broker = Rc::clone(self);
        self.housekeeping
            .spawn(async move { broker.forget_idle_sessions().await });
    }

    async fn forget_idle_sessions(&self) {
        let mut closing = self.closing.subscribe();
        loop {
            let (forgotten, next) = self
                .requests
                .borrow_mut()
                .forget_idle(self.clock.monotonic());
            for session in forgotten {
                self.turns.borrow_mut().forget(session);
                self.usage.borrow_mut().forget(session);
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
        self.recorder.borrow_mut().stop(self.clock.wall());
    }

    async fn complete(
        &self,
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
                        self.run(
                            session,
                            request_id,
                            operation,
                            &command,
                            &queue_deadline,
                            trace,
                        )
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
        let concluded = conclude(request_id, Err(failure))?;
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

    fn run(
        &self,
        session: SessionId,
        request_id: &RequestId,
        operation: Operation,
        command: &Command,
        queue_deadline: &Deadline,
        trace: Trace<Queued>,
    ) -> Option<Recorded> {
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
        let executed = self.execute(session, command, &mut trace);
        let concluded = conclude(request_id, executed)?;
        if concluded.bounded {
            trace.output_limit_exceeded(&mut self.recorder.borrow_mut(), self.clock.wall());
        }
        let debug = trace.finish(
            &mut self.recorder.borrow_mut(),
            &mut self.usage.borrow_mut(),
            self.clock.read(),
            concluded.failure.as_ref().map(RequestFailure::code),
        );
        Some(Recorded {
            terminal: concluded.sealed.terminal,
            frame: concluded.sealed.frame,
            debug,
        })
    }

    fn execute(
        &self,
        session: SessionId,
        command: &Command,
        trace: &mut Trace<Running>,
    ) -> Result<Object, RequestFailure> {
        let now: Wall = self.clock.wall();
        let recorder = &mut self.recorder.borrow_mut();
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
            Command::LogsList(selection) => logs::list(recorder, session, selection, now),
            Command::LogsExport(selection) => logs::export(recorder, session, selection, now),
            Command::UsageReport(window) => reports::usage(recorder, *window, now),
            Command::DetectionReport {
                window,
                by_launch,
                full,
            } => reports::detection(
                recorder,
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
            Command::CaptureStatus => {
                let mut result = Object::new();
                result.insert("active", Value::Bool(false));
                result.insert("operation", Value::Null);
                Ok(result)
            }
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

    use super::{Admitted, Broker, MAX_REQUESTS_IN_FLIGHT, Submitted};
    use crate::clock::Clock;
    use crate::failure::wire_code;
    use crate::identity::random_uuid;
    use crate::race::{First, first};
    use crate::recorder::Recorder;
    use crate::requests::Recorded;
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
        let broker = Rc::new(Broker::new(clock, recorder, Vec::new()));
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
