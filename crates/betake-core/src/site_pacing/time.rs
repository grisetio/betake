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
        true_division(self.0, MICROS_PER_SECOND.unsigned_abs())
    }

    fn rounded(seconds: f64) -> Self {
        Self((seconds * MICROS_PER_SECOND_F64).round_ties_even() as u64)
    }
}

fn true_division(numerator: u64, denominator: u64) -> f64 {
    const EXACT_INTEGERS: u64 = 1 << f64::MANTISSA_DIGITS;
    const LOWEST_MANTISSA: u128 = 1 << (f64::MANTISSA_DIGITS - 1);
    if numerator < EXACT_INTEGERS {
        return numerator as f64 / denominator as f64;
    }
    let (numerator, denominator) = (u128::from(numerator), u128::from(denominator));
    let mut shift = f64::MANTISSA_DIGITS - 1 + denominator.ilog2() - numerator.ilog2();
    if (numerator << shift) / denominator < LOWEST_MANTISSA {
        shift += 1;
    }
    let scaled = numerator << shift;
    let (quotient, remainder) = (scaled / denominator, scaled % denominator);
    let twice_remainder = 2 * remainder;
    let rounds_up =
        twice_remainder > denominator || (twice_remainder == denominator && quotient & 1 == 1);
    let mantissa = quotient + u128::from(rounds_up);
    mantissa as f64 / 2_f64.powi(shift as i32)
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

#[cfg(test)]
mod tests {
    use super::Monotonic;

    #[test]
    fn monotonic_seconds_round_as_python_true_division_does() {
        for (micros, seconds) in [
            (0, 0.0),
            (1_999_999, 1.999_999),
            (9_007_199_254_740_992, 9_007_199_254.740_992),
            (9_007_199_254_740_993, 9_007_199_254.740_993),
            (9_007_199_254_740_995, 9_007_199_254.740_995),
            (18_014_398_509_481_983, 18_014_398_509.481_983),
            (899_734_559_692_923_984, 899_734_559_692.924),
            (1_152_921_504_607_346_976, 1_152_921_504_607.347),
            (7_292_215_163_373_882_679, 7_292_215_163_373.883),
            (9_223_372_036_854_788_153, 9_223_372_036_854.79),
            (17_494_036_920_582_714_424, 17_494_036_920_582.715),
            (u64::MAX, 18_446_744_073_709.55),
        ] {
            assert_eq!(
                f64::to_bits(seconds),
                Monotonic::from_micros(micros).seconds().to_bits(),
                "{micros}"
            );
        }
    }
}
