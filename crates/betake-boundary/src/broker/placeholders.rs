use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use thiserror::Error;

use crate::clock::microseconds_since_epoch;
use crate::difflib::{SequenceMatcher, Tag};
use crate::json::{Format, Text, Value};
use crate::{cli::run::diff, py_list};

const UUID: &str = r"[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}";
const TIME: &str = r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}\.[0-9]{6}Z";
const INTEGER: &str = "0|[1-9][0-9]*";
const HEX: &str = "[0-9a-f]{32}";
const NAME: &str = r"[a-z0-9_]+(?:-[0-9]+)?";
const SHOWN_DIFF_LINES: usize = 14;
const UUID_LENGTH: usize = 36;
const TIME_LENGTH: usize = 27;
const HEX_LENGTH: usize = 32;

static PLACEHOLDER: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(&format!(
        r#""<int:(?P<number>{NAME})>"|<(?P<kind>uuid|time|int|hex):(?P<name>{NAME})>"#
    ))
    .ok()
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Uuid,
    Time,
    Int,
    Hex,
}

impl Kind {
    const fn name(self) -> &'static str {
        match self {
            Self::Uuid => "uuid",
            Self::Time => "time",
            Self::Int => "int",
            Self::Hex => "hex",
        }
    }

    const fn shape(self) -> &'static str {
        match self {
            Self::Uuid => UUID,
            Self::Time => TIME,
            Self::Int => INTEGER,
            Self::Hex => HEX,
        }
    }

    fn named(name: &str) -> Self {
        match name {
            "uuid" => Self::Uuid,
            "time" => Self::Time,
            "hex" => Self::Hex,
            _ => Self::Int,
        }
    }
}

pub fn timed_key(key: &str) -> bool {
    key.ends_with("_us") || key.ends_with("_ms") || key == "record_bytes"
}

fn shares_name(kind: Kind, hint: &str, first: &str, second: &str) -> bool {
    kind != Kind::Int || (hint.ends_with("_us") && first != second)
}

#[derive(Debug, Error)]
#[error("{0}")]
pub struct Unpinned(pub String);

fn common(kind: Kind, value: &str) -> String {
    match kind {
        Kind::Time => microseconds_since_epoch(value)
            .map_or_else(|| value.to_owned(), |micros| micros.to_string()),
        Kind::Uuid | Kind::Int | Kind::Hex => value.to_owned(),
    }
}

#[derive(Debug, Default)]
pub struct Bindings {
    values: Vec<(String, (Kind, String))>,
}

impl Bindings {
    pub fn bind(&mut self, kind: Kind, name: &str, value: &str) -> Option<String> {
        let (bound_kind, bound) = match self.values.iter().find(|(bound, _)| bound == name) {
            Some((_, bound)) => bound.clone(),
            None => {
                self.values
                    .push((name.to_owned(), (kind, value.to_owned())));
                (kind, value.to_owned())
            }
        };
        (common(bound_kind, &bound) != common(kind, value)).then(|| {
            format!(
                "<{}:{name}> is {value} here, but <{}:{name}> was {bound} before",
                kind.name(),
                bound_kind.name()
            )
        })
    }

    pub fn repeated_ids(&self) -> Vec<String> {
        let mut names: Vec<(Kind, &str, Vec<&str>)> = Vec::new();
        for (name, (kind, value)) in &self.values {
            if !matches!(kind, Kind::Uuid | Kind::Hex) {
                continue;
            }
            match names.iter_mut().find(|(_, bound, _)| *bound == value) {
                Some((_, _, shared)) => shared.push(name),
                None => names.push((*kind, value, vec![name])),
            }
        }
        names
            .iter()
            .flat_map(|(kind, value, shared)| {
                let kind = kind.name();
                shared.windows(2).map(move |pair| match pair {
                    [a, b] => format!("<{kind}:{a}> and <{kind}:{b}> are both {value}"),
                    _ => String::new(),
                })
            })
            .collect()
    }
}

