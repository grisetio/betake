use std::collections::HashMap;
use std::sync::OnceLock;

use super::tls::{ParseError, Reader, latin1};

const HUFFMAN_CODES: &str = concat!(
    "1ff8:13 7fffd8:23 fffffe2:28 fffffe3:28 fffffe4:28 fffffe5:28 fffffe6:28 fffffe7:28 ",
    "fffffe8:28 ffffea:24 3ffffffc:30 fffffe9:28 fffffea:28 3ffffffd:30 fffffeb:28 ",
    "fffffec:28 fffffed:28 fffffee:28 fffffef:28 ffffff0:28 ffffff1:28 ffffff2:28 ",
    "3ffffffe:30 ffffff3:28 ffffff4:28 ffffff5:28 ffffff6:28 ffffff7:28 ffffff8:28 ",
    "ffffff9:28 ffffffa:28 ffffffb:28 14:6 3f8:10 3f9:10 ffa:12 1ff9:13 15:6 f8:8 7fa:11 ",
    "3fa:10 3fb:10 f9:8 7fb:11 fa:8 16:6 17:6 18:6 0:5 1:5 2:5 19:6 1a:6 1b:6 1c:6 1d:6 ",
    "1e:6 1f:6 5c:7 fb:8 7ffc:15 20:6 ffb:12 3fc:10 1ffa:13 21:6 5d:7 5e:7 5f:7 60:7 61:7 ",
    "62:7 63:7 64:7 65:7 66:7 67:7 68:7 69:7 6a:7 6b:7 6c:7 6d:7 6e:7 6f:7 70:7 71:7 72:7 ",
    "fc:8 73:7 fd:8 1ffb:13 7fff0:19 1ffc:13 3ffc:14 22:6 7ffd:15 3:5 23:6 4:5 24:6 5:5 ",
    "25:6 26:6 27:6 6:5 74:7 75:7 28:6 29:6 2a:6 7:5 2b:6 76:7 2c:6 8:5 9:5 2d:6 77:7 ",
    "78:7 79:7 7a:7 7b:7 7ffe:15 7fc:11 3ffd:14 1ffd:13 ffffffc:28 fffe6:20 3fffd2:22 ",
    "fffe7:20 fffe8:20 3fffd3:22 3fffd4:22 3fffd5:22 7fffd9:23 3fffd6:22 7fffda:23 ",
    "7fffdb:23 7fffdc:23 7fffdd:23 7fffde:23 ffffeb:24 7fffdf:23 ffffec:24 ffffed:24 ",
    "3fffd7:22 7fffe0:23 ffffee:24 7fffe1:23 7fffe2:23 7fffe3:23 7fffe4:23 1fffdc:21 ",
    "3fffd8:22 7fffe5:23 3fffd9:22 7fffe6:23 7fffe7:23 ffffef:24 3fffda:22 1fffdd:21 ",
    "fffe9:20 3fffdb:22 3fffdc:22 7fffe8:23 7fffe9:23 1fffde:21 7fffea:23 3fffdd:22 ",
    "3fffde:22 fffff0:24 1fffdf:21 3fffdf:22 7fffeb:23 7fffec:23 1fffe0:21 1fffe1:21 ",
    "3fffe0:22 1fffe2:21 7fffed:23 3fffe1:22 7fffee:23 7fffef:23 fffea:20 3fffe2:22 ",
    "3fffe3:22 3fffe4:22 7ffff0:23 3fffe5:22 3fffe6:22 7ffff1:23 3ffffe0:26 3ffffe1:26 ",
    "fffeb:20 7fff1:19 3fffe7:22 7ffff2:23 3fffe8:22 1ffffec:25 3ffffe2:26 3ffffe3:26 ",
    "3ffffe4:26 7ffffde:27 7ffffdf:27 3ffffe5:26 fffff1:24 1ffffed:25 7fff2:19 1fffe3:21 ",
    "3ffffe6:26 7ffffe0:27 7ffffe1:27 3ffffe7:26 7ffffe2:27 fffff2:24 1fffe4:21 1fffe5:21 ",
    "3ffffe8:26 3ffffe9:26 ffffffd:28 7ffffe3:27 7ffffe4:27 7ffffe5:27 fffec:20 fffff3:24 ",
    "fffed:20 1fffe6:21 3fffe9:22 1fffe7:21 1fffe8:21 7ffff3:23 3fffea:22 3fffeb:22 ",
    "1ffffee:25 1ffffef:25 fffff4:24 fffff5:24 3ffffea:26 7ffff4:23 3ffffeb:26 7ffffe6:27 ",
    "3ffffec:26 3ffffed:26 7ffffe7:27 7ffffe8:27 7ffffe9:27 7ffffea:27 7ffffeb:27 ",
    "ffffffe:28 7ffffec:27 7ffffed:27 7ffffee:27 7ffffef:27 7fffff0:27 3ffffee:26 ",
    "3fffffff:30"
);

