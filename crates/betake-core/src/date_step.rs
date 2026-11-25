use crate::python_text;

const PRECISION: i128 = 28;
const E_TINY: i128 = -1_000_026;
const MAX_ADJUSTED_EXPONENT: i128 = 999_999_999_999_999_999;
const DEFAULT_STEP_MS: u64 = 60_000;
const MS_PER_SECOND_ZEROS: usize = 3;
const ANY_STEP: &str = "any";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StepMs {
    Default,
    Any,
    Scaled { digits: Vec<u8>, exponent: i128 },
}

impl StepMs {
    pub(crate) fn of(step: Option<&str>) -> Self {
        let Some(step) = step else {
            return Self::Default;
        };
        let stripped = python_text::strip(step);
        if stripped.eq_ignore_ascii_case(ANY_STEP) {
            return Self::Any;
        }
        match positive_seconds(stripped) {
            Some((mut digits, exponent)) => {
                digits.extend([0; MS_PER_SECOND_ZEROS]);
                let (digits, exponent) = rounded(digits, exponent);
                Self::Scaled { digits, exponent }
            }
            None => Self::Default,
        }
    }

    pub(crate) fn is_off(&self, unit: u64) -> bool {
        match self {
            Self::Default => !DEFAULT_STEP_MS.is_multiple_of(unit),
            Self::Any => false,
            Self::Scaled { digits, exponent } => is_off(digits, *exponent, unit),
        }
    }
}

fn positive_seconds(text: &str) -> Option<(Vec<u8>, i128)> {
    let mut symbols = text
        .chars()
        .filter(|&character| character != '_')
        .map(|character| match python_text::decimal_digit(character) {
            Some(digit) => Symbol::Digit(digit),
            None => Symbol::Other(character),
        })
        .peekable();
    let negative = match symbols.peek() {
        Some(Symbol::Other(sign @ ('+' | '-'))) => {
            let negative = *sign == '-';
            symbols.next();
            negative
        }
        _ => false,
    };
    let mut digits = Vec::new();
    let mut fraction_digits: i128 = 0;
    let mut seen_point = false;
    let mut exponent_literal: i64 = 0;
    while let Some(symbol) = symbols.next() {
        match symbol {
            Symbol::Digit(digit) => {
                digits.push(digit);
                fraction_digits += i128::from(seen_point);
            }
            Symbol::Other('.') if !seen_point => seen_point = true,
            Symbol::Other('e' | 'E') if !digits.is_empty() => {
                exponent_literal = exponent(&mut symbols)?;
                break;
            }
            Symbol::Other(_) => return None,
        }
    }
    if digits.is_empty() || negative {
        return None;
    }
    let leading_zeros = digits.iter().take_while(|&&digit| digit == 0).count();
    let digits = digits.split_off(leading_zeros);
    let exponent = i128::from(exponent_literal) - fraction_digits;
    let length = i128::try_from(digits.len()).ok()?;
    (!digits.is_empty() && exponent + length - 1 <= MAX_ADJUSTED_EXPONENT)
        .then_some((digits, exponent))
}

#[derive(Debug, Clone, Copy)]
enum Symbol {
    Digit(u8),
    Other(char),
}

fn exponent(symbols: &mut impl Iterator<Item = Symbol>) -> Option<i64> {
    let mut symbols = symbols.peekable();
    let negative = match symbols.peek() {
        Some(Symbol::Other(sign @ ('+' | '-'))) => {
            let negative = *sign == '-';
            symbols.next();
            negative
        }
        _ => false,
    };
    let mut value: i64 = 0;
    let mut any = false;
    for symbol in symbols {
        let Symbol::Digit(digit) = symbol else {
            return None;
        };
        any = true;
        let digit = i64::from(digit);
        value = value
            .checked_mul(10)?
            .checked_add(if negative { -digit } else { digit })?;
    }
    any.then_some(value)
}

fn rounded(mut digits: Vec<u8>, exponent: i128) -> (Vec<u8>, i128) {
    let length = i128::try_from(digits.len()).unwrap_or(i128::MAX);
    let excess = (length - PRECISION).max(E_TINY - exponent).max(0);
    if excess == 0 {
        return (digits, exponent);
    }
    let exponent = exponent + excess;
    let Some(kept) = usize::try_from(length - excess)
        .ok()
        .filter(|&kept| kept <= digits.len())
    else {
        return (Vec::new(), exponent);
    };
    let dropped = digits.split_off(kept);
    let round_up = match dropped.split_first() {
        Some((&first, rest)) => {
            first > 5
                || (first == 5
                    && (rest.iter().any(|&digit| digit != 0)
                        || digits.last().is_some_and(|&digit| digit % 2 == 1)))
        }
        None => false,
    };
    if round_up {
        incremented(&mut digits);
    }
    (digits, exponent)
}

fn incremented(digits: &mut Vec<u8>) {
    for digit in digits.iter_mut().rev() {
        if *digit == 9 {
            *digit = 0;
        } else {
            *digit += 1;
            return;
        }
    }
    digits.insert(0, 1);
}

fn is_off(digits: &[u8], exponent: i128, unit: u64) -> bool {
    let trailing_zeros = digits.iter().rev().take_while(|&&digit| digit == 0).count();
    let significant = digits.len() - trailing_zeros;
    if significant == 0 {
        return false;
    }
    let exponent = exponent + i128::try_from(trailing_zeros).unwrap_or(i128::MAX);
    let Ok(exponent) = u128::try_from(exponent) else {
        return true;
    };
    let coefficient = digits
        .iter()
        .take(significant)
        .fold(0, |remainder, &digit| {
            (remainder * 10 + u64::from(digit)) % unit
        });
    !(coefficient * power_of_ten(exponent, unit)).is_multiple_of(unit)
}

fn power_of_ten(mut exponent: u128, unit: u64) -> u64 {
    let mut result = 1 % unit;
    let mut base = 10 % unit;
    while exponent > 0 {
        if exponent & 1 == 1 {
            result = result * base % unit;
        }
        base = base * base % unit;
        exponent >>= 1;
    }
    result
}
