mod vectors;

use std::num::NonZeroU32;

use betake_core::browser::{
    Browser, BrowserUse, Effect, Gate, IDLE_STOP, ImmediateRestart, LaunchError, Lifecycle,
    MachineRefusal, ProbeOutcome, ProbeStep, Refusal, StopReason, Supervise, Watch,
};
use betake_core::{
    BackoffFactor, BrowserGeneration, ErrorCode, GateError, LaunchFailureCause, Monotonic, Span,
    SupervisionPolicy,
};
use serde_json::{Value, json};

type Link = u64;

fn span(value: &Value) -> Option<Span> {
    Span::from_secs_f64(value.as_f64()?)
}

fn count(value: &Value) -> Option<NonZeroU32> {
    NonZeroU32::new(u32::try_from(value.as_u64()?).ok()?)
}

fn policy(overrides: &Value) -> Option<SupervisionPolicy> {
    let mut policy = SupervisionPolicy::default();
    for (field, value) in overrides.as_object()? {
        match field.as_str() {
            "probe_timeout" => policy.probe_timeout = span(value)?,
            "probe_attempts" => policy.probe_attempts = count(value)?,
            "probe_retry_pause" => policy.probe_retry_pause = span(value)?,
            "watchdog_interval" => policy.watchdog_interval = span(value)?,
            "drain_timeout" => policy.drain_timeout = span(value)?,
            "initial_delay" => policy.initial_delay = span(value)?,
            "backoff_base" => policy.backoff_base = span(value)?,
            "backoff_factor" => policy.backoff_factor = BackoffFactor::new(value.as_f64()?)?,
            "backoff_cap" => policy.backoff_cap = span(value)?,
            "stable_after" => policy.stable_after = span(value)?,
            "restart_hint" => policy.restart_hint = span(value)?,
            "launch_failure_limit" => policy.launch_failure_limit = count(value)?,
            _ => return None,
        }
    }
    Some(policy)
}

fn at(call: &Value) -> Option<Monotonic> {
    call["now_us"].as_u64().map(Monotonic::from_micros)
}

fn error_code(value: &Value) -> Option<ErrorCode> {
    let text = value.as_str()?;
    ErrorCode::ALL
        .into_iter()
        .find(|code| code.as_str() == text)
}

fn shown_effects(effects: &[Effect<Link>]) -> Value {
    effects
        .iter()
        .map(|effect| match effect {
            Effect::Record(record) => json!({"record": {
                "phase": record.transition.phase(),
                "generation": record.generation.get(),
                "previous_state": record.transition.previous_state(),
                "error_code": record.transition.error().map(ErrorCode::as_str),
            }}),
            Effect::EndHandoffs => json!("end_handoffs"),
            Effect::Abandon(_) => json!("abandon"),
            Effect::Launch => json!("launch"),
            Effect::Recover { .. } => json!("recover"),
            Effect::Stop { engine } => json!({"stop": {"engine": engine.is_some()}}),
            Effect::AnnounceRestart => json!("announce_restart"),
            Effect::Probe { generation } => json!({"probe": {"generation": generation.get()}}),
        })
        .collect()
}

fn shown_state(lifecycle: &Lifecycle<Link>) -> Value {
    let browser = lifecycle.browser();
    let mut shown = json!({
        "state": browser.state(),
        "generation": lifecycle.generation().get(),
        "in_use": lifecycle.in_use(),
    });
    let launches = match browser {
        Browser::Stopped {
            failed_launches, ..
        } => *failed_launches,
        Browser::Starting {
            failed_launches,
            desired,
            ..
        } => {
            shown["desired"] = json!(desired);
            *failed_launches
        }
        Browser::Running {
            since,
            streak,
            last_activity,
            desired,
            ..
        } => {
            shown["desired"] = json!(desired);
            shown["running"] = json!({
                "since_us": since.as_micros(),
                "streak": streak,
                "last_activity_us": last_activity.as_micros(),
            });
            0
        }
        Browser::Recovering {
            streak,
            cause,
            desired,
        } => {
            shown["desired"] = json!(desired);
            shown["launch_cause"] = json!(cause.launch().map(|failure| failure.cause.as_str()));
            shown["streak"] = json!(streak.get());
            cause.failed_launches()
        }
        Browser::Stopping { failure, .. } => failure.failed_launches(),
        Browser::Failed { cause, restart } => {
            shown["launch_cause"] = json!(cause.launch().map(|failure| failure.cause.as_str()));
            shown["restart"] = json!(restart.map(|restart| json!({
                "streak": restart.streak.get(),
                "at_us": restart.at.as_micros(),
            })));
            cause.failed_launches()
        }
    };
    shown["failed_launches"] = json!(launches);
    shown
}