const STATIC_TABLE: [(&str, &str); 61] = [
    (":authority", ""),
    (":method", "GET"),
    (":method", "POST"),
    (":path", "/"),
    (":path", "/index.html"),
    (":scheme", "http"),
    (":scheme", "https"),
    (":status", "200"),
    (":status", "204"),
    (":status", "206"),
    (":status", "304"),
    (":status", "400"),
    (":status", "404"),
    (":status", "500"),
    ("accept-charset", ""),
    ("accept-encoding", "gzip, deflate"),
    ("accept-language", ""),
    ("accept-ranges", ""),
    ("accept", ""),
    ("access-control-allow-origin", ""),
    ("age", ""),
    ("allow", ""),
    ("authorization", ""),
    ("cache-control", ""),
    ("content-disposition", ""),
    ("content-encoding", ""),
    ("content-language", ""),
    ("content-length", ""),
    ("content-location", ""),
    ("content-range", ""),
    ("content-type", ""),
    ("cookie", ""),
    ("date", ""),
    ("etag", ""),
    ("expect", ""),
    ("expires", ""),
    ("from", ""),
    ("host", ""),
    ("if-match", ""),
    ("if-modified-since", ""),
    ("if-none-match", ""),
    ("if-range", ""),
    ("if-unmodified-since", ""),
    ("last-modified", ""),
    ("link", ""),
    ("location", ""),
    ("max-forwards", ""),
    ("proxy-authenticate", ""),
    ("proxy-authorization", ""),
    ("range", ""),
    ("referer", ""),
    ("refresh", ""),
    ("retry-after", ""),
    ("server", ""),
    ("set-cookie", ""),
    ("strict-transport-security", ""),
    ("transfer-encoding", ""),
    ("user-agent", ""),
    ("vary", ""),
    ("via", ""),
    ("www-authenticate", ""),
];

const HUFFMAN_EOS: u16 = 256;
pub const HPACK_ENTRY_OVERHEAD: usize = 32;
pub const HPACK_DEFAULT_TABLE_SIZE: u64 = 4096;

fn huffman_symbols() -> &'static HashMap<(u64, u32), u16> {
    static SYMBOLS: OnceLock<HashMap<(u64, u32), u16>> = OnceLock::new();
    SYMBOLS.get_or_init(|| {
        HUFFMAN_CODES
            .split_whitespace()
            .zip(0_u16..)
            .filter_map(|(entry, symbol)| {
                let (value, bits) = entry.split_once(':')?;
                Some((
                    (u64::from_str_radix(value, 16).ok()?, bits.parse().ok()?),
                    symbol,
                ))
            })
            .collect()
    })
}

