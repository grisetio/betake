use std::collections::BTreeSet;
use std::fmt;

use crate::message::Message;
use crate::python;
use crate::value::{JsonString, NonEmptyText, Object, Value};
use crate::version::{Major, Minor, ProtocolRange, ProtocolVersion};
use crate::wire_enum::wire_enum;

wire_enum! {
    pub enum ConnectionRole {
        Command = "command",
        Events = "events",
        Clock = "clock",
        Harness = "harness",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Admission {
    Command,
    Clock,
    Harness,
}

pub fn admit(role: ConnectionRole, controllable_clock: bool) -> Result<Admission, HandshakeError> {
    admit_with(role, controllable_clock, false)
}

pub fn admit_with(
    role: ConnectionRole,
    controllable_clock: bool,
    harness_control: bool,
) -> Result<Admission, HandshakeError> {
    match role {
        ConnectionRole::Command => Ok(Admission::Command),
        ConnectionRole::Events => Err(HandshakeError::NotCommandConnection),
        ConnectionRole::Clock if controllable_clock => Ok(Admission::Clock),
        ConnectionRole::Clock => Err(HandshakeError::ClockRoleRefused),
        ConnectionRole::Harness if harness_control => Ok(Admission::Harness),
        ConnectionRole::Harness => Err(HandshakeError::HarnessRoleRefused),
    }
}

pub const MAX_SESSION_BYTES: usize = 256;
const SKILL_HASH_DIGITS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SessionError {
    #[error("session must not be empty")]
    Empty,
    #[error("session exceeds {MAX_SESSION_BYTES} UTF-8 bytes")]
    TooLong,
    #[error("session must contain only printable characters")]
    NotPrintable,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Session(String);

impl Session {
    pub fn new(text: &JsonString) -> Result<Self, SessionError> {
        if text.is_empty() {
            return Err(SessionError::Empty);
        }
        let replaced_bytes: usize = text
            .code_points()
            .map(|point| char::from_u32(point).map_or(1, char::len_utf8))
            .sum();
        if replaced_bytes > MAX_SESSION_BYTES {
            return Err(SessionError::TooLong);
        }
        match text.to_utf8() {
            Some(session) if text.code_points().all(python::is_printable) => Ok(Self(session)),
            Some(_) | None => Err(SessionError::NotPrintable),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Session {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SkillHash(String);

impl SkillHash {
    pub fn new(text: &str) -> Option<Self> {
        (text.len() == SKILL_HASH_DIGITS
            && text
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')))
        .then(|| Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HandshakeError {
    #[error("expected message type 'hello'")]
    NotHello,
    #[error("expected message type 'welcome'")]
    NotWelcome,
    #[error("protocol must be an object with major and minors")]
    HelloProtocolNotObject,
    #[error("protocol must be an object with major and minor")]
    WelcomeProtocolNotObject,
    #[error("protocol major must be an integer")]
    MajorNotInteger,
    #[error("protocol major must be positive")]
    MajorNotPositive,
    #[error("protocol minors must be a list of integers")]
    MinorsNotIntegers,
    #[error("protocol minors must be non-negative")]
    MinorsNegative,
    #[error("protocol minor must be an integer")]
    MinorNotInteger,
    #[error("protocol minor must be non-negative")]
    MinorNegative,
    #[error("role must be 'command' or 'events'")]
    RoleNotText,
    #[error("unknown connection role {}", python::repr(.0))]
    UnknownRole(JsonString),
    #[error("session must be a string")]
    SessionNotString,
    #[error("vault_session must be a string")]
    VaultSessionNotString,
    #[error("vault_{0}")]
    VaultSessionInvalid(SessionError),
    #[error("client must be a string")]
    ClientNotString,
    #[error("package_version must be a string")]
    PackageVersionNotString,
    #[error("skill_hash must be 16 lowercase hex digits")]
    SkillHashMalformed,
    #[error("stderr_discarded must be a boolean")]
    StderrDiscardedNotBoolean,
    #[error("session must be an object with an id")]
    SessionScopeNotObject,
    #[error("session id must be a non-empty string")]
    SessionIdEmpty,
    #[error("broker_instance_id must be a non-empty string")]
    BrokerInstanceIdEmpty,
    #[error("principal must be a non-empty string")]
    PrincipalEmpty,
    #[error("this broker path requires a command connection")]
    NotCommandConnection,
    #[error("the clock role needs a broker launched with --controllable-clock")]
    ClockRoleRefused,
    #[error("the harness role needs a broker launched in an isolated test root")]
    HarnessRoleRefused,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HelloError {
    #[error(transparent)]
    Handshake(#[from] HandshakeError),
    #[error(transparent)]
    Session(#[from] SessionError),
}

fn require_type(
    fields: &Object,
    expected: &str,
    error: HandshakeError,
) -> Result<(), HandshakeError> {
    match fields.string("type") {
        Some(text) if text.is(expected) => Ok(()),
        Some(_) | None => Err(error),
    }
}

fn optional_text(
    fields: &Object,
    key: &str,
    error: HandshakeError,
) -> Result<Option<JsonString>, HandshakeError> {
    match fields.present(key) {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(
            Value::Null
            | Value::Bool(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::Array(_)
            | Value::Object(_),
        ) => Err(error),
    }
}

fn hello_protocol(fields: &Object) -> Result<ProtocolRange, HandshakeError> {
    let protocol = fields
        .object("protocol")
        .ok_or(HandshakeError::HelloProtocolNotObject)?;
    let major = protocol
        .integer("major")
        .ok_or(HandshakeError::MajorNotInteger)?;
    let major = Major::parse(major).ok_or(HandshakeError::MajorNotPositive)?;
    let Some(Value::Array(items)) = protocol.get("minors") else {
        return Err(HandshakeError::MinorsNotIntegers);
    };
    let integers = items
        .iter()
        .map(|item| {
            if let Value::Integer(integer) = item {
                Some(integer)
            } else {
                None
            }
        })
        .collect::<Option<Vec<_>>>()
        .ok_or(HandshakeError::MinorsNotIntegers)?;
    let minors = integers
        .into_iter()
        .map(Minor::parse)
        .collect::<Option<BTreeSet<_>>>()
        .ok_or(HandshakeError::MinorsNegative)?;
    Ok(ProtocolRange { major, minors })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hello {
    pub protocol: ProtocolRange,
    pub role: ConnectionRole,
    pub session: Option<Session>,
    pub vault_session: Option<Session>,
    pub client: Option<JsonString>,
    pub package_version: Option<JsonString>,
    pub skill_hash: Option<SkillHash>,
    pub stderr_discarded: Option<bool>,
    pub extra: Object,
}

impl Hello {
    const FIELDS: [&str; 9] = [
        "type",
        "protocol",
        "role",
        "session",
        "vault_session",
        "client",
        "package_version",
        "skill_hash",
        "stderr_discarded",
    ];

    pub fn parse(fields: &Object) -> Result<Self, HelloError> {
        require_type(fields, "hello", HandshakeError::NotHello)?;
        let protocol = hello_protocol(fields)?;
        let role_text =
            NonEmptyText::from_value(fields.get("role")).ok_or(HandshakeError::RoleNotText)?;
        let role = ConnectionRole::from_json(role_text.text())
            .ok_or_else(|| HandshakeError::UnknownRole(role_text.text().clone()))?;
        let session = match fields.get("session") {
            None => None,
            Some(Value::String(text)) => Some(Session::new(text)?),
            Some(
                Value::Null
                | Value::Bool(_)
                | Value::Integer(_)
                | Value::Float(_)
                | Value::Array(_)
                | Value::Object(_),
            ) => return Err(HandshakeError::SessionNotString.into()),
        };
        let vault_session = match fields.get("vault_session") {
            None => None,
            Some(Value::String(text)) => {
                Some(Session::new(text).map_err(HandshakeError::VaultSessionInvalid)?)
            }
            Some(
                Value::Null
                | Value::Bool(_)
                | Value::Integer(_)
                | Value::Float(_)
                | Value::Array(_)
                | Value::Object(_),
            ) => return Err(HandshakeError::VaultSessionNotString.into()),
        };
        let client = optional_text(fields, "client", HandshakeError::ClientNotString)?;
        let package_version = optional_text(
            fields,
            "package_version",
            HandshakeError::PackageVersionNotString,
        )?;
        let skill_hash = optional_text(fields, "skill_hash", HandshakeError::SkillHashMalformed)?
            .map(|text| {
                text.to_utf8()
                    .as_deref()
                    .and_then(SkillHash::new)
                    .ok_or(HandshakeError::SkillHashMalformed)
            })
            .transpose()?;
        let stderr_discarded = match fields.present("stderr_discarded") {
            None => None,
            Some(Value::Bool(discarded)) => Some(*discarded),
            Some(
                Value::Null
                | Value::Integer(_)
                | Value::Float(_)
                | Value::String(_)
                | Value::Array(_)
                | Value::Object(_),
            ) => return Err(HandshakeError::StderrDiscardedNotBoolean.into()),
        };
        Ok(Self {
            protocol,
            role,
            session,
            vault_session,
            client,
            package_version,
            skill_hash,
            stderr_discarded,
            extra: fields.without(&Self::FIELDS),
        })
    }
}

impl Message for Hello {
    fn to_object(&self) -> Object {
        let mut object = Object::new();
        object.insert("type", Value::String(JsonString::from("hello")));
        object.insert("protocol", range_value(&self.protocol));
        object.insert("role", Value::from(self.role));
        if let Some(session) = &self.session {
            object.insert("session", Value::String(JsonString::from(session.as_str())));
        }
        if let Some(vault_session) = &self.vault_session {
            object.insert(
                "vault_session",
                Value::String(JsonString::from(vault_session.as_str())),
            );
        }
        if let Some(client) = &self.client {
            object.insert("client", Value::String(client.clone()));
        }
        if let Some(package_version) = &self.package_version {
            object.insert("package_version", Value::String(package_version.clone()));
        }
        if let Some(skill_hash) = &self.skill_hash {
            object.insert(
                "skill_hash",
                Value::String(JsonString::from(skill_hash.as_str())),
            );
        }
        if let Some(discarded) = self.stderr_discarded {
            object.insert("stderr_discarded", Value::Bool(discarded));
        }
        object.extend(&self.extra.without(&Self::FIELDS));
        object
    }
}

fn range_value(range: &ProtocolRange) -> Value {
    let mut protocol = Object::new();
    protocol.insert("major", range.major.to_value());
    protocol.insert(
        "minors",
        Value::Array(range.minors.iter().map(Minor::to_value).collect()),
    );
    Value::Object(protocol)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandHello {
    pub session: Option<JsonString>,
    pub vault_session: Option<JsonString>,
    pub skill_hash: SkillHash,
    pub stderr_discarded: Option<bool>,
}

impl CommandHello {
    pub const CLIENT: &str = "betake";
}

impl Message for CommandHello {
    fn to_object(&self) -> Object {
        let mut object = Object::new();
        object.insert("type", Value::String(JsonString::from("hello")));
        object.insert("protocol", range_value(&ProtocolRange::supported()));
        object.insert("role", Value::from(ConnectionRole::Command));
        if let Some(session) = &self.session {
            object.insert("session", Value::String(session.clone()));
        }
        if let Some(vault_session) = &self.vault_session {
            object.insert("vault_session", Value::String(vault_session.clone()));
        }
        object.insert("client", Value::String(JsonString::from(Self::CLIENT)));
        object.insert(
            "skill_hash",
            Value::String(JsonString::from(self.skill_hash.as_str())),
        );
        if let Some(discarded) = self.stderr_discarded {
            object.insert("stderr_discarded", Value::Bool(discarded));
        }
        object
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Welcome {
    pub version: ProtocolVersion,
    pub broker_instance_id: NonEmptyText,
    pub principal: NonEmptyText,
    pub session_id: NonEmptyText,
    pub extra: Object,
}

impl Welcome {
    const FIELDS: [&str; 5] = [
        "type",
        "protocol",
        "broker_instance_id",
        "principal",
        "session",
    ];

    pub fn new(
        version: ProtocolVersion,
        broker_instance_id: NonEmptyText,
        principal: NonEmptyText,
        session_id: NonEmptyText,
    ) -> Self {
        Self {
            version,
            broker_instance_id,
            principal,
            session_id,
            extra: Object::new(),
        }
    }

    pub fn parse(fields: &Object) -> Result<Self, HandshakeError> {
        require_type(fields, "welcome", HandshakeError::NotWelcome)?;
        let protocol = fields
            .object("protocol")
            .ok_or(HandshakeError::WelcomeProtocolNotObject)?;
        let major = protocol
            .integer("major")
            .ok_or(HandshakeError::MajorNotInteger)?;
        let minor = protocol
            .integer("minor")
            .ok_or(HandshakeError::MinorNotInteger)?;
        let major = Major::parse(major).ok_or(HandshakeError::MajorNotPositive)?;
        let minor = Minor::parse(minor).ok_or(HandshakeError::MinorNegative)?;
        let session = fields
            .object("session")
            .ok_or(HandshakeError::SessionScopeNotObject)?;
        let session_id =
            NonEmptyText::from_value(session.get("id")).ok_or(HandshakeError::SessionIdEmpty)?;
        let broker_instance_id = NonEmptyText::from_value(fields.get("broker_instance_id"))
            .ok_or(HandshakeError::BrokerInstanceIdEmpty)?;
        let principal = NonEmptyText::from_value(fields.get("principal"))
            .ok_or(HandshakeError::PrincipalEmpty)?;
        Ok(Self {
            version: ProtocolVersion { major, minor },
            broker_instance_id,
            principal,
            session_id,
            extra: fields.without(&Self::FIELDS),
        })
    }
}

impl Message for Welcome {
    fn to_object(&self) -> Object {
        let mut protocol = Object::new();
        protocol.insert("major", self.version.major.to_value());
        protocol.insert("minor", self.version.minor.to_value());
        let mut session = Object::new();
        session.insert("id", Value::from(&self.session_id));
        let mut object = Object::new();
        object.insert("type", Value::String(JsonString::from("welcome")));
        object.insert("protocol", Value::Object(protocol));
        object.insert("broker_instance_id", Value::from(&self.broker_instance_id));
        object.insert("principal", Value::from(&self.principal));
        object.insert("session", Value::Object(session));
        object.extend(&self.extra.without(&Self::FIELDS));
        object
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CommandHello, HandshakeError, Hello, HelloError, Session, SessionError, SkillHash,
    };
    use crate::message::Message;
    use crate::value::{JsonString, Object, Value};

    fn command_hello(vault_session: Option<&str>) -> CommandHello {
        CommandHello {
            session: Some(JsonString::from("agent")),
            vault_session: vault_session.map(JsonString::from),
            skill_hash: SkillHash::new("0123456789abcdef").unwrap(),
            stderr_discarded: None,
        }
    }

    fn with_vault_session(value: Value) -> Object {
        let mut object = command_hello(None).to_object();
        object.insert("vault_session", value);
        object
    }

    #[test]
    fn a_vault_session_round_trips_through_the_command_hello() {
        let hello = command_hello(Some("vault-session-1"));
        let parsed = Hello::parse(&hello.to_object()).unwrap();
        assert_eq!(
            Some("vault-session-1"),
            parsed.vault_session.as_ref().map(Session::as_str)
        );
        assert_eq!(Some("agent"), parsed.session.as_ref().map(Session::as_str));
        assert!(parsed.extra.get("vault_session").is_none());
        assert_eq!(hello.to_object(), parsed.to_object());
    }

    #[test]
    fn a_command_hello_without_a_vault_session_omits_the_field() {
        let hello = command_hello(None);
        let encoded = hello.encode().unwrap();
        assert_eq!(
            Some(
                br#"{"type":"hello","protocol":{"major":1,"minors":[0]},"role":"command","session":"agent","client":"betake","skill_hash":"0123456789abcdef"}"#
                    .as_slice()
            ),
            encoded.get(4..)
        );
        let parsed = Hello::parse(&hello.to_object()).unwrap();
        assert_eq!(None, parsed.vault_session);
        assert!(parsed.to_object().get("vault_session").is_none());
    }

    #[test]
    fn a_vault_session_that_is_not_a_string_is_refused() {
        for value in [
            Value::Null,
            Value::Bool(true),
            Value::Array(Vec::new()),
            Value::Object(Object::new()),
        ] {
            assert_eq!(
                Err(HelloError::Handshake(HandshakeError::VaultSessionNotString)),
                Hello::parse(&with_vault_session(value))
            );
        }
    }

    #[test]
    fn an_invalid_vault_session_is_a_handshake_error_naming_the_vault_session() {
        for (text, error) in [
            (String::new(), SessionError::Empty),
            ("v".repeat(257), SessionError::TooLong),
            ("tab\tseparated".to_owned(), SessionError::NotPrintable),
        ] {
            let refused = Hello::parse(&with_vault_session(Value::String(JsonString::from(
                text.as_str(),
            ))))
            .unwrap_err();
            assert_eq!(
                HelloError::Handshake(HandshakeError::VaultSessionInvalid(error)),
                refused
            );
            assert!(refused.to_string().starts_with("vault_session "));
        }
    }

    #[test]
    fn a_lone_surrogate_counts_one_byte_and_is_not_printable() {
        let mut units: Vec<u16> = "s".repeat(255).encode_utf16().collect();
        units.push(0xdc80);
        assert_eq!(
            Err(SessionError::NotPrintable),
            Session::new(&JsonString::from_units(units.clone()))
        );
        units.push(0xdc80);
        assert_eq!(
            Err(SessionError::TooLong),
            Session::new(&JsonString::from_units(units))
        );
    }
}
