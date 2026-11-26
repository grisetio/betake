mod tables;

use std::cmp::Ordering;
use std::fmt::{self, Write};

pub const UNICODE_VERSION: &str = "15.0.0";

pub fn is_printable(character: char) -> bool {
    let code = u32::from(character);
    tables::NOT_PRINTABLE
        .binary_search_by(|&(first, last)| {
            if last < code {
                Ordering::Less
            } else if first > code {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        })
        .is_err()
}

pub fn is_space(character: char) -> bool {
    tables::SPACE.binary_search(&character).is_ok()
}

pub fn strip(text: &str) -> &str {
    text.trim_matches(is_space)
}

pub fn decimal_digit(character: char) -> Option<u8> {
    let code = u32::from(character);
    let following = tables::DECIMAL_ZERO.partition_point(|&zero| zero <= code);
    let zero = tables::DECIMAL_ZERO.get(following.checked_sub(1)?)?;
    u8::try_from(code - zero).ok().filter(|digit| *digit < 10)
}

pub fn not_printable_ranges() -> &'static [(u32, u32)] {
    &tables::NOT_PRINTABLE
}

pub fn spaces() -> &'static [char] {
    &tables::SPACE
}

pub fn decimal_zeros() -> &'static [u32] {
    &tables::DECIMAL_ZERO
}

#[derive(Debug, Clone, Copy)]
pub struct Repr<'a>(&'a str);

impl<'a> Repr<'a> {
    pub fn of(text: &'a str) -> Self {
        Self(text)
    }
}

impl fmt::Display for Repr<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let quote = if self.0.contains('\'') && !self.0.contains('"') {
            '"'
        } else {
            '\''
        };
        formatter.write_char(quote)?;
        for character in self.0.chars() {
            let code = u32::from(character);
            match character {
                '\\' => formatter.write_str("\\\\")?,
                '\t' => formatter.write_str("\\t")?,
                '\n' => formatter.write_str("\\n")?,
                '\r' => formatter.write_str("\\r")?,
                _ if character == quote => write!(formatter, "\\{character}")?,
                _ if code < 0x20 || code == 0x7f => write!(formatter, "\\x{code:02x}")?,
                _ if character.is_ascii() || is_printable(character) => {
                    formatter.write_char(character)?;
                }
                _ if code <= 0xff => write!(formatter, "\\x{code:02x}")?,
                _ if code <= 0xffff => write!(formatter, "\\u{code:04x}")?,
                _ => write!(formatter, "\\U{code:08x}")?,
            }
        }
        formatter.write_char(quote)
    }
}
