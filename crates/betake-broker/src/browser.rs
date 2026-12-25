use std::collections::VecDeque;
use std::num::NonZeroU32;
use std::rc::Rc;

use betake_core::browser::{
    Browser, BrowserUse, Effect, Gate, ImmediateRestart, ProbeOutcome, ProbeStep, Record, Refusal,
    Supervise, Transition,
};
use betake_core::{BrowserGeneration, ErrorCode, GateError, Span};
use betake_journal::{
    BrowserPhase, Conclusion, Context, DiagnosticStage, EventOutcome, Kind, SanitizedCause,
    StateValue,
};
use betake_registry::Operation;

use crate::adapter_client::EngineLink;
use crate::broker::Broker;
use crate::engine::{EngineFailure, launch_configuration_row};
use crate::failure::RequestFailure;
use crate::race::{First, first};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Use {
    Request,
    Maintenance,
}

pub struct InUse<'broker> {
    broker: &'broker Broker,
    used: Option<BrowserUse>,
    kind: Use,
}

impl Drop for InUse<'_> {
    fn drop(&mut self) {
        if let Some(used) = self.used.take() {
            let now = self.broker.clock.monotonic();
            let mut lifecycle = self.broker.lifecycle.borrow_mut();
            match self.kind {
                Use::Request => lifecycle.release(used, now),
                Use::Maintenance => lifecycle.end_maintenance(used),
            }
            drop(lifecycle);
            self.broker.released.notify_waiters();
        }
    }
}

fn phase(transition: Transition) -> BrowserPhase {
    match transition {
        Transition::Starting => BrowserPhase::Starting,
        Transition::Started => BrowserPhase::Started,
        Transition::Stopping => BrowserPhase::Stopping,
        Transition::Stopped => BrowserPhase::Stopped,
        Transition::RecoveryStarted => BrowserPhase::RecoveryStarted,
        Transition::Recovered => BrowserPhase::Recovered,
        Transition::Failed { .. } => BrowserPhase::Failed,
    }
}

fn browser_event(transition: Transition) -> Option<betake_journal::Browser> {
    let conclusion = match transition.error() {
        Some(code) => Conclusion::new(
            EventOutcome::Failed,
            Some(betake_journal::ErrorCode::new(code.as_str()).ok()?),
        )
        .ok()?,
        None => Conclusion::SUCCEEDED,
    };
    let previous = transition.previous_state().and_then(StateValue::parse);
    betake_journal::Browser::new(phase(transition), conclusion, previous).ok()
}

const fn settles(transition: Transition) -> bool {
    match transition {
        Transition::Started
        | Transition::Stopped
        | Transition::Recovered
        | Transition::Failed { .. } => true,
        Transition::Starting | Transition::Stopping | Transition::RecoveryStarted => false,
    }
}

impl Broker {
    pub fn browser_changed(&self) {
        self.lifecycle_changes
            .send_modify(|count| *count = count.wrapping_add(1));
    }

    fn record_transition(&self, record: Record, base: Option<&Context>) {
        if let Some(event) = browser_event(record.transition) {
            self.record_shared(base, record.generation, &Kind::Browser(event));
        }
        if matches!(
            record.transition,
            Transition::Started | Transition::Recovered
        ) {
            if let Some(row) = self
                .engine
                .launch_configuration()
                .as_ref()
                .and_then(launch_configuration_row)
            {
                self.pacing.borrow_mut().launched(row.config_id());
                let context = self.system_context(base, Some(record.generation));
                self.append(context, Kind::Launch(row));
            }
            self.machine
                .record_reports(self, base, record.generation, true);
        }
        self.browser_changed();
        if settles(record.transition) {
            self.session_wake.notify_one();
        }
    }

    pub fn record_driver_failure(
        &self,
        base: &Context,
        operation: Operation,
        stage: DiagnosticStage,
        cause: SanitizedCause,
    ) {
        if let Ok(operation) = betake_journal::Operation::new(operation.name()) {
            self.append(
                base.clone(),
                Kind::DriverFailure(betake_journal::DriverFailure {
                    operation,
                    stage,
                    cause,
                }),
            );
        }
    }

