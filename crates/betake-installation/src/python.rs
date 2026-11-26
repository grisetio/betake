use std::ffi::{OsStr, OsString};
use std::fs::{self, Metadata};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use betake_core::python::text::is_printable;
use betake_protocol::JsonString;
use rustix::io::Errno;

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

pub(crate) fn repr(text: &JsonString) -> String {
    let points: Vec<u32> = char::decode_utf16(text.units().iter().copied())
        .map(|decoded| decoded.map_or_else(|lone| u32::from(lone.unpaired_surrogate()), u32::from))
        .collect();
    let has = |wanted: char| points.contains(&u32::from(wanted));
    let quote = if has('\'') && !has('"') { '"' } else { '\'' };
    let mut shown = String::from(quote);
    for point in points {
        match char::from_u32(point) {
            Some(character) if character == quote || character == '\\' => {
                shown.extend(['\\', character]);
            }
            Some('\t') => shown.push_str("\\t"),
            Some('\n') => shown.push_str("\\n"),
            Some('\r') => shown.push_str("\\r"),
            Some(character) if character < ' ' || character == '\x7f' => {
                shown.push_str(&format!("\\x{point:02x}"));
            }
            Some(character) if character.is_ascii() || is_printable(point) => shown.push(character),
            Some(_) | None if point <= 0xff => shown.push_str(&format!("\\x{point:02x}")),
            Some(_) | None if point <= 0xffff => shown.push_str(&format!("\\u{point:04x}")),
            Some(_) | None => shown.push_str(&format!("\\U{point:08x}")),
        }
    }
    shown.push(quote);
    shown
}

const DECIMAL_ZEROS: [u32; 67] = [
    0x660, 0x6F0, 0x7C0, 0x966, 0x9E6, 0xA66, 0xAE6, 0xB66, 0xBE6, 0xC66, 0xCE6, 0xD66, 0xDE6,
    0xE50, 0xED0, 0xF20, 0x1040, 0x1090, 0x17E0, 0x1810, 0x1946, 0x19D0, 0x1A80, 0x1A90, 0x1B50,
    0x1BB0, 0x1C40, 0x1C50, 0xA620, 0xA8D0, 0xA900, 0xA9D0, 0xA9F0, 0xAA50, 0xABF0, 0xFF10,
    0x104A0, 0x10D30, 0x11066, 0x110F0, 0x11136, 0x111D0, 0x112F0, 0x11450, 0x114D0, 0x11650,
    0x116C0, 0x11730, 0x118E0, 0x11950, 0x11C50, 0x11D50, 0x11DA0, 0x11F50, 0x16A60, 0x16AC0,
    0x16B50, 0x1D7CE, 0x1D7D8, 0x1D7E2, 0x1D7EC, 0x1D7F6, 0x1E140, 0x1E2F0, 0x1E4F0, 0x1E950,
    0x1FBF0,
];

const IGNORED_STAT_ERRORS: [Errno; 4] = [Errno::NOENT, Errno::NOTDIR, Errno::BADF, Errno::LOOP];

pub(crate) fn decimal_digit(character: char) -> Option<u32> {
    if character.is_ascii() {
        return character.to_digit(10);
    }
    let code = u32::from(character);
    DECIMAL_ZEROS
        .iter()
        .find_map(|zero| code.checked_sub(*zero).filter(|digit| *digit < 10))
}

fn ascii_form(character: char) -> Option<char> {
    if character.is_ascii() {
        return Some(character);
    }
    if character.is_whitespace() {
        return Some(' ');
    }
    decimal_digit(character).and_then(|digit| char::from_digit(digit, 10))
}

fn stat(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error)
            if error.raw_os_error().is_some_and(|number| {
                IGNORED_STAT_ERRORS
                    .iter()
                    .any(|ignored| ignored.raw_os_error() == number)
            }) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn is_dir(path: &Path) -> io::Result<bool> {
    stat(path).map(|found| found.is_some_and(|metadata| metadata.is_dir()))
}

pub(crate) fn is_file(path: &Path) -> io::Result<bool> {
    stat(path).map(|found| found.is_some_and(|metadata| metadata.is_file()))
}

pub(crate) fn os_error(source: &io::Error, path: &Path) -> String {
    let path = repr(&JsonString::from(path.to_string_lossy().as_ref()));
    match source.raw_os_error() {
        Some(number) => {
            let described = io::Error::from_raw_os_error(number).to_string();
            let suffix = format!(" (os error {number})");
            let message = described.strip_suffix(&suffix).unwrap_or(&described);
            format!("[Errno {number}] {message}: {path}")
        }
        None => format!("{source}: {path}"),
    }
}

pub(crate) fn float(text: &str) -> Option<f64> {
    let ascii: String = text.chars().map(ascii_form).collect::<Option<_>>()?;
    let trimmed = ascii.trim();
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
