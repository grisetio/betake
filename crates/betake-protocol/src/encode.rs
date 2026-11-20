use crate::decode::MAX_NESTING;
use crate::value::{FiniteF64, JsonString, Object, Value};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EncodeError {
    #[error("frame payload of {bytes} bytes exceeds the {limit}-byte limit")]
    FrameTooLarge { bytes: usize, limit: usize },
    #[error("message nests deeper than {limit} levels")]
    NestingTooDeep { limit: usize },
}

const FIXED_NOTATION_DIGITS: i32 = 16;
const SMALLEST_FIXED_EXPONENT: i32 = -4;

pub(crate) fn payload(message: &Object) -> Result<Vec<u8>, EncodeError> {
    let mut out = Vec::new();
    write_object(&mut out, message, 1)?;
    Ok(out)
}

fn write_value(out: &mut Vec<u8>, value: &Value, depth: usize) -> Result<(), EncodeError> {
    match value {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(true) => out.extend_from_slice(b"true"),
        Value::Bool(false) => out.extend_from_slice(b"false"),
        Value::Integer(integer) => out.extend_from_slice(integer.as_str().as_bytes()),
        Value::Float(float) => write_float(out, *float),
        Value::String(text) => write_string(out, text),
        Value::Array(items) => {
            enter(depth + 1)?;
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                write_value(out, item, depth + 1)?;
            }
            out.push(b']');
        }
        Value::Object(object) => write_object(out, object, depth + 1)?,
    }
    Ok(())
}

fn enter(depth: usize) -> Result<(), EncodeError> {
    if depth > MAX_NESTING {
        Err(EncodeError::NestingTooDeep { limit: MAX_NESTING })
    } else {
        Ok(())
    }
}

fn write_object(out: &mut Vec<u8>, object: &Object, depth: usize) -> Result<(), EncodeError> {
    enter(depth)?;
    out.push(b'{');
    for (index, (key, value)) in object.iter().enumerate() {
        if index > 0 {
            out.push(b',');
        }
        write_string(out, key);
        out.push(b':');
        write_value(out, value, depth)?;
    }
    out.push(b'}');
    Ok(())
}

fn write_string(out: &mut Vec<u8>, text: &JsonString) {
    out.push(b'"');
    for &unit in text.units() {
        match u8::try_from(unit) {
            Ok(b'"') => out.extend_from_slice(b"\\\""),
            Ok(b'\\') => out.extend_from_slice(b"\\\\"),
            Ok(b'\n') => out.extend_from_slice(b"\\n"),
            Ok(b'\r') => out.extend_from_slice(b"\\r"),
            Ok(b'\t') => out.extend_from_slice(b"\\t"),
            Ok(0x08) => out.extend_from_slice(b"\\b"),
            Ok(0x0c) => out.extend_from_slice(b"\\f"),
            Ok(byte @ b' '..=b'~') => out.push(byte),
            Ok(_) | Err(_) => out.extend_from_slice(format!("\\u{unit:04x}").as_bytes()),
        }
    }
    out.push(b'"');
}

fn write_float(out: &mut Vec<u8>, float: FiniteF64) {
    let value = float.get();
    if value.is_sign_negative() {
        out.push(b'-');
    }
    if value == 0.0 {
        out.extend_from_slice(b"0.0");
        return;
    }
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let digits: Vec<u8> = mantissa.bytes().filter(u8::is_ascii_digit).collect();
    let exponent = decimal_exponent(exponent);
    let point = exponent + 1;
    let digit_count = i32::try_from(digits.len()).unwrap_or(i32::MAX);
    if point <= SMALLEST_FIXED_EXPONENT || point > FIXED_NOTATION_DIGITS {
        let (first, rest) = digits.split_at(1.min(digits.len()));
        out.extend_from_slice(first);
        if !rest.is_empty() {
            out.push(b'.');
            out.extend_from_slice(rest);
        }
        out.extend_from_slice(
            format!(
                "e{}{:02}",
                if exponent < 0 { '-' } else { '+' },
                exponent.unsigned_abs()
            )
            .as_bytes(),
        );
    } else if point <= 0 {
        out.extend_from_slice(b"0.");
        out.extend(std::iter::repeat_n(b'0', point.unsigned_abs() as usize));
        out.extend_from_slice(&digits);
    } else if point >= digit_count {
        out.extend_from_slice(&digits);
        out.extend(std::iter::repeat_n(b'0', (point - digit_count) as usize));
        out.extend_from_slice(b".0");
    } else {
        let (whole, fraction) = digits.split_at(point as usize);
        out.extend_from_slice(whole);
        out.push(b'.');
        out.extend_from_slice(fraction);
    }
}

fn decimal_exponent(text: &str) -> i32 {
    let negative = text.starts_with('-');
    let magnitude = text
        .bytes()
        .filter(u8::is_ascii_digit)
        .fold(0_i32, |total, digit| total * 10 + i32::from(digit - b'0'));
    if negative { -magnitude } else { magnitude }
}

#[cfg(test)]
mod tests {
    use super::{EncodeError, payload};
    use crate::decode::MAX_NESTING;
    use crate::value::{FiniteF64, Object, Value};

    fn float_text(value: f64) -> String {
        let mut object = Object::new();
        object.insert("a", Value::Float(FiniteF64::new(value).unwrap()));
        let encoded = String::from_utf8(payload(&object).unwrap()).unwrap();
        encoded
            .trim_start_matches("{\"a\":")
            .trim_end_matches('}')
            .to_owned()
    }

    #[test]
    fn floats_print_as_python_repr_does() {
        for (value, text) in [
            (1.0, "1.0"),
            (-0.0, "-0.0"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (1e15, "1000000000000000.0"),
            (1e16, "1e+16"),
            (1.5e300, "1.5e+300"),
            (123.456, "123.456"),
            (0.1 + 0.2, "0.30000000000000004"),
            (5e-324, "5e-324"),
        ] {
            assert_eq!(text, float_text(value), "{value:e}");
        }
    }

    #[test]
    fn nesting_past_the_limit_is_refused() {
        let mut value = Value::Array(Vec::new());
        for _ in 0..MAX_NESTING {
            value = Value::Array(vec![value]);
        }
        let mut object = Object::new();
        object.insert("a", value);
        assert_eq!(
            Err(EncodeError::NestingTooDeep { limit: MAX_NESTING }),
            payload(&object)
        );
    }
}
