use std::num::{NonZeroU32, NonZeroU64};

use crate::time::Span;

#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub struct BackoffFactor(f64);

impl BackoffFactor {
    pub const DOUBLING: Self = Self(2.0);

    pub fn new(factor: f64) -> Option<Self> {
        (factor.is_finite() && factor >= 1.0).then_some(Self(factor))
    }

    pub const fn get(self) -> f64 {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserFailure {
    Crashed { ran_for: Option<Span> },
    RestartFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Restart {
    pub streak: NonZeroU32,
    pub delay: Span,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SupervisionPolicy {
    pub probe_timeout: Span,
    pub probe_attempts: NonZeroU32,
    pub probe_retry_pause: Span,
    pub watchdog_interval: Span,
    pub drain_timeout: Span,
    pub initial_delay: Span,
    pub backoff_base: Span,
    pub backoff_factor: BackoffFactor,
    pub backoff_cap: Span,
    pub stable_after: Span,
    pub restart_hint: Span,
    pub launch_failure_limit: NonZeroU32,
}

impl Default for SupervisionPolicy {
    fn default() -> Self {
        Self {
            probe_timeout: Span::from_secs(5),
            probe_attempts: NonZeroU32::MIN.saturating_add(1),
            probe_retry_pause: Span::from_millis(500),
            watchdog_interval: Span::from_secs(15),
            drain_timeout: Span::from_secs(10),
            initial_delay: Span::ZERO,
            backoff_base: Span::from_secs(1),
            backoff_factor: BackoffFactor::DOUBLING,
            backoff_cap: Span::from_secs(60),
            stable_after: Span::from_secs(60),
            restart_hint: Span::from_secs(5),
            launch_failure_limit: NonZeroU32::MIN.saturating_add(2),
        }
    }
}

impl SupervisionPolicy {
    pub fn restart_delay(&self, consecutive_failures: u32) -> Span {
        let Some(exponent) = consecutive_failures.checked_sub(2) else {
            return self.initial_delay;
        };
        let growth = self.backoff_factor.get().powf(f64::from(exponent));
        let delay = self.backoff_base.as_micros() as f64 * growth;
        if !growth.is_finite() || delay >= self.backoff_cap.as_micros() as f64 {
            return self.backoff_cap;
        }
        Span::from_micros(delay.round_ties_even() as u64)
    }

    pub fn retry_hint_seconds(&self, wait: Span) -> NonZeroU64 {
        let seconds = (wait.as_secs_f64() + self.restart_hint.as_secs_f64()).ceil();
        NonZeroU64::new(seconds as u64).unwrap_or(NonZeroU64::MIN)
    }

    pub fn needs_user(&self, consecutive_launch_failures: u32) -> bool {
        consecutive_launch_failures >= self.launch_failure_limit.get()
    }

    pub fn after_failure(&self, previous_streak: u32, failure: BrowserFailure) -> Restart {
        let streak = match failure {
            BrowserFailure::Crashed {
                ran_for: Some(ran_for),
            } if ran_for >= self.stable_after => NonZeroU32::MIN,
            BrowserFailure::Crashed { .. } => NonZeroU32::MIN.saturating_add(previous_streak),
            BrowserFailure::RestartFailed => NonZeroU32::MIN.saturating_add(previous_streak.max(1)),
        };
        Restart {
            streak,
            delay: self.restart_delay(streak.get()),
        }
    }
}
