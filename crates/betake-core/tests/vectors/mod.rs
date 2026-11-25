use std::path::PathBuf;

use serde_json::Value;

pub fn load(name: &str) -> Option<Value> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/core")
        .join(name);
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

pub fn entries<'a>(vectors: &'a Value, key: &str) -> &'a [Value] {
    vectors[key].as_array().map_or(&[], Vec::as_slice)
}
