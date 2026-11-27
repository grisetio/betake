use std::cell::Cell;
use std::time::{Duration, SystemTime};

use betake_firefox::clock::Clock as WallClock;
use betake_firefox::plan::Clock as PlanClock;
use tokio::sync::Notify;
use tokio::time::Instant;

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemWallClock;

impl WallClock for SystemWallClock {
    fn unix_millis(&self) -> u64 {
        u64::try_from(wall_ms()).unwrap_or(u64::MAX)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Stopwatch(Instant);

impl Stopwatch {
    pub fn start() -> Self {
        Self(Instant::now())
    }

    pub fn elapsed(self) -> Duration {
        Instant::now().saturating_duration_since(self.0)
    }

    pub async fn sleep_until(self, elapsed: Duration) {
        tokio::time::sleep_until(self.0 + elapsed).await;
    }
}

impl PlanClock for Stopwatch {
    fn seconds(&self) -> f64 {
        self.elapsed().as_secs_f64()
    }
}

#[derive(Debug)]
pub struct Deadline {
    until: Cell<Instant>,
    paused_at: Cell<Option<Instant>>,
    pause_depth: Cell<usize>,
    changed: Notify,
}

pub struct DeadlinePause<'a> {
    deadline: &'a Deadline,
}

impl Drop for DeadlinePause<'_> {
    fn drop(&mut self) {
        self.deadline.resume();
    }
}

impl Deadline {
    pub fn after(budget: Duration) -> Self {
        Self {
            until: Cell::new(Instant::now() + budget),
            paused_at: Cell::new(None),
            pause_depth: Cell::new(0),
            changed: Notify::new(),
        }
    }

    pub fn pause(&self) -> DeadlinePause<'_> {
        let depth = self.pause_depth.get();
        if depth == 0 {
            self.paused_at.set(Some(Instant::now()));
            self.changed.notify_waiters();
        }
        self.pause_depth.set(depth + 1);
        DeadlinePause { deadline: self }
    }

    fn resume(&self) {
        let depth = self.pause_depth.get().saturating_sub(1);
        self.pause_depth.set(depth);
        if depth == 0
            && let Some(paused_at) = self.paused_at.take()
        {
            let shift = Instant::now().saturating_duration_since(paused_at);
            self.until.set(self.until.get() + shift);
            self.changed.notify_waiters();
        }
    }

    pub fn remaining(&self) -> Duration {
        let reference = self.paused_at.get().unwrap_or_else(Instant::now);
        self.until.get().saturating_duration_since(reference)
    }

    pub fn expired(&self) -> bool {
        self.paused_at.get().is_none() && self.remaining().is_zero()
    }

    pub async fn elapsed(&self) {
        loop {
            let changed = self.changed.notified();
            if self.paused_at.get().is_some() {
                changed.await;
                continue;
            }
            let until = self.until.get();
            if Instant::now() >= until {
                return;
            }
            tokio::select! {
                biased;
                () = changed => {}
                () = tokio::time::sleep_until(until) => {
                    if self.paused_at.get().is_none() && Instant::now() >= self.until.get() {
                        return;
                    }
                }
            }
        }
    }

    pub fn remaining_ms(&self) -> u64 {
        let remaining = self.remaining();
        let partial = u128::from(!remaining.subsec_nanos().is_multiple_of(1_000_000));
        u64::try_from(remaining.as_millis() + partial)
            .unwrap_or(u64::MAX)
            .max(1)
    }
}

pub async fn pause(duration: Duration) {
    tokio::time::sleep(duration).await;
}

pub async fn within<T>(budget: Duration, work: impl Future<Output = T>) -> Option<T> {
    tokio::time::timeout(budget, work).await.ok()
}

#[expect(
    clippy::disallowed_methods,
    reason = "the clock module is where the wall time is read"
)]
pub fn wall_ms() -> u128 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis())
}

#[expect(
    clippy::disallowed_methods,
    reason = "the clock module is where the wall time is read"
)]
pub fn wall_ns() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_nanos()).unwrap_or(u64::MAX)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pausing_extends_deadline_and_holds_elapsed() {
        let deadline = Deadline::after(Duration::from_millis(60));
        let guard = deadline.pause();
        let fired = tokio::select! {
            () = deadline.elapsed() => true,
            () = tokio::time::sleep(Duration::from_millis(90)) => false,
        };
        assert!(!fired);
        assert!(!deadline.expired());
        drop(guard);
        assert!(deadline.remaining() > Duration::from_millis(20));
        deadline.elapsed().await;
        assert!(deadline.expired());
    }
}
