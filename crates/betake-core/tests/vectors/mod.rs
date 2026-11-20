use std::path::PathBuf;

use serde_json::Value;

pub fn load(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/core")
        .join(name);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    serde_json::from_str(&text).unwrap()
}

pub fn entries<'a>(vectors: &'a Value, key: &str) -> &'a [Value] {
    let entries = vectors[key].as_array().map_or(&[][..], Vec::as_slice);
    assert!(!entries.is_empty(), "no {key} vectors");
    entries
}
