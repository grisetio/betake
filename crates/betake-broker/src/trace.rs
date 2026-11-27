use betake_core::{AdmissionError, BrowserGeneration, ErrorCode, Monotonic, SessionId, Wall};
use betake_journal::{
    Conclusion, Context, ErrorCode as JournalCode, EventOutcome, Kind, NonNegative, Request,
    RequestOperation, RequestStage, Scope, Terminal, UNRECOGNIZED_OPERATION, Uuid, WorkspaceId,
};
use betake_protocol::{
    DebugEvent, DebugEvents, DebugTrace, DiagnosticStage, JsonString, RequestPhase, SanitizedCause,
    StableErrorCode, TerminalOutcome, TraceId,
};
use betake_registry::Operation;

use crate::clock::{Reading, elapsed_micros};
use crate::recorder::Recorder;
use crate::usage::{ClientUsage, CommandStep, UsageTracker};

#[derive(Debug)]
pub struct Queued;

#[derive(Debug)]
pub struct Running {
    started_at: Monotonic,
    queue_duration_us: i64,
}

#[derive(Debug, Default)]
pub struct Noted {
    pub tab: Option<String>,
    pub site: Option<String>,
    pub reference: Option<String>,
    pub minted: std::ops::Range<u64>,
    pub warning_codes: Vec<String>,
    pub flags: Vec<betake_journal::ResultFlag>,
    pub late_after: Vec<Option<betake_registry::Operation>>,
}

#[derive(Debug)]
pub struct Trace<Stage> {
    context: Context,
    trace_id: Uuid,
    session: SessionId,
    operation: Option<Operation>,
    client: ClientUsage,
    accepted_at: Monotonic,
    journaled: bool,
    events: Vec<DebugEvent>,
    noted: Noted,
    browser_admitted: bool,
    stage: Stage,
}

fn duration(micros: i64) -> Option<NonNegative> {
    NonNegative::new(micros, "duration").ok()
}

impl<Stage> Trace<Stage> {
    pub const fn context(&self) -> &Context {
        &self.context
    }

    pub const fn browser_admitted(&self) -> bool {
        self.browser_admitted
    }

    pub fn note_usage(&mut self, noted: Noted) {
        self.noted = noted;
    }

    fn journal_operation(&self) -> Option<RequestOperation> {
        RequestOperation::new(
            self.operation
                .map_or(UNRECOGNIZED_OPERATION, Operation::name),
        )
        .ok()
    }

    fn append(&self, recorder: &mut Recorder, stage: RequestStage, now: Wall) -> bool {
        let Some(operation) = self.journal_operation() else {
            recorder.latch(now);
            return false;
        };
        let kind = Kind::Request(Request { operation, stage });
        recorder
            .append(self.context.clone(), kind, &[], now)
            .is_ok()
    }

    fn conclude(
        mut self,
        recorder: &mut Recorder,
        usage: &mut UsageTracker,
        now: Reading,
        code: Option<ErrorCode>,
        queue_duration_us: i64,
        started_at: Option<Monotonic>,
    ) -> Option<DebugTrace> {
        let code_name = code.map(|code| code.to_string());
        let journaled_name = code_name
            .clone()
            .filter(|name| JournalCode::new(name).is_ok());
        let stable = code_name
            .as_deref()
            .and_then(|name| StableErrorCode::from_json(&JsonString::from(name)));
        let (outcome, shown) = match (code, started_at) {
            (None, _) => (EventOutcome::Succeeded, TerminalOutcome::Succeeded),
            (Some(ErrorCode::UnknownOutcome), _) => {
                (EventOutcome::Unknown, TerminalOutcome::Unknown(stable))
            }
            (Some(_), None) => (EventOutcome::Rejected, TerminalOutcome::Failed(stable)),
            (Some(_), Some(_)) => (EventOutcome::Failed, TerminalOutcome::Failed(stable)),
        };
        self.events.push(DebugEvent::Terminal(shown));
        if self.journaled && !recorder.is_latched() {
            let (request_usage, counts) = self
                .operation
                .and_then(|operation| {
                    let step = CommandStep {
                        session: self.session,
                        operation,
                        outcome,
                        error_code: journaled_name.as_deref(),
                        client: &self.client,
                        tab: self.noted.tab.as_deref(),
                        site: self.noted.site.as_deref(),
                        reference: self.noted.reference.as_deref(),
                        minted: self.noted.minted.clone(),
                        warning_codes: &self.noted.warning_codes,
                        flags: &self.noted.flags,
                        late_after: &self.noted.late_after,
                    };
                    usage.finish(step, now.monotonic).ok()
                })
                .map_or((None, Vec::new()), |(usage, counts)| (Some(usage), counts));
            let error_code = journaled_name
                .as_deref()
                .and_then(|name| JournalCode::new(name).ok());
            let terminal = Conclusion::new(outcome, error_code)
                .ok()
                .zip(self.journal_operation())
                .map(|(conclusion, operation)| {
                    Kind::Request(Request {
                        operation,
                        stage: RequestStage::Terminal(Box::new(Terminal {
                            conclusion,
                            queue_duration_us: duration(queue_duration_us),
                            execution_duration_us: started_at.and_then(|started_at| {
                                duration(elapsed_micros(started_at, now.monotonic))
                            }),
                            usage: request_usage,
                        })),
                    })
                });
            match terminal {
                Some(kind) => {
                    let _ = recorder.append(self.context.clone(), kind, &counts, now.wall);
                }
                None => recorder.latch(now.wall),
            }
        }
        Some(DebugTrace {
            trace_id: TraceId::new(&JsonString::from(self.trace_id.to_string())).ok()?,
            events: DebugEvents::new(self.events).ok()?,
            truncated: false,
        })
    }

