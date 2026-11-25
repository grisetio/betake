use betake_protocol::{MAX_NESTING, Violation};

use crate::python::string_repr;

const NON_FINITE_LITERALS: [&str; 3] = ["NaN", "Infinity", "-Infinity"];
const BYTE_ORDER_MARK: char = '\u{feff}';

type Refused = (&'static str, usize);

struct Scanner<'a> {
    text: &'a [char],
}

fn is_whitespace(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\n' | '\r')
}

impl Scanner<'_> {
    fn at(&self, index: usize) -> Option<char> {
        self.text.get(index).copied()
    }

    fn is(&self, index: usize, expected: char) -> bool {
        self.at(index) == Some(expected)
    }

    fn is_digit(&self, index: usize) -> bool {
        self.at(index).is_some_and(|digit| digit.is_ascii_digit())
    }

    fn spells(&self, index: usize, word: &str) -> bool {
        word.chars()
            .enumerate()
            .all(|(offset, letter)| self.is(index + offset, letter))
    }

    fn past_whitespace(&self, mut index: usize) -> usize {
        while self.at(index).is_some_and(is_whitespace) {
            index += 1;
        }
        index
    }

    fn past_digits(&self, mut index: usize) -> usize {
        while self.is_digit(index) {
            index += 1;
        }
        index
    }

    fn value(&self, index: usize, depth: usize) -> Result<Option<usize>, Refused> {
        if depth > MAX_NESTING {
            return Ok(None);
        }
        match self.at(index) {
            None => Err(("Expecting value", index)),
            Some('"') => self.string(index + 1).map(Some),
            Some('{') => self.object(index + 1, depth),
            Some('[') => self.array(index + 1, depth),
            Some(_) => Ok(Some(
                ["null", "true", "false", "NaN", "Infinity", "-Infinity"]
                    .into_iter()
                    .find(|word| self.spells(index, word))
                    .map_or_else(|| self.number(index), |word| Ok(index + word.len()))?,
            )),
        }
    }

    fn number(&self, start: usize) -> Result<usize, Refused> {
        let last = self.text.len().saturating_sub(1);
        let mut index = start;
        if self.is(index, '-') {
            index += 1;
        }
        index = match self.at(index) {
            Some('1'..='9') => self.past_digits(index + 1),
            Some('0') => index + 1,
            Some(_) | None => return Err(("Expecting value", start)),
        };
        if index < last && self.is(index, '.') && self.is_digit(index + 1) {
            index = self.past_digits(index + 2);
        }
        if index < last && (self.is(index, 'e') || self.is(index, 'E')) {
            let mut exponent = index + 1;
            if exponent < last && (self.is(exponent, '+') || self.is(exponent, '-')) {
                exponent += 1;
            }
            exponent = self.past_digits(exponent);
            if self.is_digit(exponent - 1) {
                index = exponent;
            }
        }
        Ok(index)
    }

    fn hex_unit(&self, start: usize, end: usize) -> Result<u32, Refused> {
        (start..end).try_fold(0, |unit, index| {
            self.at(index)
                .and_then(|digit| digit.to_digit(16))
                .map(|digit| unit << 4 | digit)
                .ok_or(("Invalid \\uXXXX escape", end - 5))
        })
    }

    fn string(&self, opened: usize) -> Result<usize, Refused> {
        let begin = opened - 1;
        let length = self.text.len();
        let mut end = opened;
        loop {
            let mut next = end;
            let stopped = loop {
                match self.at(next) {
                    None => return Err(("Unterminated string starting at", begin)),
                    Some(stop @ ('"' | '\\')) => break stop,
                    Some(control) if control <= '\u{1f}' => {
                        return Err(("Invalid control character at", next));
                    }
                    Some(_) => next += 1,
                }
            };
            next += 1;
            if stopped == '"' {
                return Ok(next);
            }
            match self.at(next) {
                None => return Err(("Unterminated string starting at", begin)),
                Some('u') => {
                    next += 1;
                    end = next + 4;
                    if end >= length {
                        return Err(("Invalid \\uXXXX escape", next - 1));
                    }
                    let unit = self.hex_unit(next, end)?;
                    if (0xd800..0xdc00).contains(&unit)
                        && end + 6 < length
                        && self.is(end, '\\')
                        && self.is(end + 1, 'u')
                        && (0xdc00..0xe000).contains(&self.hex_unit(end + 2, end + 6)?)
                    {
                        end += 6;
                    }
                }
                Some('"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't') => end = next + 1,
                Some(_) => return Err(("Invalid \\escape", next - 1)),
            }
        }
    }

    fn object(&self, opened: usize, depth: usize) -> Result<Option<usize>, Refused> {
        let mut index = self.past_whitespace(opened);
        if self.is(index, '}') {
            return Ok(Some(index + 1));
        }
        loop {
            if !self.is(index, '"') {
                return Err(("Expecting property name enclosed in double quotes", index));
            }
            index = self.past_whitespace(self.string(index + 1)?);
            if !self.is(index, ':') {
                return Err(("Expecting ':' delimiter", index));
            }
            let Some(after) = self.value(self.past_whitespace(index + 1), depth + 1)? else {
                return Ok(None);
            };
            index = self.past_whitespace(after);
            if self.is(index, '}') {
                return Ok(Some(index + 1));
            }
            if !self.is(index, ',') {
                return Err(("Expecting ',' delimiter", index));
            }
            index = self.past_whitespace(index + 1);
        }
    }

    fn array(&self, opened: usize, depth: usize) -> Result<Option<usize>, Refused> {
        let mut index = self.past_whitespace(opened);
        if self.is(index, ']') {
            return Ok(Some(index + 1));
        }
        loop {
            let Some(after) = self.value(index, depth + 1)? else {
                return Ok(None);
            };
            index = self.past_whitespace(after);
            if self.is(index, ']') {
                return Ok(Some(index + 1));
            }
            if !self.is(index, ',') {
                return Err(("Expecting ',' delimiter", index));
            }
            index = self.past_whitespace(index + 1);
        }
    }

    fn refusal(&self) -> Option<Refused> {
        if self.is(0, BYTE_ORDER_MARK) {
            return Some(("Unexpected UTF-8 BOM (decode using utf-8-sig)", 0));
        }
        match self.value(self.past_whitespace(0), 0) {
            Err(refused) => Some(refused),
            Ok(None) => None,
            Ok(Some(end)) => {
                let end = self.past_whitespace(end);
                (end != self.text.len()).then_some(("Extra data", end))
            }
        }
    }
}