    pub async fn use_browser(self: &Rc<Self>) -> Result<(EngineLink, InUse<'_>), RequestFailure> {
        let mut changes = self.lifecycle_changes.subscribe();
        let mut closing = self.closing.subscribe();
        loop {
            changes.borrow_and_update();
            let running = matches!(self.lifecycle.borrow().browser(), Browser::Running { .. });
            if !running && (*closing.borrow_and_update() || self.recorder.borrow().is_latched()) {
                return Err(Refusal::Gate(GateError::NotRunning).into());
            }
            let gated = self.lifecycle.borrow_mut().gate(self.clock.monotonic());
            if !gated.effects.is_empty() {
                let broker = Rc::clone(self);
                let effects = gated.effects;
                self.lifecycle_tasks
                    .spawn(async move { broker.apply(effects, None).await });
            }
            match gated.gate {
                Gate::Admit(used) => {
                    let link = self.lifecycle.borrow().engine().cloned();
                    let in_use = InUse {
                        broker: self,
                        used: Some(used),
                        kind: Use::Request,
                    };
                    return link
                        .map(|link| (link, in_use))
                        .ok_or(RequestFailure::Engine(EngineFailure::NotRunning));
                }
                Gate::Wait => {
                    if let First::Left(Err(_)) = first(changes.changed(), closing.changed()).await {
                        return Err(RequestFailure::Engine(EngineFailure::NotRunning));
                    }
                }
                Gate::Refuse(refusal) => return Err(refusal.into()),
            }
        }
    }

    pub fn maintain(&self) -> Option<(EngineLink, BrowserGeneration, InUse<'_>)> {
        if *self.closing.borrow() {
            return None;
        }
        let mut lifecycle = self.lifecycle.borrow_mut();
        let link = lifecycle.engine().cloned()?;
        let used = lifecycle.maintain()?;
        let generation = used.generation();
        drop(lifecycle);
        Some((
            link,
            generation,
            InUse {
                broker: self,
                used: Some(used),
                kind: Use::Maintenance,
            },
        ))
    }

    pub async fn apply(&self, effects: Vec<Effect<EngineLink>>, base: Option<&Context>) {
        let mut queue: VecDeque<Effect<EngineLink>> = effects.into();
        while let Some(effect) = queue.pop_front() {
            let follow = match effect {
                Effect::Record(record) => {
                    self.record_transition(record, base);
                    Vec::new()
                }
                Effect::EndHandoffs => {
                    self.handoffs.end_matching(|_, _| true);
                    self.handoffs.settle().await;
                    Vec::new()
                }
                Effect::Abandon(_) => Vec::new(),
                Effect::AnnounceRestart => {
                    self.announce_restart();
                    Vec::new()
                }
                Effect::Launch => self.launch().await,
                Effect::Recover { drain } => self.recover(drain).await,
                Effect::Stop { engine: _ } => self.stop_engine().await,
                Effect::Probe { generation } => self.probe_running(generation).await,
            };
            for effect in follow.into_iter().rev() {
                queue.push_front(effect);
            }
        }
    }

    async fn launch(&self) -> Vec<Effect<EngineLink>> {
        let launched = self.engine.start().await;
        self.launched(launched)
    }

    fn launched(
        &self,
        launched: Result<EngineLink, betake_core::browser::LaunchError>,
    ) -> Vec<Effect<EngineLink>> {
        let up = launched.is_ok();
        let effects = self
            .lifecycle
            .borrow_mut()
            .launched(launched, self.clock.monotonic())
            .unwrap_or_default();
        if up {
            self.tabs.borrow_mut().open();
        }
        effects
    }

    async fn drain(&self, within: Span) {
        let until = self.clock.monotonic().saturating_add(within);
        while self.lifecycle.borrow().in_use() > 0 {
            if let First::Right(()) =
                first(self.released.notified(), self.clock.sleep_until(until)).await
            {
                return;
            }
        }
    }

    async fn recover(&self, drain: Span) -> Vec<Effect<EngineLink>> {
        self.drain(drain).await;
        self.suspend_tabs();
        let recovered = self.engine.recover().await;
        self.launched(recovered)
    }

    async fn stop_engine(&self) -> Vec<Effect<EngineLink>> {
        while self.lifecycle.borrow().in_use() > 0 {
            self.released.notified().await;
        }
        self.suspend_tabs();
        let stopped = self.engine.stop().await;
        self.lifecycle
            .borrow_mut()
            .stopped(stopped, self.clock.monotonic())
            .unwrap_or_default()
    }

    fn suspend_tabs(&self) {
        self.handoffs.end_matching(|_, _| true);
        self.handoffs.clear_looks();
        self.tabs.borrow_mut().suspend();
        self.modal_checked.borrow_mut().clear();
        self.invalidate_all_refs();
        self.pacing.borrow_mut().browser_restarted();
        self.restart_pending.set(true);
        self.closes_finished.notify_waiters();
    }

