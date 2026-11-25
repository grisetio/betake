use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use betake_core::{Monotonic, MonotonicSource, Wall};

const MICROS_PER_SECOND: f64 = 1_000_000.0;
const MILLIS_PER_SECOND: f64 = 1_000.0;

#[derive(Debug, Clone, Copy)]
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    #[expect(
        clippy::disallowed_methods,
        reason = "the clock module is where the time is read"
    )]
    fn start() -> Self {
        Self {
            origin: Instant::now(),
        }
    }

    fn monotonic(&self) -> Monotonic {
        Monotonic::from_micros(u64::try_from(self.origin.elapsed().as_micros()).unwrap_or(u64::MAX))
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "the clock module is where the time is read"
    )]
    fn wall() -> Wall {
        let micros = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(since) => i64::try_from(since.as_micros()).unwrap_or(i64::MAX),
            Err(before) => {
                i64::try_from(before.duration().as_micros()).map_or(i64::MIN, |micros| -micros)
            }
        };
        Wall::from_micros(micros)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reading {
    pub wall: Wall,
    pub monotonic: Monotonic,
}

#[derive(Debug, Clone, Copy)]
pub enum Clock {
    System(SystemClock),
}

impl Clock {
    pub fn system() -> Self {
        Self::System(SystemClock::start())
    }

    pub fn monotonic(&self) -> Monotonic {
        match self {
            Self::System(clock) => clock.monotonic(),
        }
    }

    pub fn wall(&self) -> Wall {
        match self {
            Self::System(_) => SystemClock::wall(),
        }
    }

    pub fn read(&self) -> Reading {
        Reading {
            wall: self.wall(),
            monotonic: self.monotonic(),
        }
    }

    pub async fn sleep_until(&self, at: Monotonic) {
        match self {
            Self::System(clock) => {
                let remaining = at.saturating_since(clock.monotonic());
                tokio::time::sleep(Duration::from_micros(remaining.as_micros())).await;
            }
        }
    }
}

impl MonotonicSource for Clock {
    fn now(&self) -> Monotonic {
        self.monotonic()
    }
}

fn seconds(monotonic: Monotonic) -> f64 {
    monotonic.as_micros() as f64 / MICROS_PER_SECOND
}

fn whole(scaled: f64) -> i64 {
    if scaled > 0.0 {
        scaled.trunc() as i64
    } else {
        0
    }
}

pub fn elapsed_micros(from: Monotonic, to: Monotonic) -> i64 {
    whole((seconds(to) - seconds(from)) * MICROS_PER_SECOND)
}

pub fn elapsed_millis(from: Monotonic, to: Monotonic) -> i64 {
    whole((seconds(to) - seconds(from)) * MILLIS_PER_SECOND)
}

#[cfg(test)]
mod tests {
    use betake_core::Monotonic;

    use super::{elapsed_micros, elapsed_millis};

    #[test]
    fn spans_are_cut_the_way_python_cuts_a_difference_of_float_seconds() {
        let from = Monotonic::from_micros(1_780_106_012_127_733);
        let to = Monotonic::from_micros(1_780_106_012_657_112);
        assert_eq!(529_378, elapsed_micros(from, to));
        assert_eq!(529, elapsed_millis(from, to));
        assert_eq!(0, elapsed_micros(to, from));
        assert_eq!(0, elapsed_millis(to, from));
    }
}