fn shown_watch(watch: Watch) -> Value {
    let name = match watch {
        Watch::Restart { .. } => "restart",
        Watch::Watchdog { .. } => "watchdog",
        Watch::Change => "change",
    };
    json!({"watch": name, "until_us": watch.until().map(Monotonic::as_micros)})
}

fn launch_error(result: &Value) -> Option<LaunchError> {
    Some(LaunchError {
        code: error_code(&result["code"])?,
        cause: LaunchFailureCause::parse(result["cause"].as_str()?)?,
        refusal: if result["machine"].is_null() {
            None
        } else {
            Some(Refusal::Machine(MachineRefusal {
                code: error_code(&result["machine"]["code"])?,
                detail: result["machine"]["detail"].as_str()?.to_owned(),
            }))
        },
    })
}

struct Replay {
    lifecycle: Lifecycle<Link>,
    uses: Vec<BrowserUse>,
    watch: Watch,
    links: Link,
}

impl Replay {
    fn step(&mut self, call: &Value) -> Option<(Value, Value)> {
        let lifecycle = &mut self.lifecycle;
        let quiet = (Value::Null, json!([]));
        Some(match call["call"].as_str()? {
            "gate" => {
                let gated = lifecycle.gate(at(call)?);
                let verdict = match gated.gate {
                    Gate::Admit(used) => {
                        let verdict = json!({"admit": used.generation().get()});
                        self.uses.push(used);
                        verdict
                    }
                    Gate::Wait => json!("wait"),
                    Gate::Refuse(refusal) => json!({"refuse": {
                        "code": refusal.code().as_str(),
                        "detail": refusal.to_string(),
                    }}),
                };
                (verdict, shown_effects(&gated.effects))
            }
            "release" => {
                let admitted = call["admitted"].as_u64()?;
                let held = self
                    .uses
                    .iter()
                    .position(|used| used.generation().get() == admitted)?;
                lifecycle.release(self.uses.remove(held), at(call)?);
                quiet
            }
            "activity" => {
                lifecycle.note_activity(at(call)?);
                quiet
            }
            "launched" => {
                let result = if call["result"].is_null() {
                    self.links += 1;
                    Ok(self.links)
                } else {
                    Err(launch_error(&call["result"])?)
                };
                let effects = lifecycle.launched(result, at(call)?).ok()?;
                (Value::Null, shown_effects(&effects))
            }
            "stopped" => {
                let result = if call["result"].is_null() {
                    Ok(())
                } else {
                    Err(error_code(&call["result"])?)
                };
                let effects = lifecycle.stopped(result, at(call)?).ok()?;
                (Value::Null, shown_effects(&effects))
            }
            "unhealthy" => {
                let marked = lifecycle.mark_unhealthy(
                    generation(&call["generation"])?,
                    error_code(&call["error"])?,
                    at(call)?,
                );
                (
                    json!(marked.is_some()),
                    shown_effects(&marked.unwrap_or_default()),
                )
            }
            "restart_if_due" => match lifecycle.restart_if_due(at(call)?) {
                ImmediateRestart::NotDue => (json!("not_due"), json!([])),
                ImmediateRestart::InFlight => (json!("in_flight"), json!([])),
                ImmediateRestart::Begun(effects) => (json!("begun"), shown_effects(&effects)),
            },
            "supervise" => match lifecycle.supervise(at(call)?, call["handoff_open"].as_bool()?) {
                Supervise::Act(effects) => (json!("act"), shown_effects(&effects)),
                Supervise::Sleep(watch) => {
                    self.watch = watch;
                    (shown_watch(watch), json!([]))
                }
            },
            "woke" => {
                let effects = lifecycle.woke(
                    self.watch,
                    call["timed_out"].as_bool()?,
                    at(call)?,
                    call["handoff_open"].as_bool()?,
                );
                (Value::Null, shown_effects(&effects))
            }
            "shut_down" => {
                let effects = lifecycle.shut_down().ok()?;
                (Value::Null, shown_effects(&effects))
            }
            _ => return None,
        })
    }
}

fn generation(value: &Value) -> Option<BrowserGeneration> {
    let mut generation = BrowserGeneration::INITIAL;
    for _ in 0..value.as_u64()? {
        generation = generation.next();
    }
    Some(generation)
}

fn recorded_verdict(call: &Value) -> Value {
    match call["call"].as_str() {
        Some("gate" | "restart_if_due") => call["verdict"].clone(),
        Some("unhealthy") => call["marked"].clone(),
        Some("supervise") => call["plan"].clone(),
        _ => Value::Null,
    }
}

fn probe_outcome(value: &Value) -> Option<ProbeOutcome> {
    match value.as_str()? {
        "healthy" => Some(ProbeOutcome::Healthy),
        "dead" => Some(ProbeOutcome::Dead),
        "unresponsive" => Some(ProbeOutcome::Unresponsive),
        _ => None,
    }
}

