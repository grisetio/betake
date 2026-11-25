use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::Malformed;
use crate::event::Event;
use crate::protocol::target::SessionId;

pub(crate) const MAX_MESSAGE_BYTES: usize = 256 * 1024 * 1024;
const DELIMITER: u8 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct CallId(u64);

impl CallId {
    pub(crate) const FIRST: Self = Self(1);

    pub(crate) fn following(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

#[derive(Debug)]
pub(crate) struct Splitter {
    limit: usize,
    buffer: Vec<u8>,
}

impl Splitter {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            buffer: Vec::new(),
        }
    }

    pub(crate) fn feed(&mut self, data: &[u8]) -> Result<Vec<Vec<u8>>, Malformed> {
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

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct ReplyError {
    pub(crate) code: i64,
    pub(crate) message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Incoming {
    Reply {
        id: CallId,
        outcome: Result<Value, ReplyError>,
    },
    Event {
        session: Option<SessionId>,
        event: Event,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Raw {
    id: Option<CallId>,
    method: Option<String>,
    params: Option<Value>,
    result: Option<Value>,
    error: Option<ReplyError>,
    session_id: Option<SessionId>,
}

impl Incoming {
    pub(crate) fn parse(message: &[u8]) -> Result<Self, Malformed> {
        let raw: Raw = serde_json::from_slice(message)
            .map_err(|error| Malformed::NotJson(error.to_string()))?;
        match (raw.id, raw.method) {
            (Some(id), None) => Ok(Self::Reply {
                id,
                outcome: match raw.error {
                    Some(error) => Err(error),
                    None => Ok(raw.result.unwrap_or(Value::Null)),
                },
            }),
            (None, Some(method)) => Ok(Self::Event {
                session: raw.session_id,
                event: Event::decode(method, raw.params.unwrap_or(Value::Null)),
            }),
            (Some(_), Some(_)) | (None, None) => Err(Malformed::NeitherReplyNorEvent),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Outgoing<'a, P> {
    id: CallId,
    method: &'static str,
    params: &'a P,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<&'a SessionId>,
}

pub(crate) fn encode<P: Serialize>(
    id: CallId,
    method: &'static str,
    session: Option<&SessionId>,
    params: &P,
) -> Result<Vec<u8>, serde_json::Error> {
    let mut message = serde_json::to_vec(&Outgoing {
        id,
        method,
        params,
        session_id: session,
    })?;
    message.push(DELIMITER);
    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::{CallId, Incoming, ReplyError, Splitter};
    use crate::error::Malformed;
    use crate::event::{Event, Unrecognized};
    use crate::protocol::page;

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

    #[test]
    fn an_error_reply_carries_the_browsers_code_and_message() {
        assert_eq!(
            Ok(Incoming::Reply {
                id: CallId::FIRST,
                outcome: Err(ReplyError {
                    code: -32601,
                    message: "'Page.nope' wasn't found".to_owned(),
                }),
            }),
            Incoming::parse(
                br#"{"id":1,"error":{"code":-32601,"message":"'Page.nope' wasn't found"}}"#
            )
        );
    }

    #[test]
    fn an_event_a_newer_browser_adds_is_kept_as_unrecognized() {
        let unknown = Incoming::parse(br#"{"method":"Page.futureThing","params":{"a":1}}"#);
        let reshaped = Incoming::parse(br#"{"method":"Page.loadEventFired","params":{}}"#);
        let extended = Incoming::parse(
            br#"{"method":"Page.loadEventFired","params":{"timestamp":2.5,"new":true}}"#,
        );
        assert_eq!(
            Ok(Incoming::Event {
                session: None,
                event: Event::Unrecognized(Unrecognized {
                    method: "Page.futureThing".to_owned(),
                    detail: None,
                }),
            }),
            unknown
        );
        assert!(matches!(
            reshaped,
            Ok(Incoming::Event {
                event: Event::Unrecognized(Unrecognized {
                    detail: Some(_),
                    ..
                }),
                ..
            })
        ));
        assert_eq!(
            Ok(Incoming::Event {
                session: None,
                event: Event::Page(page::Event::LoadEventFired(page::LoadEventFired {
                    timestamp: 2.5
                })),
            }),
            extended
        );
    }
}
