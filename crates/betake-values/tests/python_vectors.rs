use std::path::PathBuf;

use betake_protocol::{Object, Value, decode_payload};
use betake_values::{CanonicalUrl, DataPath, PathStep, format_path};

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

#[test]
fn data_paths_parse_and_print_as_python_does() {
    let vectors = fixture("data-paths.json").unwrap();
    let paths = objects(&vectors, "paths").unwrap();
    assert!(!paths.is_empty());
    for entry in paths {
        let input = text(entry, "text").unwrap();
        let parsed = DataPath::parse(&input);
        let Some(steps) = objects(entry, "steps") else {
            assert_eq!(
                Err(text(entry, "error").unwrap()),
                parsed.map_err(|error| error.to_string()),
                "{input:?}"
            );
            continue;
        };
        let path = parsed.unwrap();
        let expected: Vec<(Option<String>, Option<&[u16]>)> = steps
            .iter()
            .map(|step| (text(step, "index"), units(step, "key")))
            .collect();
        let actual: Vec<(Option<String>, Option<&[u16]>)> = path
            .steps()
            .iter()
            .map(|step| match step {
                PathStep::Index(index) => (Some(index.as_str().to_owned()), None),
                PathStep::Key(key) => (None, Some(key.units())),
            })
            .collect();
        assert_eq!(expected, actual, "{input:?}");
        assert_eq!(
            units(entry, "formatted"),
            Some(format_path(path.steps()).as_slice()),
            "{input:?}"
        );
    }
}
