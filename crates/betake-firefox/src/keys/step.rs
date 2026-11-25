use std::cmp::Ordering;

use super::SegmentFault;
use super::text::{decimal_digit, strip};

const PRECISION: i128 = 28;
const EXPONENT_TOP: i128 = 999_972;
const EXPONENT_TINY: i128 = -1_000_026;
const EXACT_ADJUSTED_MAX: i128 = 999_999_999_999_999_999;
const EXACT_EXPONENT_MIN: i128 = -1_999_999_999_999_999_997;
const EXPONENT_CAP: i128 = 1_000_000_000_000_000_000_000_000_000_000;
const COEFFICIENT_LIMIT: u128 = 10_000_000_000_000_000_000_000_000_000;
const MILLISECOND_ZEROS: [u8; 3] = [0; 3];

struct Seconds {
    digits: Vec<u8>,
    exponent: i128,
}

struct Milliseconds {
    coefficient: u128,
    exponent: i128,
}

pub(super) fn leaves_remainder(step: Option<&str>, unit: u128) -> Result<bool, SegmentFault> {
    match step.and_then(seconds) {
        Some(seconds) => milliseconds(seconds)?.leaves_remainder(unit),
        None => Ok(false),
    }
}

fn length(count: usize) -> i128 {
    i128::try_from(count).unwrap_or(i128::MAX)
}

fn ascii_digits(text: &str) -> Option<Vec<u8>> {
    text.bytes()
        .map(|byte| byte.is_ascii_digit().then(|| byte - b'0'))
        .collect()
}

fn seconds(step: &str) -> Option<Seconds> {
    let mut ascii = String::new();
    for character in strip(step).chars() {
        if character == '_' {
            continue;
        }
        if character.is_ascii() {
            ascii.push(character);
        } else {
            ascii.push(char::from_digit(decimal_digit(character)?, 10)?);
        }
    }
    let unsigned = ascii.strip_prefix('+').unwrap_or(&ascii);
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, exponent_of(exponent)?),
        None => (unsigned, 0),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let mut digits = ascii_digits(whole)?;
    digits.extend(ascii_digits(fraction)?);
    if digits.is_empty() {
        return None;
    }
    let leading_zeros = digits.iter().take_while(|digit| **digit == 0).count();
    digits.drain(..leading_zeros);
    if digits.is_empty() {
        return None;
    }
    let exponent = exponent - length(fraction.len());
    let exact =
        exponent + length(digits.len()) - 1 <= EXACT_ADJUSTED_MAX && exponent >= EXACT_EXPONENT_MIN;
    exact.then_some(Seconds { digits, exponent })
}

fn exponent_of(text: &str) -> Option<i128> {
    let (negative, unsigned) = match text.strip_prefix('-') {
        Some(unsigned) => (true, unsigned),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let digits = ascii_digits(unsigned)?;
    if digits.is_empty() {
        return None;
    }
    let size = digits.iter().fold(0_i128, |size, digit| {
        (size * 10 + i128::from(*digit)).min(EXPONENT_CAP)
    });
    Some(if negative { -size } else { size })
}

fn coefficient(digits: &[u8]) -> u128 {
    digits.iter().fold(0, |coefficient: u128, digit| {
        coefficient
            .saturating_mul(10)
            .saturating_add(u128::from(*digit))
    })
}

fn rounds_up(kept: &[u8], dropped: &[u8]) -> bool {
    let Some((next, rest)) = dropped.split_first() else {
        return false;
    };
    match next.cmp(&5) {
        Ordering::Less => false,
        Ordering::Greater => true,
        Ordering::Equal => {
            rest.iter().any(|digit| *digit != 0) || kept.last().is_some_and(|digit| digit % 2 == 1)
        }
    }
}

fn milliseconds(seconds: Seconds) -> Result<Milliseconds, SegmentFault> {
    let mut digits = seconds.digits;
    digits.extend(MILLISECOND_ZEROS);
    let reach = length(digits.len()) + seconds.exponent;
    if reach - PRECISION > EXPONENT_TOP {
        return Err(SegmentFault::StepOverflow);
    }
    let exponent = (reach - PRECISION).max(EXPONENT_TINY);
    if seconds.exponent >= exponent {
        return Ok(Milliseconds {
            coefficient: coefficient(&digits),
            exponent: seconds.exponent,
        });
    }
    let Ok(kept) = usize::try_from(reach - exponent) else {
        return Ok(Milliseconds {
            coefficient: 0,
            exponent,
        });
    };
    let (kept, dropped) = digits.split_at(kept.min(digits.len()));
    let rounded = coefficient(kept) + u128::from(rounds_up(kept, dropped));
    if rounded < COEFFICIENT_LIMIT {
        Ok(Milliseconds {
            coefficient: rounded,
            exponent,
        })
    } else if exponent < EXPONENT_TOP {
        Ok(Milliseconds {
            coefficient: rounded / 10,
            exponent: exponent + 1,
        })
    } else {
        Err(SegmentFault::StepOverflow)
    }
}

fn decimal_length(number: u128) -> i128 {
    i128::from(number.checked_ilog10().map_or(0, |log| log + 1))
}

impl Milliseconds {
    fn leaves_remainder(&self, unit: u128) -> Result<bool, SegmentFault> {
        if self.coefficient == 0 {
            return Ok(false);
        }
        let gap = self.exponent + decimal_length(self.coefficient) - decimal_length(unit);
        if gap <= -2 {
            return Ok(true);
        }
        if gap > PRECISION {
            return Err(SegmentFault::StepQuotient);
        }
        let scale = u32::try_from(self.exponent.unsigned_abs())
            .ok()
            .and_then(|power| 10_u128.checked_pow(power));
        let scaled = |number: u128| scale.and_then(|scale| number.checked_mul(scale));
        let operands = if self.exponent >= 0 {
            scaled(self.coefficient).map(|dividend| (dividend, unit))
        } else {
            scaled(unit).map(|divisor| (self.coefficient, divisor))
        };
        match operands {
            Some((dividend, divisor)) if dividend / divisor < COEFFICIENT_LIMIT => {
                Ok(dividend % divisor != 0)
            }
            Some(_) | None => Err(SegmentFault::StepQuotient),
        }
    }
}
