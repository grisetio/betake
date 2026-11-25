use std::collections::BTreeMap;
use std::path::PathBuf;

use betake_firefox::keys::{
    Chord, Editing, HeldKeys, Key, KeyError, Segment, SegmentError, SegmentFacts, SegmentFault,
    SegmentedKind, dropdown_keys, segment_keys, typeahead_prefix,
};
use serde_json::{Value, json};

const SEGMENTS: [Segment; 8] = [
    Segment::Year,
    Segment::Month,
    Segment::Day,
    Segment::Hour,
    Segment::Minute,
    Segment::Second,
    Segment::Millisecond,
    Segment::DayPeriod,
];

fn section(file: &str, name: &str) -> Vec<Value> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/firefox/input/keys")
        .join(file);
    let document: Option<Value> = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok());
    let entries = document
        .and_then(|document| document[name].as_array().cloned())
        .unwrap_or_default();
    assert!(!entries.is_empty(), "{file} {name}");
    entries
}

fn text(value: &Value) -> &str {
    assert!(value.is_string(), "{value}");
    value.as_str().unwrap_or_default()
}

fn items(value: &Value) -> &[Value] {
    assert!(value.is_array(), "{value}");
    value.as_array().map_or(&[], Vec::as_slice)
}

fn texts(value: &Value) -> Vec<&str> {
    items(value).iter().map(text).collect()
}

fn optional_text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn editing(entry: &Value) -> Editing {
    let platform = text(&entry["platform"]);
    assert!(["macos", "linux"].contains(&platform), "{entry}");
    if platform == "macos" {
        Editing::Macos
    } else {
        Editing::Linux
    }
}

fn fields(key: Key) -> Value {
    json!({
        "key": key.key(),
        "code": key.code(),
        "key_code": key.key_code(),
        "location": key.location(),
        "shift": key.needs_shift(),
    })
}

fn key_outcome(named: Result<Key, KeyError>) -> Value {
    match named {
        Ok(key) => json!({"key": fields(key)}),
        Err(refused) => json!({"error": refused.to_string()}),
    }
}

fn pressed(keys: impl IntoIterator<Item = Key>) -> Vec<&'static str> {
    keys.into_iter().map(Key::key).collect()
}

fn fault_name(fault: SegmentFault) -> &'static str {
    match fault {
        SegmentFault::HourMissing => "KeyError",
        SegmentFault::SecondMissing => "ValueError",
        SegmentFault::StepQuotient => "InvalidOperation",
        SegmentFault::StepOverflow => "Overflow",
    }
}

fn segment_outcome<Found: Into<Value>>(name: &str, found: Result<Found, SegmentError>) -> Value {
    match found {
        Ok(found) => json!({name: found.into()}),
        Err(SegmentError::Fault(fault)) => json!({"raises": fault_name(fault)}),
        Err(
            refused @ (SegmentError::Malformed(_)
            | SegmentError::OutOfRange { .. }
            | SegmentError::NoField { .. }
            | SegmentError::Layout),
        ) => json!({"error": refused.to_string()}),
    }
}

fn recorded_outcome(entry: &Value, found: &str) -> Value {
    let outcome: serde_json::Map<String, Value> = entry
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, _)| [found, "error", "raises"].contains(&name.as_str()))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    assert_eq!(1, outcome.len(), "{entry}");
    Value::Object(outcome)
}

fn segments(value: &Value) -> Vec<Segment> {
    let names = texts(value);
    let order: Vec<Segment> = names
        .iter()
        .filter_map(|name| SEGMENTS.into_iter().find(|segment| segment.name() == *name))
        .collect();
    assert_eq!(names.len(), order.len(), "{value}");
    order
}

fn segment_names(order: Vec<Segment>) -> Vec<&'static str> {
    order.into_iter().map(Segment::name).collect()
}

fn held_by_viewer(editing: Editing, names: &Value) -> HeldKeys {
    let mut held = HeldKeys::default();
    for name in texts(names) {
        let key = editing.handoff_key(name);
        assert!(key.is_ok(), "{name}");
        if let Ok(key) = key {
            let _forwarded = held.press(editing, key);
        }
    }
    held
}

#[test]
fn printable_characters_are_the_keys_python_types_them_with() {
    let printable: BTreeMap<char, Value> = section("tables.json", "printable")
        .into_iter()
        .map(|mut entry| {
            let character = entry.as_object_mut().unwrap().remove("character").unwrap();
            (text(&character).chars().next().unwrap(), entry)
        })
        .collect();
    for character in '\0'..=char::MAX {
        assert_eq!(
            printable.get(&character),
            Key::printable(character).map(fields).as_ref(),
            "{character:?}"
        );
    }
}

