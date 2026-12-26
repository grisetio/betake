use betake_protocol::{Integer, JsonString, Value};
use betake_registry::{Argument, POINTER_COORDINATE_LIMIT, Shape, ValueType, WIRE_INTEGER_LIMIT};
use betake_values::{CanonicalUrl, UrlRefusal};

const REF_PREFIX: &str = "@e";
const DURATION_UNITS: [(&str, u128); 4] =
    [("ms", 1), ("s", 1_000), ("m", 60_000), ("h", 3_600_000)];
const WHOLE_FRACTION_DIGITS: usize = 7;
const POINT_NUMBERS: usize = 2;
const BOX_NUMBERS: usize = 4;
const BOX_SIDES_FROM: usize = 2;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Problem {
    #[error("must be a file path")]
    NotAFilePath,
    #[error("must be a broker ref such as @e1")]
    NotARef,
    #[error("refused: {0}")]
    Url(UrlRefusal),
    #[error("is not a valid identifier")]
    NotAnIdentifier,
    #[error("must be a positive integer")]
    NotAPositiveInteger,
    #[error("must be zero or a positive integer")]
    NotANonNegativeInteger,
    #[error("must not exceed {0}")]
    AboveMaximum(u64),
    #[error("must be a positive duration with ms, s, m, or h units")]
    NotADuration,
    #[error("must resolve to whole positive milliseconds")]
    FractionalMilliseconds,
    #[error("must not exceed {0} milliseconds")]
    AboveMaximumDuration(u64),
    #[error("must be one of: {}", .0.join(", "))]
    NotAChoice(&'static [&'static str]),
    #[error("must be two whole pixel numbers such as 40,12")]
    NotAPoint,
    #[error("must be a nonzero pixel offset such as -40,0")]
    NotAnOffset,
    #[error("must be a pixel box X,Y,WIDTH,HEIGHT such as 40,12,200,80")]
    NotABox,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{label} {problem}")]
pub struct ValueRefusal {
    pub label: &'static str,
    pub problem: Problem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NumberProblem {
    Malformed,
    AboveMaximum,
}

fn natural(text: &str, maximum: u64) -> Result<u64, NumberProblem> {
    let well_formed = match text.as_bytes() {
        [b'0'] => true,
        [b'1'..=b'9', rest @ ..] => rest.iter().all(u8::is_ascii_digit),
        _ => false,
    };
    if !well_formed {
        return Err(NumberProblem::Malformed);
    }
    text.parse::<u64>()
        .ok()
        .filter(|number| *number <= maximum)
        .ok_or(NumberProblem::AboveMaximum)
}

fn signed(text: &str, maximum: u64) -> Result<i64, NumberProblem> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(digits) if text != "-0" => (true, digits),
        Some(_) | None => (false, text),
    };
    let magnitude =
        i64::try_from(natural(digits, maximum)?).map_err(|_| NumberProblem::AboveMaximum)?;
    Ok(if negative { -magnitude } else { magnitude })
}

fn numbers<T>(
    text: &str,
    count: usize,
    parse: impl Fn(&str, u64) -> Result<T, NumberProblem>,
) -> Option<Vec<T>> {
    let parts: Vec<&str> = text.split(',').collect();
    if parts.len() != count {
        return None;
    }
    parts
        .into_iter()
        .map(|part| parse(part, u64::from(POINTER_COORDINATE_LIMIT)).ok())
        .collect()
}

pub fn is_ref(text: &str) -> bool {
    text.strip_prefix(REF_PREFIX)
        .is_some_and(|digits| natural(digits, WIRE_INTEGER_LIMIT).is_ok_and(|number| number > 0))
}

fn is_identifier(text: &str) -> bool {
    match text.as_bytes() {
        [first, rest @ ..] => {
            first.is_ascii_alphanumeric()
                && rest
                    .iter()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(byte))
        }
        [] => false,
    }
}

fn duration(text: &str, maximum: u64) -> Result<u64, Problem> {
    let (number, unit) = DURATION_UNITS
        .iter()
        .find_map(|(suffix, unit)| text.strip_suffix(suffix).map(|number| (number, *unit)))
        .ok_or(Problem::NotADuration)?;
    let (whole, fraction) = match number.split_once('.') {
        Some((whole, fraction)) => (whole, fraction),
        None => (number, ""),
    };
    let whole_is_natural =
        whole.is_empty() || natural(whole, u64::MAX) != Err(NumberProblem::Malformed);
    let fraction_is_digits = fraction.bytes().all(|byte| byte.is_ascii_digit());
    if !whole_is_natural || !fraction_is_digits || (whole.is_empty() && fraction.is_empty()) {
        return Err(Problem::NotADuration);
    }
    let whole = if whole.is_empty() { "0" } else { whole };
    let fraction = fraction.trim_end_matches('0');
    if whole.len() > maximum.to_string().len() {
        return Err(Problem::AboveMaximumDuration(maximum));
    }
    if fraction.len() > WHOLE_FRACTION_DIGITS {
        return Err(Problem::FractionalMilliseconds);
    }
    let digits = |text: &str| {
        text.bytes()
            .fold(0_u128, |sum, byte| sum * 10 + u128::from(byte - b'0'))
    };
    let scale = fraction.bytes().fold(1_u128, |scale, _| scale * 10);
    let scaled = (digits(whole) * scale + digits(fraction)) * unit;
    if scaled % scale != 0 || scaled < scale {
        return Err(Problem::FractionalMilliseconds);
    }
    u64::try_from(scaled / scale)
        .ok()
        .filter(|milliseconds| *milliseconds <= maximum)
        .ok_or(Problem::AboveMaximumDuration(maximum))
}

fn text(text: &str) -> Value {
    Value::String(JsonString::from(text))
}

