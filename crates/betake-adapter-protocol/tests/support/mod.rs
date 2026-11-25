#![cfg(test)]

use std::path::{Path, PathBuf};

use betake_adapter_protocol::{Object, Value};

pub fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

pub fn load(path: &Path) -> Object {
    let text = std::fs::read(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    betake_protocol::decode_payload(&text)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

pub fn get<'a>(object: &'a Object, key: &str) -> &'a Value {
    object.get(key).unwrap_or_else(|| panic!("no {key}"))
}

pub fn text(value: &Value) -> String {
    let Value::String(text) = value else {
        panic!("{value:?} is not a string");
    };
    text.to_utf8().unwrap()
}

pub fn list(value: &Value) -> &[Value] {
    let Value::Array(items) = value else {
        panic!("{value:?} is not a list");
    };
    items
}

pub fn object(value: &Value) -> &Object {
    let Value::Object(object) = value else {
        panic!("{value:?} is not an object");
    };
    object
}
