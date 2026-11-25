use std::cmp::Ordering;

use crate::pyjson::INTEGER_DIGIT_LIMIT;
use crate::pytext::{decimal_value, is_space};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PyInt {
    negative: bool,
    limbs: Vec<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the text is not a Python number")]
pub struct NotANumber;

impl PyInt {
    pub fn zero() -> Self {
        Self {
            negative: false,
            limbs: Vec::new(),
        }
    }

    pub fn from_u64(value: u64) -> Self {
        let mut number = Self::zero();
        number.add_small(value);
        number
    }

    fn normalise(mut self) -> Self {
        while self.limbs.last() == Some(&0) {
            self.limbs.pop();
        }
        if self.limbs.is_empty() {
            self.negative = false;
        }
        self
    }

    pub fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    pub fn negated(mut self) -> Self {
        self.negative = !self.negative;
        self.normalise()
    }

    fn multiply_add(&mut self, factor: u64, addend: u64) {
        let mut carry = addend;
        for limb in &mut self.limbs {
            let product = u64::from(*limb) * factor + carry;
            *limb = (product & 0xffff_ffff) as u32;
            carry = product >> 32;
        }
        while carry > 0 {
            self.limbs.push((carry & 0xffff_ffff) as u32);
            carry >>= 32;
        }
    }

    fn add_small(&mut self, addend: u64) {
        self.multiply_add(1, addend);
    }

    pub fn add(&self, other: &Self) -> Self {
        if self.negative == other.negative {
            return Self {
                negative: self.negative,
                limbs: add_magnitudes(&self.limbs, &other.limbs),
            }
            .normalise();
        }
        match compare_magnitudes(&self.limbs, &other.limbs) {
            Ordering::Less => Self {
                negative: other.negative,
                limbs: subtract_magnitudes(&other.limbs, &self.limbs),
            }
            .normalise(),
            Ordering::Equal | Ordering::Greater => Self {
                negative: self.negative,
                limbs: subtract_magnitudes(&self.limbs, &other.limbs),
            }
            .normalise(),
        }
    }

    pub fn multiply(&self, other: &Self) -> Self {
        let mut limbs = vec![0_u32; self.limbs.len() + other.limbs.len()];
        for (left_index, &left) in self.limbs.iter().enumerate() {
            let mut carry = 0_u64;
            for (right_index, &right) in other.limbs.iter().enumerate() {
                let slot = left_index + right_index;
                let current = u64::from(limbs.get(slot).copied().unwrap_or(0));
                let product = u64::from(left) * u64::from(right) + current + carry;
                if let Some(target) = limbs.get_mut(slot) {
                    *target = (product & 0xffff_ffff) as u32;
                }
                carry = product >> 32;
            }
            let mut slot = left_index + other.limbs.len();
            while carry > 0 {
                let current = u64::from(limbs.get(slot).copied().unwrap_or(0));
                let sum = current + carry;
                if let Some(target) = limbs.get_mut(slot) {
                    *target = (sum & 0xffff_ffff) as u32;
                }
                carry = sum >> 32;
                slot += 1;
            }
        }
        Self {
            negative: self.negative != other.negative,
            limbs,
        }
        .normalise()
    }

    fn bit_length(&self) -> u64 {
        self.limbs.last().map_or(0, |top| {
            (self.limbs.len() as u64 - 1) * 32 + u64::from(32 - top.leading_zeros())
        })
    }

    pub fn decimal(&self) -> Result<String, NotANumber> {
        if self.bit_length() > 14_300 {
            return Err(NotANumber);
        }
        let mut remaining = self.limbs.clone();
        let mut chunks = Vec::new();
        while !remaining.is_empty() {
            let mut remainder = 0_u64;
            for limb in remaining.iter_mut().rev() {
                let current = (remainder << 32) | u64::from(*limb);
                *limb = (current / 1_000_000_000) as u32;
                remainder = current % 1_000_000_000;
            }
            while remaining.last() == Some(&0) {
                remaining.pop();
            }
            chunks.push(remainder);
        }
        let mut text = String::new();
        if self.negative {
            text.push('-');
        }
        match chunks.split_last() {
            None => text.push('0'),
            Some((top, rest)) => {
                text.push_str(&top.to_string());
                for chunk in rest.iter().rev() {
                    text.push_str(&format!("{chunk:09}"));
                }
            }
        }
        let digits = text.len() - usize::from(self.negative);
        if digits > INTEGER_DIGIT_LIMIT {
            return Err(NotANumber);
        }
        Ok(text)
    }

    pub fn equals_float(&self, value: f64) -> bool {
        if !value.is_finite() || value.fract() != 0.0 {
            return false;
        }
        Self::from_integral_float(value) == *self
    }

    fn from_integral_float(value: f64) -> Self {
        let negative = value < 0.0;
        let bits = value.abs().to_bits();
        let exponent = i64::try_from((bits >> 52) & 0x7ff).unwrap_or(0);
        if exponent == 0 {
            return Self::zero();
        }
        let mantissa = (bits & ((1 << 52) - 1)) | (1 << 52);
        let shift = exponent - 1075;
        let mut number = Self::from_u64(mantissa);
        if shift < 0 {
            number = Self::from_u64(mantissa >> (-shift));
        } else {
            for _ in 0..shift {
                number.multiply_add(2, 0);
            }
        }
        Self { negative, ..number }.normalise()
    }

    pub fn is_negative(&self) -> bool {
        self.negative
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self.limbs.as_slice() {
            _ if self.negative => None,
            [] => Some(0),
            [low] => Some(u64::from(*low)),
            [low, high] => Some(u64::from(*high) << 32 | u64::from(*low)),
            _ => None,
        }
    }

    pub fn as_u16(&self) -> Option<u16> {
        match self.limbs.as_slice() {
            _ if self.negative => None,
            [] => Some(0),
            [limb] => u16::try_from(*limb).ok(),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        let text = self.decimal().ok()?;
        text.parse::<f64>().ok().filter(|value| value.is_finite())
    }
}

fn add_magnitudes(left: &[u32], right: &[u32]) -> Vec<u32> {
    let mut sum = Vec::with_capacity(left.len().max(right.len()) + 1);
    let mut carry = 0_u64;
    for index in 0..left.len().max(right.len()) {
        let total = u64::from(left.get(index).copied().unwrap_or(0))
            + u64::from(right.get(index).copied().unwrap_or(0))
            + carry;
        sum.push((total & 0xffff_ffff) as u32);
        carry = total >> 32;
    }
    if carry > 0 {
        sum.push((carry & 0xffff_ffff) as u32);
    }
    sum
}

fn subtract_magnitudes(larger: &[u32], smaller: &[u32]) -> Vec<u32> {
    let mut difference = Vec::with_capacity(larger.len());
    let mut borrow = 0_i64;
    for (index, &limb) in larger.iter().enumerate() {
        let mut value =
            i64::from(limb) - i64::from(smaller.get(index).copied().unwrap_or(0)) - borrow;
        borrow = 0;
        if value < 0 {
            value += 1 << 32;
            borrow = 1;
        }
        difference.push((value & 0xffff_ffff) as u32);
    }
    difference
}

fn compare_magnitudes(left: &[u32], right: &[u32]) -> Ordering {
    left.len()
        .cmp(&right.len())
        .then_with(|| left.iter().rev().cmp(right.iter().rev()))
}

fn ascii_form(text: &str) -> Option<String> {
    text.chars()
        .map(|character| {
            if character.is_ascii() {
                Some(character)
            } else if is_space(character) {
                Some(' ')
            } else {
                decimal_value(character).map(|value| char::from(b'0' + value))
            }
        })
        .collect()
}

fn strip_ascii_space(text: &str) -> &str {
    text.trim_matches(|character: char| character == ' ' || ('\t'..='\r').contains(&character))
}

pub fn parse_int(text: &str, base: u32) -> Result<PyInt, NotANumber> {
    let converted = ascii_form(text).ok_or(NotANumber)?;
    let mut rest = strip_ascii_space(&converted);
    let negative = rest.starts_with('-');
    if rest.starts_with(['-', '+']) {
        rest = rest.get(1..).unwrap_or("");
    }
    let prefix = match base {
        2 => Some("0b"),
        8 => Some("0o"),
        16 => Some("0x"),
        _ => None,
    };
    if let Some(prefix) = prefix
        && rest.len() >= 2
        && rest
            .get(..2)
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    {
        rest = rest.get(2..).unwrap_or("");
        rest = rest.strip_prefix('_').unwrap_or(rest);
    }
    if rest.is_empty() || rest.starts_with('_') || rest.ends_with('_') || rest.contains("__") {
        return Err(NotANumber);
    }
    let digits: Vec<u32> = rest
        .chars()
        .filter(|&character| character != '_')
        .map(|character| {
            character
                .to_digit(36)
                .filter(|&digit| digit < base)
                .ok_or(NotANumber)
        })
        .collect::<Result<_, _>>()?;
    if base == 10 && digits.len() > INTEGER_DIGIT_LIMIT {
        return Err(NotANumber);
    }
    let mut number = PyInt::zero();
    for digit in digits {
        number.multiply_add(u64::from(base), u64::from(digit));
    }
    number.negative = negative;
    Ok(number.normalise())
}

pub fn parse_float(text: &str) -> Result<f64, NotANumber> {
    let converted = ascii_form(text).ok_or(NotANumber)?;
    let trimmed = strip_ascii_space(&converted);
    let unsigned = trimmed.strip_prefix(['-', '+']).unwrap_or(trimmed);
    let lowered = unsigned.to_ascii_lowercase();
    if matches!(lowered.as_str(), "inf" | "infinity" | "nan") {
        return trimmed.parse::<f64>().map_err(|_| NotANumber);
    }
    let bytes = unsigned.as_bytes();
    let mut index = 0;
    let mut digits = 0;
    let digits_run = |index: &mut usize| {
        let mut count = 0;
        while bytes.get(*index).is_some_and(u8::is_ascii_digit)
            || (bytes.get(*index) == Some(&b'_')
                && count > 0
                && bytes.get(*index + 1).is_some_and(u8::is_ascii_digit))
        {
            if bytes.get(*index) != Some(&b'_') {
                count += 1;
            }
            *index += 1;
        }
        count
    };
    digits += digits_run(&mut index);
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        digits += digits_run(&mut index);
    }
    if digits == 0 {
        return Err(NotANumber);
    }
    if matches!(bytes.get(index), Some(b'e' | b'E')) {
        index += 1;
        if matches!(bytes.get(index), Some(b'-' | b'+')) {
            index += 1;
        }
        if digits_run(&mut index) == 0 {
            return Err(NotANumber);
        }
    }
    if index != bytes.len() {
        return Err(NotANumber);
    }
    trimmed
        .replace('_', "")
        .parse::<f64>()
        .map_err(|_| NotANumber)
}

pub fn float_repr(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_owned();
    }
    if value.is_infinite() {
        return if value < 0.0 { "-inf" } else { "inf" }.to_owned();
    }
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let exponent: i64 = exponent.parse().unwrap_or(0);
    let point = exponent + 1;
    let sign = if value.is_sign_negative() { "-" } else { "" };
    let length = i64::try_from(digits.len()).unwrap_or(0);
    let body = if point <= -4 || point > 16 {
        let (first, rest) = digits.split_at(1.min(digits.len()));
        let fraction = if rest.is_empty() {
            String::new()
        } else {
            format!(".{rest}")
        };
        let exponent_sign = if exponent < 0 { '-' } else { '+' };
        format!("{first}{fraction}e{exponent_sign}{:02}", exponent.abs())
    } else if point <= 0 {
        format!(
            "0.{}{digits}",
            "0".repeat(usize::try_from(-point).unwrap_or(0))
        )
    } else if point >= length {
        format!(
            "{digits}{}.0",
            "0".repeat(usize::try_from(point - length).unwrap_or(0))
        )
    } else {
        let (whole, fraction) = digits.split_at(usize::try_from(point).unwrap_or(0));
        format!("{whole}.{fraction}")
    };
    format!("{sign}{body}")
}

