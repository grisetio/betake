use std::ops::Deref;

use crate::time::Monotonic;

const MICROS_PER_SECOND: f64 = 1_000_000.0;
const MILLIS_PER_SECOND: f64 = 1_000.0;

pub trait MonotonicSource {
    fn now(&self) -> Monotonic;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeadlineExpired;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Deadline {
    expires_at: f64,
    paused_at: Option<f64>,
}

impl Deadline {
    pub fn new(now: Monotonic, timeout_ms: u64) -> Self {
        Self {
            expires_at: seconds(now) + timeout_ms as f64 / MILLIS_PER_SECOND,
            paused_at: None,
        }
    }

    pub fn check(&self, now: Monotonic) -> Result<(), DeadlineExpired> {
        if self.paused_at.is_none() && seconds(now) > self.expires_at {
            Err(DeadlineExpired)
        } else {
            Ok(())
        }
    }

    pub fn remaining_ms(&self, now: Monotonic) -> u64 {
        let reference = self.paused_at.unwrap_or_else(|| seconds(now));
        let remaining = ((self.expires_at - reference) * MILLIS_PER_SECOND).ceil();
        if remaining > 1.0 { remaining as u64 } else { 1 }
    }

    pub fn is_paused(&self) -> bool {
        self.paused_at.is_some()
    }

    pub fn wake_at(&self) -> Option<Monotonic> {
        if self.paused_at.is_some() {
            return None;
        }
        let reached = |micros: u64| micros as f64 / MICROS_PER_SECOND >= self.expires_at;
        let mut micros = (self.expires_at * MICROS_PER_SECOND).ceil().max(0.0) as u64;
        while micros > 0 && reached(micros - 1) {
            micros -= 1;
        }
        while !reached(micros) {
            micros += 1;
        }
        Some(Monotonic::from_micros(micros))
    }

    pub fn pause<'a, C: MonotonicSource>(&'a mut self, clock: &'a C) -> DeadlinePause<'a, C> {
        self.hold(clock);
        DeadlinePause {
            deadline: self,
            clock,
        }
    }

    pub fn hold<C: MonotonicSource>(&mut self, clock: &C) {
        if self.paused_at.is_none() {
            self.paused_at = Some(seconds(clock.now()));
        }
    }

    pub fn resume<C: MonotonicSource>(&mut self, clock: &C) {
        if let Some(paused_at) = self.paused_at.take() {
            self.expires_at += seconds(clock.now()) - paused_at;
        }
    }
}

#[must_use = "the deadline resumes when the pause is dropped"]
pub struct DeadlinePause<'a, C: MonotonicSource> {
    deadline: &'a mut Deadline,
    clock: &'a C,
}

impl<C: MonotonicSource> Deref for DeadlinePause<'_, C> {
    type Target = Deadline;

    fn deref(&self) -> &Deadline {
        self.deadline
    }
}

impl<C: MonotonicSource> Drop for DeadlinePause<'_, C> {
    fn drop(&mut self) {
        self.deadline.resume(self.clock);
    }
}

fn seconds(time: Monotonic) -> f64 {
    time.as_micros() as f64 / MICROS_PER_SECOND
}
