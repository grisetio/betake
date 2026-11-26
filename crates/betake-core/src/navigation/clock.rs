use crate::deadline::Deadline;
use crate::site_pacing;
use crate::time::{Monotonic, Wall};

pub const UNBOUND_ENGINE_TIMEOUT_MS: u64 = 30_000;
const MICROS_PER_SECOND: f64 = 1_000_000.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moment {
    pub monotonic: Monotonic,
    pub wall: Wall,
}

impl Moment {
    pub(super) fn seconds(self) -> f64 {
        site_pacing::Monotonic::from_micros(self.monotonic.as_micros()).seconds()
    }

    pub(super) fn has_reached(self, tick: Monotonic) -> bool {
        self.monotonic >= tick
    }

    pub(super) const fn for_pacer(self) -> site_pacing::Now {
        site_pacing::Now {
            monotonic: site_pacing::Monotonic::from_micros(self.monotonic.as_micros()),
            wall: site_pacing::Wall::from_micros(self.wall.as_micros()),
        }
    }

    pub(super) const fn pacer_wall(self) -> site_pacing::Wall {
        site_pacing::Wall::from_micros(self.wall.as_micros())
    }
}

pub(super) fn tick_due(seconds: f64, now: Moment) -> Monotonic {
    Monotonic::from_micros((seconds * MICROS_PER_SECOND).round_ties_even() as u64)
        .max(now.monotonic)
}

pub(super) const fn from_pacer(tick: site_pacing::Monotonic) -> Monotonic {
    Monotonic::from_micros(tick.as_micros())
}

pub(super) fn engine_timeout_ms(deadline: Option<&Deadline>, now: Monotonic) -> u64 {
    deadline.map_or(UNBOUND_ENGINE_TIMEOUT_MS, |deadline| {
        deadline.remaining_ms(now)
    })
}

pub(super) fn earliest(ticks: impl IntoIterator<Item = Option<Monotonic>>) -> Option<Monotonic> {
    ticks.into_iter().flatten().min()
}