pub fn round_tenths(value: f64) -> f64 {
    format!("{value:.1}").parse().unwrap_or(value)
}

#[cfg(test)]
mod tests {
    use super::{PyInt, float_repr, parse_float, parse_int, round_tenths};

    fn decimal(text: &str, base: u32) -> Option<String> {
        parse_int(text, base)
            .ok()
            .map(|number| number.decimal().unwrap())
    }

    #[test]
    fn integers_parse_like_python_int() {
        assert_eq!(Some("15".to_owned()), decimal("0o17", 8));
        assert_eq!(Some("15".to_owned()), decimal("017", 8));
        assert_eq!(Some("31".to_owned()), decimal("1F", 16));
        assert_eq!(Some("-5".to_owned()), decimal(" -5\n", 10));
        assert_eq!(Some("159".to_owned()), decimal("\u{661}\u{665}\u{669}", 10));
        assert_eq!(None, decimal("", 2));
        assert_eq!(None, decimal("08", 8));
        assert!(parse_int(&"0".repeat(4301), 10).is_err());
        assert!(parse_int(&"1".repeat(4300), 10).is_ok());
        let huge = parse_int(&"f".repeat(4000), 16).unwrap();
        assert!(huge.decimal().is_err());
    }

    #[test]
    fn integers_compare_with_floats() {
        let sixteen = PyInt::from_u64(16);
        assert!(sixteen.equals_float(16.0));
        assert!(!sixteen.equals_float(16.5));
        assert!(PyInt::from_u64(1 << 60).equals_float(2_f64.powi(60)));
        assert!(PyInt::zero().equals_float(-0.0));
    }

    #[test]
    fn floats_print_like_python_repr() {
        assert_eq!("1e+16", float_repr(1e16));
        assert_eq!("1000000000000000.0", float_repr(1e15));
        assert_eq!("1e-05", float_repr(1e-5));
        assert_eq!("0.0001", float_repr(1e-4));
        assert_eq!(
            "1.2345678901234568e+17",
            float_repr(123_456_789_012_345_678.0)
        );
        assert_eq!("-0.0", float_repr(-0.0));
        assert_eq!("1500.0", float_repr(1.5e3));
        assert_eq!("-inf", float_repr(f64::NEG_INFINITY));
        assert_eq!(Ok(10.0), parse_float(" 1_0 "));
        assert_eq!(Ok(100_000.0), parse_float("1.e+5"));
        assert!(parse_float("1__0").is_err());
    }

    #[test]
    fn tenths_round_half_to_even_on_the_exact_value() {
        assert_eq!(0.2, round_tenths(0.25));
        assert_eq!(0.3, round_tenths(0.35));
        assert_eq!(2.7, round_tenths(2.675));
        assert_eq!(168.0, round_tenths(168.0));
    }
}
