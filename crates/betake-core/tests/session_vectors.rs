mod vectors;

use betake_core::python_text::{self, Repr};
use betake_core::{SessionId, SessionValue};
use serde_json::Value;

fn numbers(value: &Value) -> Option<Vec<u32>> {
    value
        .as_array()?
        .iter()
        .map(|number| u32::try_from(number.as_u64()?).ok())
        .collect()
}

#[test]
fn text_rules_are_python_rules() {
    let recorded = vectors::load("python-text.json").unwrap();
    assert_eq!(
        Some(python_text::UNICODE_VERSION),
        recorded["unicode_version"].as_str()
    );
    let ranges: Vec<u32> = python_text::not_printable_ranges()
        .iter()
        .flat_map(|&(first, last)| [first, last])
        .collect();
    let recorded_ranges: Vec<u32> = vectors::entries(&recorded, "not_printable")
        .iter()
        .flat_map(|range| numbers(range).unwrap())
        .collect();
    assert!(!recorded_ranges.is_empty());
    assert_eq!(recorded_ranges, ranges);
    let spaces: Vec<u32> = python_text::spaces()
        .iter()
        .map(|&c| u32::from(c))
        .collect();
    assert_eq!(numbers(&recorded["space"]), Some(spaces));
    assert_eq!(
        numbers(&recorded["decimal_zero"]).as_deref(),
        Some(python_text::decimal_zeros())
    );
    for zero in python_text::decimal_zeros() {
        for value in 0..10 {
            let digit = char::from_u32(zero + u32::from(value)).unwrap();
            assert_eq!(Some(value), python_text::decimal_digit(digit));
        }
    }
    assert_eq!(None, python_text::decimal_digit('a'));
    for entry in vectors::entries(&recorded, "repr") {
        let text = entry["text"].as_str().unwrap();
        assert_eq!(
            entry["repr"].as_str(),
            Some(Repr::of(text).to_string().as_str())
        );
    }
}

#[test]
fn session_ids_are_python_session_ids() {
    let recorded = vectors::load("session-ids.json").unwrap();
    assert_eq!(
        recorded["default"].as_str(),
        Some(SessionId::for_session(None).to_string().as_str())
    );
    assert_eq!(
        Some(SessionId::DEFAULT),
        SessionId::parse("session-default")
    );
    for entry in vectors::entries(&recorded, "derived") {
        let value = SessionValue::new(entry["value"].as_str().unwrap()).unwrap();
        assert_eq!(
            entry["utf8_bytes"].as_u64(),
            u64::try_from(value.as_str().len()).ok()
        );
        let id = SessionId::for_session(Some(&value));
        let text = id.to_string();
        assert_eq!(entry["session_id"].as_str(), Some(text.as_str()));
        assert_eq!(Some(id), SessionId::parse(&text));
    }
    for entry in vectors::entries(&recorded, "refused") {
        let refusal = SessionValue::new(entry["value"].as_str().unwrap()).unwrap_err();
        assert_eq!(entry["code"].as_str(), Some(refusal.code().as_str()));
        assert_eq!(entry["detail"].as_str(), Some(refusal.to_string().as_str()));
    }
}