    async fn probe_once(&self, link: &EngineLink) -> ProbeOutcome {
        let until = self
            .clock
            .monotonic()
            .saturating_add(self.policy.probe_timeout);
        match first(
            self.engine.check_health(link),
            self.clock.sleep_until(until),
        )
        .await
        {
            First::Left(Ok(())) => ProbeOutcome::Healthy,
            First::Left(Err(_)) => ProbeOutcome::Dead,
            First::Right(()) => ProbeOutcome::Unresponsive,
        }
    }

    pub async fn healthy(&self) -> bool {
        let Some(link) = self.lifecycle.borrow().engine().cloned() else {
            return false;
        };
        let mut attempt = NonZeroU32::MIN;
        loop {
            let outcome = self.probe_once(&link).await;
            match self.policy.after_probe(attempt, outcome) {
                ProbeStep::Verdict { healthy } => return healthy,
                ProbeStep::Retry { after } => {
                    let until = self.clock.monotonic().saturating_add(after);
                    self.clock.sleep_until(until).await;
                    attempt = attempt.saturating_add(1);
                }
            }
        }
    }

    pub async fn failure_confirmed(&self) -> (bool, BrowserGeneration) {
        let generation = self.lifecycle.borrow().generation();
        let running = matches!(self.lifecycle.borrow().browser(), Browser::Running { .. });
        if !running {
            return (true, generation);
        }
        (!self.healthy().await, generation)
    }

    async fn probe_running(&self, generation: BrowserGeneration) -> Vec<Effect<EngineLink>> {
        if self.healthy().await {
            return Vec::new();
        }
        self.mark_unhealthy(generation, ErrorCode::BrowserCrashed)
    }

    pub fn mark_unhealthy(
        &self,
        generation: BrowserGeneration,
        error: ErrorCode,
    ) -> Vec<Effect<EngineLink>> {
        if *self.closing.borrow() || self.recorder.borrow().is_latched() {
            return Vec::new();
        }
        self.lifecycle
            .borrow_mut()
            .mark_unhealthy(generation, error, self.clock.monotonic())
            .unwrap_or_default()
    }

    pub async fn restart_now(&self, base: &Context, operation: Operation) {
        let restart = self
            .lifecycle
            .borrow_mut()
            .restart_if_due(self.clock.monotonic());
        match restart {
            ImmediateRestart::NotDue => {}
            ImmediateRestart::InFlight => {
                let mut changes = self.lifecycle_changes.subscribe();
                while matches!(
                    self.lifecycle.borrow().browser(),
                    Browser::Recovering { .. }
                ) {
                    if changes.changed().await.is_err() {
                        return;
                    }
                }
            }
            ImmediateRestart::Begun(effects) => {
                self.apply(effects, Some(base)).await;
                if matches!(self.lifecycle.borrow().browser(), Browser::Failed { .. }) {
                    self.record_driver_failure(
                        base,
                        operation,
                        DiagnosticStage::BrowserRecovery,
                        SanitizedCause::RecoveryFailure,
                    );
                }
            }
        }
    }

    pub async fn refused_machine_relaunched(&self) {
        let mut changes = self.lifecycle_changes.subscribe();
        while self.lifecycle.borrow().relaunches_refused_machine() {
            if changes.changed().await.is_err() {
                return;
            }
        }
    }

    pub async fn supervise(self: Rc<Self>) {
        let mut changes = self.lifecycle_changes.subscribe();
        let mut closing = self.closing.subscribe();
        loop {
            if *closing.borrow_and_update() {
                return;
            }
            changes.borrow_and_update();
            let decided = self
                .lifecycle
                .borrow_mut()
                .supervise(self.clock.monotonic(), self.handoffs.any_open());
            let watch = match decided {
                Supervise::Act(effects) => {
                    self.apply(effects, None).await;
                    continue;
                }
                Supervise::Sleep(watch) => watch,
            };
            let woken = async {
                match watch.until() {
                    Some(at) => matches!(
                        first(self.clock.sleep_until(at), changes.changed()).await,
                        First::Left(())
                    ),
                    None => {
                        let _ = changes.changed().await;
                        false
                    }
                }
            };
            let timed_out = match first(woken, closing.wait_for(|closing| *closing)).await {
                First::Left(timed_out) => timed_out,
                First::Right(_) => return,
            };
            let effects = self.lifecycle.borrow_mut().woke(
                watch,
                timed_out,
                self.clock.monotonic(),
                self.handoffs.any_open(),
            );
            self.apply(effects, None).await;
        }
    }

    pub async fn shut_down_browser(&self) {
        let effects = self.lifecycle.borrow_mut().shut_down().unwrap_or_default();
        self.apply(effects, None).await;
        self.engine.close().await;
    }
}
