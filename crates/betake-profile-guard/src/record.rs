use serde_json::Value;

use crate::python::json_string;

const AUTHORITY_VERSION: i64 = 1;
const AUTHORITY_KIND: &str = "betake-profile-authority";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AuthorityRecord {
    pub(crate) profile: String,
    pub(crate) hostname: String,
    pub(crate) pid: i64,
    pub(crate) process_start: String,
}

impl AuthorityRecord {
    pub(crate) fn encode(&self) -> Vec<u8> {
        format!(
            "{{\"hostname\":{},\"kind\":{},\"pid\":{},\"process_start\":{},\"profile\":{},\"version\":{}}}",
            json_string(&self.hostname),
            json_string(AUTHORITY_KIND),
            self.pid,
            json_string(&self.process_start),
            json_string(&self.profile),
            AUTHORITY_VERSION,
        )
        .into_bytes()
    }

    pub(crate) fn decode(payload: &[u8]) -> Option<Self> {
        let document: Value = serde_json::from_slice(payload).ok()?;
        let document = document.as_object()?;
        if !document.get("version").is_some_and(equals_the_version)
            || document.get("kind").and_then(Value::as_str) != Some(AUTHORITY_KIND)
        {
            return None;
        }
        let pid = match document.get("pid")? {
            Value::Number(number) if !number.is_f64() => number.as_i64()?,
            Value::Number(_)
            | Value::Null
            | Value::Bool(_)
            | Value::String(_)
            | Value::Array(_)
            | Value::Object(_) => return None,
        };
        let process_start = document.get("process_start")?.as_str()?;
        if pid <= 0 || process_start.is_empty() {
            return None;
        }
        Some(Self {
            profile: document.get("profile")?.as_str()?.to_owned(),
            hostname: document.get("hostname")?.as_str()?.to_owned(),
            pid,
            process_start: process_start.to_owned(),
        })
    }
}

fn equals_the_version(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => i64::from(*flag) == AUTHORITY_VERSION,
        Value::Number(number) => {
            number.as_i64() == Some(AUTHORITY_VERSION)
                || number
                    .as_f64()
                    .is_some_and(|float| float.to_bits() == 1.0_f64.to_bits())
        }
        Value::Null | Value::String(_) | Value::Array(_) | Value::Object(_) => false,
    }
}
