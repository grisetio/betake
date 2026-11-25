mod vectors;

use std::num::NonZeroU32;

use betake_core::{BackoffFactor, BrowserFailure, Span, SupervisionPolicy};
use serde_json::Value;

fn span(value: &Value) -> Option<Span> {
    Span::from_secs_f64(value.as_f64()?)
}

fn micros(value: &Value) -> Option<Span> {
    value.as_u64().map(Span::from_micros)
}

fn count(value: &Value) -> Option<u32> {
    u32::try_from(value.as_u64()?).ok()
}

fn limit(value: &Value) -> Option<NonZeroU32> {
    NonZeroU32::new(count(value)?)
}

fn policy(overrides: &Value) -> Option<SupervisionPolicy> {
    let mut policy = SupervisionPolicy::default();
    for (field, value) in overrides.as_object()? {
        match field.as_str() {
            "initial_delay" => policy.initial_delay = span(value)?,
            "backoff_base" => policy.backoff_base = span(value)?,
            "backoff_factor" => policy.backoff_factor = BackoffFactor::new(value.as_f64()?)?,
            "backoff_cap" => policy.backoff_cap = span(value)?,
            "stable_after" => policy.stable_after = span(value)?,
            "restart_hint" => policy.restart_hint = span(value)?,
            "launch_failure_limit" => policy.launch_failure_limit = limit(value)?,
            _ => return None,
        }
    }
    Some(policy)
}

fn accepted(field: &str, text: &str) -> Option<bool> {
    match field {
        "probe_attempts" | "launch_failure_limit" => {
            Some(NonZeroU32::new(text.parse().ok()?).is_some())
        }
        "backoff_factor" => Some(BackoffFactor::new(text.parse().ok()?).is_some()),
        "probe_timeout" | "watchdog_interval" | "backoff_cap" => {
            Some(Span::from_secs_f64(text.parse().ok()?).is_some())
        }
        _ => None,
    }
}

#[test]
fn supervision_decides_what_python_decides() {
    let recorded = vectors::load("supervision.json").unwrap();
    let policies = vectors::entries(&recorded, "policies");
    assert!(!policies.is_empty());
    for entry in policies {
        let policy = policy(&entry["overrides"]).unwrap();
        let shown = &entry["overrides"];
        assert_eq!(
            micros(&entry["probe_timeout_us"]),
            Some(policy.probe_timeout)
        );
        assert_eq!(limit(&entry["probe_attempts"]), Some(policy.probe_attempts));
        assert_eq!(
            micros(&entry["probe_retry_pause_us"]),
            Some(policy.probe_retry_pause)
        );
        assert_eq!(
            micros(&entry["watchdog_interval_us"]),
            Some(policy.watchdog_interval)
        );
        assert_eq!(
            micros(&entry["drain_timeout_us"]),
            Some(policy.drain_timeout)
        );
        assert_eq!(micros(&entry["stable_after_us"]), Some(policy.stable_after));
        for delay in vectors::entries(entry, "restart_delay_us") {
            let failures = count(&delay["failures"]).unwrap();
            assert_eq!(
                micros(&delay["delay_us"]),
                Some(policy.restart_delay(failures)),
                "{shown} after {failures} failures"
            );
        }
        for hint in vectors::entries(entry, "retry_hint_seconds") {
            let wait = micros(&hint["wait_us"]).unwrap();
            assert_eq!(
                hint["seconds"].as_u64(),
                Some(policy.retry_hint_seconds(wait).get()),
                "{shown} waiting {wait:?}"
            );
        }
        for needs in vectors::entries(entry, "needs_user") {
            let failures = count(&needs["launch_failures"]).unwrap();
            assert_eq!(
                needs["needs_user"].as_bool(),
                Some(policy.needs_user(failures)),
                "{shown} after {failures} launch failures"
            );
        }
        for crash in vectors::entries(entry, "after_crash") {
            let streak = count(&crash["streak"]).unwrap();
            let ran_for = micros(&crash["ran_for_us"]);
            assert!(ran_for.is_some() || crash["ran_for_us"].is_null());
            let restart = policy.after_failure(streak, BrowserFailure::Crashed { ran_for });
            assert_eq!(
                limit(&crash["next_streak"]),
                Some(restart.streak),
                "{shown} crash at streak {streak} after {ran_for:?}"
            );
            assert_eq!(policy.restart_delay(restart.streak.get()), restart.delay);
        }
        for failed in vectors::entries(entry, "after_failed_restart") {
            let streak = count(&failed["streak"]).unwrap();
            let restart = policy.after_failure(streak, BrowserFailure::RestartFailed);
            assert_eq!(
                limit(&failed["next_streak"]),
                Some(restart.streak),
                "{shown} failed restart at streak {streak}"
            );
            assert_eq!(policy.restart_delay(restart.streak.get()), restart.delay);
        }
    }
    let refused = vectors::entries(&recorded, "refused");
    assert!(!refused.is_empty());
    for entry in refused {
        let field = entry["field"].as_str().unwrap();
        let text = entry["value"].as_str().unwrap();
        assert_eq!(Some(false), accepted(field, text), "{field}={text}");
    }
}
