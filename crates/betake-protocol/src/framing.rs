use crate::decode::{DuplicateKeys, FrameProblem, Utf8Problem, Violation, parse_object};
use crate::encode::{self, EncodeError};
use crate::value::Object;

pub const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_FILE_BYTES: usize = 45 * 1024 * 1024;
const _: () = assert!(4 * MAX_FILE_BYTES.div_ceil(3) < MAX_FRAME_BYTES);
const PREFIX_BYTES: usize = 4;

pub fn encode_frame(message: &Object) -> Result<Vec<u8>, EncodeError> {
    encode_frame_within(message, MAX_FRAME_BYTES)
}

fn encode_frame_within(message: &Object, limit: usize) -> Result<Vec<u8>, EncodeError> {
    let payload = encode::payload(message)?;
    let too_large = EncodeError::FrameTooLarge {
        bytes: payload.len(),
        limit,
    };
    if payload.len() > limit {
        return Err(too_large);
    }
    let length = u32::try_from(payload.len()).map_err(|_| too_large)?;
    let mut frame = Vec::with_capacity(PREFIX_BYTES + payload.len());
    frame.extend_from_slice(&length.to_be_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

pub fn decode_payload(payload: &[u8]) -> Result<Object, Violation> {
    decode_payload_with(payload, DuplicateKeys::Refused)
}

pub fn decode_payload_with(payload: &[u8], duplicates: DuplicateKeys) -> Result<Object, Violation> {
    let text = std::str::from_utf8(payload).map_err(|error| invalid_utf8(payload, error))?;
    parse_object(text, duplicates)
}

fn invalid_utf8(payload: &[u8], error: std::str::Utf8Error) -> Violation {
    let position = error.valid_up_to();
    let byte = payload.get(position).copied().unwrap_or_default();
    let (length, problem) = match error.error_len() {
        None => (payload.len() - position, Utf8Problem::UnexpectedEnd),
        Some(1) if matches!(byte, 0x80..=0xc1 | 0xf5..=0xff) => (1, Utf8Problem::InvalidStartByte),
        Some(length) => (length, Utf8Problem::InvalidContinuationByte),
    };
    Violation::InvalidUtf8 {
        position,
        length,
        byte,
        problem,
    }
}

fn declared_length(prefix: [u8; PREFIX_BYTES], limit: usize) -> Result<usize, Violation> {
    let declared = u32::from_be_bytes(prefix);
    let too_large = Violation::FrameTooLarge {
        declared: u64::from(declared),
        limit,
    };
    match usize::try_from(declared) {
        Ok(length) if length <= limit => Ok(length),
        Ok(_) | Err(_) => Err(too_large),
    }
}

pub fn decode_frame(frame: &[u8]) -> Result<Object, Violation> {
    let Some((prefix, payload)) = frame.split_first_chunk::<PREFIX_BYTES>() else {
        return Err(Violation::MalformedFrame {
            problem: FrameProblem::ShortPrefix,
        });
    };
    let length = declared_length(*prefix, MAX_FRAME_BYTES)?;
    if payload.len() != length {
        return Err(Violation::MalformedFrame {
            problem: FrameProblem::LengthMismatch,
        });
    }
    decode_payload(payload)
}

#[derive(Debug)]
pub struct FrameDecoder {
    limit: usize,
    buffer: Vec<u8>,
    payload_length: Option<usize>,
    violation: Option<Violation>,
}

impl Default for FrameDecoder {
    fn default() -> Self {
        Self::new(MAX_FRAME_BYTES)
    }
}

impl FrameDecoder {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            buffer: Vec::new(),
            payload_length: None,
            violation: None,
        }
    }

    pub fn feed(&mut self, data: &[u8]) -> Result<Vec<Object>, Violation> {
        if let Some(violation) = &self.violation {
            return Err(violation.clone());
        }
        self.buffer.extend_from_slice(data);
        let mut messages = Vec::new();
        loop {
            let length = match self.payload_length {
                Some(length) => length,
                None => {
                    let Some(prefix) = self.buffer.first_chunk::<PREFIX_BYTES>() else {
                        return Ok(messages);
                    };
                    let length = declared_length(*prefix, self.limit).inspect_err(|violation| {
                        self.buffer.clear();
                        self.violation = Some(violation.clone());
                    })?;
                    self.buffer.drain(..PREFIX_BYTES);
                    self.payload_length = Some(length);
                    length
                }
            };
            if self.buffer.len() < length {
                return Ok(messages);
            }
            let payload = if self.buffer.len() == length {
                std::mem::take(&mut self.buffer)
            } else {
                self.buffer.drain(..length).collect()
            };
            self.payload_length = None;
            let message = decode_payload(&payload).inspect_err(|violation| {
                self.violation = Some(violation.clone());
            })?;
            messages.push(message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::encode_frame_within;
    use crate::encode::EncodeError;
    use crate::value::{JsonString, Object, Value};

    #[test]
    fn a_payload_over_the_limit_is_not_framed() {
        let mut object = Object::new();
        object.insert("a", Value::String(JsonString::from("bc")));
        assert_eq!(
            Err(EncodeError::FrameTooLarge {
                bytes: 10,
                limit: 9
            }),
            encode_frame_within(&object, 9)
        );
        assert!(encode_frame_within(&object, 10).is_ok());
    }
}
