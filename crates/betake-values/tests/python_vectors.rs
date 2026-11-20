use std::path::PathBuf;

use betake_protocol::{Object, Value, decode_payload};
use betake_values::CanonicalUrl;

fn fixture(name: &str) -> Option<Object> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/values")
        .join(name);
    decode_payload(&std::fs::read(path).ok()?).ok()
}

fn objects<'a>(object: &'a Object, key: &str) -> Option<Vec<&'a Object>> {
    let Some(Value::Array(entries)) = object.get(key) else {
        return None;
    };
    entries
        .iter()
        .map(|entry| {
            if let Value::Object(entry) = entry {
                Some(entry)
            } else {
                None
            }
        })
        .collect()
}

fn units<'a>(object: &'a Object, key: &str) -> Option<&'a [u16]> {
    if let Some(Value::String(text)) = object.get(key) {
        Some(text.units())
    } else {
        None
    }
}

fn text(object: &Object, key: &str) -> Option<String> {
    String::from_utf16(units(object, key)?).ok()
}

#[test]
fn urls_are_canonicalised_and_refused_as_python_does() {
    let vectors = fixture("web-addresses.json").unwrap();
    let canonical = objects(&vectors, "canonical").unwrap();
    assert!(!canonical.is_empty());
    for entry in canonical {
        let input = text(entry, "input").unwrap();
        let expected = text(entry, "canonical").ok_or_else(|| text(entry, "refusal").unwrap());
        let outcome = CanonicalUrl::parse(&input)
            .map(CanonicalUrl::into_string)
            .map_err(|refusal| refusal.to_string());
        assert_eq!(expected, outcome, "{input:?}");
    }
}