#[test]
fn names_resolve_to_the_keys_python_names() {
    for entry in section("tables.json", "names") {
        let (editing, name) = (editing(&entry), text(&entry["name"]));
        assert_eq!(
            entry["named"],
            key_outcome(editing.key_named(name)),
            "{entry}"
        );
        assert_eq!(
            entry["handoff"],
            key_outcome(editing.handoff_key(name)),
            "{entry}"
        );
    }
}

#[test]
fn no_other_single_character_names_a_key() {
    let others: BTreeMap<char, Value> = section("tables.json", "other_characters")
        .into_iter()
        .map(|entry| {
            (
                text(&entry["character"]).chars().next().unwrap(),
                entry["key"].clone(),
            )
        })
        .collect();
    for editing in [Editing::Macos, Editing::Linux] {
        for character in '\u{80}'..=char::MAX {
            let mut name = [0; 4];
            let named = editing.key_named(character.encode_utf8(&mut name)).ok();
            assert_eq!(
                others.get(&character),
                named.map(fields).as_ref(),
                "{character:?}"
            );
        }
    }
}

#[test]
fn each_platform_edits_with_the_chords_python_presses() {
    let chords = section("tables.json", "editing");
    assert_eq!(2, chords.len());
    for entry in chords {
        let editing = editing(&entry);
        let uses = [
            ("select_all", editing.select_all()),
            ("paste", editing.paste()),
            ("to_end", editing.to_end()),
            ("clear_segments", editing.clear_segments()),
        ];
        assert_eq!(entry["command"], fields(editing.command()));
        for (name, chord) in uses {
            assert_eq!(
                entry[name],
                Value::from(chord.map(fields).to_vec()),
                "{name}"
            );
        }
    }
}

#[test]
fn chords_parse_and_reach_the_page_as_in_python() {
    for entry in section("chords.json", "chords") {
        let (editing, combination) = (editing(&entry), text(&entry["combination"]));
        let named = editing.chord_named(combination);
        let for_page = editing.page_chord(combination);
        match (&named, &entry["error"]) {
            (Err(refused), Value::String(detail)) => {
                assert_eq!(*detail, refused.to_string(), "{entry}");
                assert_eq!(named, for_page, "{entry}");
            }
            (Ok(chord), Value::Null) => {
                assert_eq!(texts(&entry["keys"]), pressed(chord.keys()), "{entry}");
                let safe = entry["page_safe"].as_bool().unwrap();
                assert_eq!(safe, editing.page_safe(chord), "{entry}");
                if safe {
                    assert_eq!(named, for_page, "{entry}");
                } else {
                    let refusal = for_page.unwrap_err();
                    assert_eq!(KeyError::BrowserChord(combination.to_owned()), refusal);
                    if let Some(detail) = entry["refusal"].as_str() {
                        assert_eq!(detail, refusal.to_string());
                    }
                }
            }
            (found, _) => panic!("{entry}: {found:?}"),
        }
    }
}

#[test]
fn the_page_takes_exactly_the_chords_python_calls_safe() {
    let candidates = section("chords.json", "candidates");
    for entry in section("chords.json", "page_safe") {
        let editing = editing(&entry);
        let held: Vec<Key> = texts(&entry["held"])
            .into_iter()
            .map(|name| editing.key_named(name).unwrap())
            .collect();
        let safe: Vec<&str> = candidates
            .iter()
            .map(text)
            .filter(|last| {
                let chord = Chord::new(held.clone(), editing.key_named(last).unwrap());
                editing.page_safe(&chord)
            })
            .collect();
        assert_eq!(texts(&entry["safe"]), safe, "{entry}");
    }
}

#[test]
fn a_dropdown_is_keyed_to_its_option_as_in_python() {
    for entry in section("dropdown.json", "keys") {
        let order: Vec<i64> = entry["order"]
            .as_array()
            .unwrap()
            .iter()
            .map(|index| index.as_i64().unwrap())
            .collect();
        let goal = entry["goal"].as_i64().unwrap();
        let keys = dropdown_keys(&order, entry["active"].as_i64(), goal);
        let Some(runs) = entry["keys"].as_array() else {
            assert_eq!(json!("ValueError"), entry["raises"], "{entry}");
            assert_eq!(None, keys, "{entry}");
            continue;
        };
        let expected: Vec<&str> = runs
            .iter()
            .flat_map(|run| {
                let count = usize::try_from(run[1].as_u64().unwrap()).unwrap();
                std::iter::repeat_n(text(&run[0]), count)
            })
            .collect();
        assert_eq!(Some(expected), keys.map(pressed), "{entry}");
    }
}

