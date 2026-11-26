use std::fmt;
use std::ops::RangeInclusive;

const SURROGATES: RangeInclusive<u32> = 0xD800..=0xDFFF;
const LEADING_SURROGATES: RangeInclusive<u32> = 0xD800..=0xDBFF;
const TRAILING_SURROGATES: RangeInclusive<u32> = 0xDC00..=0xDFFF;
const MARK: char = '\0';
const BACKSLASH: char = '\\';
const ESCAPED_MARK: &[u8] = b"\\u0000";
const ESCAPE_LENGTH: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Text(Vec<u32>);

impl Text {
    pub fn code_points(&self) -> &[u32] {
        &self.0
    }

    pub(crate) fn unmarked(marked: &str) -> Self {
        let mut characters = marked.chars().peekable();
        let mut points = Vec::new();
        while let Some(character) = characters.next() {
            points.push(if character != MARK {
                u32::from(character)
            } else if characters.next_if_eq(&MARK).is_some() {
                0
            } else {
                let digits: String = characters.by_ref().take(4).collect();
                u32::from_str_radix(&digits, 16).unwrap_or(0)
            });
        }
        Self(points)
    }

    pub(crate) fn joined<'a>(parts: impl IntoIterator<Item = &'a Self>, separator: &str) -> Self {
        let separator = Self::from(separator);
        let mut points = Vec::new();
        for (index, part) in parts.into_iter().enumerate() {
            if index > 0 {
                points.extend_from_slice(&separator.0);
            }
            points.extend_from_slice(&part.0);
        }
        Self(points)
    }

    pub(crate) fn prefix(&self, limit: usize) -> Self {
        Self(self.0.iter().take(limit).copied().collect())
    }
}

impl From<&str> for Text {
    fn from(text: &str) -> Self {
        Self(text.chars().map(u32::from).collect())
    }
}

impl From<String> for Text {
    fn from(text: String) -> Self {
        Self::from(text.as_str())
    }
}

impl fmt::Display for Text {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0
            .iter()
            .enumerate()
            .try_for_each(|(at, point)| match char::from_u32(*point) {
                Some(BACKSLASH) if reads_as_escape(&self.0[at + 1..]) => {
                    formatter.write_str("\\\\")
                }
                Some(character) => fmt::Write::write_char(formatter, character),
                None => write!(formatter, "\\u{point:04x}"),
            })
    }
}

fn reads_as_escape(after_backslash: &[u32]) -> bool {
    let run = after_backslash
        .iter()
        .take_while(|point| **point == u32::from(BACKSLASH))
        .count();
    match &after_backslash[run..] {
        [next, ..] if SURROGATES.contains(next) => true,
        [next, digits @ ..] if *next == u32::from('u') => digits.get(..4).is_some_and(|digits| {
            digits
                .iter()
                .try_fold(0, |unit, digit| {
                    char::from_u32(*digit)
                        .filter(|digit| matches!(digit, '0'..='9' | 'a'..='f'))
                        .and_then(|digit| digit.to_digit(16))
                        .map(|value| unit * 16 + value)
                })
                .is_some_and(|unit| SURROGATES.contains(&unit))
        }),
        _ => false,
    }
}

fn escaped_unit(text: &[u8]) -> Option<u32> {
    text.strip_prefix(b"\\u")?
        .get(..4)?
        .iter()
        .try_fold(0, |unit, digit| {
            char::from(*digit)
                .to_digit(16)
                .map(|value| unit * 16 + value)
        })
}

pub(crate) fn marked_json(json: &[u8]) -> Vec<u8> {
    let mut marked = Vec::with_capacity(json.len());
    let mut quoted = false;
    let mut rest = json;
    while let Some(at) = rest.iter().position(|byte| matches!(byte, b'"' | b'\\')) {
        let (before, from) = rest.split_at(at);
        marked.extend_from_slice(before);
        let paired = |unit: u32| {
            LEADING_SURROGATES.contains(&unit)
                && escaped_unit(&from[ESCAPE_LENGTH..])
                    .is_some_and(|next| TRAILING_SURROGATES.contains(&next))
        };
        let (prefix, start, end): (&[u8], usize, usize) = if from[0] == b'"' || !quoted {
            quoted ^= from[0] == b'"';
            (b"", 0, 1)
        } else {
            match escaped_unit(from) {
                Some(unit) if paired(unit) => (b"", 0, 2 * ESCAPE_LENGTH),
                Some(0) => (ESCAPED_MARK, 0, ESCAPE_LENGTH),
                Some(unit) if SURROGATES.contains(&unit) => (ESCAPED_MARK, 2, ESCAPE_LENGTH),
                Some(_) => (b"", 0, ESCAPE_LENGTH),
                None => (b"", 0, from.len().min(2)),
            }
        };
        marked.extend_from_slice(prefix);
        marked.extend_from_slice(&from[start..end]);
        rest = &from[end..];
    }
    marked.extend_from_slice(rest);
    marked
}

#[cfg(test)]
mod tests {
    use super::Text;

    #[test]
    fn a_backslash_run_doubles_only_before_a_lone_surrogate_or_its_escape() {
        for (marked, rendered) in [
            ("\0d800", "\\ud800"),
            ("\\ud800", "\\\\ud800"),
            ("\\\0d800", "\\\\\\ud800"),
            ("\\\\\0dfff", "\\\\\\\\\\udfff"),
            ("a\\\\\0d800b", "a\\\\\\\\\\ud800b"),
            ("\\\\ud800", "\\\\\\\\ud800"),
            ("a\\\\\\udc00", "a\\\\\\\\\\\\udc00"),
            ("\\\\", "\\\\"),
            ("\\\\foo", "\\\\foo"),
            ("a\\\\b", "a\\\\b"),
            ("\\\\\\x", "\\\\\\x"),
            ("\\\\ue000", "\\\\ue000"),
            ("\\", "\\"),
            ("C:\\Windows", "C:\\Windows"),
            ("\\uD800", "\\uD800"),
            ("\\ue000", "\\ue000"),
            ("\\ud80", "\\ud80"),
        ] {
            assert_eq!(rendered, Text::unmarked(marked).to_string(), "{marked:?}");
        }
    }
}
