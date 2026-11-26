use std::fmt::Write as _;

use betake_protocol::JsonString;
use betake_registry::python_text::is_space;

const SURROGATE_ESCAPE_FIRST: u32 = 0xdc80;
const SURROGATE_ESCAPE_LAST: u32 = 0xdcff;
const SURROGATE_ESCAPE_BASE: u32 = 0xdc00;

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Text(Vec<u16>);

impl Text {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub fn from_units(units: Vec<u16>) -> Self {
        Self(units)
    }

    pub fn from_os_bytes(bytes: &[u8]) -> Self {
        let mut text = Self::new();
        for chunk in bytes.utf8_chunks() {
            text.push_str(chunk.valid());
            text.0
                .extend(chunk.invalid().iter().map(|byte| 0xdc00 | u16::from(*byte)));
        }
        text
    }

    pub fn units(&self) -> &[u16] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn push_str(&mut self, text: &str) {
        self.0.extend(text.encode_utf16());
    }

    pub fn push(&mut self, piece: impl Piece) {
        piece.append_to(self);
    }

    pub fn is(&self, text: &str) -> bool {
        self.0.iter().copied().eq(text.encode_utf16())
    }

    pub fn code_points(&self) -> impl Iterator<Item = u32> + '_ {
        code_points(&self.0)
    }

    pub fn ends_with_newline(&self) -> bool {
        self.0.last() == Some(&u16::from(b'\n'))
    }

    pub fn has_line_break(&self) -> bool {
        self.0
            .iter()
            .any(|unit| *unit == u16::from(b'\n') || *unit == u16::from(b'\r'))
    }

    pub fn to_utf8(&self) -> Option<String> {
        String::from_utf16(&self.0).ok()
    }

    pub fn words_joined(&self) -> Self {
        let mut joined = Self::new();
        let mut pending_space = false;
        for point in self.code_points() {
            if is_space(point) {
                pending_space = !joined.is_empty();
            } else {
                if pending_space {
                    joined.push_str(" ");
                    pending_space = false;
                }
                joined.push_code_point(point);
            }
        }
        joined
    }

    pub fn json_quoted(&self) -> Self {
        let mut quoted = Self::new();
        quoted.push_str("\"");
        for &unit in &self.0 {
            match unit {
                0x22 => quoted.push_str("\\\""),
                0x5c => quoted.push_str("\\\\"),
                0x0a => quoted.push_str("\\n"),
                0x0d => quoted.push_str("\\r"),
                0x09 => quoted.push_str("\\t"),
                0x08 => quoted.push_str("\\b"),
                0x0c => quoted.push_str("\\f"),
                control @ 0..0x20 => {
                    let mut escape = String::new();
                    let _ = write!(escape, "\\u{control:04x}");
                    quoted.push_str(&escape);
                }
                other => quoted.0.push(other),
            }
        }
        quoted.push_str("\"");
        quoted
    }

    pub fn replaced(&self, from: char, to: char) -> Self {
        let mut buffer = [0_u16; 2];
        let from = from.encode_utf16(&mut buffer).to_vec();
        let mut buffer = [0_u16; 2];
        let to = to.encode_utf16(&mut buffer).to_vec();
        if let ([from], [to]) = (from.as_slice(), to.as_slice()) {
            Self(
                self.0
                    .iter()
                    .map(|unit| if unit == from { *to } else { *unit })
                    .collect(),
            )
        } else {
            self.clone()
        }
    }

    fn push_code_point(&mut self, point: u32) {
        match char::from_u32(point) {
            Some(letter) => {
                let mut buffer = [0_u16; 2];
                self.0.extend_from_slice(letter.encode_utf16(&mut buffer));
            }
            None => self.0.push(u16::try_from(point).unwrap_or(0xfffd)),
        }
    }

    pub fn encode_for_stdout(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.0.len());
        for point in self.code_points() {
            match char::from_u32(point) {
                Some(letter) => {
                    let mut buffer = [0_u8; 4];
                    bytes.extend_from_slice(letter.encode_utf8(&mut buffer).as_bytes());
                }
                None if (SURROGATE_ESCAPE_FIRST..=SURROGATE_ESCAPE_LAST).contains(&point) => {
                    bytes.push(u8::try_from(point - SURROGATE_ESCAPE_BASE).unwrap_or(b'?'));
                }
                None => bytes.extend_from_slice("\u{fffd}".as_bytes()),
            }
        }
        bytes
    }

    pub fn encode_for_stderr(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.0.len());
        for point in self.code_points() {
            match char::from_u32(point) {
                Some(letter) => {
                    let mut buffer = [0_u8; 4];
                    bytes.extend_from_slice(letter.encode_utf8(&mut buffer).as_bytes());
                }
                None => bytes.extend_from_slice(format!("\\u{point:04x}").as_bytes()),
            }
        }
        bytes
    }
}

