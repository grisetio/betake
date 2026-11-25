use std::cmp::Ordering;
use std::fmt::Write;

use crate::unicode_tables::{CONTROL_OR_FORMAT, DECIMAL_DIGIT, PRINTABLE, PYTHON_SPACE, WORD};

fn range_of(table: &[(u32, u32)], character: char) -> Option<(u32, u32)> {
    let point = u32::from(character);
    table
        .binary_search_by(|&(first, last)| {
            if last < point {
                Ordering::Less
            } else if first > point {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        })
        .ok()
        .and_then(|index| table.get(index).copied())
}

pub(crate) fn is_space(character: char) -> bool {
    range_of(PYTHON_SPACE, character).is_some()
}

pub(crate) fn is_control_or_format(character: char) -> bool {
    range_of(CONTROL_OR_FORMAT, character).is_some()
}

pub(crate) fn is_word(character: char) -> bool {
    range_of(WORD, character).is_some()
}

pub(crate) fn decimal_value(character: char) -> Option<u32> {
    range_of(DECIMAL_DIGIT, character).map(|(first, _)| (u32::from(character) - first) % 10)
}

pub(crate) fn strip(text: &str) -> &str {
    text.trim_matches(is_space)
}

pub(crate) fn repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut written = String::with_capacity(text.len() + 2);
    written.push(quote);
    for character in text.chars() {
        let point = u32::from(character);
        match character {
            '\\' => written.push_str("\\\\"),
            '\t' => written.push_str("\\t"),
            '\n' => written.push_str("\\n"),
            '\r' => written.push_str("\\r"),
            _ if character == quote => {
                written.push('\\');
                written.push(quote);
            }
            _ if point < 0x20 || point == 0x7f => {
                let _ = write!(written, "\\x{point:02x}");
            }
            _ if point < 0x7f || range_of(PRINTABLE, character).is_some() => {
                written.push(character);
            }
            _ if point <= 0xff => {
                let _ = write!(written, "\\x{point:02x}");
            }
            _ if point <= 0xffff => {
                let _ = write!(written, "\\u{point:04x}");
            }
            _ => {
                let _ = write!(written, "\\U{point:08x}");
            }
        }
    }
    written.push(quote);
    written
}
