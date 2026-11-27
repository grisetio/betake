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

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Token {
    epoch: u64,
    key: WarningKey,
}

#[derive(Debug)]
pub struct Security {
    hold: Option<SecurityHold>,
    active: bool,
    warned: HashMap<SessionId, HashSet<WarningKey>>,
    in_flight: HashMap<SessionId, HashSet<Token>>,
    epoch: u64,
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
            in_flight: HashMap::new(),
            epoch: 0,
        }
    }

    fn observe(&mut self, now: Wall) -> Option<SecurityStanding> {
        let standing = self
            .hold
            .as_mut()?
            .standing(Instant::from_unix_micros(now.as_micros()))
            .ok()?;
        if standing.warning_reason.is_none() {
            if self.active || !self.warned.is_empty() || !self.in_flight.is_empty() {
                self.active = false;
                self.warned.clear();
                self.in_flight.clear();
                self.epoch = self.epoch.wrapping_add(1);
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

    pub fn claim(&mut self, session: SessionId, now: Wall) -> Option<(Token, Warning)> {
        let standing = self.observe(now)?;
        let key = key(&standing)?;
        if self
            .warned
            .get(&session)
            .is_some_and(|warned| warned.contains(&key))
        {
            return None;
        }
        let token = Token {
            epoch: self.epoch,
            key,
        };
        let Value::Object(fields) = value(standing.warning().as_ref()?) else {
            return None;
        };
        let text = |name: &str| {
            let Some(Value::String(text)) = fields.get(name) else {
                return None;
            };
            Some(text.clone())
        };
        let warning = Warning {
            code: WarningCode::parse(&text("code")?)?,
            detail: NonEmptyText::new(text("detail")?)?,
            fields,
        };
        self.in_flight
            .entry(session)
            .or_default()
            .insert(token.clone())
            .then_some((token, warning))
    }

    pub fn release(&mut self, session: SessionId, token: &Token) {
        if let Some(in_flight) = self.in_flight.get_mut(&session) {
            in_flight.remove(token);
            if in_flight.is_empty() {
                self.in_flight.remove(&session);
            }
        }
    }

    pub fn delivered(&mut self, session: SessionId, token: Token, now: Wall) {
        self.release(session, &token);
        if self.observe(now).is_none() || token.epoch != self.epoch {
            return;
        }
        self.warned.entry(session).or_default().insert(token.key);
    }

    pub fn forget(&mut self, session: SessionId) {
        self.warned.remove(&session);
        self.in_flight.remove(&session);
    }
}

#[cfg(test)]
pub mod tests {
    use std::path::Path;

    use betake_core::{SessionId, Wall};

    use super::Security;

    pub const WARNS_AT: Wall = Wall::from_micros(4_102_531_208_000_000);
    const TOLERATED_AT: Wall = Wall::from_micros(4_102_530_593_000_000);

    pub fn behind(data_dir: &Path) -> Security {
        std::fs::write(
            data_dir.join("security-watch.json"),
            r#"{"advisories_failed_at": null, "format": 1, "line": "rapid",
                "releases": [{"advisory": "mfsa2099-01", "exploited": [],
                              "published_on": "2099-12-26", "verdict": "not_exploited",
                              "version": "2.0"}],
                "releases_checked_at": "2100-01-01T23:00:00+00:00",
                "releases_failed_at": null}"#,
        )
        .expect("watch state");
        Security::new(data_dir, Some(("1.0", "rapid")))
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let directory =
            std::env::temp_dir().join(format!("betake-security-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("scratch directory");
        directory
    }

    #[test]
    fn a_warning_is_owed_until_a_write_of_it_succeeds() {
        let directory = scratch("owed");
        let mut security = behind(&directory);
        let session = SessionId::DEFAULT;
        let (token, warning) = security.claim(session, WARNS_AT).expect("a warning");
        assert_eq!(
            "security_update_pending",
            warning.code.text().to_utf8().expect("code")
        );
        assert!(security.claim(session, WARNS_AT).is_none());
        security.release(session, &token);
        let (token, _) = security.claim(session, WARNS_AT).expect("owed again");
        security.delivered(session, token, WARNS_AT);
        assert!(security.claim(session, WARNS_AT).is_none());
        std::fs::remove_dir_all(&directory).expect("cleanup");
    }

    #[test]
    fn a_warning_delivered_after_the_standing_cleared_is_not_counted_as_given() {
        let directory = scratch("cleared");
        let mut security = behind(&directory);
        let session = SessionId::DEFAULT;
        let (token, _) = security.claim(session, WARNS_AT).expect("a warning");
        assert!(security.claim(session, TOLERATED_AT).is_none());
        security.delivered(session, token, WARNS_AT);
        assert!(security.claim(session, WARNS_AT).is_some());
        std::fs::remove_dir_all(&directory).expect("cleanup");
    }
}