fn malformed_json(payload: &[u8]) -> Option<String> {
    let text: Vec<char> = std::str::from_utf8(payload).ok()?.chars().collect();
    let (message, position) = Scanner { text: &text }.refusal()?;
    let before = text.get(..position)?;
    let line = before.iter().filter(|letter| **letter == '\n').count() + 1;
    let column = before
        .iter()
        .rposition(|letter| *letter == '\n')
        .map_or(position + 1, |newline| position - newline);
    Some(format!(
        "{message}: line {line} column {column} (char {position})"
    ))
}

fn invalid_utf8(payload: &[u8]) -> Option<String> {
    let error = std::str::from_utf8(payload).err()?;
    let start = error.valid_up_to();
    let first = *payload.get(start)?;
    let (length, reason) = match error.error_len() {
        None => (payload.len() - start, "unexpected end of data"),
        Some(1) if matches!(first, 0x80..=0xc1 | 0xf5..=0xff) => (1, "invalid start byte"),
        Some(length) => (length, "invalid continuation byte"),
    };
    let place = if length == 1 {
        format!("byte 0x{first:02x} in position {start}")
    } else {
        format!("bytes in position {start}-{}", start + length - 1)
    };
    Some(format!(
        "payload is not valid UTF-8: 'utf-8' codec can't decode {place}: {reason}"
    ))
}

pub fn python_detail(violation: &Violation, payload: Option<&[u8]>) -> String {
    let worded = match violation {
        Violation::InvalidUtf8 { .. } => payload.and_then(invalid_utf8),
        Violation::MalformedJson { .. } => payload.and_then(malformed_json),
        Violation::DuplicateKey { key } => string_repr(key)
            .to_utf8()
            .map(|key| format!("duplicate object key {key}")),
        Violation::NonFiniteNumber { literal } => {
            Some(if NON_FINITE_LITERALS.contains(&literal.as_str()) {
                format!("non-finite number literal {literal}")
            } else {
                format!("number {literal} is not finite")
            })
        }
        Violation::NotAnObject { .. }
        | Violation::MalformedFrame { .. }
        | Violation::FrameTooLarge { .. } => None,
    };
    worded.unwrap_or_else(|| violation.to_string())
}

