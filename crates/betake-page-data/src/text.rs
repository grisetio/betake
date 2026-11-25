use std::fmt;

use betake_protocol::JsonString;

use crate::unicode::is_printable;

const SURROGATES: std::ops::RangeInclusive<u32> = 0xD800..=0xDFFF;
const HIGH_SURROGATES: std::ops::RangeInclusive<u16> = 0xD800..=0xDBFF;
const LOW_SURROGATES: std::ops::RangeInclusive<u16> = 0xDC00..=0xDFFF;
const REPLACEMENT: char = '\u{FFFD}';

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PyStr(Vec<u8>);

impl PyStr {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_code_points(points: impl IntoIterator<Item = u32>) -> Self {
        let mut text = Self::new();
        for point in points {
            text.push(point);
        }
        text
    }

    pub fn from_surrogatepass(bytes: &[u8]) -> Option<Self> {
        let mut text = Self::new();
        let mut rest = bytes;
        while let Some((&lead, tail)) = rest.split_first() {
            let (length, floor, initial) = match lead {
                0x00..=0x7F => (0, 0, u32::from(lead)),
                0xC2..=0xDF => (1, 0x80, u32::from(lead & 0x1F)),
                0xE0..=0xEF => (2, 0x800, u32::from(lead & 0x0F)),
                0xF0..=0xF4 => (3, 0x1_0000, u32::from(lead & 0x07)),
                _ => return None,
            };
            let (continuation, remainder) = tail.split_at_checked(length)?;
            let mut point = initial;
            for &byte in continuation {
                if byte & 0xC0 != 0x80 {
                    return None;
                }
                point = (point << 6) | u32::from(byte & 0x3F);
            }
            if point < floor || point > 0x10_FFFF {
                return None;
            }
            text.push(point);
            rest = remainder;
        }
        Some(text)
    }

    pub fn from_utf16(units: &[u16]) -> Self {
        let mut text = Self::new();
        let mut index = 0;
        while let Some(&unit) = units.get(index) {
            match units.get(index + 1) {
                Some(&low) if HIGH_SURROGATES.contains(&unit) && LOW_SURROGATES.contains(&low) => {
                    text.push(
                        0x1_0000 + ((u32::from(unit) - 0xD800) << 10) + (u32::from(low) - 0xDC00),
                    );
                    index += 2;
                }
                Some(_) | None => {
                    text.push(u32::from(unit));
                    index += 1;
                }
            }
        }
        text
    }

    pub fn push(&mut self, point: u32) {
        let bytes = &mut self.0;
        match point {
            0..=0x7F => bytes.push(point as u8),
            0x80..=0x7FF => {
                bytes.push(0xC0 | (point >> 6) as u8);
                bytes.push(0x80 | (point & 0x3F) as u8);
            }
            0x800..=0xFFFF => {
                bytes.push(0xE0 | (point >> 12) as u8);
                bytes.push(0x80 | ((point >> 6) & 0x3F) as u8);
                bytes.push(0x80 | (point & 0x3F) as u8);
            }
            _ => {
                bytes.push(0xF0 | ((point >> 18) & 0x07) as u8);
                bytes.push(0x80 | ((point >> 12) & 0x3F) as u8);
                bytes.push(0x80 | ((point >> 6) & 0x3F) as u8);
                bytes.push(0x80 | (point & 0x3F) as u8);
            }
        }
    }

    pub fn push_str(&mut self, text: &str) {
        self.0.extend_from_slice(text.as_bytes());
    }

    pub fn push_py(&mut self, text: &PyStr) {
        self.0.extend_from_slice(&text.0);
    }

