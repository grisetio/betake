use betake_protocol::Value;

use super::repr::PythonText;

const I64_SPAN: f64 = 9_223_372_036_854_775_808.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RoundError {
    #[error("cannot convert float infinity to integer")]
    Infinite,
    #[error("cannot convert float NaN to integer")]
    NotANumber,
    #[error("the rounded value lies outside the 64-bit range")]
    BeyondI64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("unhashable type")]
pub struct Unhashable;

pub fn python_max(first: f64, second: f64) -> f64 {
    if second > first { second } else { first }
}

pub fn round_half_even(value: f64) -> Result<i64, RoundError> {
    if value.is_nan() {
        return Err(RoundError::NotANumber);
    }
    if value.is_infinite() {
        return Err(RoundError::Infinite);
    }
    let rounded = value.round_ties_even();
    if (-I64_SPAN..I64_SPAN).contains(&rounded) {
        format!("{rounded:.0}")
            .parse()
            .map_err(|_| RoundError::BeyondI64)
    } else {
        Err(RoundError::BeyondI64)
    }
}

fn integral_text(value: f64) -> Option<String> {
    (value.fract() == 0.0).then(|| {
        let text = format!("{value:.0}");
        if text == "-0" { "0".to_owned() } else { text }
    })
}

fn number_text(value: &Value) -> Option<Option<String>> {
    match value {
        Value::Bool(flag) => Some(Some(if *flag { "1" } else { "0" }.to_owned())),
        Value::Integer(integer) => Some(Some(integer.as_str().to_owned())),
        Value::Float(float) => Some(integral_text(float.get())),
        Value::Null | Value::String(_) | Value::Array(_) | Value::Object(_) => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PythonKey {
    None,
    Integral(String),
    Fraction(u64),
    Text(PythonText),
}

pub fn python_key(value: &Value) -> Result<PythonKey, Unhashable> {
    match value {
        Value::Array(_) | Value::Object(_) => Err(Unhashable),
        Value::Null => Ok(PythonKey::None),
        Value::String(text) => Ok(PythonKey::Text(PythonText::from_json(text))),
        Value::Float(float) if float.get().fract() != 0.0 => {
            Ok(PythonKey::Fraction(float.get().to_bits()))
        }
        Value::Bool(_) | Value::Integer(_) | Value::Float(_) => Ok(PythonKey::Integral(
            number_text(value).flatten().unwrap_or_default(),
        )),
    }
}

pub fn python_eq(first: &Value, second: &Value) -> bool {
    match (first, second) {
        (Value::Float(first), Value::Float(second)) => first.get() == second.get(),
        (Value::Null, Value::Null) => true,
        (Value::String(first), Value::String(second)) => {
            PythonText::from_json(first) == PythonText::from_json(second)
        }
        (Value::Array(first), Value::Array(second)) => {
            first.len() == second.len()
                && first
                    .iter()
                    .zip(second)
                    .all(|(first, second)| python_eq(first, second))
        }
        (Value::Object(first), Value::Object(second)) => {
            first.len() == second.len()
                && first.iter().all(|(key, value)| {
                    second
                        .iter()
                        .any(|(other_key, other)| key == other_key && python_eq(value, other))
                })
        }
        _ => match (number_text(first), number_text(second)) {
            (Some(Some(first)), Some(Some(second))) => first == second,
            (Some(_) | None, Some(_) | None) => false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{RoundError, round_half_even};

    #[test]
    fn halves_round_to_even_and_python_big_integers_stay_out_of_range() {
        assert_eq!(Ok(2), round_half_even(2.5));
        assert_eq!(Ok(-2), round_half_even(-2.5));
        assert_eq!(Ok(0), round_half_even(-0.5));
        assert_eq!(Ok(9_200_000_000_000_000_000), round_half_even(9.2e18));
        assert_eq!(Err(RoundError::BeyondI64), round_half_even(1e30));
        assert_eq!(
            Err(RoundError::Infinite),
            round_half_even(f64::NEG_INFINITY)
        );
        assert_eq!(Err(RoundError::NotANumber), round_half_even(f64::NAN));
    }
}