#[cfg(test)]
mod tests {
    use betake_protocol::decode_payload;

    use super::python_detail;

    fn worded(payload: &[u8]) -> String {
        let violation = decode_payload(payload).unwrap_err();
        format!(
            "{}: {}",
            violation.reason(),
            python_detail(&violation, Some(payload))
        )
    }

    #[test]
    fn undecodable_bytes_are_worded_as_python_words_them() {
        for (payload, expected) in [
            (&b"\xa9"[..], "byte 0xa9 in position 0: invalid start byte"),
            (b"\xed", "byte 0xed in position 0: unexpected end of data"),
            (
                b"\xf0{",
                "byte 0xf0 in position 0: invalid continuation byte",
            ),
            (
                b"\xef\xbf{",
                "bytes in position 0-1: invalid continuation byte",
            ),
            (b"\xef\xbb", "bytes in position 0-1: unexpected end of data"),
            (
                b"{\"\xc3\xa9\xed\xa0\x80\":1}",
                "byte 0xed in position 4: invalid continuation byte",
            ),
        ] {
            assert_eq!(
                format!(
                    "invalid_utf8: payload is not valid UTF-8: 'utf-8' codec can't decode {expected}"
                ),
                worded(payload)
            );
        }
    }

    #[test]
    fn malformed_json_is_worded_as_python_words_it() {
        for (payload, expected) in [
            ("", "Expecting value: line 1 column 1 (char 0)"),
            ("\n", "Expecting value: line 2 column 1 (char 1)"),
            (r#"{"a":[1,]}"#, "Expecting value: line 1 column 9 (char 8)"),
            ("[2", "Expecting ',' delimiter: line 1 column 3 (char 2)"),
            (
                r#"{"a":1e}"#,
                "Expecting ',' delimiter: line 1 column 7 (char 6)",
            ),
            (
                r#"{"""#,
                "Expecting ':' delimiter: line 1 column 4 (char 3)",
            ),
            (
                "{\"\u{e9}\u{1f600}\":1,\n \"b\" 2}",
                "Expecting ':' delimiter: line 2 column 6 (char 14)",
            ),
            (
                "{",
                "Expecting property name enclosed in double quotes: line 1 column 2 (char 1)",
            ),
            (
                r#"{"a":1,}"#,
                "Expecting property name enclosed in double quotes: line 1 column 8 (char 7)",
            ),
            ("1.", "Extra data: line 1 column 2 (char 1)"),
            (r#"{"\k"#, "Invalid \\escape: line 1 column 3 (char 2)"),
            (
                r#""j\u"#,
                "Invalid \\uXXXX escape: line 1 column 4 (char 3)",
            ),
            (
                r#"{"a":"\ud800\uZZZZ"} "#,
                "Invalid \\uXXXX escape: line 1 column 14 (char 13)",
            ),
            (
                "\"\n",
                "Invalid control character at: line 1 column 2 (char 1)",
            ),
            (
                "\u{feff}",
                "Unexpected UTF-8 BOM (decode using utf-8-sig): line 1 column 1 (char 0)",
            ),
            (
                "\"",
                "Unterminated string starting at: line 1 column 1 (char 0)",
            ),
        ] {
            assert_eq!(
                format!("malformed_json: {expected}"),
                worded(payload.as_bytes()),
                "{payload:?}"
            );
        }
    }

    #[test]
    fn refused_values_are_worded_as_python_words_them() {
        for (payload, expected) in [
            (
                "{\"k\\ud800\u{e9}'\":1,\"k\\ud800\u{e9}'\":2}",
                "duplicate_key: duplicate object key \"k\\ud800\u{e9}'\"",
            ),
            (r#"{"":1,"":2}"#, "duplicate_key: duplicate object key ''"),
            ("NaN", "non_finite_number: non-finite number literal NaN"),
            (
                r#"{"":1e999"#,
                "non_finite_number: number 1e999 is not finite",
            ),
            ("1", "not_an_object: message is int, not an object"),
        ] {
            assert_eq!(expected, worded(payload.as_bytes()), "{payload:?}");
        }
    }
}
