use std::io;

use betake_protocol::{DuplicateKeys, JsonString, Object, Value, Violation, decode_payload_with};

#[derive(Debug, thiserror::Error)]
pub(crate) enum ReadError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    NotAnObject(Violation),
    #[error(transparent)]
    Malformed(Violation),
}

pub(crate) fn loaded_object(content: io::Result<Vec<u8>>) -> Result<Object, ReadError> {
    decode_payload_with(&content?, DuplicateKeys::LastWins).map_err(|violation| match violation {
        Violation::NotAnObject { .. } => ReadError::NotAnObject(violation),
        Violation::InvalidUtf8 { .. }
        | Violation::MalformedJson { .. }
        | Violation::NestedTooDeep { .. }
        | Violation::IntegerTooLong { .. }
        | Violation::DuplicateKey { .. }
        | Violation::NonFiniteNumber { .. }
        | Violation::MalformedFrame { .. }
        | Violation::FrameTooLarge { .. } => ReadError::Malformed(violation),
    })
}

pub(crate) fn object(value: &Value) -> Option<&Object> {
    match value {
        Value::Object(object) => Some(object),
        Value::Null
        | Value::Bool(_)
        | Value::Integer(_)
        | Value::Float(_)
        | Value::String(_)
        | Value::Array(_) => None,
    }
}

pub(crate) fn array(value: &Value) -> Option<&[Value]> {
    match value {
        Value::Array(items) => Some(items),
        Value::Null
        | Value::Bool(_)
        | Value::Integer(_)
        | Value::Float(_)
        | Value::String(_)
        | Value::Object(_) => None,
    }
}

pub(crate) fn string(value: &Value) -> Option<&JsonString> {
    match value {
        Value::String(text) => Some(text),
        Value::Null
        | Value::Bool(_)
        | Value::Integer(_)
        | Value::Float(_)
        | Value::Array(_)
        | Value::Object(_) => None,
    }
}

pub(crate) fn is_bool(value: Option<&Value>, expected: bool) -> bool {
    value == Some(&Value::Bool(expected))
}

pub(crate) fn is_text(value: &Value, expected: &str) -> bool {
    string(value).is_some_and(|text| *text == JsonString::from(expected))
}

pub(crate) fn python_equals_integer(value: &Value, expected: i64) -> bool {
    match value {
        Value::Bool(flag) => i64::from(*flag) == expected,
        Value::Integer(integer) => integer.as_i64() == Some(expected),
        Value::Float(float) => {
            let whole = i128::from(expected);
            float.get().fract() == 0.0 && format!("{:.0}", float.get()).parse::<i128>() == Ok(whole)
        }
        Value::Null | Value::String(_) | Value::Array(_) | Value::Object(_) => false,
    }
}

pub(crate) fn python_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Integer(integer) => integer.as_str() != "0",
        Value::Float(float) => float.get() != 0.0,
        Value::String(text) => !text.units().is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(object) => !object.is_empty(),
    }
}

pub(crate) fn python_string_literal(text: &str) -> String {
    let mut out = String::new();
    write_units(&mut out, text.encode_utf16());
    out
}

pub(crate) fn python_dumps_sorted(value: &Value) -> String {
    let mut out = String::new();
    write_sorted(&mut out, value);
    out
}

fn write_sorted(out: &mut String, value: &Value) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Integer(integer) => out.push_str(integer.as_str()),
        Value::Float(float) => out.push_str(&float.to_string()),
        Value::String(text) => write_units(out, text.units().iter().copied()),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_sorted(out, item);
            }
            out.push(']');
        }
        Value::Object(object) => {
            let mut members: Vec<(Vec<u32>, &JsonString, &Value)> = object
                .iter()
                .map(|(name, member)| (code_points(name), name, member))
                .collect();
            members.sort_by(|left, right| left.0.cmp(&right.0));
            out.push('{');
            for (index, (_, name, member)) in members.into_iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_units(out, name.units().iter().copied());
                out.push_str(": ");
                write_sorted(out, member);
            }
            out.push('}');
        }
    }
}

fn code_points(text: &JsonString) -> Vec<u32> {
    char::decode_utf16(text.units().iter().copied())
        .map(|unit| match unit {
            Ok(character) => u32::from(character),
            Err(lone) => u32::from(lone.unpaired_surrogate()),
        })
        .collect()
}

fn write_units(out: &mut String, units: impl Iterator<Item = u16>) {
    out.push('"');
    for unit in units {
        match u8::try_from(unit) {
            Ok(b'"') => out.push_str("\\\""),
            Ok(b'\\') => out.push_str("\\\\"),
            Ok(b'\n') => out.push_str("\\n"),
            Ok(b'\r') => out.push_str("\\r"),
            Ok(b'\t') => out.push_str("\\t"),
            Ok(0x08) => out.push_str("\\b"),
            Ok(0x0c) => out.push_str("\\f"),
            Ok(byte @ b' '..=b'~') => out.push(char::from(byte)),
            Ok(_) | Err(_) => out.push_str(&format!("\\u{unit:04x}")),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use betake_protocol::{FiniteF64, Integer, Value};

    use super::python_equals_integer;

    #[test]
    fn a_number_equals_an_integer_as_python_compares_them() {
        let float = |value: f64| Value::Float(FiniteF64::new(value).unwrap());
        assert!(python_equals_integer(&float(4242.0), 4242));
        assert!(python_equals_integer(&float(-0.0), 0));
        assert!(!python_equals_integer(&float(4242.5), 4242));
        assert!(!python_equals_integer(&float(1e300), i64::MAX));
        assert!(python_equals_integer(
            &Value::Integer(Integer::from(7_i64)),
            7
        ));
        assert!(python_equals_integer(&Value::Bool(true), 1));
        assert!(!python_equals_integer(&Value::Null, 0));
    }
}
