use std::cmp::Ordering;
use std::fmt;

use betake_protocol::Integer;

use crate::text::{Piece, Text};

const GENERAL_DIGITS: i32 = 6;
const SMALLEST_FIXED_EXPONENT: i32 = -4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Int {
    negative: bool,
    magnitude: Vec<u8>,
}

impl Int {
    pub fn zero() -> Self {
        Self {
            negative: false,
            magnitude: Vec::new(),
        }
    }

    pub fn of(value: i64) -> Self {
        Self::parse(&value.to_string())
    }

    pub fn from_integer(integer: &Integer) -> Self {
        Self::parse(integer.as_str())
    }

    fn parse(literal: &str) -> Self {
        let negative = literal.starts_with('-');
        let magnitude = literal
            .bytes()
            .rev()
            .filter(u8::is_ascii_digit)
            .map(|digit| digit - b'0')
            .collect();
        Self::normalized(negative, magnitude)
    }

    fn normalized(negative: bool, mut magnitude: Vec<u8>) -> Self {
        while magnitude.last() == Some(&0) {
            magnitude.pop();
        }
        Self {
            negative: negative && !magnitude.is_empty(),
            magnitude,
        }
    }

    pub fn is_zero(&self) -> bool {
        self.magnitude.is_empty()
    }

    pub fn is_positive(&self) -> bool {
        !self.negative && !self.is_zero()
    }

    pub fn abs(&self) -> Self {
        Self {
            negative: false,
            magnitude: self.magnitude.clone(),
        }
    }

    pub fn negated(&self) -> Self {
        Self::normalized(!self.negative, self.magnitude.clone())
    }

    pub fn plus(&self, other: &Self) -> Self {
        if self.negative == other.negative {
            return Self::normalized(self.negative, sum(&self.magnitude, &other.magnitude));
        }
        match compare(&self.magnitude, &other.magnitude) {
            Ordering::Equal => Self::zero(),
            Ordering::Greater => {
                Self::normalized(self.negative, difference(&self.magnitude, &other.magnitude))
            }
            Ordering::Less => Self::normalized(
                other.negative,
                difference(&other.magnitude, &self.magnitude),
            ),
        }
    }

    pub fn minus(&self, other: &Self) -> Self {
        self.plus(&other.negated())
    }

    pub fn floor_half(&self) -> Self {
        let mut quotient = vec![0_u8; self.magnitude.len()];
        let mut remainder = 0_u8;
        for (index, digit) in self.magnitude.iter().enumerate().rev() {
            let current = remainder * 10 + digit;
            if let Some(slot) = quotient.get_mut(index) {
                *slot = current / 2;
            }
            remainder = current % 2;
        }
        let half = Self::normalized(self.negative, quotient);
        if self.negative && remainder == 1 {
            half.minus(&Self::of(1))
        } else {
            half
        }
    }

    pub fn equals(&self, value: i64) -> bool {
        *self == Self::of(value)
    }

    pub fn signed(&self) -> String {
        if self.negative {
            self.to_string()
        } else {
            format!("+{self}")
        }
    }

    pub fn to_float(&self) -> Option<f64> {
        self.to_string()
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
    }
}

fn compare(left: &[u8], right: &[u8]) -> Ordering {
    left.len()
        .cmp(&right.len())
        .then_with(|| left.iter().rev().cmp(right.iter().rev()))
}

fn sum(left: &[u8], right: &[u8]) -> Vec<u8> {
    let mut digits = Vec::with_capacity(left.len().max(right.len()) + 1);
    let mut carry = 0_u8;
    for index in 0..left.len().max(right.len()) {
        let total =
            left.get(index).copied().unwrap_or(0) + right.get(index).copied().unwrap_or(0) + carry;
        digits.push(total % 10);
        carry = total / 10;
    }
    digits.push(carry);
    digits
}

fn difference(larger: &[u8], smaller: &[u8]) -> Vec<u8> {
    let mut digits = Vec::with_capacity(larger.len());
    let mut borrow = 0_u8;
    for (index, digit) in larger.iter().enumerate() {
        let taken = smaller.get(index).copied().unwrap_or(0) + borrow;
        if *digit >= taken {
            digits.push(digit - taken);
            borrow = 0;
        } else {
            digits.push(digit + 10 - taken);
            borrow = 1;
        }
    }
    digits
}

impl PartialOrd for Int {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Int {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self.negative, other.negative) {
            (false, true) => Ordering::Greater,
            (true, false) => Ordering::Less,
            (false, false) => compare(&self.magnitude, &other.magnitude),
            (true, true) => compare(&other.magnitude, &self.magnitude),
        }
    }
}

