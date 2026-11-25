use std::fmt;

use thiserror::Error;

use crate::python;

const WIRE_INTEGER_LIMIT: u64 = (1 << 53) - 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyProblem {
    ControlCharacter,
    Escape,
    UnicodeEscape,
    Unterminated,
}

impl fmt::Display for KeyProblem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::ControlCharacter => "Invalid control character at",
            Self::Escape => "Invalid \\escape",
            Self::UnicodeEscape => "Invalid \\uXXXX escape",
            Self::Unterminated => "Unterminated string starting at",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DataPathError {
    #[error(
        "PATH must look like $.items[0].name or $[\"a key\"], not {}",
        python::repr(.text)
    )]
    Malformed { text: String },
    #[error("{problem}: line {line} column {column} (char {position})")]
    QuotedKey {
        problem: KeyProblem,
        line: usize,
        column: usize,
        position: usize,
    },
    #[error("PATH index must be at most {WIRE_INTEGER_LIMIT}")]
    IndexAboveMaximum,
    #[error("PATH index [{digits}] has leading zeros; write [{value}]")]
    IndexLeadingZeros { digits: String, value: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PathKey(Vec<u16>);

impl PathKey {
    pub fn units(&self) -> &[u16] {
        &self.0
    }

    pub fn to_utf8(&self) -> Option<String> {
        String::from_utf16(&self.0).ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PathIndex(String);

impl PathIndex {
    fn from_digits(digits: &[char]) -> Result<Self, DataPathError> {
        let digits: String = digits.iter().collect();
        let value = match digits.trim_start_matches('0') {
            "" => "0",
            value => value,
        };
        if !value
            .parse::<u64>()
            .is_ok_and(|number| number <= WIRE_INTEGER_LIMIT)
        {
            return Err(DataPathError::IndexAboveMaximum);
        }
        if value != digits {
            return Err(DataPathError::IndexLeadingZeros {
                value: value.to_owned(),
                digits,
            });
        }
        Ok(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn to_usize(&self) -> Option<usize> {
        self.0.parse().ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PathStep {
    Key(PathKey),
    Index(PathIndex),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DataPath {
    steps: Vec<PathStep>,
}

impl DataPath {
    pub fn parse(text: &str) -> Result<Self, DataPathError> {
        let stripped = python::strip(text);
        let mut rest: Vec<char> = Vec::with_capacity(stripped.len() + 1);
        if let Some(after) = stripped.strip_prefix('$') {
            rest.extend(after.chars());
        } else {
            if !stripped.is_empty() && !stripped.starts_with(['.', '[']) {
                rest.push('.');
            }
            rest.extend(stripped.chars());
        }
        let malformed = || DataPathError::Malformed {
            text: text.to_owned(),
        };
        let mut steps = Vec::new();
        let mut position = 0;
        while position < rest.len() {
            let (step, end) = step_at(&rest, position).ok_or_else(malformed)??;
            steps.push(step);
            position = end;
        }
        Ok(Self { steps })
    }

    pub fn steps(&self) -> &[PathStep] {
        &self.steps
    }
}

fn is_identifier_start(character: char) -> bool {
    character.is_ascii_alphabetic() || matches!(character, '_' | '$')
}

fn is_identifier_part(character: char) -> bool {
    python::is_word(character) || character == '$'
}

fn step_at(rest: &[char], position: usize) -> Option<Result<(PathStep, usize), DataPathError>> {
    let after = rest.get(position + 1..)?;
    match rest.get(position)? {
        '.' => {
            let length = match after.split_first() {
                Some((&first, others)) if is_identifier_start(first) => {
                    1 + others
                        .iter()
                        .take_while(|&&character| is_identifier_part(character))
                        .count()
                }
                Some(_) | None => return None,
            };
            let key: String = after.get(..length)?.iter().collect();
            let step = PathStep::Key(PathKey(key.encode_utf16().collect()));
            Some(Ok((step, position + 1 + length)))
        }
        '[' => {
            let digits = after
                .iter()
                .take_while(|character| character.is_ascii_digit())
                .count();
            if digits > 0 {
                if after.get(digits) != Some(&']') {
                    return None;
                }
                let end = position + 1 + digits + 1;
                return Some(
                    PathIndex::from_digits(after.get(..digits)?)
                        .map(|index| (PathStep::Index(index), end)),
                );
            }
            let quoted = quoted_length(after)?;
            if after.get(quoted) != Some(&']') {
                return None;
            }
            let end = position + 1 + quoted + 1;
            Some(
                decode_json_string(after.get(..quoted)?)
                    .map(|units| (PathStep::Key(PathKey(units)), end)),
            )
        }
        _ => None,
    }
}

fn quoted_length(text: &[char]) -> Option<usize> {
    if text.first() != Some(&'"') {
        return None;
    }
    let mut index = 1;
    loop {
        match text.get(index)? {
            '"' => return Some(index + 1),
            '\\' => match text.get(index + 1)? {
                '\n' => return None,
                _ => index += 2,
            },
            _ => index += 1,
        }
    }
}

fn key_error(quoted: &[char], problem: KeyProblem, position: usize) -> DataPathError {
    let before = quoted.get(..position).unwrap_or_default();
    let line = 1 + before
        .iter()
        .filter(|&&character| character == '\n')
        .count();
    let column = match before.iter().rposition(|&character| character == '\n') {
        Some(newline) => position - newline,
        None => position + 1,
    };
    DataPathError::QuotedKey {
        problem,
        line,
        column,
        position,
    }
}

fn hex_units(quoted: &[char], start: usize) -> Option<u16> {
    quoted
        .get(start..start + 4)?
        .iter()
        .try_fold(0u16, |value, digit| {
            let digit = u16::try_from(digit.to_digit(16)?).ok()?;
            Some(value << 4 | digit)
        })
}

fn decode_json_string(quoted: &[char]) -> Result<Vec<u16>, DataPathError> {
    let length = quoted.len();
    let mut units = Vec::with_capacity(length);
    let mut end = 1;
    loop {
        let mut next = end;
        let terminator = loop {
            let Some(&character) = quoted.get(next) else {
                return Err(key_error(quoted, KeyProblem::Unterminated, 0));
            };
            if matches!(character, '"' | '\\') {
                break character;
            }
            if u32::from(character) <= 0x1f {
                return Err(key_error(quoted, KeyProblem::ControlCharacter, next));
            }
            let mut buffer = [0u16; 2];
            units.extend_from_slice(character.encode_utf16(&mut buffer));
            next += 1;
        };
        next += 1;
        if terminator == '"' {
            return Ok(units);
        }
        let Some(&escaped) = quoted.get(next) else {
            return Err(key_error(quoted, KeyProblem::Unterminated, 0));
        };
        if escaped != 'u' {
            end = next + 1;
            let decoded = match escaped {
                '"' => '"',
                '\\' => '\\',
                '/' => '/',
                'b' => '\u{8}',
                'f' => '\u{c}',
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                _ => return Err(key_error(quoted, KeyProblem::Escape, end - 2)),
            };
            let mut buffer = [0u16; 2];
            units.extend_from_slice(decoded.encode_utf16(&mut buffer));
            continue;
        }
        next += 1;
        end = next + 4;
        if end >= length {
            return Err(key_error(quoted, KeyProblem::UnicodeEscape, next - 1));
        }
        let unit = hex_units(quoted, next)
            .ok_or_else(|| key_error(quoted, KeyProblem::UnicodeEscape, end - 5))?;
        units.push(unit);
        let pairs = (0xd800..=0xdbff).contains(&unit)
            && end + 6 < length
            && quoted.get(end) == Some(&'\\')
            && quoted.get(end + 1) == Some(&'u');
        if pairs {
            end += 6;
            let low = hex_units(quoted, end - 4)
                .ok_or_else(|| key_error(quoted, KeyProblem::UnicodeEscape, end - 5))?;
            if (0xdc00..=0xdfff).contains(&low) {
                units.push(low);
            } else {
                end -= 6;
            }
        }
    }
}

fn is_identifier(units: &[u16]) -> bool {
    let mut characters = char::decode_utf16(units.iter().copied());
    characters
        .next()
        .is_some_and(|first| first.is_ok_and(is_identifier_start))
        && characters.all(|character| character.is_ok_and(is_identifier_part))
}

fn push_text(written: &mut Vec<u16>, text: &str) {
    written.extend(text.encode_utf16());
}

pub fn format_path(steps: &[PathStep]) -> Vec<u16> {
    let mut written = vec![u16::from(b'$')];
    for step in steps {
        match step {
            PathStep::Index(index) => push_text(&mut written, &format!("[{}]", index.as_str())),
            PathStep::Key(key) if is_identifier(key.units()) => {
                push_text(&mut written, ".");
                written.extend_from_slice(key.units());
            }
            PathStep::Key(key) => {
                push_text(&mut written, "[\"");
                for &unit in key.units() {
                    match unit {
                        0x22 => push_text(&mut written, "\\\""),
                        0x5c => push_text(&mut written, "\\\\"),
                        0x0a => push_text(&mut written, "\\n"),
                        0x0d => push_text(&mut written, "\\r"),
                        0x09 => push_text(&mut written, "\\t"),
                        0x08 => push_text(&mut written, "\\b"),
                        0x0c => push_text(&mut written, "\\f"),
                        0x00..=0x1f => push_text(&mut written, &format!("\\u{unit:04x}")),
                        _ => written.push(unit),
                    }
                }
                push_text(&mut written, "\"]");
            }
        }
    }
    written
}
