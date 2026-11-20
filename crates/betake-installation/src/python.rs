use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

const SEPARATOR: u8 = b'/';

pub(crate) fn pure_path(raw: &OsStr) -> PathBuf {
    let bytes = raw.as_bytes();
    let root: &[u8] = if !bytes.starts_with(b"/") {
        b""
    } else if bytes.starts_with(b"//") && !bytes.starts_with(b"///") {
        b"//"
    } else {
        b"/"
    };
    let parts: Vec<&[u8]> = bytes
        .split(|byte| *byte == SEPARATOR)
        .filter(|part| !part.is_empty() && *part != b".")
        .collect();
    let mut text = root.to_vec();
    text.extend(parts.join(&SEPARATOR));
    if text.is_empty() {
        text.push(b'.');
    }
    PathBuf::from(OsString::from_vec(text))
}

pub(crate) fn joined(base: &Path, names: &[&str]) -> PathBuf {
    let mut text = base.as_os_str().as_bytes().to_vec();
    for name in names {
        if !text.ends_with(&[SEPARATOR]) {
            text.push(SEPARATOR);
        }
        text.extend(name.as_bytes());
    }
    pure_path(OsStr::from_bytes(&text))
}

fn is_space(character: char) -> bool {
    character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character)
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
    let mut shown = String::from(quote);
    for character in text.chars() {
        let code = u32::from(character);
        match character {
            '\\' => shown.push_str("\\\\"),
            '\n' => shown.push_str("\\n"),
            '\r' => shown.push_str("\\r"),
            '\t' => shown.push_str("\\t"),
            _ if character == quote => shown.extend(['\\', quote]),
            _ if !(character.is_control() || character.is_whitespace()) || character == ' ' => {
                shown.push(character);
            }
            _ if code <= 0xff => shown.push_str(&format!("\\x{code:02x}")),
            _ if code <= 0xffff => shown.push_str(&format!("\\u{code:04x}")),
            _ => shown.push_str(&format!("\\U{code:08x}")),
        }
    }
    shown.push(quote);
    shown
}

pub(crate) fn float(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    let bytes = trimmed.as_bytes();
    let digit_at = |at: Option<usize>| {
        at.and_then(|at| bytes.get(at))
            .is_some_and(u8::is_ascii_digit)
    };
    let mut number = String::with_capacity(trimmed.len());
    for (index, character) in trimmed.char_indices() {
        if character != '_' {
            number.push(character);
        } else if !(digit_at(index.checked_sub(1)) && digit_at(index.checked_add(1))) {
            return None;
        }
    }
    number.parse().ok()
}