#[test]
fn the_lifecycle_decides_what_the_python_broker_decides() {
    let recorded = vectors::load("browser.json").unwrap();
    assert_eq!(json!(IDLE_STOP.as_micros()), recorded["idle_stop_us"]);
    let scenarios = vectors::entries(&recorded, "scenarios");
    assert!(!scenarios.is_empty());
    for scenario in scenarios {
        let name = scenario["name"].as_str().unwrap();
        let mut replay = Replay {
            lifecycle: Lifecycle::new(policy(&scenario["policy"]).unwrap()),
            uses: Vec::new(),
            watch: Watch::Change,
            links: 0,
        };
        for (index, call) in vectors::entries(scenario, "calls").iter().enumerate() {
            let (verdict, effects) = replay.step(call).unwrap();
            assert_eq!(
                (&recorded_verdict(call), &call["effects"], &call["after"]),
                (&verdict, &effects, &shown_state(&replay.lifecycle)),
                "{name}, call {index}: {call}"
            );
        }
        assert!(matches!(
            replay.lifecycle.browser(),
            Browser::Stopped {
                reason: StopReason::Shutdown,
                ..
            }
        ));
    }
}

#[test]
fn probes_and_drains_wait_as_long_as_python_waits() {
    let recorded = vectors::load("browser.json").unwrap();
    let waits = vectors::entries(&recorded, "waits");
    assert!(!waits.is_empty());
    for entry in waits {
        let policy = policy(&entry["policy"]).unwrap();
        assert_eq!(
            entry["drain_us"],
            json!(policy.drain_timeout_ms().get() * 1000),
            "{entry}"
        );
        for probe in vectors::entries(entry, "probes") {
            let mut waited = Vec::new();
            let mut healthy = None;
            for (attempt, outcome) in vectors::entries(probe, "outcomes").iter().enumerate() {
                assert_eq!(None, healthy, "{probe}");
                let outcome = probe_outcome(outcome).unwrap();
                if outcome == ProbeOutcome::Unresponsive {
                    waited.push(policy.probe_timeout_ms().get() * 1000);
                }
                let attempt = NonZeroU32::new(u32::try_from(attempt + 1).unwrap()).unwrap();
                match policy.after_probe(attempt, outcome) {
                    ProbeStep::Verdict { healthy: verdict } => healthy = Some(verdict),
                    ProbeStep::Retry { after } => waited.push(after.as_micros()),
                }
            }
            assert_eq!(
                (&probe["healthy"], &probe["waits_us"]),
                (&json!(healthy), &json!(waited)),
                "{probe}"
            );
        }
    }
}

#[test]
fn a_shut_down_browser_refuses_and_never_starts() {
    let mut lifecycle = Lifecycle::<Link>::new(SupervisionPolicy::default());
    assert_eq!(Ok(Vec::new()), lifecycle.shut_down());
    let gated = lifecycle.gate(Monotonic::from_micros(0));
    assert_eq!(Gate::Refuse(GateError::NotRunning.into()), gated.gate);
    assert_eq!(Vec::<Effect<Link>>::new(), gated.effects);
}

#[test]
fn a_refused_add_on_needs_the_user_after_its_first_failed_launch() {
    let mut lifecycle = Lifecycle::<Link>::new(SupervisionPolicy::default());
    let start = Monotonic::from_micros(0);
    assert_eq!(Gate::Wait, lifecycle.gate(start).gate);
    let refusal = GateError::AddonRefused {
        cause: LaunchFailureCause::FileMissing,
        detail: "the add-on at /addons/ublock is missing".to_owned(),
    };
    let effects = lifecycle
        .launched(
            Err(LaunchError {
                code: ErrorCode::BrowserCannotStart,
                cause: LaunchFailureCause::FileMissing,
                refusal: Some(refusal.clone().into()),
            }),
            start,
        )
        .unwrap();
    assert_eq!(
        Some("browser_cannot_start"),
        shown_effects(&effects)[0]["record"]["error_code"].as_str()
    );
    let Gate::Refuse(refused) = lifecycle.gate(start).gate else {
        panic!("a refused add-on refuses the next use");
    };
    assert_eq!(ErrorCode::BrowserCannotStart, refused.code());
    assert_eq!(Refusal::Gate(refusal), refused);
    assert_eq!(
        "the browser cannot start (file_missing): the add-on at /addons/ublock is missing; \
         the user must fix the add-ons BETAKE_ADDON_PATHS names before browsing works",
        refused.to_string()
    );
}

fn machine_refused() -> LaunchError {
    LaunchError {
        code: ErrorCode::IdentityIncompatible,
        cause: LaunchFailureCause::IdentityIncompatible,
        refusal: Some(Refusal::Machine(MachineRefusal {
            code: ErrorCode::IdentityIncompatible,
            detail: "the machine cannot be measured".to_owned(),
        })),
    }
}

