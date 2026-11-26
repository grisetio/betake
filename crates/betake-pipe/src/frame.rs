use serde::{Deserialize, Serialize};

use crate::error::Malformed;

pub const MAX_MESSAGE_BYTES: usize = 256 * 1024 * 1024;
pub const DELIMITER: u8 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CallId(u64);

impl CallId {
    pub const FIRST: Self = Self(1);

    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn raw(self) -> u64 {
        self.0
    }

    pub fn following(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ReplyError {
    #[serde(default)]
    pub code: i64,
    pub message: String,
}

#[derive(Debug)]
pub struct Splitter {
    limit: usize,
    buffer: Vec<u8>,
}

impl Splitter {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            buffer: Vec::new(),
        }
    }

    pub fn feed(&mut self, data: &[u8]) -> Result<Vec<Vec<u8>>, Malformed> {
        let mut messages = Vec::new();
        for piece in data.split_inclusive(|byte| *byte == DELIMITER) {
            let (part, complete) = match piece.split_last() {
                Some((&DELIMITER, part)) => (part, true),
                Some(_) | None => (piece, false),
            };
            self.buffer.extend_from_slice(part);
            if self.buffer.len() > self.limit {
                return Err(Malformed::TooLarge { limit: self.limit });
            }
            if complete {
                messages.push(std::mem::take(&mut self.buffer));
            }
        }
        Ok(messages)
    }
}

pub fn encode<T: Serialize>(message: &T) -> Result<Vec<u8>, serde_json::Error> {
    let mut encoded = serde_json::to_vec(message)?;
    encoded.push(DELIMITER);
    Ok(encoded)
}

#[cfg(test)]
mod tests {
    use super::Splitter;
    use crate::error::Malformed;

    #[test]
    fn a_message_split_across_reads_is_whole_once_its_delimiter_arrives() {
        let mut splitter = Splitter::new(64);
        assert_eq!(Ok(vec![]), splitter.feed(b"{\"id\":1,"));
        assert_eq!(
            Ok(vec![
                b"{\"id\":1,\"result\":{}}".to_vec(),
                b"{\"id\"".to_vec()
            ]),
            splitter.feed(b"\"result\":{}}\0{\"id\"\0{\"me")
        );
        assert_eq!(Ok(vec![b"{\"me}".to_vec()]), splitter.feed(b"}\0"));
        assert_eq!(
            Err(Malformed::TooLarge { limit: 64 }),
            splitter.feed(&[b' '; 65])
        );
    }
}