pub fn pattern(template: &str) -> (Option<Regex>, Vec<(Kind, String)>) {
    let mut parts = String::new();
    let mut names = Vec::new();
    let mut position = 0;
    if let Some(placeholder) = PLACEHOLDER.as_ref() {
        for found in placeholder.captures_iter(template) {
            let Some(whole) = found.get(0) else {
                continue;
            };
            parts.push_str(&regex::escape(
                template.get(position..whole.start()).unwrap_or_default(),
            ));
            let (kind, name) = match found.name("number") {
                Some(number) => (Kind::Int, number.as_str()),
                None => (
                    Kind::named(found.name("kind").map_or("int", |kind| kind.as_str())),
                    found.name("name").map_or("", |name| name.as_str()),
                ),
            };
            parts.push_str(&format!("({})", kind.shape()));
            names.push((kind, name.to_owned()));
            position = whole.end();
        }
    }
    parts.push_str(&regex::escape(template.get(position..).unwrap_or_default()));
    (Regex::new(&format!(r"(?s)\A(?:{parts})\z")).ok(), names)
}

pub enum Matched {
    Differs,
    Problems(Vec<String>),
}

pub fn match_template(template: &str, actual: &str, bindings: &mut Bindings) -> Matched {
    let (compiled, names) = pattern(template);
    let Some(found) = compiled.and_then(|compiled| compiled.captures(actual)) else {
        return Matched::Differs;
    };
    let problems = names
        .iter()
        .enumerate()
        .filter_map(|(index, (kind, name))| {
            let value = found.get(index + 1).map_or("", |value| value.as_str());
            bindings.bind(*kind, name, value)
        })
        .collect();
    Matched::Problems(problems)
}

fn lines(value: &Value) -> Vec<String> {
    value
        .dump(Format::indented(1, true))
        .unwrap_or_default()
        .split('\n')
        .map(str::to_owned)
        .collect()
}

pub fn shown_diff(part: &str, expected: &Value, actual: &Value) -> String {
    let wanted = lines(expected);
    let mut got = lines(actual);
    let opcodes = SequenceMatcher::new(&wanted, &got, false).opcodes();
    for (tag, low, high, other_low, other_high) in opcodes {
        if tag == Tag::Replace && high - low == other_high - other_low {
            for offset in 0..high - low {
                let Some(line) = wanted.get(low + offset) else {
                    continue;
                };
                let (compiled, _) = pattern(line);
                let fits = compiled
                    .zip(got.get(other_low + offset))
                    .is_some_and(|(compiled, other)| compiled.is_match(other));
                if fits && let Some(slot) = got.get_mut(other_low + offset) {
                    slot.clone_from(line);
                }
            }
        }
    }
    let shown = diff(part, &wanted, &got, SHOWN_DIFF_LINES, "");
    if shown.contains('\n') {
        return shown;
    }
    let mut fallback = vec![format!("{part} differs (- expected, + actual):")];
    fallback.push(format!("-{}", expected.spaced()));
    fallback.push(format!("+{}", actual.spaced()));
    fallback.join("\n")
}

#[derive(Debug, Default)]
pub struct Namer {
    names: HashMap<(String, String), String>,
    taken: Vec<String>,
}

impl Namer {
    pub fn name(&mut self, kind: Kind, hint: &str, first: &str, second: &str) -> String {
        let key = (common(kind, first), common(kind, second));
        if let Some(name) = self.names.get(&key)
            && shares_name(kind, hint, first, second)
        {
            return name.clone();
        }
        let mut base: String = hint
            .to_lowercase()
            .chars()
            .map(|character| {
                if character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_'
                {
                    character
                } else {
                    '_'
                }
            })
            .collect();
        if base.is_empty() {
            base = kind.name().to_owned();
        }
        let mut name = base.clone();
        let mut number = 1;
        while self.taken.contains(&name) {
            number += 1;
            name = format!("{base}-{number}");
        }
        self.taken.push(name.clone());
        self.names.insert(key, name.clone());
        name
    }
}

const fn hex(byte: u8) -> bool {
    matches!(byte, b'0'..=b'9' | b'a'..=b'f')
}

fn uuid_at(bytes: &[u8], at: usize) -> bool {
    let Some(candidate) = bytes.get(at..at + UUID_LENGTH) else {
        return false;
    };
    let before = at
        .checked_sub(1)
        .and_then(|before| bytes.get(before))
        .copied();
    let after = bytes.get(at + UUID_LENGTH).copied();
    !before.is_some_and(hex)
        && !after.is_some_and(hex)
        && candidate
            .iter()
            .enumerate()
            .all(|(offset, byte)| match offset {
                8 | 13 | 18 | 23 => *byte == b'-',
                14 => *byte == b'4',
                19 => matches!(byte, b'8' | b'9' | b'a' | b'b'),
                _ => hex(*byte),
            })
}

