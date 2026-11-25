use std::cmp::Ordering;
use std::fmt;

use crate::error::Invalid;

const MICROS_PER_SECOND: i64 = 1_000_000;
const MICROS_PER_DAY: i64 = 86_400_000_000;
const FIRST_MICROS: i64 = -62_135_596_800_000_000;
const LAST_MICROS: i64 = 253_402_300_799_999_999;
const EXACT_FLOAT_LIMIT: u64 = 1 << 53;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(i64);

impl Timestamp {
    pub fn from_unix_micros(micros: i64) -> Result<Timestamp, Invalid> {
        if (FIRST_MICROS..=LAST_MICROS).contains(&micros) {
            Ok(Timestamp(micros))
        } else {
            Err(Invalid::Timestamp)
        }
    }

    #[must_use]
    pub const fn unix_micros(self) -> i64 {
        self.0
    }

    #[must_use]
    pub fn day(self) -> Day {
        Day(self.0.div_euclid(MICROS_PER_DAY))
    }

    pub(crate) fn stored(self) -> i64 {
        stored_micros(self.0)
    }

    pub(crate) fn from_stored(stored: i64) -> Option<Timestamp> {
        let seconds = python_seconds(stored);
        let mut whole = seconds.trunc();
        let mut fraction = ((seconds - whole) * 1e6).round_ties_even();
        if fraction >= 1e6 {
            fraction -= 1e6;
            whole += 1.0;
        } else if fraction < 0.0 {
            fraction += 1e6;
            whole -= 1.0;
        }
        let micros = (whole as i64)
            .checked_mul(MICROS_PER_SECOND)?
            .checked_add(fraction as i64)?;
        Timestamp::from_unix_micros(micros).ok()
    }

    pub(crate) fn earlier_by(self, micros: i64) -> Option<Timestamp> {
        Timestamp::from_unix_micros(self.0.checked_sub(micros)?).ok()
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let within = self.0.rem_euclid(MICROS_PER_DAY);
        let second = within / MICROS_PER_SECOND;
        write!(
            formatter,
            "{}T{:02}:{:02}:{:02}.{:06}Z",
            self.day(),
            second / 3600,
            second / 60 % 60,
            second % 60,
            within % MICROS_PER_SECOND
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Day(i64);

impl Day {
    pub fn parse(text: &str) -> Result<Day, Invalid> {
        let bytes = text.as_bytes();
        let shaped = bytes.len() == 10
            && bytes.iter().enumerate().all(|(index, byte)| {
                if index == 4 || index == 7 {
                    *byte == b'-'
                } else {
                    byte.is_ascii_digit()
                }
            });
        let number = |range: std::ops::Range<usize>| {
            bytes
                .get(range)
                .unwrap_or_default()
                .iter()
                .fold(0_i64, |total, digit| total * 10 + i64::from(digit - b'0'))
        };
        if !shaped {
            return Err(Invalid::Day);
        }
        let (year, month, day) = (number(0..4), number(5..7), number(8..10));
        if year < 1 || !(1..=12).contains(&month) || day < 1 || day > month_length(year, month) {
            return Err(Invalid::Day);
        }
        Ok(Day(days_from_civil(year, month, day)))
    }

    pub(crate) fn earlier_by(self, days: i64) -> Option<Day> {
        let day = Day(self.0.checked_sub(days)?);
        (day.civil().0 >= 1).then_some(day)
    }

    fn civil(self) -> (i64, i64, i64) {
        let shifted = self.0 + 719_468;
        let era = shifted.div_euclid(146_097);
        let of_era = shifted.rem_euclid(146_097);
        let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
        let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let shifted_month = (5 * of_year + 2) / 153;
        let day = of_year - (153 * shifted_month + 2) / 5 + 1;
        let month = if shifted_month < 10 {
            shifted_month + 3
        } else {
            shifted_month - 9
        };
        let year = year_of_era + era * 400 + i64::from(month <= 2);
        (year, month, day)
    }
}

impl fmt::Display for Day {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (year, month, day) = self.civil();
        write!(formatter, "{year:04}-{month:02}-{day:02}")
    }
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + of_year;
    era * 146_097 + of_era - 719_468
}

fn month_length(year: i64, month: i64) -> i64 {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

pub(crate) fn stored_micros(micros: i64) -> i64 {
    (python_seconds(micros) * 1e6).trunc() as i64
}

pub(crate) fn python_seconds(micros: i64) -> f64 {
    let guess = micros as f64 / 1e6;
    if micros.unsigned_abs() <= EXACT_FLOAT_LIMIT {
        return guess;
    }
    [guess.next_down(), guess.next_up()]
        .into_iter()
        .fold(guess, |best, candidate| {
            match nearer(candidate, best, micros) {
                Ordering::Less => candidate,
                Ordering::Equal if parts(candidate).0 % 2 == 0 => candidate,
                Ordering::Equal | Ordering::Greater => best,
            }
        })
}

fn nearer(left: f64, right: f64, micros: i64) -> Ordering {
    let shift = -parts(left).1.min(parts(right).1).min(0);
    distance(left, micros, shift).cmp(&distance(right, micros, shift))
}

fn distance(value: f64, micros: i64, shift: i32) -> i128 {
    let (mantissa, exponent) = parts(value);
    let scaled = (mantissa * i128::from(MICROS_PER_SECOND)) << (exponent + shift).unsigned_abs();
    (scaled - (i128::from(micros) << shift.unsigned_abs())).abs()
}

fn parts(value: f64) -> (i128, i32) {
    let bits = value.to_bits();
    let exponent = ((bits >> 52) & 0x7ff) as i32;
    let fraction = i128::from(bits & ((1 << 52) - 1));
    let mantissa = if exponent == 0 {
        fraction << 1
    } else {
        fraction | (1 << 52)
    };
    let signed = if value.is_sign_negative() {
        -mantissa
    } else {
        mantissa
    };
    (signed, exponent - 1075)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_round_trip_through_the_civil_calendar() {
        for text in [
            "0001-01-01",
            "1969-12-31",
            "1970-01-01",
            "2000-02-29",
            "9999-12-31",
        ] {
            assert_eq!(text, Day::parse(text).unwrap().to_string());
        }
        for text in [
            "0000-01-01",
            "2001-02-29",
            "2026-1-02",
            "2026-01-02 ",
            "２０２６-01-02",
        ] {
            assert_eq!(Err(Invalid::Day), Day::parse(text));
        }
    }
}
