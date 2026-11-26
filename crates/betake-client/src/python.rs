use std::fmt::Write as _;

use betake_protocol::{JsonString, Object, Value, float_repr};
use unicode_general_category::{GeneralCategory, get_general_category};

use crate::number::{Int, Number};
use crate::text::{Piece, Text, code_points};

static NONE: Value = Value::Null;

pub fn get<'a>(object: &'a Object, key: &str) -> &'a Value {
    object.get(key).unwrap_or(&NONE)
}

pub fn get_or<'a>(object: &'a Object, key: &str, default: &'a Value) -> &'a Value {
    object.get(key).unwrap_or(default)
}

pub fn has(object: &Object, key: &str) -> bool {
    object.get(key).is_some()
}

pub fn is_none(value: &Value) -> bool {
    matches!(value, Value::Null)
}

pub fn is_true(value: &Value) -> bool {
    matches!(value, Value::Bool(true))
}

pub fn is_false(value: &Value) -> bool {
    matches!(value, Value::Bool(false))
}

pub fn string(value: &Value) -> Option<&JsonString> {
    if let Value::String(text) = value {
        Some(text)
    } else {
        None
    }
}

pub fn optional_string(value: &Value) -> Option<Option<&JsonString>> {
    match value {
        Value::Null => Some(None),
        Value::String(text) => Some(Some(text)),
        Value::Bool(_)
        | Value::Integer(_)
        | Value::Float(_)
        | Value::Array(_)
        | Value::Object(_) => None,
    }
}

pub fn boolean(value: &Value) -> Option<bool> {
    if let Value::Bool(flag) = value {
        Some(*flag)
    } else {
        None
    }
}

pub fn integer(value: &Value) -> Option<Int> {
    if let Value::Integer(integer) = value {
        Some(Int::from_integer(integer))
    } else {
        None
    }
}

pub fn integer_or_bool(value: &Value) -> Option<Int> {
    match value {
        Value::Integer(integer) => Some(Int::from_integer(integer)),
        Value::Bool(flag) => Some(Int::of(i64::from(*flag))),
        Value::Null | Value::Float(_) | Value::String(_) | Value::Array(_) | Value::Object(_) => {
            None
        }
    }
}

pub fn number(value: &Value) -> Option<Number> {
    match value {
        Value::Integer(integer) => Some(Number::Int(Int::from_integer(integer))),
        Value::Float(float) => Some(Number::Float(float.get())),
        Value::Null | Value::Bool(_) | Value::String(_) | Value::Array(_) | Value::Object(_) => {
            None
        }
    }
}

pub fn number_or_bool(value: &Value) -> Option<Number> {
    match value {
        Value::Bool(flag) => Some(Number::Int(Int::of(i64::from(*flag)))),
        Value::Null
        | Value::Integer(_)
        | Value::Float(_)
        | Value::String(_)
        | Value::Array(_)
        | Value::Object(_) => number(value),
    }
}

pub fn list(value: &Value) -> Option<&[Value]> {
    if let Value::Array(items) = value {
        Some(items)
    } else {
        None
    }
}

pub fn mapping(value: &Value) -> Option<&Object> {
    if let Value::Object(object) = value {
        Some(object)
    } else {
        None
    }
}

pub fn equals_text(value: &Value, text: &str) -> bool {
    string(value).is_some_and(|found| Text::from(found).is(text))
}

pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Integer(integer) => !Int::from_integer(integer).is_zero(),
        Value::Float(float) => float.get() != 0.0,
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(object) => !object.is_empty(),
    }
}

pub fn is_hashable(value: &Value) -> bool {
    !matches!(value, Value::Array(_) | Value::Object(_))
}

pub fn str_of(value: &Value) -> Text {
    if let Value::String(text) = value {
        Text::from(text)
    } else {
        repr_of(value)
    }
}

pub fn repr_of(value: &Value) -> Text {
    let mut text = Text::new();
    write_repr(&mut text, value);
    text
}

