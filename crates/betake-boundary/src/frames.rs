use std::io::{self, Read};

use thiserror::Error;

use crate::json::{self, Format, JsonError, Value};

pub const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
const PREFIX: usize = 4;
const READ_BYTES: usize = 64 * 1024;

#[derive(Debug, Error)]
pub enum FrameError {
    #[error("payload of {0} bytes exceeds the frame limit")]
    TooLarge(usize),
    #[error("declared length {0} exceeds the frame limit")]
    DeclaredTooLarge(u32),
    #[error("connection closed inside a length prefix")]
    ClosedInPrefix,
    #[error("connection closed inside a frame")]
    ClosedInFrame,
    #[error("payload is not UTF-8")]
    NotUtf8,
    #[error("payload is not JSON: {0}")]
    NotJson(JsonError),
    #[error("{0}")]
    Refused(JsonError),
    #[error("payload is a JSON {0}, not an object")]
    NotObject(&'static str),
}

#[derive(Debug, Error)]
pub enum EncodeError {
    #[error(transparent)]
    Frame(#[from] FrameError),
    #[error(transparent)]
    Json(#[from] JsonError),
}

pub fn encode(message: &Value) -> Result<Vec<u8>, EncodeError> {
    let payload = message.dump(Format::COMPACT_FINITE)?.into_bytes();
    let length = u32::try_from(payload.len())
        .ok()
        .filter(|length| usize::try_from(*length).is_ok_and(|length| length <= MAX_FRAME_BYTES))
        .ok_or(FrameError::TooLarge(payload.len()))?;
    let mut frame = length.to_be_bytes().to_vec();
    frame.extend(payload);
    Ok(frame)
}

pub fn decode_payload(payload: &[u8]) -> Result<Value, FrameError> {
    let text = std::str::from_utf8(payload).map_err(|_| FrameError::NotUtf8)?;
    let message = json::parse_strict(text).map_err(|error| match error {
        JsonError::Syntax(..) => FrameError::NotJson(error),
        JsonError::DigitLimit
        | JsonError::TooDeep
        | JsonError::Duplicate(_)
        | JsonError::NotFinite(_)
        | JsonError::NonFiniteConstant(_)
        | JsonError::NotCompliant => FrameError::Refused(error),
    })?;
    if message.entries().is_none() {
        return Err(FrameError::NotObject(message.type_name()));
    }
    Ok(message)
}

#[derive(Debug, Error)]
pub enum ReadError {
    #[error(transparent)]
    Frame(#[from] FrameError),
    #[error(transparent)]
    Io(#[from] io::Error),
}

pub struct FrameReader<R> {
    inner: R,
    buffer: Vec<u8>,
}

impl<R: Read> FrameReader<R> {
    pub const fn new(inner: R) -> Self {
        Self {
            inner,
            buffer: Vec::new(),
        }
    }

    pub const fn inner(&self) -> &R {
        &self.inner
    }

    fn fill(&mut self, size: usize) -> io::Result<bool> {
        let mut chunk = vec![0; READ_BYTES];
        while self.buffer.len() < size {
            match self.inner.read(&mut chunk) {
                Ok(0) => return Ok(false),
                Ok(read) => self
                    .buffer
                    .extend_from_slice(chunk.get(..read).unwrap_or_default()),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(true)
    }

    pub fn read(&mut self) -> Result<Option<Vec<u8>>, ReadError> {
        if !self.fill(PREFIX)? {
            if self.buffer.is_empty() {
                return Ok(None);
            }
            return Err(FrameError::ClosedInPrefix.into());
        }
        let mut prefix = [0; PREFIX];
        prefix.copy_from_slice(self.buffer.get(..PREFIX).unwrap_or(&[0; PREFIX]));
        let length = u32::from_be_bytes(prefix);
        let size = usize::try_from(length)
            .ok()
            .filter(|size| *size <= MAX_FRAME_BYTES)
            .ok_or(FrameError::DeclaredTooLarge(length))?;
        let end = PREFIX + size;
        if !self.fill(end)? {
            return Err(FrameError::ClosedInFrame.into());
        }
        let payload = self.buffer.get(PREFIX..end).unwrap_or_default().to_vec();
        self.buffer.drain(..end);
        Ok(Some(payload))
    }
}

pub fn timed_out(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

pub fn strerror(error: &io::Error) -> String {
    let shown = error.to_string();
    match shown.rfind(" (os error ") {
        Some(end) => shown.get(..end).unwrap_or(&shown).to_owned(),
        None => shown,
    }
}

#[cfg(test)]
mod tests {
    use super::{FrameError, FrameReader, ReadError, decode_payload, encode};
    use crate::json::parse;

    #[test]
    fn a_frame_is_a_length_prefix_and_compact_ascii_json() {
        let frame = encode(&parse(r#"{"a": "é", "b": [1.0]}"#).unwrap()).unwrap();
        assert_eq!(frame, b"\0\0\0\x18{\"a\":\"\\u00e9\",\"b\":[1.0]}");
        assert!(encode(&parse("[NaN]").unwrap()).is_err());
    }

    #[test]
    fn the_reader_names_where_the_connection_closed() {
        let mut reader = FrameReader::new(&b"\0\0\0\x02{}\0\0"[..]);
        assert_eq!(reader.read().unwrap(), Some(b"{}".to_vec()));
        assert!(matches!(
            reader.read(),
            Err(ReadError::Frame(FrameError::ClosedInPrefix))
        ));
        let mut reader = FrameReader::new(&b"\0\0\0\x05{}"[..]);
        assert!(matches!(
            reader.read(),
            Err(ReadError::Frame(FrameError::ClosedInFrame))
        ));
        let mut reader = FrameReader::new(&b"\x7f\0\0\0"[..]);
        assert_eq!(
            reader.read().unwrap_err().to_string(),
            "declared length 2130706432 exceeds the frame limit"
        );
        assert_eq!(FrameReader::new(&b""[..]).read().unwrap(), None);
    }

    #[test]
    fn a_payload_is_one_object_with_unique_keys_and_finite_numbers() {
        assert!(decode_payload(br#"{"a":1}"#).is_ok());
        for refused in [
            &br#"[1]"#[..],
            br#"{"a":1,"a":2}"#,
            br#"{"a":1e400}"#,
            br#"{"a":NaN}"#,
            b"\xff",
        ] {
            assert!(decode_payload(refused).is_err());
        }
    }
}
