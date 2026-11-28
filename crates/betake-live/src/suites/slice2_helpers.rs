use serde::Serialize;
use serde_json::Value;

use crate::harness::{LiveHarness, snapshot_ref};
use crate::registry::{CaseContext, CaseError, CaseOutcome, shown};

pub fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_) => {
            value.to_string()
        }
    }
}

pub fn number(value: &Value) -> CaseOutcome<f64> {
    value
        .as_f64()
        .ok_or_else(|| CaseError::error("TypeError", format!("{value} is not a number")))
}

pub fn integer(value: &Value) -> CaseOutcome<i64> {
    value
        .as_i64()
        .ok_or_else(|| CaseError::error("TypeError", format!("{value} is not an integer")))
}

pub fn items(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

pub fn content(value: &Value) -> String {
    text(&value["content"])
}

pub fn at_ref(content: &str, needle: &str) -> CaseOutcome<String> {
    Ok(format!("@{}", snapshot_ref(content, needle)?))
}

pub fn write_fixture(harness: &LiveHarness, name: &str, source: &str) -> CaseOutcome<String> {
    let path = harness.root.join("fixture-pages").join(name);
    std::fs::write(&path, source).map_err(|error| {
        CaseError::error("FileNotFoundError", format!("{}: {error}", path.display()))
    })?;
    Ok(harness.pages.url(name))
}

pub fn pairs(rows: &Value, first: &str, second: &str) -> Value {
    Value::Array(
        items(rows)
            .iter()
            .map(|row| Value::Array(vec![row[first].clone(), row[second].clone()]))
            .collect(),
    )
}

pub fn field(rows: &Value, key: &str) -> Value {
    Value::Array(items(rows).iter().map(|row| row[key].clone()).collect())
}

pub fn first_with<'a>(rows: &'a Value, key: &str, wanted: &str) -> CaseOutcome<&'a Value> {
    items(rows)
        .iter()
        .find(|row| row[key].as_str() == Some(wanted))
        .ok_or_else(|| {
            CaseError::error(
                "StopIteration",
                format!("no row with {key} {wanted} in {rows}"),
            )
        })
}

fn with_message(standard: String, message: &str) -> String {
    if message.is_empty() {
        standard
    } else {
        format!("{standard} : {message}")
    }
}

pub trait Checks {
    fn assert_less(&self, left: f64, right: f64, message: &str) -> CaseOutcome;
    fn assert_greater(&self, left: f64, right: f64, message: &str) -> CaseOutcome;
    fn assert_greater_equal(&self, left: f64, right: f64, message: &str) -> CaseOutcome;
    fn assert_almost(&self, expected: f64, actual: f64, delta: f64) -> CaseOutcome;
    fn assert_has_key(&self, key: &str, object: &Value) -> CaseOutcome;
    fn assert_is(&self, expected: bool, actual: &Value) -> CaseOutcome;
    fn assert_eq_shown(
        &self,
        expected: impl Serialize,
        actual: impl Serialize,
        shown_on_failure: &impl Serialize,
    ) -> CaseOutcome;
}

impl Checks for CaseContext<'_> {
    fn assert_less(&self, left: f64, right: f64, message: &str) -> CaseOutcome {
        if left < right {
            return Ok(());
        }
        self.fail(with_message(
            format!("{left} not less than {right}"),
            message,
        ))
    }

    fn assert_greater(&self, left: f64, right: f64, message: &str) -> CaseOutcome {
        if left > right {
            return Ok(());
        }
        self.fail(with_message(
            format!("{left} not greater than {right}"),
            message,
        ))
    }

    fn assert_greater_equal(&self, left: f64, right: f64, message: &str) -> CaseOutcome {
        if left >= right {
            return Ok(());
        }
        self.fail(with_message(
            format!("{left} not greater than or equal to {right}"),
            message,
        ))
    }

    fn assert_almost(&self, expected: f64, actual: f64, delta: f64) -> CaseOutcome {
        let difference = (expected - actual).abs();
        if difference <= delta {
            return Ok(());
        }
        self.fail(format!(
            "{expected} != {actual} within {delta} delta ({difference} difference)"
        ))
    }

    fn assert_has_key(&self, key: &str, object: &Value) -> CaseOutcome {
        if object.get(key).is_some() {
            return Ok(());
        }
        self.fail(format!("{} not found in {}", shown(&key), shown(object)))
    }

    fn assert_is(&self, expected: bool, actual: &Value) -> CaseOutcome {
        if actual.as_bool() == Some(expected) {
            return Ok(());
        }
        self.fail(format!("{} is not {expected}", shown(actual)))
    }

    fn assert_eq_shown(
        &self,
        expected: impl Serialize,
        actual: impl Serialize,
        shown_on_failure: &impl Serialize,
    ) -> CaseOutcome {
        self.assert_eq_msg(expected, actual, &shown(shown_on_failure))
    }
}
