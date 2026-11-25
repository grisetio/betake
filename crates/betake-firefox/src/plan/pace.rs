use super::draws::Draws;

pub const PLAN_ADMIT_FACTOR: f64 = 1.1;
pub const PLAN_ADMIT_MARGIN_MS: f64 = 250.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pace {
    pub median: f64,
    pub spread: f64,
    pub low: f64,
    pub high: f64,
}

impl Pace {
    pub fn sample<D: Draws + ?Sized>(&self, draws: &mut D) -> f64 {
        draws
            .log_normal(self.median, self.spread)
            .max(self.low)
            .min(self.high)
    }
}

pub const KEY_HOLD: Pace = Pace {
    median: 0.085,
    spread: 0.25,
    low: 0.045,
    high: 0.16,
};
pub const KEY_GAP: Pace = Pace {
    median: 0.07,
    spread: 0.5,
    low: 0.02,
    high: 0.4,
};
pub const CHORD_STAGGER: Pace = Pace {
    median: 0.05,
    spread: 0.3,
    low: 0.025,
    high: 0.1,
};
pub const PAUSE_BEFORE_KEYS: Pace = Pace {
    median: 0.25,
    spread: 0.3,
    low: 0.12,
    high: 0.5,
};