    pub fn code_points(&self) -> CodePoints<'_> {
        CodePoints { bytes: &self.0 }
    }

    pub fn to_code_points(&self) -> Vec<u32> {
        self.code_points().collect()
    }

    pub fn char_len(&self) -> usize {
        self.0.iter().filter(|&&byte| byte & 0xC0 != 0x80).count()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn prefix(&self, points: usize) -> PyStr {
        Self::from_code_points(self.code_points().take(points))
    }

    pub fn as_str(&self) -> Option<&str> {
        std::str::from_utf8(&self.0).ok()
    }

    pub fn has_surrogates(&self) -> bool {
        self.code_points().any(|point| SURROGATES.contains(&point))
    }

    pub fn surrogatepass_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn into_surrogatepass_bytes(self) -> Vec<u8> {
        self.0
    }

    pub fn to_string_lossy(&self) -> String {
        self.code_points()
            .map(|point| char::from_u32(point).unwrap_or(REPLACEMENT))
            .collect()
    }

    pub fn to_json_string(&self) -> JsonString {
        let mut units = Vec::with_capacity(self.0.len());
        for point in self.code_points() {
            match char::from_u32(point) {
                Some(character) => {
                    let mut buffer = [0_u16; 2];
                    units.extend_from_slice(character.encode_utf16(&mut buffer));
                }
                None => units.push(point as u16),
            }
        }
        JsonString::from_units(units)
    }

    pub fn starts_with(&self, prefix: &str) -> bool {
        self.0.starts_with(prefix.as_bytes())
    }

    pub fn repr(&self) -> PyStr {
        let quote = if self.0.contains(&b'\'') && !self.0.contains(&b'"') {
            u32::from(b'"')
        } else {
            u32::from(b'\'')
        };
        let mut out = PyStr::new();
        out.push(quote);
        for point in self.code_points() {
            match point {
                _ if point == quote || point == u32::from(b'\\') => {
                    out.push(u32::from(b'\\'));
                    out.push(point);
                }
                0x09 => out.push_str("\\t"),
                0x0A => out.push_str("\\n"),
                0x0D => out.push_str("\\r"),
                0x00..=0x1F | 0x7F => out.push_str(&format!("\\x{point:02x}")),
                0x20..=0x7E => out.push(point),
                _ if is_printable(point) => out.push(point),
                0x80..=0xFF => out.push_str(&format!("\\x{point:02x}")),
                0x100..=0xFFFF => out.push_str(&format!("\\u{point:04x}")),
                _ => out.push_str(&format!("\\U{point:08x}")),
            }
        }
        out.push(quote);
        out
    }
}

impl From<&str> for PyStr {
    fn from(text: &str) -> Self {
        Self(text.as_bytes().to_vec())
    }
}

impl From<String> for PyStr {
    fn from(text: String) -> Self {
        Self(text.into_bytes())
    }
}

impl From<&JsonString> for PyStr {
    fn from(text: &JsonString) -> Self {
        Self::from_utf16(text.units())
    }
}

impl fmt::Display for PyStr {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.to_string_lossy())
    }
}

pub struct CodePoints<'a> {
    bytes: &'a [u8],
}

impl Iterator for CodePoints<'_> {
    type Item = u32;

    fn next(&mut self) -> Option<u32> {
        let (&lead, tail) = self.bytes.split_first()?;
        let length = match lead {
            0x00..=0x7F => 0,
            0xC0..=0xDF => 1,
            0xE0..=0xEF => 2,
            _ => 3,
        };
        let (continuation, rest) = tail.split_at_checked(length).unwrap_or((tail, &[]));
        self.bytes = rest;
        let initial = match length {
            0 => u32::from(lead),
            1 => u32::from(lead & 0x1F),
            2 => u32::from(lead & 0x0F),
            _ => u32::from(lead & 0x07),
        };
        Some(continuation.iter().fold(initial, |point, &byte| {
            (point << 6) | u32::from(byte & 0x3F)
        }))
    }
}

pub(crate) fn is_surrogate(point: u32) -> bool {
    SURROGATES.contains(&point)
}

#[cfg(test)]
mod tests {
    use super::PyStr;

    #[test]
    fn lone_surrogates_survive_and_pairs_from_utf16_combine() {
        let text = PyStr::from_utf16(&[0xD83D, 0xDE00, 0xD800, 0x41]);
        assert_eq!(vec![0x1F600, 0xD800, 0x41], text.to_code_points());
        assert_eq!(3, text.char_len());
        assert_eq!(None, text.as_str());
        assert_eq!(
            Some(text.clone()),
            PyStr::from_surrogatepass(text.surrogatepass_bytes())
        );
        assert_eq!(
            &[0xD83D, 0xDE00, 0xD800, 0x41],
            text.to_json_string().units()
        );
    }

    #[test]
    fn overlong_and_out_of_range_bytes_are_refused() {
        for bytes in [&b"\xC0\x80"[..], b"\xF4\x90\x80\x80", b"\xE4\xB8", b"\xFF"] {
            assert_eq!(None, PyStr::from_surrogatepass(bytes), "{bytes:?}");
        }
    }
}
