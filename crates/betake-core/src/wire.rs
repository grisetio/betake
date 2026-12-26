use betake_protocol::{Integer, JsonString, Object, Value};
use betake_registry::python_text::code_points;
use betake_registry::{
    Argument, ArgumentName, Command, DataPathSyntax, Engine, Need, POINTER_COORDINATE_LIMIT,
    Refusal, Shape, TabKind, ValueType, is_ref,
};
use betake_values::{CanonicalUrl, DataPath, UrlRefusal, WireUpload};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum WireError {
    #[error("{}", self.detail())]
    Unknown(Vec<JsonString>),
    #[error("missing required arguments: {}", .0.join(", "))]
    Missing(Vec<&'static str>),
    #[error("{name} has an invalid {kind} value")]
    InvalidValue {
        name: &'static str,
        kind: &'static str,
    },
    #[error("{name} has an invalid {kind} list")]
    InvalidList {
        name: &'static str,
        kind: &'static str,
    },
    #[error("{label} refused: {refusal}")]
    Url { label: String, refusal: UrlRefusal },
    #[error(transparent)]
    Rule(#[from] Refusal),
}

impl WireError {
    pub fn detail(&self) -> JsonString {
        match self {
            Self::Unknown(names) => {
                let mut units: Vec<u16> = "unknown arguments: ".encode_utf16().collect();
                for (index, name) in names.iter().enumerate() {
                    if index > 0 {
                        units.extend(", ".encode_utf16());
                    }
                    units.extend_from_slice(name.units());
                }
                JsonString::from_units(units)
            }
            Self::Missing(_)
            | Self::InvalidValue { .. }
            | Self::InvalidList { .. }
            | Self::Url { .. }
            | Self::Rule(_) => JsonString::from(self.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CheckedArguments(Object);

impl CheckedArguments {
    pub fn object(&self) -> &Object {
        &self.0
    }

    pub fn get(&self, name: ArgumentName) -> Option<&Value> {
        self.0.get(name.name())
    }

    pub fn is_true(&self, name: ArgumentName) -> bool {
        self.get(name) == Some(&Value::Bool(true))
    }

    pub fn text(&self, name: ArgumentName) -> Option<&JsonString> {
        match self.get(name) {
            Some(Value::String(text)) => Some(text),
            Some(
                Value::Null
                | Value::Bool(_)
                | Value::Integer(_)
                | Value::Float(_)
                | Value::Array(_)
                | Value::Object(_),
            )
            | None => None,
        }
    }

    pub fn integer(&self, name: ArgumentName) -> Option<&Integer> {
        match self.get(name) {
            Some(Value::Integer(integer)) => Some(integer),
            Some(
                Value::Null
                | Value::Bool(_)
                | Value::Float(_)
                | Value::String(_)
                | Value::Array(_)
                | Value::Object(_),
            )
            | None => None,
        }
    }
}

struct DataPaths;

impl DataPathSyntax for DataPaths {
    fn check(&self, path: &JsonString) -> Result<(), String> {
        DataPath::parse(&path.to_string())
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

enum Declared {
    Switch,
    Single(ValueType),
    Repeated(ValueType, u64),
}

fn declared(argument: &Argument) -> Declared {
    match argument.shape {
        Shape::Switch { .. } => Declared::Switch,
        Shape::Positional { value, .. } | Shape::Named { value, .. } => Declared::Single(value),
        Shape::Repeated {
            value, max_items, ..
        } => Declared::Repeated(value, max_items.get()),
    }
}

fn kind_name(argument: &Argument) -> &'static str {
    match declared(argument) {
        Declared::Switch => "boolean",
        Declared::Single(value) | Declared::Repeated(value, _) => value.name(),
    }
}

fn label(argument: &Argument) -> String {
    match argument.shape {
        Shape::Positional { metavar, .. }
        | Shape::Named { metavar, .. }
        | Shape::Repeated { metavar, .. } => metavar.to_owned(),
        Shape::Switch { .. } => argument.name.name().to_uppercase(),
    }
}

fn is_identifier(text: &JsonString) -> bool {
    let is_alphanumeric =
        |unit: u16| u8::try_from(unit).is_ok_and(|byte| byte.is_ascii_alphanumeric());
    let mut units = text.units().iter().copied();
    units.next().is_some_and(is_alphanumeric)
        && units.all(|unit| {
            is_alphanumeric(unit) || b"._:-".iter().any(|allowed| unit == u16::from(*allowed))
        })
}

fn is_lab_engine(text: &JsonString) -> bool {
    text.to_utf8()
        .and_then(|name| Engine::named(&name))
        .is_some_and(|engine| engine.kind() == TabKind::Lab)
}

fn whole(value: &Value) -> Option<i64> {
    match value {
        Value::Integer(integer) => Some(integer.as_i64().unwrap_or(i64::MAX)),
        Value::Null
        | Value::Bool(_)
        | Value::Float(_)
        | Value::String(_)
        | Value::Array(_)
        | Value::Object(_) => None,
    }
}

fn whole_within(value: &Value, minimum: i64) -> Option<i64> {
    whole(value).filter(|number| (minimum..=i64::from(POINTER_COORDINATE_LIMIT)).contains(number))
}

fn natural(value: &Value) -> Option<u64> {
    if let Value::Integer(integer) = value {
        integer.as_str().parse().ok()
    } else {
        None
    }
}

fn natural_within(value: &Value, maximum: u64) -> bool {
    natural(value).is_some_and(|number| number <= maximum)
}

fn positive_within(value: &Value, maximum: u64) -> bool {
    natural(value).is_some_and(|number| (1..=maximum).contains(&number))
}

fn is_utf8(value: &Value) -> bool {
    match value {
        Value::String(text) => text.to_utf8().is_some(),
        Value::Array(items) => items.iter().all(is_utf8),
        Value::Object(fields) => fields.iter().all(|(_, value)| is_utf8(value)),
        Value::Null | Value::Bool(_) | Value::Integer(_) | Value::Float(_) => true,
    }
}

fn pixels(value: &Value, count: usize, minimum: i64) -> Option<Vec<i64>> {
    let Value::Array(items) = value else {
        return None;
    };
    if items.len() != count {
        return None;
    }
    items
        .iter()
        .map(|item| whole_within(item, minimum))
        .collect()
}

fn item_is_valid(argument: &Argument, kind: ValueType, value: &Value) -> Result<bool, WireError> {
    let text = |accepts: &dyn Fn(&JsonString) -> bool| {
        if let Value::String(text) = value {
            accepts(text)
        } else {
            false
        }
    };
    Ok(match kind {
        ValueType::Text => text(&|_| true),
        ValueType::Ref => text(&is_ref),
        ValueType::Identifier => text(&is_identifier),
        ValueType::Engine => text(&is_lab_engine),
        ValueType::Choice { choices, .. } => text(&|chosen| {
            choices
                .iter()
                .any(|choice| *chosen == JsonString::from(*choice))
        }),
        ValueType::Url => {
            let Value::String(address) = value else {
                return Ok(false);
            };
            canonical(argument, address)?;
            true
        }
        ValueType::PositiveInteger { maximum, .. } => positive_within(value, maximum.get()),
        ValueType::NonNegativeInteger { maximum } => natural_within(value, maximum.get()),
        ValueType::Duration { maximum, .. } => positive_within(value, maximum.get()),
        ValueType::File => WireUpload::from_value(value).is_some(),
        ValueType::Point => pixels(value, 2, 0).is_some(),
        ValueType::Offset => pixels(value, 2, -i64::from(POINTER_COORDINATE_LIMIT))
            .is_some_and(|offset| offset.iter().any(|side| *side != 0)),
        ValueType::Box => {
            pixels(value, 4, 0).is_some_and(|sides| sides.iter().skip(2).all(|side| *side > 0))
        }
    })
}

fn canonical(argument: &Argument, address: &JsonString) -> Result<JsonString, WireError> {
    CanonicalUrl::parse(&address.to_string())
        .map(|url| JsonString::from(url.into_string()))
        .map_err(|refusal| WireError::Url {
            label: label(argument),
            refusal,
        })
}

fn check_value(argument: &Argument, value: &Value) -> Result<(), WireError> {
    let name = argument.name.name();
    let kind = kind_name(argument);
    match declared(argument) {
        Declared::Switch => match value {
            Value::Bool(_) => Ok(()),
            Value::Null
            | Value::Integer(_)
            | Value::Float(_)
            | Value::String(_)
            | Value::Array(_)
            | Value::Object(_) => Err(WireError::InvalidValue { name, kind }),
        },
        Declared::Single(value_type) => {
            if item_is_valid(argument, value_type, value)? {
                Ok(())
            } else {
                Err(WireError::InvalidValue { name, kind })
            }
        }
        Declared::Repeated(value_type, max_items) => {
            let invalid = WireError::InvalidList { name, kind };
            let Value::Array(items) = value else {
                return Err(invalid);
            };
            if items.is_empty()
                || u64::try_from(items.len()).map_or(true, |count| count > max_items)
            {
                return Err(invalid);
            }
            for item in items {
                if !item_is_valid(argument, value_type, item)? {
                    return Err(invalid);
                }
            }
            Ok(())
        }
    }
}

fn canonical_value(argument: &Argument, value: &Value) -> Result<Value, WireError> {
    let is_url = match declared(argument) {
        Declared::Switch => false,
        Declared::Single(kind) | Declared::Repeated(kind, _) => kind == ValueType::Url,
    };
    Ok(match value {
        Value::String(address) if is_url => Value::String(canonical(argument, address)?),
        Value::Array(items) if is_url => Value::Array(
            items
                .iter()
                .map(|item| canonical_value(argument, item))
                .collect::<Result<_, _>>()?,
        ),
        Value::Null
        | Value::Bool(_)
        | Value::Integer(_)
        | Value::Float(_)
        | Value::String(_)
        | Value::Array(_)
        | Value::Object(_) => value.clone(),
    })
}

fn default_of(argument: &Argument) -> Option<Value> {
    let whole = |number: u64| {
        i64::try_from(number)
            .ok()
            .map(|number| Value::Integer(Integer::from(number)))
    };
    match declared(argument) {
        Declared::Switch => match argument.need() {
            Need::Optional => Some(Value::Bool(false)),
            Need::Required => None,
        },
        Declared::Repeated(..) => None,
        Declared::Single(ValueType::PositiveInteger { default, .. }) => {
            default.and_then(|count| whole(count.get()))
        }
        Declared::Single(ValueType::Duration { default, .. }) => {
            default.and_then(|duration| whole(duration.get()))
        }
        Declared::Single(ValueType::Choice { default, .. }) => {
            default.map(|choice| Value::String(JsonString::from(choice)))
        }
        Declared::Single(
            ValueType::Text
            | ValueType::Ref
            | ValueType::Url
            | ValueType::Identifier
            | ValueType::NonNegativeInteger { .. }
            | ValueType::Point
            | ValueType::Offset
            | ValueType::Box
            | ValueType::File
            | ValueType::Engine,
        ) => None,
    }
}

fn timeout_default(command: &Command, arguments: &Object) -> Option<Value> {
    let timeout = command.timeout?;
    let characters = match arguments.get(ArgumentName::Text.name()) {
        Some(Value::String(text)) => u64::try_from(code_points(text).count()).unwrap_or(u64::MAX),
        Some(
            Value::Null
            | Value::Bool(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::Array(_)
            | Value::Object(_),
        )
        | None => 0,
    };
    let per_character = timeout.per_text_character.map_or(0, |each| each.get());
    let total = timeout
        .default
        .get()
        .saturating_add(per_character.saturating_mul(characters));
    Some(Value::Integer(Integer::from(
        i64::try_from(total).unwrap_or(i64::MAX),
    )))
}

pub fn check(command: &Command, arguments: &Object) -> Result<CheckedArguments, WireError> {
    let find = |key: &JsonString| {
        command
            .request_arguments()
            .find(|argument| *key == JsonString::from(argument.name.name()))
    };
    let mut unknown: Vec<&JsonString> = arguments
        .iter()
        .filter_map(|(key, _)| find(key).is_none().then_some(key))
        .collect();
    if !unknown.is_empty() {
        unknown.sort_by(|left, right| code_points(left).cmp(code_points(right)));
        return Err(WireError::Unknown(unknown.into_iter().cloned().collect()));
    }
    let missing: Vec<&'static str> = command
        .request_arguments()
        .filter(|argument| argument.need() == Need::Required)
        .map(|argument| argument.name.name())
        .filter(|name| arguments.get(name).is_none())
        .collect();
    if !missing.is_empty() {
        return Err(WireError::Missing(missing));
    }
    let mut checked = Object::new();
    let mut pairs = Vec::with_capacity(arguments.len());
    for (key, value) in arguments.iter() {
        if let Some(argument) = find(key) {
            check_value(argument, value)?;
            if !is_utf8(value) {
                return Err(Refusal::NotUtf8(key.to_string()).into());
            }
            pairs.push((argument, value));
        }
    }
    command.check(arguments, &DataPaths)?;
    for (argument, value) in pairs {
        checked.insert(argument.name.name(), canonical_value(argument, value)?);
    }
    for argument in command.request_arguments() {
        if checked.get(argument.name.name()).is_none()
            && let Some(default) = default_of(argument)
        {
            checked.insert(argument.name.name(), default);
        }
    }
    if checked.get(ArgumentName::TimeoutMs.name()).is_none()
        && let Some(timeout) = timeout_default(command, arguments)
    {
        checked.insert(ArgumentName::TimeoutMs.name(), timeout);
    }
    let mut dropped: Vec<&'static str> = Vec::new();
    for group in command.exclusive {
        if group
            .iter()
            .any(|name| checked.get(name.name()) == Some(&Value::Bool(true)))
        {
            dropped.extend(
                group
                    .iter()
                    .map(|name| name.name())
                    .filter(|name| arguments.get(name).is_none()),
            );
        }
    }
    let mut kept = Object::new();
    for (key, value) in checked.iter() {
        if !dropped.iter().any(|name| *key == JsonString::from(*name)) {
            kept.insert(key.clone(), value.clone());
        }
    }
    Ok(CheckedArguments(kept))
}

#[cfg(test)]
mod tests {
    use betake_protocol::{Integer, JsonString, Object, Value};
    use betake_registry::Operation;

    use super::check;

    fn refusal(arguments: &[(&str, Value)]) -> Option<String> {
        let mut object = Object::new();
        for (name, value) in arguments {
            object.insert(*name, value.clone());
        }
        check(Operation::TabHandoff.command(), &object)
            .err()
            .map(|refusal| refusal.to_string())
    }

    fn whole(number: i64) -> Value {
        Value::Integer(Integer::from(number))
    }

    #[test]
    fn a_lone_surrogate_is_refused_in_argument_order_beside_the_kind_checks() {
        let lone = Value::String(JsonString::from_units(vec![0xD800]));
        assert_eq!(
            Some("reason must be valid UTF-8".to_owned()),
            refusal(&[("reason", lone.clone()), ("timeout_ms", whole(0))])
        );
        assert_eq!(
            Some("timeout_ms has an invalid duration value".to_owned()),
            refusal(&[("timeout_ms", whole(0)), ("reason", lone)])
        );
    }

    #[test]
    fn an_unknown_name_keeps_its_lone_surrogate_in_the_refusal() {
        let mut object = Object::new();
        object.insert(JsonString::from_units(vec![0x7A, 0xDC80]), whole(1));
        object.insert("reason", Value::String(JsonString::from("r")));
        object.insert("b", whole(1));
        let refusal = check(Operation::TabHandoff.command(), &object)
            .err()
            .map(|refusal| refusal.detail());
        let mut expected: Vec<u16> = "unknown arguments: b, z".encode_utf16().collect();
        expected.push(0xDC80);
        assert_eq!(Some(JsonString::from_units(expected)), refusal);
    }

    #[test]
    fn upload_content_that_is_not_base64_or_decodes_past_the_limit_is_an_invalid_file() {
        let upload = |content: String| {
            let mut file = Object::new();
            file.insert("name", Value::String(JsonString::from("notes.txt")));
            file.insert("path", Value::String(JsonString::from("/tmp/notes.txt")));
            file.insert("content", Value::String(JsonString::from(content)));
            let mut object = Object::new();
            object.insert("ref", Value::String(JsonString::from("@e1")));
            object.insert("file", Value::Object(file));
            check(Operation::PageUpload.command(), &object)
                .err()
                .map(|refusal| refusal.to_string())
        };
        let invalid = Some("file has an invalid file value".to_owned());
        assert_eq!(invalid, upload("not base64!".to_owned()));
        let at_limit = "A".repeat(62_914_560);
        assert_eq!(invalid, upload(at_limit.clone() + "AA=="));
        assert_eq!(None, upload(at_limit));
    }

    #[test]
    fn a_duration_above_its_limit_is_an_invalid_value() {
        let reason = || ("reason", Value::String(JsonString::from("r")));
        assert_eq!(
            Some("timeout_ms has an invalid duration value".to_owned()),
            refusal(&[reason(), ("timeout_ms", whole(2_147_483_648))])
        );
        assert_eq!(
            Some("queue_timeout_ms has an invalid duration value".to_owned()),
            refusal(&[reason(), ("queue_timeout_ms", whole(9_007_199_254_740_992))])
        );
        assert_eq!(
            None,
            refusal(&[reason(), ("queue_timeout_ms", whole(9_007_199_254_740_991))])
        );
    }
}
