use betake_protocol::{Object, Value};

use super::python_json::{Json, dumps_indented_with_sorted_keys, units};
use super::python_text::repr;

const POLICY_PATH_DELIMITER: &str = "__";
const INTEGER_OPEN: &str = "<integer>";
const INTEGER_CLOSE: &str = "</integer>";
const MAX_LIST_INDEX: usize = 65_535;

#[derive(Debug, Clone, PartialEq)]
pub struct Policies(Json);

impl Policies {
    pub fn from_launch_object(object: &Object) -> Self {
        Self(from_protocol_object(object))
    }

    pub fn payload(&self) -> Vec<u8> {
        let mut payload = dumps_indented_with_sorted_keys(&self.0);
        payload.push('\n');
        payload.into_bytes()
    }
}

fn from_protocol_object(object: &Object) -> Json {
    Json::Dict(
        object
            .iter()
            .map(|(key, value)| (key.units().to_vec(), from_protocol_value(value)))
            .collect(),
    )
}

fn from_protocol_value(value: &Value) -> Json {
    match value {
        Value::Null => Json::Null,
        Value::Bool(flag) => Json::Bool(*flag),
        Value::Integer(integer) => Json::Integer(integer.as_str().to_owned()),
        Value::Float(float) => Json::Float(float.get()),
        Value::String(text) => Json::Text(text.units().to_vec()),
        Value::Array(items) => Json::List(items.iter().map(from_protocol_value).collect()),
        Value::Object(object) => from_protocol_object(object),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PolicyError {
    #[error("policy arguments come in name and value pairs")]
    Unpaired,
    #[error("{} is not a policy argument", repr(.0))]
    NotAPolicy(String),
    #[error("{} does not fit the policies before it", repr(.0))]
    Misplaced(String),
}

pub fn policies_document<A: AsRef<str>>(arguments: &[A]) -> Result<Policies, PolicyError> {
    if !arguments.len().is_multiple_of(2) {
        return Err(PolicyError::Unpaired);
    }
    let mut policies = Json::Dict(Vec::new());
    for pair in arguments.chunks_exact(2) {
        let [name, value] = pair else { continue };
        let name = name.as_ref();
        let path = name
            .strip_prefix('-')
            .ok_or_else(|| PolicyError::NotAPolicy(name.to_owned()))?;
        let keys: Vec<&str> = path.split(POLICY_PATH_DELIMITER).collect();
        place(&mut policies, &keys, policy_value(value.as_ref()))
            .ok_or_else(|| PolicyError::Misplaced(name.to_owned()))?;
    }
    Ok(Policies(Json::Dict(vec![(units("policies"), policies)])))
}

fn policy_value(value: &str) -> Json {
    match value {
        "true" => Json::Bool(true),
        "false" => Json::Bool(false),
        _ => integer(value).map_or_else(|| Json::text(value), Json::Integer),
    }
}

fn integer(value: &str) -> Option<String> {
    let literal = value
        .strip_prefix(INTEGER_OPEN)?
        .strip_suffix(INTEGER_CLOSE)?;
    let (negative, digits) = match literal.strip_prefix('-') {
        Some(digits) => (true, digits),
        None => (false, literal),
    };
    if digits.is_empty() || !digits.bytes().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    let significant = digits.trim_start_matches('0');
    Some(match (significant, negative) {
        ("", _) => "0".to_owned(),
        (_, true) => format!("-{significant}"),
        (_, false) => significant.to_owned(),
    })
}

fn is_index(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|digit| digit.is_ascii_digit())
}

fn list_slot<'a>(items: &'a mut Vec<Json>, key: &str) -> Option<&'a mut Json> {
    let (from_end, digits) = match key.strip_prefix('-') {
        Some(digits) => (true, digits),
        None => (false, key),
    };
    let index: usize = digits.parse().ok().filter(|_| is_index(digits))?;
    if from_end && index > 0 {
        let at = items.len().checked_sub(index)?;
        return items.get_mut(at);
    }
    if MAX_LIST_INDEX < index {
        return None;
    }
    if items.len() <= index {
        items.resize(index + 1, Json::Null);
    }
    items.get_mut(index)
}

fn place(node: &mut Json, keys: &[&str], value: Json) -> Option<()> {
    let (key, deeper) = keys.split_first()?;
    let slot = match node {
        Json::Dict(items) => {
            let key = units(key);
            let found = items.iter().position(|(name, _)| *name == key);
            let at = found.unwrap_or_else(|| {
                items.push((key, Json::Null));
                items.len() - 1
            });
            items.get_mut(at).map(|(_, slot)| slot)?
        }
        Json::List(items) => list_slot(items, key)?,
        Json::Null | Json::Bool(_) | Json::Integer(_) | Json::Float(_) | Json::Text(_) => {
            return None;
        }
    };
    match deeper.first() {
        None => {
            *slot = value;
            Some(())
        }
        Some(following) => {
            if *slot == Json::Null {
                *slot = if is_index(following) {
                    Json::List(Vec::new())
                } else {
                    Json::Dict(Vec::new())
                };
            }
            place(slot, deeper, value)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_LIST_INDEX, PolicyError, policies_document};

    #[test]
    fn a_list_index_is_ascii_digits_within_the_limit_or_counted_from_the_end() {
        let beyond = format!("-A__{}", MAX_LIST_INDEX + 1);
        for index in [
            "-A__-2",
            "-A__--1",
            "-A__ +1_0 ",
            "-A__ \u{662} ",
            beyond.as_str(),
        ] {
            assert_eq!(
                Err(PolicyError::Misplaced(index.to_owned())),
                policies_document(&["-A__0", "x", index, "y"])
            );
        }
        let within = format!("-A__{MAX_LIST_INDEX}");
        assert!(policies_document(&["-A__0", "x", within.as_str(), "y"]).is_ok());
        assert_eq!(
            policies_document(&["-A__0", "last"]),
            policies_document(&["-A__0", "x", "-A__-1", "y", "-A__-0", "last"])
        );
    }
}