impl fmt::Display for Int {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_zero() {
            return formatter.write_str("0");
        }
        let digits: String = self
            .magnitude
            .iter()
            .rev()
            .map(|digit| char::from(b'0' + digit))
            .collect();
        if self.negative {
            formatter.write_str("-")?;
        }
        formatter.write_str(&digits)
    }
}

impl Piece for Int {
    fn append_to(&self, text: &mut Text) {
        text.push_str(&self.to_string());
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Number {
    Int(Int),
    Float(f64),
}

impl Number {
    pub fn to_float(&self) -> Option<f64> {
        match self {
            Self::Int(int) => int.to_float(),
            Self::Float(float) => Some(*float),
        }
    }

    pub fn is_one(&self) -> bool {
        match self {
            Self::Int(int) => int.equals(1),
            Self::Float(float) => *float == 1.0,
        }
    }
}

pub fn general(value: f64) -> String {
    let scientific = format!(
        "{:.*e}",
        (GENERAL_DIGITS - 1).unsigned_abs() as usize,
        value
    );
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    if (SMALLEST_FIXED_EXPONENT..GENERAL_DIGITS).contains(&exponent) {
        let places = (GENERAL_DIGITS - 1 - exponent).unsigned_abs() as usize;
        without_trailing_zeros(&format!("{value:.places$}")).to_owned()
    } else {
        format!(
            "{}e{}{:02}",
            without_trailing_zeros(mantissa),
            if exponent < 0 { '-' } else { '+' },
            exponent.unsigned_abs()
        )
    }
}

fn without_trailing_zeros(digits: &str) -> &str {
    if digits.contains('.') {
        digits.trim_end_matches('0').trim_end_matches('.')
    } else {
        digits
    }
}

pub fn two_places(value: f64) -> String {
    format!("{value:.2}")
}

pub fn percent(value: f64) -> String {
    let scaled = value * 100.0;
    if scaled.is_finite() {
        format!("{scaled:.1}%")
    } else if scaled > 0.0 {
        "inf%".to_owned()
    } else {
        "-inf%".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use betake_protocol::FiniteF64;

    use betake_protocol::float_repr;

    use super::{Int, general, percent, two_places};

    fn int(text: &str) -> Int {
        Int::parse(text)
    }

    #[test]
    fn integers_add_subtract_and_halve_at_any_size() {
        let huge = "123456789012345678901234567890123456789";
        assert_eq!(
            "123456789012345678901234567890123456790",
            int(huge).plus(&int("1")).to_string()
        );
        assert_eq!(
            "-1",
            int(huge).minus(&int(huge).plus(&int("1"))).to_string()
        );
        assert_eq!("0", int("5").minus(&int("5")).to_string());
        assert_eq!("-12", int("-7").plus(&int("-5")).to_string());
        assert_eq!("3", int("7").floor_half().to_string());
        assert_eq!("-4", int("-7").floor_half().to_string());
        assert_eq!("-3", int("-6").floor_half().to_string());
        assert_eq!(
            "61728394506172839450617283945061728394",
            int(huge).floor_half().to_string()
        );
        assert!(int("-2") < int("1"));
        assert!(int("-2") > int("-10"));
        assert_eq!("+0", int("-0").signed());
        assert_eq!("-3", int("-3").signed());
    }

    #[test]
    fn general_format_matches_python_g() {
        for (value, expected) in [
            (0.0, "0"),
            (-0.0, "-0"),
            (1.0, "1"),
            (1.5, "1.5"),
            (0.0001, "0.0001"),
            (0.00001234567, "1.23457e-05"),
            (123456.0, "123456"),
            (1234567.0, "1.23457e+06"),
            (1e16, "1e+16"),
            (0.5, "0.5"),
            (99.99995, "99.9999"),
            (99.999995, "100"),
            (999999.5, "1e+06"),
            (-0.0, "-0"),
            (2.0, "2"),
            (0.918, "0.918"),
            (-12.25, "-12.25"),
        ] {
            assert_eq!(expected, general(value), "{value:e}");
        }
    }

    #[test]
    fn fixed_and_percent_formats_match_python() {
        assert_eq!("1.25", two_places(1.25));
        assert_eq!("1.00", two_places(1.0));
        assert_eq!("0.12", two_places(0.125));
        assert_eq!("12.5%", percent(0.125));
        assert_eq!("100.0%", percent(1.0));
        assert_eq!("33.3%", percent(1.0 / 3.0));
    }

    #[test]
    fn floats_print_as_python_repr_does() {
        let repr = |value| float_repr(FiniteF64::new(value).unwrap());
        assert_eq!("1.0", repr(1.0));
        assert_eq!("1e+16", repr(1e16));
        assert_eq!("0.1", repr(0.1));
    }
}
