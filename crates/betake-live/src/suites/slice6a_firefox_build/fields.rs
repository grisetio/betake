use serde_json::{Map, Value};

use super::python::python_text_repr;
use crate::registry::{CaseError, CaseOutcome};

pub fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(number) if number.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

fn type_error(value: &Value, wanted: &str) -> CaseError {
    CaseError::error(
        "TypeError",
        format!("expected {wanted}, not {}", type_name(value)),
    )
}

pub fn object(value: &Value) -> CaseOutcome<&Map<String, Value>> {
    value.as_object().ok_or_else(|| type_error(value, "dict"))
}

pub fn key<'a>(value: &'a Value, name: &str) -> CaseOutcome<&'a Value> {
    object(value)?
        .get(name)
        .ok_or_else(|| CaseError::error("KeyError", python_text_repr(name)))
}

pub fn get<'a>(value: &'a Value, name: &str) -> CaseOutcome<Option<&'a Value>> {
    Ok(object(value)?.get(name).filter(|found| !found.is_null()))
}

pub fn contains(value: &Value, name: &str) -> CaseOutcome<bool> {
    match value {
        Value::Object(fields) => Ok(fields.contains_key(name)),
        Value::Array(items) => Ok(items.iter().any(|item| item.as_str() == Some(name))),
        Value::String(text) => Ok(text.contains(name)),
        Value::Null | Value::Bool(_) | Value::Number(_) => Err(CaseError::error(
            "TypeError",
            format!("argument of type '{}' is not iterable", type_name(value)),
        )),
    }
}

pub fn list(value: &Value) -> CaseOutcome<&[Value]> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| type_error(value, "list"))
}

pub fn text(value: &Value) -> CaseOutcome<&str> {
    value.as_str().ok_or_else(|| type_error(value, "str"))
}

pub fn number(value: &Value) -> CaseOutcome<f64> {
    match value {
        Value::Number(number) => number.as_f64().ok_or_else(|| type_error(value, "a number")),
        Value::Bool(flag) => Ok(f64::from(u8::from(*flag))),
        Value::Null | Value::String(_) | Value::Array(_) | Value::Object(_) => {
            Err(type_error(value, "a number"))
        }
    }
}

pub fn integer(value: &Value) -> CaseOutcome<i64> {
    match value {
        Value::Number(number) => number.as_i64().ok_or_else(|| type_error(value, "int")),
        Value::Bool(flag) => Ok(i64::from(*flag)),
        Value::Null | Value::String(_) | Value::Array(_) | Value::Object(_) => {
            Err(type_error(value, "int"))
        }
    }
}

pub fn numbers(value: &Value) -> CaseOutcome<Vec<f64>> {
    list(value)?.iter().map(number).collect()
}

pub fn index(items: &[Value], position: usize) -> CaseOutcome<&Value> {
    items
        .get(position)
        .ok_or_else(|| CaseError::error("IndexError", "list index out of range"))
}

pub fn last(items: &[Value]) -> CaseOutcome<&Value> {
    items
        .last()
        .ok_or_else(|| CaseError::error("IndexError", "list index out of range"))
}

pub fn path<'a>(value: &'a Value, names: &[&str]) -> CaseOutcome<&'a Value> {
    names.iter().try_fold(value, |found, name| key(found, name))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{contains, get, integer, key, list, number, path};
    use crate::registry::CaseError;

    #[test]
    fn missing_keys_and_wrong_types_raise_as_python_would() {
        assert_eq!(
            Err(CaseError::Error("KeyError: 'log'".into())),
            path(&json!({"page": {}}), &["page", "log"])
        );
        assert_eq!(
            Err(CaseError::Error(
                "TypeError: expected dict, not list".into()
            )),
            key(&json!([]), "page")
        );
        assert_eq!(
            Err(CaseError::Error(
                "TypeError: expected list, not NoneType".into()
            )),
            list(&json!(null))
        );
        assert_eq!(
            Err(CaseError::Error(
                "TypeError: expected a number, not str".into()
            )),
            number(&json!("1"))
        );
        assert_eq!(
            Err(CaseError::Error(
                "TypeError: expected int, not float".into()
            )),
            integer(&json!(1.5))
        );
        assert_eq!(Ok(None), get(&json!({"capture": null}), "capture"));
        assert_eq!(Ok(true), contains(&json!({"error": null}), "error"));
    }
}
