const PAD: u8 = b'=';

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alphabet {
    Standard,
    UrlSafe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Base64Error {
    #[error("string argument should contain only ASCII characters")]
    NotAscii,
    #[error("Invalid base64-encoded string: one data character more than a multiple of 4")]
    InvalidLength,
    #[error("Incorrect padding")]
    IncorrectPadding,
}

fn sextet(byte: u8, alphabet: Alphabet) -> Option<u8> {
    let byte = match (alphabet, byte) {
        (Alphabet::UrlSafe, b'-') => b'+',
        (Alphabet::UrlSafe, b'_') => b'/',
        (Alphabet::Standard | Alphabet::UrlSafe, other) => other,
    };
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

pub fn b64decode(text: &str, alphabet: Alphabet) -> Result<Vec<u8>, Base64Error> {
    if !text.is_ascii() {
        return Err(Base64Error::NotAscii);
    }
    let mut decoded = Vec::with_capacity(text.len() / 4 * 3 + 3);
    let mut quad_position = 0u8;
    let mut left = 0u8;
    let mut pads = 0u8;
    for byte in text.bytes() {
        if byte == PAD {
            if quad_position >= 2 {
                pads += 1;
                if quad_position + pads >= 4 {
                    return Ok(decoded);
                }
            }
            continue;
        }
        let Some(value) = sextet(byte, alphabet) else {
            continue;
        };
        pads = 0;
        match quad_position {
            0 => {
                quad_position = 1;
                left = value;
            }
            1 => {
                quad_position = 2;
                decoded.push((left << 2) | (value >> 4));
                left = value & 0x0f;
            }
            2 => {
                quad_position = 3;
                decoded.push((left << 4) | (value >> 2));
                left = value & 0x03;
            }
            _ => {
                quad_position = 0;
                decoded.push((left << 6) | value);
                left = 0;
            }
        }
    }
    match quad_position {
        0 => Ok(decoded),
        1 => Err(Base64Error::InvalidLength),
        _ => Err(Base64Error::IncorrectPadding),
    }
}

pub fn b64decode_strict(text: &str, alphabet: Alphabet) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if !text.is_ascii() || bytes.first() == Some(&PAD) {
        return None;
    }
    let mut decoded = Vec::with_capacity(bytes.len() / 4 * 3 + 3);
    let mut quad_position = 0u8;
    let mut left = 0u8;
    let mut pads = 0u8;
    let mut padding_started = false;
    for (index, byte) in bytes.iter().copied().enumerate() {
        if byte == PAD {
            padding_started = true;
            if quad_position == 0 {
                return None;
            }
            if quad_position >= 2 {
                pads += 1;
                if quad_position + pads >= 4 {
                    return (index + 1 == bytes.len()).then_some(decoded);
                }
            }
            continue;
        }
        let value = sextet(byte, alphabet)?;
        if padding_started {
            return None;
        }
        pads = 0;
        match quad_position {
            0 => {
                quad_position = 1;
                left = value;
            }
            1 => {
                quad_position = 2;
                decoded.push((left << 2) | (value >> 4));
                left = value & 0x0f;
            }
            2 => {
                quad_position = 3;
                decoded.push((left << 4) | (value >> 2));
                left = value & 0x03;
            }
            _ => {
                quad_position = 0;
                decoded.push((left << 6) | value);
                left = 0;
            }
        }
    }
    (quad_position == 0).then_some(decoded)
}

#[cfg(test)]
mod tests {
    use super::{Alphabet, b64decode_strict};

    type Case = (&'static str, Option<&'static [u8]>, Option<&'static [u8]>);

    #[test]
    fn strict_decoding_refuses_what_python_validate_refuses() {
        let cases: [Case; 18] = [
            ("", Some(b""), Some(b"")),
            ("Zg==", Some(b"f"), Some(b"f")),
            ("Zg=", None, None),
            ("Zg", None, None),
            ("Zm9v", Some(b"foo"), Some(b"foo")),
            ("=Zm9v", None, None),
            ("Zm9v=", None, None),
            ("Zg==Zg==", None, None),
            ("Zg===", None, None),
            ("Z===", None, None),
            ("Zm 9v", None, None),
            ("Zm9v\n", None, None),
            ("Zg=a", None, None),
            ("Zm-_", None, Some(b"\x66\x6f\xbf")),
            ("Zm+/", Some(b"\x66\x6f\xbf"), Some(b"\x66\x6f\xbf")),
            ("\u{e9}", None, None),
            ("Zm9vYg", None, None),
            ("Zm9vY", None, None),
        ];
        for (text, standard, url_safe) in cases {
            assert_eq!(
                b64decode_strict(text, Alphabet::Standard).as_deref(),
                standard,
                "{text:?}"
            );
            assert_eq!(
                b64decode_strict(text, Alphabet::UrlSafe).as_deref(),
                url_safe,
                "{text:?}"
            );
        }
    }
}
