use betake_protocol::{Integer, JsonString, Object, Value};

const PATH_DELIMITER: &str = "__";
const INTEGER_OPEN: &str = "<integer>";
const INTEGER_CLOSE: &str = "</integer>";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyArgument {
    pub path: String,
    pub value: JsonString,
}

impl PolicyArgument {
    pub fn new(path: impl Into<String>, value: impl Into<JsonString>) -> Self {
        Self {
            path: path.into(),
            value: value.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PolicyError {
    #[error("the policy {path} indexes a list with {key:?}")]
    NotAnIndex { path: String, key: String },
    #[error("the policy {path} reaches into a value at {key:?}")]
    NotAContainer { path: String, key: String },
}

enum Node {
    Leaf(Value),
    Map(Vec<(String, Node)>),
    List(Vec<Option<Node>>),
}

impl Node {
    fn empty_for(following: &str) -> Self {
        if is_index(following) {
            Self::List(Vec::new())
        } else {
            Self::Map(Vec::new())
        }
    }

    fn slot(&mut self, key: &str) -> Result<Slot<'_>, SlotError> {
        match self {
            Self::Leaf(_) => Err(SlotError::NotAContainer),
            Self::Map(members) => {
                let position = match members.iter().position(|(name, _)| name == key) {
                    Some(position) => position,
                    None => {
                        members.push((key.to_owned(), Self::Leaf(Value::Null)));
                        return members
                            .last_mut()
                            .map(|(_, node)| Slot::Vacant(node))
                            .ok_or(SlotError::NotAContainer);
                    }
                };
                members
                    .get_mut(position)
                    .map(|(_, node)| Slot::Occupied(node))
                    .ok_or(SlotError::NotAContainer)
            }
            Self::List(items) => {
                let index = is_index(key)
                    .then(|| key.parse::<usize>().ok())
                    .flatten()
                    .ok_or(SlotError::NotAnIndex)?;
                let length = index.checked_add(1).ok_or(SlotError::NotAnIndex)?;
                if items.len() < length {
                    items
                        .try_reserve(length - items.len())
                        .map_err(|_| SlotError::NotAnIndex)?;
                    items.resize_with(length, || None);
                }
                let item = items.get_mut(index).ok_or(SlotError::NotAnIndex)?;
                Ok(match item {
                    Some(node) => Slot::Occupied(node),
                    None => Slot::Vacant(item.insert(Self::Leaf(Value::Null))),
                })
            }
        }
    }

    fn into_value(self) -> Value {
        match self {
            Self::Leaf(value) => value,
            Self::Map(members) => {
                let mut object = Object::new();
                for (name, node) in members {
                    object.insert(name.as_str(), node.into_value());
                }
                Value::Object(object)
            }
            Self::List(items) => Value::Array(
                items
                    .into_iter()
                    .map(|item| item.map_or(Value::Null, Self::into_value))
                    .collect(),
            ),
        }
    }
}

enum Slot<'a> {
    Vacant(&'a mut Node),
    Occupied(&'a mut Node),
}

enum SlotError {
    NotAnIndex,
    NotAContainer,
}

fn is_index(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_digit())
}

fn policy_value(value: &JsonString) -> Value {
    let Some(text) = value.to_utf8() else {
        return Value::String(value.clone());
    };
    match text.as_str() {
        "true" => return Value::Bool(true),
        "false" => return Value::Bool(false),
        _ => {}
    }
    text.strip_prefix(INTEGER_OPEN)
        .and_then(|rest| rest.strip_suffix(INTEGER_CLOSE))
        .filter(|digits| is_index(digits.strip_prefix('-').unwrap_or(digits)))
        .and_then(|digits| digits.parse::<i64>().ok())
        .map_or_else(
            || Value::String(value.clone()),
            |integer| Value::Integer(Integer::from(integer)),
        )
}

pub fn policies_document(arguments: &[PolicyArgument]) -> Result<Object, PolicyError> {
    let mut policies = Node::Map(Vec::new());
    for argument in arguments {
        let keys: Vec<&str> = argument.path.split(PATH_DELIMITER).collect();
        let mut node = &mut policies;
        for (position, key) in keys.iter().enumerate() {
            let following = keys.get(position + 1);
            let slot = node.slot(key).map_err(|error| {
                let path = argument.path.clone();
                let key = (*key).to_owned();
                match error {
                    SlotError::NotAnIndex => PolicyError::NotAnIndex { path, key },
                    SlotError::NotAContainer => PolicyError::NotAContainer { path, key },
                }
            })?;
            node = match (slot, following) {
                (Slot::Vacant(node), Some(following)) => {
                    *node = Node::empty_for(following);
                    node
                }
                (Slot::Occupied(node), Some(_)) => node,
                (Slot::Vacant(node) | Slot::Occupied(node), None) => {
                    *node = Node::Leaf(policy_value(&argument.value));
                    node
                }
            };
        }
    }
    let mut document = Object::new();
    document.insert("policies", policies.into_value());
    Ok(document)
}

#[cfg(test)]
mod tests {
    use betake_protocol::Value;

    use super::{PolicyArgument, policies_document};

    #[test]
    fn a_gecko_id_holding_a_large_index_is_placed_as_python_places_it() {
        let document = policies_document(&[PolicyArgument::new(
            "ExtensionSettings__prefix__65536__addon@example.invalid__installation_mode",
            "force_installed",
        )])
        .unwrap();

        let Some(Value::Object(policies)) = document.get("policies") else {
            panic!("{document:?}");
        };
        let Some(Value::Object(settings)) = policies.get("ExtensionSettings") else {
            panic!("{policies:?}");
        };
        let Some(Value::Array(items)) = settings.get("prefix") else {
            panic!("{settings:?}");
        };
        assert_eq!(65537, items.len());
        assert!(items[..65536].iter().all(|item| *item == Value::Null));
        let Some(Value::Object(addon)) = items.last() else {
            panic!("{items:?}");
        };
        assert!(addon.get("addon@example.invalid").is_some());
    }
}