fn hex_at(bytes: &[u8], at: usize) -> bool {
    let run = |byte: Option<&u8>| byte.copied().is_some_and(hex);
    bytes
        .get(at..at + HEX_LENGTH)
        .is_some_and(|candidate| candidate.iter().copied().all(hex))
        && !run(at.checked_sub(1).and_then(|before| bytes.get(before)))
        && !run(bytes.get(at + HEX_LENGTH))
}

fn time_at(bytes: &[u8], at: usize) -> bool {
    let Some(candidate) = bytes.get(at..at + TIME_LENGTH) else {
        return false;
    };
    candidate
        .iter()
        .enumerate()
        .all(|(offset, byte)| match offset {
            4 | 7 => *byte == b'-',
            10 => *byte == b'T',
            13 | 16 => *byte == b':',
            19 => *byte == b'.',
            26 => *byte == b'Z',
            _ => byte.is_ascii_digit(),
        })
}

fn varying(text: &str) -> (Vec<(Kind, &str)>, Vec<&str>) {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut literals = Vec::new();
    let mut literal_start = 0;
    let mut at = 0;
    while at < bytes.len() {
        let matched = if uuid_at(bytes, at) {
            Some((Kind::Uuid, at + UUID_LENGTH))
        } else if time_at(bytes, at) {
            Some((Kind::Time, at + TIME_LENGTH))
        } else if hex_at(bytes, at) {
            Some((Kind::Hex, at + HEX_LENGTH))
        } else if bytes.get(at).is_some_and(u8::is_ascii_digit) {
            let end = bytes
                .get(at..)
                .and_then(|rest| rest.iter().position(|byte| !byte.is_ascii_digit()))
                .map_or(bytes.len(), |offset| at + offset);
            Some((Kind::Int, end))
        } else {
            None
        };
        match matched {
            Some((kind, end)) => {
                literals.push(text.get(literal_start..at).unwrap_or_default());
                found.push((kind, text.get(at..end).unwrap_or_default()));
                literal_start = end;
                at = end;
            }
            None => at += 1,
        }
    }
    literals.push(text.get(literal_start..).unwrap_or_default());
    (found, literals)
}

fn embedded_key(before: &str) -> Option<&str> {
    let trimmed = before.strip_suffix('\n').unwrap_or(before);
    let body = trimmed.strip_suffix("\":")?;
    let body = body.strip_suffix('\\').unwrap_or(body);
    let start = body
        .char_indices()
        .rev()
        .take_while(|(_, character)| character.is_ascii_lowercase() || *character == '_')
        .last()
        .map(|(start, _)| start)?;
    let name = body.get(start..)?;
    body.get(..start)?.ends_with('"').then_some(name)
}

pub struct Template {
    timed: bool,
    namer: Namer,
}

impl Template {
    pub fn new(timed: bool) -> Self {
        Self {
            timed,
            namer: Namer::default(),
        }
    }

    pub fn value(
        &mut self,
        first: &Value,
        second: &Value,
        key: &str,
        at: &str,
    ) -> Result<Value, Unpinned> {
        if first.type_name() != second.type_name() {
            return Err(Unpinned(format!(
                "{at} is a {} once and a {} once",
                first.type_name(),
                second.type_name()
            )));
        }
        match (first, second) {
            (Value::Object(left), Value::Object(right)) => {
                let left_keys: Vec<String> = left.iter().map(|(name, _)| name.clone()).collect();
                let right_keys: Vec<String> = right.iter().map(|(name, _)| name.clone()).collect();
                if left_keys != right_keys {
                    return Err(Unpinned(format!(
                        "{at} has keys {} once and {} once",
                        py_list(&left_keys),
                        py_list(&right_keys)
                    )));
                }
                let mut entries = Vec::new();
                for ((name, a), (_, b)) in left.iter().zip(right) {
                    entries.push((
                        name.clone(),
                        self.value(a, b, name, &format!("{at}.{name}"))?,
                    ));
                }
                Ok(Value::Object(entries))
            }
            (Value::Array(left), Value::Array(right)) => {
                if left.len() != right.len() {
                    return Err(Unpinned(format!(
                        "{at} has {} items once and {} once",
                        left.len(),
                        right.len()
                    )));
                }
                let mut items = Vec::new();
                for (number, (a, b)) in left.iter().zip(right).enumerate() {
                    items.push(self.value(a, b, key, &format!("{at}[{number}]"))?);
                }
                Ok(Value::Array(items))
            }
            (Value::Int(a), Value::Int(b)) => {
                if a != b || (self.timed && timed_key(key)) {
                    let name = self
                        .namer
                        .name(Kind::Int, key, &a.to_string(), &b.to_string());
                    return Ok(Value::text(&format!("<int:{name}>")));
                }
                Ok(Value::Int(a.clone()))
            }
            (Value::Str(a), Value::Str(b)) => self.text(a, b, key, at).map(Value::Str),
            _ => {
                if !first.equals(second) {
                    return Err(Unpinned(format!(
                        "{at} is {} once and {} once",
                        first.repr(),
                        second.repr()
                    )));
                }
                Ok(first.clone())
            }
        }
    }

