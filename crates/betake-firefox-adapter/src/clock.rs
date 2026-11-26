use std::time::{Duration, SystemTime};

use betake_firefox::clock::Clock as WallClock;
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
}

#[derive(Debug, Clone, Copy)]
pub struct Deadline(Instant);

impl Deadline {
    pub fn after(budget: Duration) -> Self {
        Self(Instant::now() + budget)
    }

    pub fn remaining(self) -> Duration {
        self.0.saturating_duration_since(Instant::now())
    }

    pub fn expired(self) -> bool {
        self.remaining().is_zero()
    }

    pub async fn elapsed(self) {
        tokio::time::sleep_until(self.0).await;
    }

    pub fn remaining_ms(self) -> u64 {
        let remaining = self.remaining();
        let partial = u128::from(!remaining.subsec_nanos().is_multiple_of(1_000_000));
        u64::try_from(remaining.as_millis() + partial)
            .unwrap_or(u64::MAX)
            .max(1)
    }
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