#[test]
fn an_applied_identity_lets_the_next_use_launch_a_browser_the_machine_refused() {
    let mut lifecycle = Lifecycle::<Link>::new(SupervisionPolicy::default());
    let start = Monotonic::from_micros(0);
    assert!(lifecycle.takes_identity());
    assert_eq!(Gate::Wait, lifecycle.gate(start).gate);
    assert!(!lifecycle.takes_identity());
    lifecycle.launched(Err(machine_refused()), start).unwrap();
    assert!(matches!(lifecycle.gate(start).gate, Gate::Refuse(_)));
    assert!(lifecycle.takes_identity());

    let cleared = lifecycle.identity_applied();

    assert_eq!(
        json!("stopped"),
        shown_effects(&cleared)[0]["record"]["phase"]
    );
    assert_eq!(json!(0), shown_state(&lifecycle)["failed_launches"]);
    let gated = lifecycle.gate(start);
    assert_eq!(Gate::Wait, gated.gate);
    assert!(gated.effects.contains(&Effect::Launch));
}

#[test]
fn an_applied_identity_leaves_a_relaunch_and_other_failures_alone() {
    let start = Monotonic::from_micros(0);
    let later = Monotonic::from_micros(60_000_000);
    let mut relaunching = Lifecycle::<Link>::new(SupervisionPolicy::default());
    assert_eq!(Gate::Wait, relaunching.gate(start).gate);
    relaunching.launched(Err(machine_refused()), start).unwrap();
    assert!(!relaunching.relaunches_refused_machine());
    assert!(matches!(
        relaunching.restart_if_due(later),
        ImmediateRestart::Begun(_)
    ));
    assert!(relaunching.relaunches_refused_machine());
    assert!(!relaunching.takes_identity());

    let mut missing = Lifecycle::<Link>::new(SupervisionPolicy::default());
    assert_eq!(Gate::Wait, missing.gate(start).gate);
    let failure = LaunchError {
        code: ErrorCode::BrowserCrashed,
        cause: LaunchFailureCause::FileMissing,
        refusal: None,
    };
    missing.launched(Err(failure), start).unwrap();
    assert!(missing.takes_identity());

    let mut crashed = Lifecycle::<Link>::new(SupervisionPolicy::default());
    assert_eq!(Gate::Wait, crashed.gate(start).gate);
    crashed.launched(Ok(1), start).unwrap();
    assert!(!crashed.takes_identity());
    crashed
        .mark_unhealthy(crashed.generation(), ErrorCode::BrowserCrashed, start)
        .unwrap();
    assert!(!crashed.takes_identity());

    for mut lifecycle in [relaunching, missing, crashed] {
        let before = lifecycle.clone();
        assert_eq!(Vec::<Effect<Link>>::new(), lifecycle.identity_applied());
        assert_eq!(before, lifecycle);
    }
}

#[test]
fn a_use_admitted_before_a_restart_is_told_the_browser_changed() {
    let mut lifecycle = Lifecycle::<Link>::new(SupervisionPolicy::default());
    let start = Monotonic::from_micros(0);
    assert_eq!(Gate::Wait, lifecycle.gate(start).gate);
    lifecycle.launched(Ok(1), start).unwrap();
    let Gate::Admit(used) = lifecycle.gate(start).gate else {
        panic!("a running browser admits");
    };
    assert_eq!(Ok(()), lifecycle.unchanged_since(&used));
    let crashed = lifecycle.mark_unhealthy(used.generation(), ErrorCode::BrowserCrashed, start);
    assert_eq!(Some(1), crashed.map(|effects| effects.len() as u64 / 3));
    assert_eq!(
        Err(GateError::ChangedDuringRequest),
        lifecycle.unchanged_since(&used)
    );
    lifecycle.release(used, start);
    assert_eq!(0, lifecycle.in_use());
}

#[test]
fn maintenance_holds_off_the_idle_stop_without_counting_as_activity() {
    let mut lifecycle = Lifecycle::<Link>::new(SupervisionPolicy::default());
    let start = Monotonic::from_micros(0);
    assert_eq!(None, lifecycle.maintain());
    assert_eq!(Gate::Wait, lifecycle.gate(start).gate);
    lifecycle.launched(Ok(1), start).unwrap();
    let idle = start.saturating_add(IDLE_STOP);
    let maintained = lifecycle
        .maintain()
        .expect("a running browser can be maintained");
    assert!(matches!(
        lifecycle.supervise(idle, false),
        Supervise::Sleep(_)
    ));
    lifecycle.end_maintenance(maintained);
    assert_eq!(0, lifecycle.in_use());
    assert!(matches!(
        lifecycle.supervise(idle, false),
        Supervise::Act(_)
    ));
}