    pub fn tree(
        &mut self,
        first: &[(String, String)],
        second: &[(String, String)],
        at: &str,
    ) -> Result<Vec<(String, String)>, Unpinned> {
        let entries = |tree: &[(String, String)]| -> Vec<String> {
            tree.iter().map(|(_, entry)| entry.clone()).collect()
        };
        if entries(first) != entries(second) {
            return Err(Unpinned(format!("{at} saw two different trees")));
        }
        first
            .iter()
            .zip(second)
            .map(|((a, entry), (b, _))| {
                let path =
                    self.text(&Text::from(a.as_str()), &Text::from(b.as_str()), "path", at)?;
                Ok((path.lossy(), entry.clone()))
            })
            .collect()
    }

    fn text(&mut self, first: &Text, second: &Text, key: &str, at: &str) -> Result<Text, Unpinned> {
        let unpinned = || {
            Unpinned(format!(
                "{at} reads {} once and {} once",
                first.repr(),
                second.repr()
            ))
        };
        let (Some(left_text), Some(right_text)) = (first.as_str(), second.as_str()) else {
            return if first == second {
                Ok(first.clone())
            } else {
                Err(unpinned())
            };
        };
        let (left, literal_left) = varying(left_text);
        let (right, literal_right) = varying(right_text);
        let left_kinds: Vec<Kind> = left.iter().map(|(kind, _)| *kind).collect();
        let right_kinds: Vec<Kind> = right.iter().map(|(kind, _)| *kind).collect();
        if literal_left != literal_right || left_kinds != right_kinds {
            return Err(unpinned());
        }
        let mut built = String::from(literal_left.first().copied().unwrap_or_default());
        for (number, ((kind, a), (_, b))) in left.iter().zip(&right).enumerate() {
            let before = literal_left.get(number).copied().unwrap_or_default();
            let hint = embedded_key(before).unwrap_or(key);
            let varies = a != b;
            if *kind == Kind::Uuid || (*kind == Kind::Time && self.timed) {
                let name = self.namer.name(*kind, hint, a, b);
                built.push_str(&format!("<{}:{name}>", kind.name()));
            } else if *kind == Kind::Int && (varies || (self.timed && timed_key(hint))) {
                let name = self.namer.name(Kind::Int, hint, a, b);
                built.push_str(&format!("<int:{name}>"));
            } else if *kind == Kind::Hex && varies {
                let name = self.namer.name(Kind::Hex, hint, a, b);
                built.push_str(&format!("<hex:{name}>"));
            } else if varies {
                return Err(unpinned());
            } else {
                built.push_str(a);
            }
            built.push_str(literal_left.get(number + 1).copied().unwrap_or_default());
        }
        Ok(Text::from(built))
    }
}

#[cfg(test)]
mod tests {
    use super::{Bindings, Matched, Template, embedded_key, match_template, varying};
    use crate::json::parse;