    pub fn output_limit_exceeded(&mut self, recorder: &mut Recorder, now: Wall) {
        self.events.push(DebugEvent::Diagnostic {
            stage: DiagnosticStage::RequestOutputBounding,
            cause: SanitizedCause::OutputLimitExceeded,
        });
        let failure = self
            .operation
            .and_then(|operation| betake_journal::Operation::new(operation.name()).ok())
            .map(|operation| {
                Kind::DriverFailure(betake_journal::DriverFailure {
                    operation,
                    stage: betake_journal::DiagnosticStage::RequestOutputBounding,
                    cause: betake_journal::SanitizedCause::OutputLimitExceeded,
                })
            });
        if let Some(failure) = failure {
            let _ = recorder.append(self.context.clone(), failure, &[], now);
        }
    }
}

impl Trace<Queued> {
    pub fn begin(
        recorder: &mut Recorder,
        session: SessionId,
        operation: Option<Operation>,
        client: ClientUsage,
        trace_id: Uuid,
        now: Reading,
        generation: BrowserGeneration,
    ) -> Result<Self, AdmissionError> {
        let workspace =
            WorkspaceId::new(&session.to_string()).map_err(|_| AdmissionError::JournalFailed)?;
        let trace = Self {
            context: Context {
                broker: recorder.instance(),
                scope: Scope::Workspace(workspace),
                trace: Some(trace_id),
                generation: i64::try_from(generation.get())
                    .ok()
                    .and_then(|generation| NonNegative::new(generation, "browser generation").ok()),
            },
            trace_id,
            session,
            operation,
            client,
            accepted_at: now.monotonic,
            journaled: !recorder.is_latched(),
            events: vec![
                DebugEvent::Request(RequestPhase::Accepted),
                DebugEvent::Request(RequestPhase::Queued),
            ],
            noted: Noted::default(),
            browser_admitted: false,
            stage: Queued,
        };
        if trace.journaled
            && !(trace.append(recorder, RequestStage::Accepted, now.wall)
                && trace.append(recorder, RequestStage::Queued, now.wall))
        {
            return Err(AdmissionError::JournalFailed);
        }
        Ok(trace)
    }

    pub fn start(
        mut self,
        recorder: &mut Recorder,
        now: Reading,
    ) -> Result<Trace<Running>, Box<Self>> {
        let queue_duration_us = elapsed_micros(self.accepted_at, now.monotonic);
        let started = RequestStage::ExecutionStarted {
            queue_duration_us: duration(queue_duration_us),
        };
        if self.journaled && !self.append(recorder, started, now.wall) {
            return Err(Box::new(self));
        }
        self.events
            .push(DebugEvent::Request(RequestPhase::ExecutionStarted));
        Ok(Trace {
            context: self.context,
            trace_id: self.trace_id,
            session: self.session,
            operation: self.operation,
            client: self.client,
            accepted_at: self.accepted_at,
            journaled: self.journaled,
            events: self.events,
            noted: self.noted,
            browser_admitted: false,
            stage: Running {
                started_at: now.monotonic,
                queue_duration_us,
            },
        })
    }

