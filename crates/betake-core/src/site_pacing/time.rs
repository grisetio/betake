use std::fmt;

const MICROS_PER_SECOND: i64 = 1_000_000;
const MICROS_PER_SECOND_F64: f64 = 1_000_000.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Monotonic(u64);

impl Monotonic {
    pub const fn from_micros(micros: u64) -> Self {
        Self(micros)
    }

    pub const fn as_micros(self) -> u64 {
        self.0
    }

    pub(crate) fn seconds(self) -> f64 {
        self.0 as f64 / MICROS_PER_SECOND_F64
    }

    fn rounded(seconds: f64) -> Self {
        Self((seconds * MICROS_PER_SECOND_F64).round_ties_even() as u64)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Due {
    pub(crate) seconds: f64,
    pub(crate) tick: Monotonic,
}

impl Due {
    pub(crate) fn after(seconds: f64, now: Monotonic) -> Self {
        Self {
            seconds,
            tick: Monotonic::rounded(seconds).max(now),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Reached(f64);

impl Reached {
    pub(crate) fn reach(&mut self, due: Due, now: Monotonic) {
        if due.tick <= now {
            self.0 = self.0.max(due.seconds);
        }
    }

    pub(crate) fn time(self, now: Monotonic) -> f64 {
        now.seconds().max(self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Wall(i64);

impl Wall {
    pub const fn from_micros(micros: i64) -> Self {
        Self(micros)
    }

    pub const fn as_micros(self) -> i64 {
        self.0
    }

    pub(crate) fn ceil_seconds(self) -> UnixSeconds {
        let whole = self.0.div_euclid(MICROS_PER_SECOND);
        let part = self.0.rem_euclid(MICROS_PER_SECOND);
        if part == 0 || quotient_rounds_to(whole, part) {
            UnixSeconds(whole)
        } else {
            UnixSeconds(whole + 1)
        }
    }
}

fn quotient_rounds_to(whole: i64, part: i64) -> bool {
    let base = whole as f64;
    let gap_micros = (base.next_up() - base) * MICROS_PER_SECOND_F64;
    let twice_part = (2 * part) as f64;
    twice_part < gap_micros || (twice_part == gap_micros && base.to_bits() & 1 == 0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Now {
    pub monotonic: Monotonic,
    pub wall: Wall,
}

const SECONDS_PER_DAY: i64 = 86_400;
const DAYS_BEFORE_EPOCH_FROM_MARCH_ZERO: i64 = 719_468;
const DAYS_PER_ERA: i64 = 146_097;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UnixSeconds(i64);

impl UnixSeconds {
    pub const fn new(seconds: i64) -> Self {
        Self(seconds)
    }

    pub const fn get(self) -> i64 {
        self.0
    }

    pub(crate) const fn saturating_add(self, seconds: i64) -> Self {
        Self(self.0.saturating_add(seconds))
    }

    pub(crate) const fn checked_since(self, earlier: Self) -> Option<i64> {
        self.0.checked_sub(earlier.0)
    }
}

impl fmt::Display for UnixSeconds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let days = self.0.div_euclid(SECONDS_PER_DAY);
        let clock = self.0.rem_euclid(SECONDS_PER_DAY);
        let shifted = days + DAYS_BEFORE_EPOCH_FROM_MARCH_ZERO;
        let era = shifted.div_euclid(DAYS_PER_ERA);
        let day_of_era = shifted.rem_euclid(DAYS_PER_ERA);
        let year_of_era =
            (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let march_month = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * march_month + 2) / 5 + 1;
        let month = if march_month < 10 {
            march_month + 3
        } else {
            march_month - 9
        };
        let year = year_of_era + era * 400 + i64::from(month <= 2);
        write!(
            f,
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
            clock / 3_600,
            clock % 3_600 / 60,
            clock % 60
        )
    }
}
