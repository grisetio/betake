use std::num::{NonZeroU32, NonZeroU64};

use thiserror::Error;

use crate::browser_gate::GateError;
use crate::error_code::ErrorCode;
use crate::ids::BrowserGeneration;
use crate::launch_failure::LaunchFailureCause;
use crate::supervision::{BrowserFailure, SupervisionPolicy};
use crate::time::{Monotonic, Span};

pub const IDLE_STOP: Span = Span::from_secs(30 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StopCause {
    Idle,
    Shutdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StopReason {
    NeverStarted,
    Idle,
    IdentityApplied,
    Shutdown,
}

impl From<StopCause> for StopReason {
    fn from(cause: StopCause) -> Self {
        match cause {
            StopCause::Idle => Self::Idle,
            StopCause::Shutdown => Self::Shutdown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineRefusal {
    pub code: ErrorCode,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchError {
    pub code: ErrorCode,
    pub cause: LaunchFailureCause,
    pub refusal: Option<Refusal>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchFailure {
    pub cause: LaunchFailureCause,
    pub failures: NonZeroU32,
    pub refusal: Option<Refusal>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FailureCause {
    Crashed,
    StopUnconfirmed,
    Launch(LaunchFailure),
}

impl FailureCause {
    pub const fn launch(&self) -> Option<&LaunchFailure> {
        match self {
            Self::Crashed | Self::StopUnconfirmed => None,
            Self::Launch(failure) => Some(failure),
        }
    }

    pub fn failed_launches(&self) -> u32 {
        self.launch().map_or(0, |failure| failure.failures.get())
    }

    fn refused_machine(&self) -> bool {
        self.launch()
            .is_some_and(|failure| matches!(failure.refusal, Some(Refusal::Machine(_))))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduledRestart {
    pub streak: NonZeroU32,
    pub at: Monotonic,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Browser<L> {
    Stopped {
        reason: StopReason,
        failed_launches: u32,
    },
    Starting {
        first: bool,
        failed_launches: u32,
        desired: bool,
    },
    Running {
        since: Monotonic,
        engine: L,
        streak: u32,
        last_activity: Monotonic,
        desired: bool,
    },
    Recovering {
        streak: NonZeroU32,
        cause: FailureCause,
        desired: bool,
    },
    Stopping {
        cause: StopCause,
        restart_if_unconfirmed: Option<u32>,
        failure: FailureCause,
    },
    Failed {
        cause: FailureCause,
        restart: Option<ScheduledRestart>,
    },
}

impl<L> Browser<L> {
    pub const fn state(&self) -> &'static str {
        match self {
            Self::Stopped { .. } | Self::Stopping { .. } => "stopped",
            Self::Starting { .. } => "starting",
            Self::Running { .. } => "running",
            Self::Recovering { .. } => "recovering",
            Self::Failed { .. } => "failed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FailedDuring {
    Starting,
    Stopping,
    Recovering,
    Running,
}

impl FailedDuring {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Stopping => "stopping",
            Self::Recovering => "recovering",
            Self::Running => "running",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transition {
    Starting,
    Started,
    Stopping,
    Stopped,
    RecoveryStarted,
    Recovered,
    Failed {
        during: FailedDuring,
        error: ErrorCode,
    },
}

impl Transition {
    pub const fn phase(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Started => "started",
            Self::Stopping => "stopping",
            Self::Stopped => "stopped",
            Self::RecoveryStarted => "recovery_started",
            Self::Recovered => "recovered",
            Self::Failed { .. } => "failed",
        }
    }

    pub const fn previous_state(self) -> Option<&'static str> {
        match self {
            Self::Starting => Some("stopped"),
            Self::Failed { during, .. } => Some(during.as_str()),
            Self::Started
            | Self::Stopping
            | Self::Stopped
            | Self::RecoveryStarted
            | Self::Recovered => None,
        }
    }

    pub const fn error(self) -> Option<ErrorCode> {
        match self {
            Self::Failed { error, .. } => Some(error),
            Self::Starting
            | Self::Started
            | Self::Stopping
            | Self::Stopped
            | Self::RecoveryStarted
            | Self::Recovered => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Record {
    pub generation: BrowserGeneration,
    pub transition: Transition,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect<L> {
    Record(Record),
    EndHandoffs,
    Abandon(L),
    Launch,
    Recover { drain: Span },
    Stop { engine: Option<L> },
    AnnounceRestart,
    Probe { generation: BrowserGeneration },
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Refusal {
    #[error(transparent)]
    Gate(#[from] GateError),
    #[error("{}", .0.detail)]
    Machine(MachineRefusal),
}

impl Refusal {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Gate(error) => error.code(),
            Self::Machine(refusal) => refusal.code,
        }
    }
}

#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub struct BrowserUse {
    generation: BrowserGeneration,
}

impl BrowserUse {
    pub const fn generation(&self) -> BrowserGeneration {
        self.generation
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Gate {
    Admit(BrowserUse),
    Wait,
    Refuse(Refusal),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Gated<L> {
    pub gate: Gate,
    pub effects: Vec<Effect<L>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Watch {
    Restart { at: Monotonic },
    Watchdog { until: Monotonic },
    Change,
}

impl Watch {
    pub const fn until(self) -> Option<Monotonic> {
        match self {
            Self::Restart { at } => Some(at),
            Self::Watchdog { until } => Some(until),
            Self::Change => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Supervise<L> {
    Act(Vec<Effect<L>>),
    Sleep(Watch),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImmediateRestart<L> {
    NotDue,
    InFlight,
    Begun(Vec<Effect<L>>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProbeOutcome {
    Healthy,
    Dead,
    Unresponsive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeStep {
    Verdict { healthy: bool },
    Retry { after: Span },
}

fn whole_millis(span: Span) -> NonZeroU64 {
    let millis = (span.as_secs_f64() * 1000.0).round_ties_even();
    NonZeroU64::new(millis as u64).unwrap_or(NonZeroU64::MIN)
}

impl SupervisionPolicy {
    pub fn probe_timeout_ms(&self) -> NonZeroU64 {
        whole_millis(self.probe_timeout)
    }

    pub fn drain_timeout_ms(&self) -> NonZeroU64 {
        whole_millis(self.drain_timeout)
    }

    pub fn after_probe(&self, attempt: NonZeroU32, outcome: ProbeOutcome) -> ProbeStep {
        match outcome {
            ProbeOutcome::Healthy => ProbeStep::Verdict { healthy: true },
            ProbeOutcome::Dead => ProbeStep::Verdict { healthy: false },
            ProbeOutcome::Unresponsive if attempt < self.probe_attempts => ProbeStep::Retry {
                after: self.probe_retry_pause,
            },
            ProbeOutcome::Unresponsive => ProbeStep::Verdict { healthy: false },
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Lifecycle<L> {
    policy: SupervisionPolicy,
    generation: BrowserGeneration,
    in_use: usize,
    browser: Browser<L>,
}

impl<L> Lifecycle<L> {
    pub const fn new(policy: SupervisionPolicy) -> Self {
        Self {
            policy,
            generation: BrowserGeneration::INITIAL,
            in_use: 0,
            browser: Browser::Stopped {
                reason: StopReason::NeverStarted,
                failed_launches: 0,
            },
        }
    }

    pub const fn browser(&self) -> &Browser<L> {
        &self.browser
    }

    pub const fn generation(&self) -> BrowserGeneration {
        self.generation
    }

    pub const fn in_use(&self) -> usize {
        self.in_use
    }

    pub const fn engine(&self) -> Option<&L> {
        match &self.browser {
            Browser::Running { engine, .. } => Some(engine),
            Browser::Stopped { .. }
            | Browser::Starting { .. }
            | Browser::Recovering { .. }
            | Browser::Stopping { .. }
            | Browser::Failed { .. } => None,
        }
    }

    pub fn unchanged_since(&self, used: &BrowserUse) -> Result<(), GateError> {
        if used.generation == self.generation {
            Ok(())
        } else {
            Err(GateError::ChangedDuringRequest)
        }
    }

    pub fn gate(&mut self, now: Monotonic) -> Gated<L> {
        let refusal = match &self.browser {
            Browser::Running { .. } => {
                self.in_use = self.in_use.saturating_add(1);
                return Gated {
                    gate: Gate::Admit(BrowserUse {
                        generation: self.generation,
                    }),
                    effects: Vec::new(),
                };
            }
            Browser::Starting { .. } | Browser::Stopping { .. } => {
                return Gated {
                    gate: Gate::Wait,
                    effects: Vec::new(),
                };
            }
            Browser::Stopped {
                reason: StopReason::Shutdown,
                ..
            }
            | Browser::Recovering { desired: false, .. }
            | Browser::Failed { restart: None, .. } => Refusal::Gate(GateError::NotRunning),
            Browser::Stopped {
                reason: StopReason::NeverStarted | StopReason::Idle | StopReason::IdentityApplied,
                ..
            } => {
                return Gated {
                    gate: Gate::Wait,
                    effects: self.start(),
                };
            }
            Browser::Recovering {
                cause,
                desired: true,
                ..
            } => self.down(cause, Span::ZERO),
            Browser::Failed {
                cause,
                restart: Some(restart),
            } => self.down(cause, restart.at.saturating_since(now)),
        };
        Gated {
            gate: Gate::Refuse(refusal),
            effects: Vec::new(),
        }
    }

    pub fn release(&mut self, used: BrowserUse, now: Monotonic) {
        let BrowserUse { generation: _ } = used;
        self.in_use = self.in_use.saturating_sub(1);
        self.note_activity(now);
    }

    pub fn maintain(&mut self) -> Option<BrowserUse> {
        match &self.browser {
            Browser::Running { .. } => {
                self.in_use = self.in_use.saturating_add(1);
                Some(BrowserUse {
                    generation: self.generation,
                })
            }
            Browser::Stopped { .. }
            | Browser::Starting { .. }
            | Browser::Recovering { .. }
            | Browser::Stopping { .. }
            | Browser::Failed { .. } => None,
        }
    }

    pub fn end_maintenance(&mut self, used: BrowserUse) {
        let BrowserUse { generation: _ } = used;
        self.in_use = self.in_use.saturating_sub(1);
    }

    pub fn note_activity(&mut self, now: Monotonic) {
        if let Browser::Running { last_activity, .. } = &mut self.browser {
            *last_activity = now;
        }
    }

    pub fn launched(
        &mut self,
        result: Result<L, LaunchError>,
        now: Monotonic,
    ) -> Result<Vec<Effect<L>>, GateError> {
        let (during, announce, streak, earlier_launches, desired, done) = match &self.browser {
            Browser::Starting {
                first,
                failed_launches,
                desired,
            } => (
                FailedDuring::Starting,
                !first,
                0,
                *failed_launches,
                *desired,
                Transition::Started,
            ),
            Browser::Recovering {
                streak,
                cause,
                desired,
            } => (
                FailedDuring::Recovering,
                true,
                streak.get(),
                cause.failed_launches(),
                *desired,
                Transition::Recovered,
            ),
            Browser::Stopped { .. }
            | Browser::Running { .. }
            | Browser::Stopping { .. }
            | Browser::Failed { .. } => return Err(GateError::TransitionConflict),
        };
        let mut effects = Vec::new();
        match result {
            Ok(engine) => {
                self.browser = Browser::Running {
                    since: now,
                    engine,
                    streak,
                    last_activity: now,
                    desired,
                };
                if announce {
                    effects.push(Effect::AnnounceRestart);
                }
                effects.push(self.record(done));
            }
            Err(error) => {
                self.browser = Browser::Failed {
                    cause: FailureCause::Launch(LaunchFailure {
                        cause: error.cause,
                        failures: NonZeroU32::MIN.saturating_add(earlier_launches),
                        refusal: error.refusal,
                    }),
                    restart: desired
                        .then(|| self.schedule(streak, BrowserFailure::RestartFailed, now)),
                };
                effects.push(self.record(Transition::Failed {
                    during,
                    error: error.code,
                }));
            }
        }
        Ok(effects)
    }

    pub fn stopped(
        &mut self,
        result: Result<(), ErrorCode>,
        now: Monotonic,
    ) -> Result<Vec<Effect<L>>, GateError> {
        let Browser::Stopping {
            cause,
            restart_if_unconfirmed,
            failure,
        } = &self.browser
        else {
            return Err(GateError::TransitionConflict);
        };
        let (cause, restart_if_unconfirmed) = (*cause, *restart_if_unconfirmed);
        let transition = match result {
            Ok(()) => {
                self.browser = Browser::Stopped {
                    reason: cause.into(),
                    failed_launches: failure.failed_launches(),
                };
                Transition::Stopped
            }
            Err(error) => {
                let restart = restart_if_unconfirmed
                    .map(|streak| self.schedule(streak, BrowserFailure::RestartFailed, now));
                self.browser = Browser::Failed {
                    cause: failure.clone(),
                    restart,
                };
                Transition::Failed {
                    during: FailedDuring::Stopping,
                    error,
                }
            }
        };
        Ok(vec![self.record(transition)])
    }

    pub fn mark_unhealthy(
        &mut self,
        generation: BrowserGeneration,
        error: ErrorCode,
        now: Monotonic,
    ) -> Option<Vec<Effect<L>>> {
        let Browser::Running {
            since,
            streak,
            desired,
            ..
        } = &self.browser
        else {
            return None;
        };
        if generation != self.generation {
            return None;
        }
        let failure = BrowserFailure::Crashed {
            ran_for: Some(now.saturating_since(*since)),
        };
        let failed = Browser::Failed {
            cause: FailureCause::Crashed,
            restart: desired.then(|| self.schedule(*streak, failure, now)),
        };
        let Browser::Running { engine, .. } = std::mem::replace(&mut self.browser, failed) else {
            return None;
        };
        self.generation = self.generation.next();
        Some(vec![
            Effect::EndHandoffs,
            Effect::Abandon(engine),
            Effect::Record(Record {
                generation: self.generation,
                transition: Transition::Failed {
                    during: FailedDuring::Running,
                    error,
                },
            }),
        ])
    }

    pub fn supervise(&mut self, now: Monotonic, handoff_open: bool) -> Supervise<L> {
        if self.is_idle(now, handoff_open) {
            return Supervise::Act(self.stop_if_up(StopCause::Idle));
        }
        Supervise::Sleep(match &self.browser {
            Browser::Failed {
                restart: Some(restart),
                ..
            } => Watch::Restart { at: restart.at },
            Browser::Running { last_activity, .. } => {
                let watchdog = now.saturating_add(self.policy.watchdog_interval);
                let idle_at = last_activity.saturating_add(IDLE_STOP);
                Watch::Watchdog {
                    until: if now < idle_at && idle_at < watchdog {
                        idle_at
                    } else {
                        watchdog
                    },
                }
            }
            Browser::Stopped { .. }
            | Browser::Starting { .. }
            | Browser::Recovering { .. }
            | Browser::Stopping { .. }
            | Browser::Failed { restart: None, .. } => Watch::Change,
        })
    }

    pub fn woke(
        &mut self,
        watch: Watch,
        timed_out: bool,
        now: Monotonic,
        handoff_open: bool,
    ) -> Vec<Effect<L>> {
        match watch {
            Watch::Restart { .. } => match self.restart_if_due(now) {
                ImmediateRestart::Begun(effects) => effects,
                ImmediateRestart::NotDue | ImmediateRestart::InFlight => Vec::new(),
            },
            Watch::Watchdog { .. } if !timed_out => Vec::new(),
            Watch::Watchdog { .. } => match &self.browser {
                Browser::Running { .. } if self.is_idle(now, handoff_open) => {
                    self.stop_if_up(StopCause::Idle)
                }
                Browser::Running { .. } => vec![Effect::Probe {
                    generation: self.generation,
                }],
                Browser::Stopped { .. }
                | Browser::Starting { .. }
                | Browser::Recovering { .. }
                | Browser::Stopping { .. }
                | Browser::Failed { .. } => Vec::new(),
            },
            Watch::Change => Vec::new(),
        }
    }

    pub fn restart_if_due(&mut self, now: Monotonic) -> ImmediateRestart<L> {
        let (streak, cause) = match &self.browser {
            Browser::Recovering { desired: true, .. } => return ImmediateRestart::InFlight,
            Browser::Failed {
                cause,
                restart: Some(restart),
            } if now >= restart.at => (restart.streak, cause.clone()),
            Browser::Stopped { .. }
            | Browser::Starting { .. }
            | Browser::Running { .. }
            | Browser::Recovering { desired: false, .. }
            | Browser::Stopping { .. }
            | Browser::Failed { .. } => return ImmediateRestart::NotDue,
        };
        self.generation = self.generation.next();
        self.browser = Browser::Recovering {
            streak,
            cause,
            desired: true,
        };
        ImmediateRestart::Begun(vec![
            self.record(Transition::RecoveryStarted),
            Effect::Recover {
                drain: self.policy.drain_timeout,
            },
        ])
    }

    pub fn takes_identity(&self) -> bool {
        match &self.browser {
            Browser::Stopped { .. } => true,
            Browser::Failed { cause, .. } => cause.launch().is_some(),
            Browser::Starting { .. }
            | Browser::Running { .. }
            | Browser::Recovering { .. }
            | Browser::Stopping { .. } => false,
        }
    }

    pub fn relaunches_refused_machine(&self) -> bool {
        matches!(&self.browser, Browser::Recovering { cause, .. } if cause.refused_machine())
    }

    pub fn identity_applied(&mut self) -> Vec<Effect<L>> {
        if !matches!(&self.browser, Browser::Failed { cause, .. } if cause.refused_machine()) {
            return Vec::new();
        }
        self.browser = Browser::Stopped {
            reason: StopReason::IdentityApplied,
            failed_launches: 0,
        };
        vec![self.record(Transition::Stopped)]
    }

    pub fn shut_down(&mut self) -> Result<Vec<Effect<L>>, GateError> {
        match &mut self.browser {
            Browser::Stopped { reason, .. } => {
                *reason = StopReason::Shutdown;
                Ok(Vec::new())
            }
            Browser::Running { .. } | Browser::Failed { .. } => {
                Ok(self.stop_if_up(StopCause::Shutdown))
            }
            Browser::Starting { .. } | Browser::Recovering { .. } | Browser::Stopping { .. } => {
                Err(GateError::TransitionConflict)
            }
        }
    }

    fn is_idle(&self, now: Monotonic, handoff_open: bool) -> bool {
        match &self.browser {
            Browser::Running { last_activity, .. } => {
                self.in_use == 0 && !handoff_open && now >= last_activity.saturating_add(IDLE_STOP)
            }
            Browser::Stopped { .. }
            | Browser::Starting { .. }
            | Browser::Recovering { .. }
            | Browser::Stopping { .. }
            | Browser::Failed { .. } => false,
        }
    }

    fn down(&self, cause: &FailureCause, wait: Span) -> Refusal {
        match cause {
            FailureCause::Launch(LaunchFailure {
                refusal: Some(refusal),
                ..
            }) => refusal.clone(),
            FailureCause::Launch(failure) if self.policy.needs_user(failure.failures.get()) => {
                Refusal::Gate(GateError::CannotStart {
                    cause: failure.cause,
                    failures: failure.failures,
                })
            }
            FailureCause::Crashed | FailureCause::StopUnconfirmed | FailureCause::Launch(_) => {
                Refusal::Gate(GateError::Restarting {
                    retry_in_seconds: self.policy.retry_hint_seconds(wait),
                })
            }
        }
    }

    fn record(&self, transition: Transition) -> Effect<L> {
        Effect::Record(Record {
            generation: self.generation,
            transition,
        })
    }

    fn schedule(&self, streak: u32, failure: BrowserFailure, now: Monotonic) -> ScheduledRestart {
        let restart = self.policy.after_failure(streak, failure);
        ScheduledRestart {
            streak: restart.streak,
            at: now.saturating_add(restart.delay),
        }
    }

    fn start(&mut self) -> Vec<Effect<L>> {
        let Browser::Stopped {
            reason,
            failed_launches,
        } = &self.browser
        else {
            return Vec::new();
        };
        self.browser = Browser::Starting {
            first: *reason == StopReason::NeverStarted,
            failed_launches: *failed_launches,
            desired: true,
        };
        self.generation = self.generation.next();
        vec![self.record(Transition::Starting), Effect::Launch]
    }

    fn stop_if_up(&mut self, cause: StopCause) -> Vec<Effect<L>> {
        let (restart_if_unconfirmed, failure) = match (&self.browser, cause) {
            (
                Browser::Running {
                    streak,
                    desired: true,
                    ..
                },
                StopCause::Idle,
            ) => (Some(*streak), FailureCause::StopUnconfirmed),
            (Browser::Running { .. }, _) => (None, FailureCause::StopUnconfirmed),
            (Browser::Failed { cause, .. }, _) => (None, cause.clone()),
            (
                Browser::Stopped { .. }
                | Browser::Starting { .. }
                | Browser::Recovering { .. }
                | Browser::Stopping { .. },
                _,
            ) => return Vec::new(),
        };
        let stopping = Browser::Stopping {
            cause,
            restart_if_unconfirmed,
            failure,
        };
        let engine = match std::mem::replace(&mut self.browser, stopping) {
            Browser::Running { engine, .. } => Some(engine),
            Browser::Stopped { .. }
            | Browser::Starting { .. }
            | Browser::Recovering { .. }
            | Browser::Stopping { .. }
            | Browser::Failed { .. } => None,
        };
        self.generation = self.generation.next();
        vec![self.record(Transition::Stopping), Effect::Stop { engine }]
    }
}