    pub fn reject(
        self,
        recorder: &mut Recorder,
        usage: &mut UsageTracker,
        now: Reading,
        code: ErrorCode,
    ) -> Option<DebugTrace> {
        let queue_duration_us = elapsed_micros(self.accepted_at, now.monotonic);
        self.conclude(recorder, usage, now, Some(code), queue_duration_us, None)
    }
}

impl Trace<Running> {
    pub const fn admit_browser(&mut self) {
        self.browser_admitted = true;
    }

    pub fn warn(&self, recorder: &mut Recorder, kind: betake_journal::WarningKind, now: Wall) {
        let _ = recorder.append(self.context.clone(), Kind::Warning(kind), &[], now);
    }

    pub fn finish(
        self,
        recorder: &mut Recorder,
        usage: &mut UsageTracker,
        now: Reading,
        code: Option<ErrorCode>,
    ) -> Option<DebugTrace> {
        let queue_duration_us = self.stage.queue_duration_us;
        let started_at = self.stage.started_at;
        self.conclude(
            recorder,
            usage,
            now,
            code,
            queue_duration_us,
            Some(started_at),
        )
    }
}

#[cfg(test)]
mod tests {
    use betake_core::{Monotonic, SessionId, Wall};
    use betake_journal::{Kind, Query, QueryLimit, Request, RequestStage, Terminal, WorkspaceId};
    use betake_registry::Operation;

    use super::Trace;
    use crate::clock::Reading;
    use crate::identity::random_uuid;
    use crate::recorder::Recorder;
    use crate::usage::{ClientUsage, UsageTracker};

    fn at(wall_s: i64, monotonic_ms: u64) -> Reading {
        Reading {
            wall: Wall::from_micros(1_780_000_000_000_000 + wall_s * 1_000_000),
            monotonic: Monotonic::from_micros(monotonic_ms * 1_000),
        }
    }

    fn served(recorder: &mut Recorder, usage: &mut UsageTracker, readings: [Reading; 3]) {
        let [accepted, started, finished] = readings;
        let trace = Trace::begin(
            recorder,
            SessionId::DEFAULT,
            Some(Operation::RequestStatus),
            ClientUsage::default(),
            random_uuid().expect("uuid"),
            accepted,
            betake_core::BrowserGeneration::INITIAL,
        )
        .expect("queued");
        let running = trace.start(recorder, started).expect("running");
        running.finish(recorder, usage, finished, None);
    }

    #[test]
    fn durations_and_gaps_follow_the_monotonic_clock_when_the_wall_clock_steps_back() {
        let directory = std::env::temp_dir().join(format!("betake-trace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let mut recorder =
            Recorder::open(&directory, random_uuid().expect("uuid"), at(100, 0).wall)
                .expect("journal");
        let mut usage = UsageTracker::new("0.1.0");
        served(
            &mut recorder,
            &mut usage,
            [at(100, 1_000), at(90, 1_250), at(80, 2_000)],
        );
        served(
            &mut recorder,
            &mut usage,
            [at(70, 3_000), at(60, 3_100), at(50, 3_500)],
        );
        let workspace = WorkspaceId::new(&SessionId::DEFAULT.to_string()).expect("workspace");
        let query = Query {
            limit: QueryLimit::new(20).expect("limit"),
            before_sequence: None,
            since: None,
            operation: None,
            failed_only: false,
            trace_id: None,
        };
        let page = recorder
            .journal()
            .expect("open")
            .query(&workspace, &query)
            .expect("page");
        let mut spans: Vec<(i64, i64, Option<i64>)> = page
            .records
            .iter()
            .filter_map(|record| {
                let Kind::Request(Request {
                    stage: RequestStage::Terminal(terminal),
                    ..
                }) = record.event.kind()
                else {
                    return None;
                };
                let Terminal {
                    queue_duration_us,
                    execution_duration_us,
                    usage,
                    ..
                } = terminal.as_ref();
                Some((
                    queue_duration_us.map_or(-1, |span| span.get()),
                    execution_duration_us.map_or(-1, |span| span.get()),
                    usage
                        .as_ref()
                        .and_then(|usage| usage.gap_ms)
                        .map(|gap| gap.get()),
                ))
            })
            .collect();
        spans.reverse();
        recorder.close();
        std::fs::remove_dir_all(&directory).expect("cleanup");
        assert_eq!(
            vec![(250_000, 750_000, None), (100_000, 399_999, Some(1_500))],
            spans
        );
    }
}
