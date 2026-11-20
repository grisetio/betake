use std::path::PathBuf;

use betake_core::python::text;
use serde_json::Value;

fn vectors(name: &str) -> Option<Value> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/core/wording")
        .join(name);
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn entries<'a>(vectors: &'a Value, section: &str) -> Option<&'a [Value]> {
    vectors[section]
        .as_array()
        .map(Vec::as_slice)
        .filter(|entries| !entries.is_empty())
}

fn string(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn point(value: &Value) -> u32 {
    value
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(u32::MAX)
}

fn characters() -> impl Iterator<Item = char> {
    (0..0x11_0000).filter_map(char::from_u32)
}

#[test]
fn python_text_matches_python_for_every_character() {
    let vectors = vectors("python-text.json").unwrap();
    let spaces: Vec<u32> = entries(&vectors, "space")
        .unwrap()
        .iter()
        .map(point)
        .collect();
    let lowered: std::collections::HashMap<u32, &str> = entries(&vectors, "lower_each")
        .unwrap()
        .iter()
        .map(|entry| (point(&entry[0]), string(&entry[1])))
        .collect();
    let folded: std::collections::HashMap<u32, &str> = entries(&vectors, "ascii_fold_each")
        .unwrap()
        .iter()
        .map(|entry| (point(&entry[0]), string(&entry[1])))
        .collect();
    let decimals: std::collections::HashMap<u32, u32> = entries(&vectors, "decimal_each")
        .unwrap()
        .iter()
        .map(|entry| (point(&entry[0]), point(&entry[1])))
        .collect();
    for character in characters() {
        let code = u32::from(character);
        let own = character.to_string();
        assert_eq!(
            spaces.contains(&code),
            text::is_space(character),
            "{code:#x}"
        );
        assert_eq!(
            lowered.get(&code).copied().unwrap_or(&own),
            text::lower(&own),
            "{code:#x}"
        );
        let expected_fold = if character.is_ascii() {
            own.as_str()
        } else {
            folded.get(&code).copied().unwrap_or("")
        };
        assert_eq!(expected_fold, text::ascii_fold(&own), "{code:#x}");
        assert_eq!(
            decimals.get(&code).copied(),
            text::decimal_value(character),
            "{code:#x}"
        );
    }
    let mut printable = vec![true; 0x11_0000];
    for range in entries(&vectors, "not_printable").unwrap() {
        for code in point(&range[0])..=point(&range[1]) {
            printable[code as usize] = false;
        }
    }
    for (code, expected) in (0u32..).zip(printable) {
        assert_eq!(expected, text::is_printable(code), "{code:#x}");
    }
}

#[test]
fn python_text_operations_match_python() {
    let vectors = vectors("python-text.json").unwrap();
    for entry in entries(&vectors, "split").unwrap() {
        let expected: Vec<&str> = entry[1].as_array().unwrap().iter().map(string).collect();
        assert_eq!(
            expected,
            text::split(string(&entry[0])).collect::<Vec<_>>(),
            "{entry}"
        );
    }
    for entry in entries(&vectors, "strip").unwrap() {
        assert_eq!(string(&entry[1]), text::strip(string(&entry[0])), "{entry}");
    }
    for entry in entries(&vectors, "lower").unwrap() {
        assert_eq!(string(&entry[1]), text::lower(string(&entry[0])), "{entry}");
    }
    for entry in entries(&vectors, "json_string").unwrap() {
        assert_eq!(
            string(&entry[1]),
            text::json_string(string(&entry[0])),
            "{entry}"
        );
    }
}