pub fn huffman_decode(data: &[u8]) -> Result<Vec<u8>, ParseError> {
    let symbols = huffman_symbols();
    let mut decoded = Vec::new();
    let mut value: u64 = 0;
    let mut bits: u32 = 0;
    for byte in data {
        for shift in (0..8).rev() {
            value = value << 1 | u64::from(byte >> shift & 1);
            bits += 1;
            let Some(symbol) = symbols.get(&(value, bits)).copied() else {
                if bits > 30 {
                    return Err(ParseError("the Huffman code matches no symbol".into()));
                }
                continue;
            };
            if symbol == HUFFMAN_EOS {
                return Err(ParseError("the Huffman string carries EOS".into()));
            }
            decoded.push(u8::try_from(symbol).unwrap_or(0));
            value = 0;
            bits = 0;
        }
    }
    if bits > 7 || value != (1 << bits) - 1 {
        return Err(ParseError("the Huffman string has invalid padding".into()));
    }
    Ok(decoded)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Representation {
    Indexed,
    Incremental,
    NotIndexed,
    NeverIndexed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderField {
    pub name: String,
    pub value: String,
    pub representation: Representation,
}

impl HeaderField {
    pub fn new(name: &str, value: &str, representation: Representation) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
            representation,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HpackDecoder {
    pub max_size: u64,
    pub dynamic: Vec<(String, String)>,
    pub size_updates: Vec<u64>,
}

impl Default for HpackDecoder {
    fn default() -> Self {
        Self {
            max_size: HPACK_DEFAULT_TABLE_SIZE,
            dynamic: Vec::new(),
            size_updates: Vec::new(),
        }
    }
}

impl HpackDecoder {
    pub fn entry(&self, index: u64) -> Result<(String, String), ParseError> {
        let found = usize::try_from(index).ok().and_then(|index| {
            if (1..=STATIC_TABLE.len()).contains(&index) {
                STATIC_TABLE
                    .get(index - 1)
                    .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            } else {
                index
                    .checked_sub(STATIC_TABLE.len() + 1)
                    .and_then(|offset| self.dynamic.get(offset).cloned())
            }
        });
        found.ok_or_else(|| ParseError(format!("HPACK index {index} is outside the tables")))
    }

    pub fn table_size(&self) -> usize {
        self.dynamic
            .iter()
            .map(|(name, value)| {
                name.chars().count() + value.chars().count() + HPACK_ENTRY_OVERHEAD
            })
            .sum()
    }

    fn evict(&mut self) {
        while !self.dynamic.is_empty()
            && u64::try_from(self.table_size()).unwrap_or(u64::MAX) > self.max_size
        {
            self.dynamic.pop();
        }
    }

    fn add(&mut self, name: &str, value: &str) {
        self.dynamic.insert(0, (name.into(), value.into()));
        self.evict();
    }

    pub fn decode(&mut self, block: &[u8]) -> Result<Vec<HeaderField>, ParseError> {
        let mut reader = Reader::new(block);
        let mut fields = Vec::new();
        while reader.remaining() > 0 {
            let first = reader.peek()?;
            if first & 0x80 != 0 {
                let (name, value) = self.entry(hpack_integer(&mut reader, 7)?)?;
                fields.push(HeaderField::new(&name, &value, Representation::Indexed));
            } else if first & 0x40 != 0 {
                let (name, value) = self.literal(&mut reader, 6)?;
                self.add(&name, &value);
                fields.push(HeaderField::new(&name, &value, Representation::Incremental));
            } else if first & 0x20 != 0 {
                self.max_size = hpack_integer(&mut reader, 5)?;
                self.size_updates.push(self.max_size);
                self.evict();
            } else {
                let representation = if first & 0x10 != 0 {
                    Representation::NeverIndexed
                } else {
                    Representation::NotIndexed
                };
                let (name, value) = self.literal(&mut reader, 4)?;
                fields.push(HeaderField::new(&name, &value, representation));
            }
        }
        Ok(fields)
    }

    fn literal(
        &self,
        reader: &mut Reader<'_>,
        prefix: u32,
    ) -> Result<(String, String), ParseError> {
        let index = hpack_integer(reader, prefix)?;
        let name = if index == 0 {
            hpack_string(reader)?
        } else {
            self.entry(index)?.0
        };
        Ok((name, hpack_string(reader)?))
    }
}

pub fn hpack_integer(reader: &mut Reader<'_>, prefix: u32) -> Result<u64, ParseError> {
    let limit = (1_u64 << prefix) - 1;
    let mut value = reader.uint(1)? & limit;
    if value < limit {
        return Ok(value);
    }
    let mut shift = 0_u32;
    loop {
        let byte = reader.uint(1)?;
        let overflow = || ParseError("the HPACK integer overflows".into());
        let part = (byte & 0x7F).checked_shl(shift).ok_or_else(overflow)?;
        if part >> shift != byte & 0x7F {
            return Err(overflow());
        }
        value = value.checked_add(part).ok_or_else(overflow)?;
        shift += 7;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
}

pub fn hpack_string(reader: &mut Reader<'_>) -> Result<String, ParseError> {
    let huffman = reader.peek()? & 0x80 != 0;
    let length = hpack_integer(reader, 7)?;
    let data = reader.take(usize::try_from(length).unwrap_or(usize::MAX))?;
    Ok(if huffman {
        latin1(&huffman_decode(data)?)
    } else {
        latin1(data)
    })
}

pub fn hpack_length(length: usize) -> Vec<u8> {
    if length < 0x7F {
        return vec![u8::try_from(length).unwrap_or(0)];
    }
    let mut remainder = length - 0x7F;
    let mut encoded = vec![0x7F];
    while remainder >= 0x80 {
        encoded.push(u8::try_from(remainder & 0x7F).unwrap_or(0) | 0x80);
        remainder >>= 7;
    }
    encoded.push(u8::try_from(remainder).unwrap_or(0));
    encoded
}

pub fn latin1_bytes(text: &str) -> Vec<u8> {
    text.chars()
        .map(|character| u8::try_from(u32::from(character)).unwrap_or(b'?'))
        .collect()
}

pub fn hpack_literal(name: &str, value: &str) -> Vec<u8> {
    let mut encoded = vec![0];
    for text in [name, value] {
        let data = latin1_bytes(text);
        encoded.extend(hpack_length(data.len()));
        encoded.extend(data);
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::hpack_integer;
    use crate::suites::slice6a_network_fingerprint::tls::{ParseError, Reader};

    #[test]
    fn integers_decode_rfc_7541_examples_and_refuse_to_overflow() {
        assert_eq!(Ok(10), hpack_integer(&mut Reader::new(&[0x0A]), 5));
        assert_eq!(
            Ok(1337),
            hpack_integer(&mut Reader::new(&[0x1F, 0x9A, 0x0A]), 5)
        );
        let mut endless = vec![0x7F];
        endless.extend([0xFF; 10]);
        endless.push(0x01);
        assert_eq!(
            Err(ParseError("the HPACK integer overflows".into())),
            hpack_integer(&mut Reader::new(&endless), 7)
        );
    }
}