pub fn code_points(units: &[u16]) -> impl Iterator<Item = u32> + '_ {
    char::decode_utf16(units.iter().copied()).map(|decoded| {
        decoded.map_or_else(
            |unpaired| u32::from(unpaired.unpaired_surrogate()),
            u32::from,
        )
    })
}

impl From<&str> for Text {
    fn from(text: &str) -> Self {
        Self(text.encode_utf16().collect())
    }
}

impl From<String> for Text {
    fn from(text: String) -> Self {
        Self::from(text.as_str())
    }
}

impl From<&JsonString> for Text {
    fn from(text: &JsonString) -> Self {
        Self(text.units().to_vec())
    }
}

pub trait Piece {
    fn append_to(&self, text: &mut Text);
}

impl Piece for str {
    fn append_to(&self, text: &mut Text) {
        text.push_str(self);
    }
}

impl Piece for String {
    fn append_to(&self, text: &mut Text) {
        text.push_str(self);
    }
}

impl Piece for Text {
    fn append_to(&self, text: &mut Text) {
        text.0.extend_from_slice(&self.0);
    }
}

impl Piece for JsonString {
    fn append_to(&self, text: &mut Text) {
        text.0.extend_from_slice(self.units());
    }
}

impl Piece for usize {
    fn append_to(&self, text: &mut Text) {
        text.push_str(&self.to_string());
    }
}

impl<T: Piece + ?Sized> Piece for &T {
    fn append_to(&self, text: &mut Text) {
        (**self).append_to(text);
    }
}

macro_rules! text {
    ($($piece:expr),* $(,)?) => {{
        let mut built = $crate::text::Text::new();
        $($crate::text::Piece::append_to(&$piece, &mut built);)*
        built
    }};
}

pub(crate) use text;

#[cfg(test)]
mod tests {
    use super::Text;

    #[test]
    fn words_join_on_the_whitespace_python_splits_on() {
        let text = Text::from(" a\u{1c}b\u{85}\tc\u{a0}d \u{200b}e ");
        assert!(text.words_joined().is("a b c d \u{200b}e"));
        assert!(Text::from(" \n ").words_joined().is(""));
    }

    #[test]
    fn json_quoting_keeps_everything_but_controls_and_quotes() {
        let text = Text::from("a\"b\\c\n\u{1}é\u{7f}😀");
        assert!(text.json_quoted().is("\"a\\\"b\\\\c\\n\\u0001é\u{7f}😀\""));
    }

    #[test]
    fn stdout_passes_escaped_bytes_and_stderr_names_lone_surrogates() {
        let text = Text::from_units(vec![0x61, 0xdcff, 0xd800, 0x62]);
        assert_eq!(
            [b"a\xff".as_slice(), "\u{fffd}b".as_bytes()].concat(),
            text.encode_for_stdout()
        );
        assert_eq!(b"a\\udcff\\ud800b".to_vec(), text.encode_for_stderr());
    }

    #[test]
    fn undecodable_bytes_become_escaping_surrogates() {
        assert_eq!(
            &[0x61, 0xdcff, 0xe9],
            Text::from_os_bytes(b"a\xff\xc3\xa9").units()
        );
    }
}