fn list<T: Into<Integer>>(numbers: Vec<T>) -> Value {
    Value::Array(
        numbers
            .into_iter()
            .map(|number| Value::Integer(number.into()))
            .collect(),
    )
}

fn convert(value: ValueType, raw: &str) -> Result<Value, Problem> {
    match value {
        ValueType::Text | ValueType::Engine => Ok(text(raw)),
        ValueType::File => {
            if raw.is_empty() {
                Err(Problem::NotAFilePath)
            } else {
                Ok(text(raw))
            }
        }
        ValueType::Ref => {
            if is_ref(raw) {
                Ok(text(raw))
            } else {
                Err(Problem::NotARef)
            }
        }
        ValueType::Url => CanonicalUrl::parse(raw)
            .map(|url| text(url.as_str()))
            .map_err(Problem::Url),
        ValueType::Identifier => {
            if is_identifier(raw) {
                Ok(text(raw))
            } else {
                Err(Problem::NotAnIdentifier)
            }
        }
        ValueType::PositiveInteger { maximum, .. } => {
            let maximum = maximum.get();
            match natural(raw, maximum) {
                Ok(number) if number > 0 => Ok(Value::Integer(Integer::from(number))),
                Ok(_) | Err(NumberProblem::Malformed) => Err(Problem::NotAPositiveInteger),
                Err(NumberProblem::AboveMaximum) => Err(Problem::AboveMaximum(maximum)),
            }
        }
        ValueType::NonNegativeInteger { maximum } => {
            let maximum = maximum.get();
            match natural(raw, maximum) {
                Ok(number) => Ok(Value::Integer(Integer::from(number))),
                Err(NumberProblem::Malformed) => Err(Problem::NotANonNegativeInteger),
                Err(NumberProblem::AboveMaximum) => Err(Problem::AboveMaximum(maximum)),
            }
        }
        ValueType::Duration { maximum, .. } => duration(raw, maximum.get())
            .map(|milliseconds| Value::Integer(Integer::from(milliseconds))),
        ValueType::Choice { choices, .. } => {
            if choices.contains(&raw) {
                Ok(text(raw))
            } else {
                Err(Problem::NotAChoice(choices))
            }
        }
        ValueType::Point => numbers(raw, POINT_NUMBERS, natural)
            .map(list)
            .ok_or(Problem::NotAPoint),
        ValueType::Offset => numbers(raw, POINT_NUMBERS, signed)
            .filter(|offset| offset.iter().any(|number| *number != 0))
            .map(list)
            .ok_or(Problem::NotAnOffset),
        ValueType::Box => numbers(raw, BOX_NUMBERS, natural)
            .filter(|numbers| numbers.iter().skip(BOX_SIDES_FROM).all(|side| *side > 0))
            .map(list)
            .ok_or(Problem::NotABox),
    }
}

pub fn value_type(argument: &Argument) -> Option<(&'static str, ValueType)> {
    match argument.shape {
        Shape::Positional { metavar, value, .. }
        | Shape::Repeated { metavar, value, .. }
        | Shape::Named { metavar, value, .. } => Some((metavar, value)),
        Shape::Switch { .. } => None,
    }
}

pub fn parse(argument: &Argument, raw: &str) -> Result<Value, ValueRefusal> {
    match value_type(argument) {
        Some((label, value)) => {
            convert(value, raw).map_err(|problem| ValueRefusal { label, problem })
        }
        None => Ok(Value::Bool(true)),
    }
}

#[cfg(test)]
mod tests {
    use betake_registry::{BROWSER_TIMER_LIMIT_MS, WIRE_INTEGER_LIMIT};

    use super::{Problem, duration, is_ref};

    #[test]
    fn a_duration_is_whole_milliseconds_in_the_forms_help_shows() {
        let accepted = [
            ("1ms", 1),
            ("1.5s", 1_500),
            ("0.001s", 1),
            ("0.50m", 30_000),
            ("2h", 7_200_000),
            ("2147483647ms", BROWSER_TIMER_LIMIT_MS),
            (".5s", 500),
            ("5.s", 5_000),
            ("1.001s", 1_001),
        ];
        for (text, milliseconds) in accepted {
            assert_eq!(
                Ok(milliseconds),
                duration(text, BROWSER_TIMER_LIMIT_MS),
                "{text}"
            );
        }
        for text in [
            "", "5", ".s", "s", "05s", "1.5.0s", ".-5s", "+5s", "5 s", "5S", "٥s", "1e3ms", "1_0s",
        ] {
            assert_eq!(
                Err(Problem::NotADuration),
                duration(text, WIRE_INTEGER_LIMIT),
                "{text}"
            );
        }
        for text in ["0s", "0.5ms", "1.0005s", "0.0000005h", "0.00000001h"] {
            assert_eq!(
                Err(Problem::FractionalMilliseconds),
                duration(text, WIRE_INTEGER_LIMIT),
                "{text}"
            );
        }
        for text in [
            "2147483648ms",
            "597h",
            "99999999999999999999999999999999999999999h",
        ] {
            assert_eq!(
                Err(Problem::AboveMaximumDuration(BROWSER_TIMER_LIMIT_MS)),
                duration(text, BROWSER_TIMER_LIMIT_MS),
                "{text}"
            );
        }
    }

    #[test]
    fn a_ref_is_ascii_digits_without_a_leading_zero_within_the_wire_limit() {
        for text in ["@e1", "@e12", "@e9007199254740991"] {
            assert!(is_ref(text), "{text}");
        }
        for text in [
            "@e0",
            "@e01",
            "@e",
            "e1",
            "@E1",
            "@e1٣",
            "@e9007199254740992",
            "@e+1",
        ] {
            assert!(!is_ref(text), "{text}");
        }
    }
}