#[test]
fn the_typeahead_prefix_is_the_one_python_types() {
    for entry in section("dropdown.json", "typeahead") {
        let choices: Vec<(i64, &str)> = entry["choices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|choice| (choice[0].as_i64().unwrap(), text(&choice[1])))
            .collect();
        assert_eq!(
            optional_text(&entry["prefix"]),
            typeahead_prefix(&choices, entry["goal"].as_i64().unwrap()),
            "{entry}"
        );
    }
}

#[test]
fn segment_and_kind_names_are_the_ones_python_lays_out() {
    let laid_out = section("segments.json", "laid_out");
    for name in SEGMENTS.map(Segment::name).into_iter().chain(["literal"]) {
        assert_eq!(
            laid_out.contains(&json!(name)),
            Segment::laid_out(name).is_some_and(|segment| segment.name() == name),
            "{name}"
        );
    }
    let kinds = section("segments.json", "kinds");
    let named: Vec<Value> = ["date", "datetime-local", "month", "time", "week"]
        .into_iter()
        .filter_map(SegmentedKind::named)
        .map(|kind| json!(kind.name()))
        .collect();
    assert_eq!(kinds, named);
}

#[test]
fn segmented_fields_are_keyed_as_in_python() {
    for entry in section("segments.json", "keys") {
        let kind = SegmentedKind::named(text(&entry["kind"])).unwrap();
        let keys = segment_keys(kind, text(&entry["text"]), &segments(&entry["segments"]));
        assert_eq!(
            recorded_outcome(&entry, "keys"),
            segment_outcome("keys", keys),
            "{entry}"
        );
    }
}

#[test]
fn the_shown_segments_are_the_ones_python_expects() {
    for entry in section("segments.json", "layouts") {
        let facts = SegmentFacts {
            kind: SegmentedKind::named(text(&entry["kind"])).unwrap(),
            value: text(&entry["value"]).to_owned(),
            minimum: optional_text(&entry["minimum"]),
            default: optional_text(&entry["default"]),
            step: optional_text(&entry["step"]),
            minutes: segments(&entry["minutes"]),
            seconds: segments(&entry["seconds"]),
        };
        assert_eq!(
            recorded_outcome(&entry, "segments"),
            segment_outcome("segments", facts.segments().map(segment_names)),
            "{entry}"
        );
    }
}

#[test]
fn the_viewer_withholds_exactly_the_shortcuts_python_withholds() {
    let candidates = section("handoff.json", "candidates");
    for entry in section("handoff.json", "shortcuts") {
        let editing = editing(&entry);
        let held = held_by_viewer(editing, &entry["held"]);
        let shortcuts: Vec<&str> = candidates
            .iter()
            .map(text)
            .filter(|name| held.browser_shortcut(editing, editing.handoff_key(name).unwrap()))
            .collect();
        assert_eq!(texts(&entry["shortcuts"]), shortcuts, "{entry}");
    }
}

#[test]
fn viewer_key_presses_are_forwarded_as_in_python() {
    for entry in section("handoff.json", "presses") {
        let editing = editing(&entry);
        let mut held = HeldKeys::default();
        let forwarded: Vec<Value> = entry["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|event| {
                let down = event[1].as_bool().unwrap();
                let key = match editing.handoff_key(text(&event[0])) {
                    Ok(key) => key,
                    Err(refused) => return json!(refused.to_string()),
                };
                let sent = if down {
                    held.press(editing, key)
                } else {
                    held.release(key)
                };
                let kind = if down { "keydown" } else { "keyup" };
                if sent {
                    json!([[kind, key.key(), key.code()]])
                } else {
                    json!([])
                }
            })
            .collect();
        assert_eq!(entry["forwarded"], Value::from(forwarded), "{entry}");
        assert_eq!(
            texts(&entry["modifiers"]),
            pressed(held.modifiers()),
            "{entry}"
        );
    }
}

#[test]
fn the_paste_chord_lifts_and_presses_the_keys_python_does() {
    for entry in section("handoff.json", "paste_chords") {
        let editing = editing(&entry);
        let chord = held_by_viewer(editing, &entry["held"]).paste_chord(editing);
        assert_eq!(
            texts(&entry["restored"]),
            pressed(chord.released.clone()),
            "{entry}"
        );
        assert_eq!(
            texts(&entry["lifted"]),
            pressed(chord.released.into_iter().rev()),
            "{entry}"
        );
        assert_eq!(texts(&entry["keys"]), pressed(chord.keys), "{entry}");
    }
}