fn write_repr(text: &mut Text, value: &Value) {
    match value {
        Value::Null => text.push_str("None"),
        Value::Bool(true) => text.push_str("True"),
        Value::Bool(false) => text.push_str("False"),
        Value::Integer(integer) => text.push_str(integer.as_str()),
        Value::Float(float) => text.push_str(&float_repr(*float)),
        Value::String(string) => string_repr(string).append_to(text),
        Value::Array(items) => {
            text.push_str("[");
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    text.push_str(", ");
                }
                write_repr(text, item);
            }
            text.push_str("]");
        }
        Value::Object(object) => {
            text.push_str("{");
            for (index, (key, item)) in object.iter().enumerate() {
                if index > 0 {
                    text.push_str(", ");
                }
                string_repr(key).append_to(text);
                text.push_str(": ");
                write_repr(text, item);
            }
            text.push_str("}");
        }
    }
}

fn is_printable(code_point: u32) -> bool {
    code_point == u32::from(' ')
        || !matches!(
            char::from_u32(code_point).map_or(GeneralCategory::Surrogate, get_general_category),
            GeneralCategory::Control
                | GeneralCategory::Format
                | GeneralCategory::Surrogate
                | GeneralCategory::PrivateUse
                | GeneralCategory::Unassigned
                | GeneralCategory::LineSeparator
                | GeneralCategory::ParagraphSeparator
                | GeneralCategory::SpaceSeparator
        )
}

pub fn string_repr(string: &JsonString) -> Text {
    let points: Vec<u32> = code_points(string.units()).collect();
    let has = |wanted: char| points.contains(&u32::from(wanted));
    let quote = if has('\'') && !has('"') { '"' } else { '\'' };
    let mut out = String::new();
    let mut text = Text::new();
    out.push(quote);
    for point in points {
        match char::from_u32(point) {
            Some(letter) if letter == quote || letter == '\\' => {
                out.push('\\');
                out.push(letter);
            }
            Some('\t') => out.push_str("\\t"),
            Some('\n') => out.push_str("\\n"),
            Some('\r') => out.push_str("\\r"),
            Some(letter) if letter < ' ' || letter == '\x7f' => {
                let _ = write!(out, "\\x{point:02x}");
            }
            Some(letter) if letter.is_ascii() || is_printable(point) => out.push(letter),
            Some(_) | None if point <= 0xff => {
                let _ = write!(out, "\\x{point:02x}");
            }
            Some(_) | None if point <= 0xffff => {
                let _ = write!(out, "\\u{point:04x}");
            }
            Some(_) | None => {
                let _ = write!(out, "\\U{point:08x}");
            }
        }
    }
    out.push(quote);
    text.push_str(&out);
    text
}

#[cfg(test)]
mod tests {
    use betake_protocol::{Value, decode_payload};

    use super::{get, repr_of, str_of, truthy};

    #[test]
    fn values_print_as_python_prints_them() {
        let object = decode_payload(
            br#"{"a":[1,2.0,true,null,"it's",{"k":"v\n"}],"s":"plain","e":"\ud800\u00e9"}"#,
        )
        .unwrap();
        assert!(str_of(get(&object, "a")).is("[1, 2.0, True, None, \"it's\", {'k': 'v\\n'}]"));
        assert!(str_of(get(&object, "s")).is("plain"));
        assert!(repr_of(get(&object, "e")).is("'\\ud800é'"));
        assert!(str_of(get(&object, "missing")).is("None"));
    }

    #[test]
    fn truth_follows_python() {
        let object =
            decode_payload(br#"{"z":0,"f":0.0,"s":"","l":[],"o":{},"n":-1,"t":"x"}"#).unwrap();
        for key in ["z", "f", "s", "l", "o", "missing"] {
            assert!(!truthy(get(&object, key)), "{key}");
        }
        assert!(truthy(get(&object, "n")));
        assert!(truthy(get(&object, "t")));
        assert!(truthy(&Value::Bool(true)));
    }
}
