use std::collections::{HashMap, HashSet};
use std::path::Path;

use betake_core::{SessionId, Wall};
use betake_protocol::{
    FiniteF64, Integer, JsonString, NonEmptyText, Object, Value, Warning, WarningCode,
};
use betake_security_watch::hold::{SecurityHold, SecurityStanding, watch_state_path};
use betake_security_watch::pydate::Instant;
use betake_security_watch::pyjson::JsonValue;
use betake_security_watch::version::{FirefoxVersion, ReleaseLine};

type WarningKey = (Option<String>, &'static str, Vec<String>);

#[derive(Debug)]
pub struct Security {
    hold: Option<SecurityHold>,
    active: bool,
    warned: HashMap<SessionId, HashSet<WarningKey>>,
}

fn value(json: &JsonValue) -> Value {
    match json {
        JsonValue::Null => Value::Null,
        JsonValue::Bool(flag) => Value::Bool(*flag),
        JsonValue::Int(digits) => digits
            .parse::<i64>()
            .map_or(Value::Null, |number| Value::Integer(Integer::from(number))),
        JsonValue::Float(number) => FiniteF64::new(*number).map_or(Value::Null, Value::Float),
        JsonValue::Str(text) => Value::String(JsonString::from_units(text.units().to_vec())),
        JsonValue::List(items) => Value::Array(items.iter().map(value).collect()),
        JsonValue::Object(fields) => Value::Object(object(fields)),
    }
}

fn object(fields: &[(betake_security_watch::pyjson::PyStr, JsonValue)]) -> Object {
    let mut object = Object::new();
    for (name, field) in fields {
        object.insert(JsonString::from_units(name.units().to_vec()), value(field));
    }
    object
}

fn key(standing: &SecurityStanding) -> Option<WarningKey> {
    let reason = standing.warning_reason?;
    let mut exploited: Vec<String> = standing
        .exploited
        .iter()
        .filter_map(betake_security_watch::pyjson::PyStr::to_utf8)
        .collect();
    exploited.sort();
    exploited.dedup();
    Some((
        standing.newest.as_ref().map(ToString::to_string),
        reason.as_str(),
        exploited,
    ))
}

impl Security {
    pub fn new(data_dir: &Path, running: Option<(&str, &str)>) -> Self {
        let hold = running.and_then(|(version, line)| {
            Some(SecurityHold::new(
                watch_state_path(data_dir),
                FirefoxVersion::parse(version).ok()?,
                ReleaseLine::parse(line)?,
            ))
        });
        Self {
            hold,
            active: false,
            warned: HashMap::new(),
        }
    }

    fn observe(&mut self, now: Wall) -> Option<SecurityStanding> {
        let standing = self
            .hold
            .as_mut()?
            .standing(Instant::from_unix_micros(now.as_micros()))
            .ok()?;
        if standing.warning_reason.is_none() {
            if self.active || !self.warned.is_empty() {
                self.active = false;
                self.warned.clear();
            }
        } else {
            self.active = true;
        }
        Some(standing)
    }

    pub fn status(&mut self, now: Wall) -> Object {
        let Some(standing) = self.observe(now) else {
            let mut status = Object::new();
            status.insert("applies", Value::Bool(false));
            return status;
        };
        let Value::Object(status) = value(&standing.status()) else {
            return Object::new();
        };
        status
    }

    pub fn claim(&mut self, session: SessionId, now: Wall) -> Option<Warning> {
        let standing = self.observe(now)?;
        let key = key(&standing)?;
        if !self.warned.entry(session).or_default().insert(key) {
            return None;
        }
        let Value::Object(fields) = value(standing.warning().as_ref()?) else {
            return None;
        };
        let text = |name: &str| {
            let Some(Value::String(text)) = fields.get(name) else {
                return None;
            };
            Some(text.clone())
        };
        Some(Warning {
            code: WarningCode::parse(&text("code")?)?,
            detail: NonEmptyText::new(text("detail")?)?,
            fields,
        })
    }

    pub fn forget(&mut self, session: SessionId) {
        self.warned.remove(&session);
    }
}