    #[test]
    fn varying_parts_follow_python_lookaround() {
        let (found, literals) =
            varying("x9550e8400-e29b-41d4-a716-446655440000 at 2026-11-28T10:00:00.000001Z, 42");
        let shown: Vec<&str> = found.iter().map(|(_, text)| *text).collect();
        assert_eq!(
            shown,
            [
                "9550",
                "8400",
                "29",
                "41",
                "4",
                "716",
                "446655440000",
                "2026-11-28T10:00:00.000001Z",
                "42"
            ]
        );
        assert_eq!(literals.len(), found.len() + 1);
        let (found, _) = varying("id 550e8400-e29b-41d4-a716-446655440000!");
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn an_embedded_key_names_the_number_after_it() {
        assert_eq!(embedded_key(r#"{\"gap_ms\":"#), Some("gap_ms"));
        assert_eq!(embedded_key("{\"gap_ms\":\n"), Some("gap_ms"));
        assert_eq!(embedded_key("gap_ms:"), None);
    }

    #[test]
    fn a_name_binds_one_value_across_kinds() {
        let mut bindings = Bindings::default();
        let template = r#"{"at":"<time:t>","us":"<int:t>","id":"<uuid:a>","other":"<uuid:b>"}"#;
        let actual = r#"{"at":"1970-01-01T00:00:01.000002Z","us":1000002,"id":"550e8400-e29b-41d4-a716-446655440000","other":"550e8400-e29b-41d4-a716-446655440000"}"#;
        let Matched::Problems(problems) = match_template(template, actual, &mut bindings) else {
            panic!("the template should match");
        };
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            bindings.repeated_ids(),
            ["<uuid:a> and <uuid:b> are both 550e8400-e29b-41d4-a716-446655440000"]
        );
        assert!(matches!(
            match_template(r#"{"n":"<int:x>"}"#, r#"{"n":"7"}"#, &mut bindings),
            Matched::Differs
        ));
    }

    #[test]
    fn a_stored_file_named_in_a_frame_is_the_one_in_the_tree() {
        let session = "session-d4f0bc5a29de06b510f9aa428f1eedba";
        let tree = |id: &str| {
            vec![
                (format!("looks/{session}"), "directory 0700".to_owned()),
                (format!("looks/{session}/{id}.png"), "file 0600".to_owned()),
            ]
        };
        let frame = |id: &str| parse(&format!(r#"{{"path":"looks/{session}/{id}.png"}}"#)).unwrap();
        let first = "0123456789abcdef0123456789abcdef";
        let second = "f123456789abcdef0123456789abcdef";
        let mut template = Template::new(false);
        let pinned = template
            .value(&frame(first), &frame(second), "frame", "f")
            .unwrap();
        assert_eq!(
            pinned.compact(),
            format!(r#"{{"path":"looks/{session}/<hex:path>.png"}}"#)
        );
        assert_eq!(
            template.tree(&tree(first), &tree(second), "t").unwrap(),
            tree("<hex:path>")
        );
        assert!(
            template
                .tree(&tree(first), &tree(second)[..1], "t")
                .is_err()
        );

        let mut bindings = Bindings::default();
        let bound = |bindings: &mut Bindings, id: &str| match match_template(
            &pinned.compact(),
            &frame(id).compact(),
            bindings,
        ) {
            Matched::Problems(problems) => problems.len(),
            Matched::Differs => panic!("the template should match"),
        };
        assert_eq!(bound(&mut bindings, first), 0);
        assert_eq!(bound(&mut bindings, second), 1);
    }

    #[test]
    fn the_template_pins_what_varies_between_two_runs() {
        let first = parse(r#"{"id":"550e8400-e29b-41d4-a716-446655440000","n":1,"queue_us":5,"text":"took 3 of 9"}"#).unwrap();
        let second = parse(r#"{"id":"650e8400-e29b-41d4-a716-446655440000","n":2,"queue_us":5,"text":"took 4 of 9"}"#).unwrap();
        let pinned = Template::new(true)
            .value(&first, &second, "frame", "f")
            .unwrap();
        assert_eq!(
            pinned.compact(),
            r#"{"id":"<uuid:id>","n":"<int:n>","queue_us":"<int:queue_us>","text":"took <int:text> of 9"}"#
        );
        let changed = parse(r#"{"id":"x","n":1,"queue_us":5,"text":"done"}"#).unwrap();
        assert_eq!(
            Template::new(true)
                .value(&first, &changed, "frame", "f")
                .unwrap_err()
                .0,
            "f.id reads '550e8400-e29b-41d4-a716-446655440000' once and 'x' once"
        );
    }
}
