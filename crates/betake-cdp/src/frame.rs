use betake_pipe::{CallId, Malformed, ReplyError};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::event::Event;
use crate::protocol::target::SessionId;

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
    betake_pipe::encode(&Outgoing {
        id,
        method,
        params,
        session_id: session,
    })
}

#[cfg(test)]
mod tests {
    use betake_pipe::{CallId, ReplyError};

    use super::Incoming;
    use crate::event::{Event, Unrecognized};
    use crate::protocol::page;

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
        assert!(matches!(
            Incoming::parse(br#"{"id":1,"error":{"message":"missing code"}}"#),
            Err(betake_pipe::Malformed::NotJson(_))
        ));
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
