use std::collections::HashMap;
use std::sync::OnceLock;

use serde_json::Value;

use crate::idna;
use crate::suffixes::PublicSuffixList;
use crate::unicode::{UnicodeData, UnicodeVersion};
use crate::url::http_hostname;

fn vectors() -> &'static Value {
    static VECTORS: OnceLock<Value> = OnceLock::new();
    VECTORS.get_or_init(|| {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/classifier/unicode.json"
        );
        let text = std::fs::read_to_string(path).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or(Value::Null)
    })
}

fn data() -> &'static UnicodeData {
    static DATA: OnceLock<UnicodeData> = OnceLock::new();
    DATA.get_or_init(|| match UnicodeData::load() {
        Ok(data) => data,
        Err(error) => panic!("{error}"),
    })
}

fn section(name: &str) -> &'static [Value] {
    match vectors()[name].as_array() {
        Some(entries) if !entries.is_empty() => entries,
        Some(_) | None => panic!("fixtures/classifier/unicode.json has no {name}"),
    }
}

fn text(value: &Value) -> &str {
    value
        .as_str()
        .unwrap_or_else(|| panic!("{value} is not a string"))
}

fn scalar(value: &Value) -> char {
    value
        .as_u64()
        .and_then(|code| u32::try_from(code).ok())
        .and_then(char::from_u32)
        .unwrap_or_else(|| panic!("{value} is not a code point"))
}

#[test]
fn the_data_is_from_the_unicode_version_python_records() {
    assert_eq!(vectors()["unicode_version"], "15.0.0");
}

#[test]
fn idna_encodes_as_python_does() {
    for entry in section("idna") {
        let input = text(&entry["text"]);
        let expected = entry["ascii"].as_str();
        assert_eq!(
            idna::encode(data(), input).ok().as_deref(),
            expected,
            "IDNA of {input:?}"
        );
    }
}

#[test]
fn every_code_point_normalizes_as_python_does() {
    let changed: HashMap<char, &str> = section("nfkc")
        .iter()
        .map(|entry| (scalar(&entry[0]), text(&entry[1])))
        .collect();
    for code in 0..=0x10_FFFF {
        let Some(character) = char::from_u32(code) else {
            continue;
        };
        let single = character.to_string();
        let expected = changed.get(&character).copied().unwrap_or(&single);
        assert_eq!(
            data().nfkc(&single, UnicodeVersion::Current),
            expected,
            "NFKC of U+{code:04X}"
        );
    }
}

#[test]
fn strings_normalize_as_python_does_in_both_versions() {
    for entry in section("nfkc_strings") {
        let input = text(&entry["text"]);
        assert_eq!(
            data().nfkc(input, UnicodeVersion::Current),
            text(&entry["nfkc"]),
            "NFKC of {input:?}"
        );
        assert_eq!(
            data().nfkc(input, UnicodeVersion::Unicode32),
            text(&entry["nfkc_3_2"]),
            "Unicode 3.2 NFKC of {input:?}"
        );
    }
}

#[test]
fn a_netloc_is_refused_where_python_refuses_it() {
    let refused: Vec<char> = section("netloc_refused").iter().map(scalar).collect();
    for code in 0..=0x10_FFFF {
        let Some(character) = char::from_u32(code) else {
            continue;
        };
        let host = format!("a{character}b");
        if data().nfkc(&host, UnicodeVersion::Current) == host {
            continue;
        }
        assert_eq!(
            http_hostname(data(), &format!("http://{host}/")).is_none(),
            refused.contains(&character),
            "netloc a U+{code:04X} b"
        );
    }
}

#[test]
fn the_suffix_list_parses_as_python_parses_it() {
    let suffixes = match PublicSuffixList::load(data()) {
        Ok(suffixes) => suffixes,
        Err(error) => panic!("{error}"),
    };
    let recorded = &vectors()["public_suffixes"];
    assert_eq!(Some(suffixes.len() as u64), recorded["count"].as_u64());
    assert_eq!(
        Some(suffixes.max_labels() as u64),
        recorded["max_labels"].as_u64()
    );
    for entry in recorded["encoded"].as_array().into_iter().flatten() {
        assert!(suffixes.contains(text(entry)), "{entry} is a suffix");
    }
}
