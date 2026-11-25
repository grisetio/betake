mod vectors;

use betake_core::{DateKeyError, ErrorCode, Segment, SegmentFacts, SegmentedKind, segment_keys};
use betake_protocol::{FiniteF64, Integer, JsonString, Object, Value as Reply};
use serde_json::{Value, json};

fn reply(value: &Value) -> Option<Reply> {
    Some(match value {
        Value::Null => Reply::Null,
        Value::Bool(flag) => Reply::Bool(*flag),
        Value::Number(number) => match number.as_i64() {
            Some(integer) => Reply::Integer(Integer::from(integer)),
            None => Reply::Float(FiniteF64::new(number.as_f64()?)?),
        },
        Value::String(text) => Reply::String(JsonString::from(text.as_str())),
        Value::Array(items) => Reply::Array(items.iter().map(reply).collect::<Option<_>>()?),
        Value::Object(fields) => {
            let mut object = Object::new();
            for (name, field) in fields {
                object.insert(name.as_str(), reply(field)?);
            }
            Reply::Object(object)
        }
    })
}

fn segments(value: &Value) -> Option<Vec<Segment>> {
    value
        .as_array()?
        .iter()
        .map(|name| Segment::parse(name.as_str()?))
        .collect()
}

fn names(segments: &[Segment]) -> Value {
    segments.iter().map(|segment| segment.as_str()).collect()
}

fn refusal(error: &DateKeyError) -> Value {
    json!({"code": error.code().as_str(), "detail": error.to_string()})
}

#[test]
fn layouts_are_the_segments_python_finds() {
    let recorded = vectors::load("date-keys.json").unwrap();
    let facts = vectors::entries(&recorded, "facts");
    assert!(!facts.is_empty());
    for entry in facts {
        let found = SegmentFacts::of(&reply(&entry["reply"]).unwrap())
            .and_then(|facts| facts.map(|facts| facts.segments()).transpose());
        let outcome = match found {
            Ok(None) => json!({"none": true}),
            Ok(Some(segments)) => json!({"segments": names(&segments)}),
            Err(error) => refusal(&error),
        };
        assert_eq!(entry["outcome"], outcome, "{}", entry["reply"]);
    }
}

#[test]
fn keys_are_the_keys_python_types() {
    let recorded = vectors::load("date-keys.json").unwrap();
    let keys = vectors::entries(&recorded, "keys");
    assert!(!keys.is_empty());
    for entry in keys {
        let kind = SegmentedKind::parse(entry["kind"].as_str().unwrap()).unwrap();
        let text = entry["text"].as_str().unwrap();
        let outcome = match segment_keys(kind, text, &segments(&entry["segments"]).unwrap()) {
            Ok(keys) => json!({"keys": keys}),
            Err(error) => refusal(&error),
        };
        assert_eq!(
            entry["outcome"], outcome,
            "{kind} {text:?} {}",
            entry["segments"]
        );
    }
}

#[test]
fn every_date_key_refusal_is_an_invalid_target() {
    for error in [
        DateKeyError::NotLaidOut,
        DateKeyError::Malformed {
            kind: SegmentedKind::Time,
        },
    ] {
        assert_eq!(ErrorCode::InvalidTarget, error.code());
    }
}
