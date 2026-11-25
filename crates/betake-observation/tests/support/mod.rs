use std::path::PathBuf;

use betake_observation::ElementTarget;
use serde_json::Value;

pub fn vectors(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/observation")
        .join(name);
    expand(serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap())
}

fn expand(value: Value) -> Value {
    if let Some(runs) = value
        .as_object()
        .filter(|object| object.len() == 1)
        .and_then(|object| object.get("runs"))
        .and_then(Value::as_array)
    {
        let mut text = String::new();
        for run in runs {
            text.push_str(&run[0].as_str().unwrap().repeat(count(&run[1])));
        }
        return Value::String(text);
    }
    if let Value::Array(items) = value {
        return Value::Array(items.into_iter().map(expand).collect());
    }
    if let Value::Object(object) = value {
        return Value::Object(
            object
                .into_iter()
                .map(|(key, each)| (key, expand(each)))
                .collect(),
        );
    }
    value
}

pub fn count(value: &Value) -> usize {
    usize::try_from(value.as_u64().unwrap()).unwrap()
}

pub fn text(value: &Value) -> String {
    value.as_str().unwrap().to_owned()
}

pub fn optional(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

pub fn flag(value: &Value) -> bool {
    value.as_bool().unwrap()
}

pub fn texts(value: &Value) -> Vec<String> {
    value.as_array().unwrap().iter().map(text).collect()
}

pub fn target(value: &Value) -> Option<ElementTarget> {
    value
        .as_str()
        .map(|token| ElementTarget::new(token).unwrap())
}
