use std::fmt::Write as _;

use crate::unicode_tables::{ALNUM, CASEFOLD, IGNORECASE_EXTRA, SIMPLE_LOWER};

pub fn is_space(character: char) -> bool {
    matches!(
        character,
        '\t'..='\r'
            | '\u{1c}'..='\u{20}'
            | '\u{85}'
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
    )
}

pub fn is_alnum(character: char) -> bool {
    let point = u32::from(character);
    ALNUM
        .binary_search_by(|&(first, last)| {
            if last < point {
                std::cmp::Ordering::Less
            } else if first > point {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

pub fn split_join(text: &str) -> String {
    text.split(is_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn casefold(text: &str) -> String {
    text.chars().fold(
        String::with_capacity(text.len()),
        |mut folded, character| {
            match CASEFOLD.binary_search_by_key(&u32::from(character), |&(point, _)| point) {
                Ok(index) => folded.push_str(CASEFOLD.get(index).map_or("", |&(_, to)| to)),
                Err(_) => folded.push(character),
            }
            folded
        },
    )
}

fn simple_lower(character: char) -> u32 {
    let point = u32::from(character);
    SIMPLE_LOWER
        .binary_search_by_key(&point, |&(from, _)| from)
        .ok()
        .and_then(|index| SIMPLE_LOWER.get(index))
        .map_or(point, |&(_, to)| to)
}

pub fn ignorecase_eq(text: char, pattern: char) -> bool {
    let (text, pattern) = (simple_lower(text), simple_lower(pattern));
    text == pattern
        || IGNORECASE_EXTRA
            .binary_search_by_key(&pattern, |&(point, _)| point)
            .ok()
            .and_then(|index| IGNORECASE_EXTRA.get(index))
            .is_some_and(|&(_, others)| others.contains(&text))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Escape {
    Controls,
    NonAscii,
}

pub fn json_quoted(text: &str, escape: Escape) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for character in text.chars() {
        match character {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            '\u{8}' => quoted.push_str("\\b"),
            '\u{c}' => quoted.push_str("\\f"),
            ' '..='~' => quoted.push(character),
            '\0'..='\u{1f}' => push_units(&mut quoted, character),
            _ if escape == Escape::NonAscii => push_units(&mut quoted, character),
            _ => quoted.push(character),
        }
    }
    quoted.push('"');
    quoted
}

fn push_units(quoted: &mut String, character: char) {
    for unit in character.encode_utf16(&mut [0; 2]) {
        let _ = write!(quoted, "\\u{unit:04x}");
    }
}
