use thiserror::Error;

use super::json::{Json, Object};

pub const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;

const FRAME_HEADER_BYTES: usize = 5;
const BINARY_HEADER_BYTES: usize = 4;
const MESSAGE_KIND: u8 = 1;
const BINARY_KIND: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum FrameError {
    #[error("a frame is not a JSON object")]
    NotAnObject,
    #[error("a frame is too large")]
    TooLarge,
    #[error("a binary frame has no header")]
    NoHeader,
    #[error("a binary frame header overruns its frame")]
    HeaderOverrun,
    #[error("a frame has an unknown kind")]
    UnknownKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Frame {
    Message(Object),
    Binary(BinaryFrame),
}

#[derive(Debug, Clone, PartialEq)]
pub struct BinaryFrame {
    pub header: Object,
    pub payload: Vec<u8>,
}

pub fn encode_message(message: &Object) -> Result<Vec<u8>, FrameError> {
    frame(MESSAGE_KIND, &[message.to_text().as_bytes()])
}

pub fn encode_binary(header: &Object, payload: &[u8]) -> Result<Vec<u8>, FrameError> {
    let head = header.to_text();
    let head_length = u32::try_from(head.len()).map_err(|_| FrameError::TooLarge)?;
    frame(
        BINARY_KIND,
        &[&head_length.to_be_bytes(), head.as_bytes(), payload],
    )
}

fn frame(kind: u8, parts: &[&[u8]]) -> Result<Vec<u8>, FrameError> {
    let length: usize = parts.iter().map(|part| part.len()).sum();
    if length > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge);
    }
    let prefix = u32::try_from(length).map_err(|_| FrameError::TooLarge)?;
    let mut framed = Vec::with_capacity(FRAME_HEADER_BYTES + length);
    framed.extend_from_slice(&prefix.to_be_bytes());
    framed.push(kind);
    for part in parts {
        framed.extend_from_slice(part);
    }
    Ok(framed)
}

pub fn decode_body(kind: u8, body: &[u8]) -> Result<Frame, FrameError> {
    match kind {
        MESSAGE_KIND => Ok(Frame::Message(object(body)?)),
        BINARY_KIND => {
            let (prefix, rest) = body
                .split_first_chunk::<BINARY_HEADER_BYTES>()
                .ok_or(FrameError::NoHeader)?;
            let head_length = usize::try_from(u32::from_be_bytes(*prefix))
                .map_err(|_| FrameError::HeaderOverrun)?;
            let (head, payload) = rest
                .split_at_checked(head_length)
                .ok_or(FrameError::HeaderOverrun)?;
            Ok(Frame::Binary(BinaryFrame {
                header: object(head)?,
                payload: payload.to_vec(),
            }))
        }
        _ => Err(FrameError::UnknownKind),
    }
}

fn object(body: &[u8]) -> Result<Object, FrameError> {
    std::str::from_utf8(body)
        .ok()
        .and_then(|text| Json::parse(text).ok())
        .and_then(Json::into_object)
        .ok_or(FrameError::NotAnObject)
}

#[derive(Debug, Default)]
pub struct FrameDecoder {
    buffered: Vec<u8>,
    refused: Option<FrameError>,
}

impl FrameDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, bytes: &[u8]) {
        if self.refused.is_none() {
            self.buffered.extend_from_slice(bytes);
        }
    }

    pub fn buffered_bytes(&self) -> usize {
        self.buffered.len()
    }

    pub fn next_frame(&mut self) -> Result<Option<Frame>, FrameError> {
        if let Some(refused) = self.refused {
            return Err(refused);
        }
        let Some((prefix, rest)) = self.buffered.split_first_chunk::<BINARY_HEADER_BYTES>() else {
            return Ok(None);
        };
        let Some((kind, rest)) = rest.split_first() else {
            return Ok(None);
        };
        let decoded = match usize::try_from(u32::from_be_bytes(*prefix)) {
            Ok(length) if length <= MAX_FRAME_BYTES => match rest.get(..length) {
                Some(body) => decode_body(*kind, body).map(|frame| (frame, length)),
                None => return Ok(None),
            },
            Ok(_) | Err(_) => Err(FrameError::TooLarge),
        };
        match decoded {
            Ok((frame, length)) => {
                self.buffered.drain(..FRAME_HEADER_BYTES + length);
                Ok(Some(frame))
            }
            Err(refused) => {
                self.buffered = Vec::new();
                self.refused = Some(refused);
                Err(refused)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_is_encoded_up_to_the_limit_and_refused_past_it() {
        let wrapping = Object::new().with("a", "").to_text().len();
        let largest = Object::new().with("a", "x".repeat(MAX_FRAME_BYTES - wrapping));

        let encoded = encode_message(&largest).unwrap();

        assert_eq!(FRAME_HEADER_BYTES + MAX_FRAME_BYTES, encoded.len());
        assert_eq!(
            Err(FrameError::TooLarge),
            encode_message(&largest.clone().with("b", true))
        );
        assert_eq!(
            Err(FrameError::TooLarge),
            encode_binary(&Object::new(), &vec![0; MAX_FRAME_BYTES])
        );
        let mut decoder = FrameDecoder::new();
        decoder.push(&encoded);
        assert_eq!(Ok(Some(Frame::Message(largest))), decoder.next_frame());
    }

    #[test]
    fn a_refused_stream_stays_refused_and_takes_no_more_bytes() {
        let mut decoder = FrameDecoder::new();
        decoder.push(&[0, 0, 0, 2, 9, b'{', b'}']);

        assert_eq!(Err(FrameError::UnknownKind), decoder.next_frame());
        decoder.push(&encode_message(&Object::new()).unwrap());

        assert_eq!(0, decoder.buffered_bytes());
        assert_eq!(Err(FrameError::UnknownKind), decoder.next_frame());
    }
}
