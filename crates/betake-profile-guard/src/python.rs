use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};

const MAX_SYMLINKS: usize = 40;
const ALTERNATE_ROOT_PREFIX: char = '/';

pub(crate) fn is_space(character: char) -> bool {
    character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character)
}

pub(crate) fn strip(text: &str) -> &str {
    text.trim_matches(is_space)
}

pub(crate) fn parse_int(text: &str) -> Option<i64> {
    let stripped = strip(text);
    let (negative, digits) = match stripped.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, stripped.strip_prefix('+').unwrap_or(stripped)),
    };
    let mut magnitude: i64 = 0;
    let mut previous_was_digit = false;
    for character in digits.chars() {
        match character.to_digit(10) {
            Some(digit) if character.is_ascii_digit() => {
                magnitude = magnitude.checked_mul(10)?.checked_add(i64::from(digit))?;
                previous_was_digit = true;
            }
            _ if character == '_' && previous_was_digit => previous_was_digit = false,
            _ => return None,
        }
    }
    if !previous_was_digit {
        return None;
    }
    Some(if negative { -magnitude } else { magnitude })
}

pub(crate) fn json_string(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len() + 2);
    encoded.push('"');
    for character in text.chars() {
        match character {
            '"' => encoded.push_str("\\\""),
            '\\' => encoded.push_str("\\\\"),
            '\n' => encoded.push_str("\\n"),
            '\r' => encoded.push_str("\\r"),
            '\t' => encoded.push_str("\\t"),
            '\u{8}' => encoded.push_str("\\b"),
            '\u{c}' => encoded.push_str("\\f"),
            ' '..='~' => encoded.push(character),
            _ => {
                let mut units = [0u16; 2];
                for unit in character.encode_utf16(&mut units) {
                    let _ = write!(encoded, "\\u{unit:04x}");
                }
            }
        }
    }
    encoded.push('"');
    encoded
}

pub(crate) fn resolve(path: &Path) -> Option<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(path)
    };
    let mut pending: Vec<OsString> = Vec::new();
    push_components(&mut pending, &absolute);
    let mut resolved = PathBuf::from("/");
    let mut followed = 0;
    while let Some(name) = pending.pop() {
        if name == ".." {
            resolved.pop();
            continue;
        }
        let candidate = resolved.join(&name);
        match std::fs::read_link(&candidate) {
            Ok(target) if followed < MAX_SYMLINKS => {
                followed += 1;
                if target.is_absolute() {
                    resolved = PathBuf::from("/");
                }
                push_components(&mut pending, &target);
            }
            Ok(_) | Err(_) => resolved = candidate,
        }
    }
    Some(resolved)
}

fn push_components(pending: &mut Vec<OsString>, path: &Path) {
    for component in path.components().rev() {
        match component {
            Component::Normal(name) => pending.push(name.to_os_string()),
            Component::ParentDir => pending.push(OsString::from("..")),
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
}

pub(crate) fn split_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut characters = text.char_indices().peekable();
    while let Some((index, character)) = characters.next() {
        if !is_line_boundary(character) {
            continue;
        }
        lines.push(text.get(start..index).unwrap_or_default());
        start = index + character.len_utf8();
        if character == '\r'
            && let Some((_, '\n')) = characters.peek()
        {
            characters.next();
            start += 1;
        }
    }
    if start < text.len() {
        lines.push(text.get(start..).unwrap_or_default());
    }
    lines
}

fn is_line_boundary(character: char) -> bool {
    matches!(
        character,
        '\n' | '\r'
            | '\u{b}'
            | '\u{c}'
            | '\u{1c}'
            | '\u{1d}'
            | '\u{1e}'
            | '\u{85}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

pub(crate) fn split_fields(text: &str, most_splits: usize) -> Vec<&str> {
    let mut fields = Vec::new();
    let mut rest = text.trim_start_matches(is_space);
    while !rest.is_empty() && fields.len() < most_splits {
        let end = rest.find(is_space).unwrap_or(rest.len());
        let (field, after) = rest.split_at(end);
        fields.push(field);
        rest = after.trim_start_matches(is_space);
    }
    if !rest.is_empty() {
        fields.push(rest);
    }
    fields
}

pub(crate) fn path_text(path: &Path) -> Option<String> {
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Prefix(_)
            | Component::RootDir
            | Component::ParentDir
            | Component::Normal(_) => normal.push(component),
        }
    }
    if normal.as_os_str().is_empty() {
        return Some(".".to_owned());
    }
    let text = normal.to_str()?;
    Some(if has_implementation_defined_root(path) {
        format!("{ALTERNATE_ROOT_PREFIX}{text}")
    } else {
        text.to_owned()
    })
}

fn has_implementation_defined_root(path: &Path) -> bool {
    matches!(
        path.as_os_str().as_encoded_bytes(),
        [b'/', b'/', rest @ ..] if rest.first() != Some(&b'/')
    )
}
