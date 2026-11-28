use std::fmt::Write as _;

use regex::Regex;
use serde_json::Value;

const LINE_BREAKS: [char; 10] = [
    '\n', '\r', '\u{b}', '\u{c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2028}', '\u{2029}',
];

pub const PYTHON_SPACE: &str =
    r"\t-\r\x1c-\x20\x85\xa0\x{1680}\x{2000}-\x{200a}\x{2028}\x{2029}\x{202f}\x{205f}\x{3000}";

#[expect(
    clippy::expect_used,
    reason = "the patterns are constants that the unit tests compile"
)]
pub fn compiled(pattern: &str) -> Regex {
    let python = pattern
        .replace(r"\d", "[0-9]")
        .replace(r"\S", &format!("[^{PYTHON_SPACE}]"))
        .replace(r"\s", &format!("[{PYTHON_SPACE}]"));
    Regex::new(&python).expect("a constant pattern compiles")
}

pub fn splitlines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        match rest.split_once(LINE_BREAKS) {
            Some((line, after)) => {
                lines.push(line);
                rest = if rest.as_bytes().get(line.len()) == Some(&b'\r') {
                    after.strip_prefix('\n').unwrap_or(after)
                } else {
                    after
                };
            }
            None => {
                lines.push(rest);
                rest = "";
            }
        }
    }
    lines
}

pub fn python_sum(values: impl IntoIterator<Item = f64>) -> f64 {
    let mut total = 0.0_f64;
    let mut compensation = 0.0_f64;
    for value in values {
        let sum = total + value;
        if total.abs() >= value.abs() {
            compensation += (total - sum) + value;
        } else {
            compensation += (value - sum) + total;
        }
        total = sum;
    }
    if compensation != 0.0 && compensation.is_finite() {
        total += compensation;
    }
    total
}

pub fn repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut shown = String::new();
    shown.push(quote);
    for character in text.chars() {
        match character {
            '\\' => shown.push_str("\\\\"),
            '\n' => shown.push_str("\\n"),
            '\r' => shown.push_str("\\r"),
            '\t' => shown.push_str("\\t"),
            _ if character == quote => {
                shown.push('\\');
                shown.push(character);
            }
            _ if character.is_control() => {
                let point = u32::from(character);
                let _ = if point <= 0xff {
                    write!(shown, "\\x{point:02x}")
                } else if point <= 0xffff {
                    write!(shown, "\\u{point:04x}")
                } else {
                    write!(shown, "\\U{point:08x}")
                };
            }
            _ => shown.push(character),
        }
    }
    shown.push(quote);
    shown
}

pub fn repr_value(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => repr(text),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(repr_value).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(pairs) => format!(
            "{{{}}}",
            pairs
                .iter()
                .map(|(key, value)| format!("{}: {}", repr(key), repr_value(value)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{python_sum, repr, splitlines};

    #[test]
    fn lines_split_where_python_splits_them() {
        assert_eq!(vec!["a", "b", "c", "d"], splitlines("a\nb\r\nc\rd\n"));
        assert_eq!(vec!["a", "", "b"], splitlines("a\n\nb"));
        assert_eq!(vec!["x", "y"], splitlines("x\u{c}y"));
        assert!(splitlines("").is_empty());
    }

    #[test]
    fn sums_compensate_like_python() {
        assert_eq!(1.0, python_sum([0.1; 10]));
        assert_eq!(0.0, python_sum([]));
        assert_eq!(2.0, python_sum([1e100, 2.0, -1e100]));
    }

    #[test]
    fn classes_match_what_python_matches() {
        let pattern = super::compiled(r"^\d+\s\S$");
        assert!(pattern.is_match("12\u{1c}x"));
        assert!(pattern.is_match("3\u{3000}\u{e9}"));
        assert!(!pattern.is_match("3  "));
    }

    #[test]
    fn repr_quotes_like_python() {
        assert_eq!("'158'", repr("158"));
        assert_eq!("\"it's\"", repr("it's"));
        assert_eq!("'a\\nb\\x00'", repr("a\nb\u{0}"));
    }
}
