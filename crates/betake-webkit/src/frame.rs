use std::fmt;

use betake_pipe::{CallId, Malformed, ReplyError};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::event::Event;
use crate::protocol::playwright::PageProxyId;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TargetId(String);

impl TargetId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for TargetId {
    fn from(id: String) -> Self {
        Self(id)
    }
}

impl fmt::Display for TargetId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Incoming {
    Reply {
        page_proxy_id: Option<PageProxyId>,
        id: CallId,
        outcome: Result<Value, ReplyError>,
    },
    Event {
        page_proxy_id: Option<PageProxyId>,
        event: Event,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum InnerIncoming {
    Reply {
        id: CallId,
        outcome: Result<Value, ReplyError>,
    },
    Event {
        event: Event,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Raw {
    id: Option<i64>,
    method: Option<String>,
    params: Option<Value>,
    result: Option<Value>,
    error: Option<ReplyError>,
    page_proxy_id: Option<PageProxyId>,
}

fn parse_call_id(raw: i64) -> Result<CallId, Malformed> {
    u64::try_from(raw)
        .map(CallId::new)
        .map_err(|_| Malformed::InvalidCallId(raw))
}

fn empty_object() -> Value {
    Value::Object(serde_json::Map::new())
}

impl Incoming {
    pub(crate) fn parse(message: &[u8]) -> Result<Self, Malformed> {
        let raw: Raw = serde_json::from_slice(message)
            .map_err(|error| Malformed::NotJson(error.to_string()))?;
        match (raw.id, raw.method) {
            (Some(id), None) => Ok(Self::Reply {
                page_proxy_id: raw.page_proxy_id,
                id: parse_call_id(id)?,
                outcome: match raw.error {
                    Some(error) => Err(error),
                    None => Ok(raw.result.unwrap_or(Value::Null)),
                },
            }),
            (None, Some(method)) => Ok(Self::Event {
                page_proxy_id: raw.page_proxy_id,
                event: Event::decode(method, raw.params.unwrap_or_else(empty_object)),
            }),
            (Some(_), Some(_)) | (None, None) => Err(Malformed::NeitherReplyNorEvent),
        }
    }
}

impl InnerIncoming {
    pub(crate) fn parse(message: &[u8]) -> Result<Self, Malformed> {
        let raw: Raw = serde_json::from_slice(message)
            .map_err(|error| Malformed::NotJson(error.to_string()))?;
        match (raw.id, raw.method) {
            (Some(id), None) => Ok(Self::Reply {
                id: parse_call_id(id)?,
                outcome: match raw.error {
                    Some(error) => Err(error),
                    None => Ok(raw.result.unwrap_or(Value::Null)),
                },
            }),
            (None, Some(method)) => Ok(Self::Event {
                event: Event::decode(method, raw.params.unwrap_or_else(empty_object)),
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
    page_proxy_id: Option<&'a PageProxyId>,
}

#[derive(Serialize)]
struct InnerOutgoing<'a, P> {
    id: CallId,
    method: &'static str,
    params: &'a P,
}

pub(crate) fn encode_command<P: Serialize>(
    id: CallId,
    method: &'static str,
    page_proxy_id: Option<&PageProxyId>,
    params: &P,
) -> Result<Vec<u8>, serde_json::Error> {
    betake_pipe::encode(&Outgoing {
        id,
        method,
        params,
        page_proxy_id,
    })
}

pub(crate) fn encode_inner_command<P: Serialize>(
    id: CallId,
    method: &'static str,
    params: &P,
) -> Result<String, serde_json::Error> {
    serde_json::to_string(&InnerOutgoing { id, method, params })
}

#[cfg(test)]
mod tests {
    use betake_pipe::{CallId, DELIMITER, Malformed, ReplyError};

    use super::{Incoming, InnerIncoming, encode_command, encode_inner_command};
    use crate::event::{Event, Unrecognized};
    use crate::protocol::playwright::{GetInfo, PageProxyId};
    use crate::protocol::{dom, page, target};

    #[test]
    fn outgoing_commands_omit_or_include_page_proxy_id_and_end_with_nul() {
        let browser =
            encode_command(CallId::FIRST, "Playwright.getInfo", None, &GetInfo {}).unwrap();
        assert_eq!(Some(&DELIMITER), browser.last());
        let parsed: serde_json::Value =
            serde_json::from_slice(&browser[..browser.len() - 1]).unwrap();
        assert_eq!(
            serde_json::json!({"id": 1, "method": "Playwright.getInfo", "params": {}}),
            parsed
        );

        let proxy = PageProxyId("page-1".to_owned());
        let page_cmd = encode_command(
            CallId::new(2),
            "Target.resume",
            Some(&proxy),
            &target::Resume {
                target_id: "t-1".to_owned(),
            },
        )
        .unwrap();
        assert_eq!(Some(&DELIMITER), page_cmd.last());
        let parsed: serde_json::Value =
            serde_json::from_slice(&page_cmd[..page_cmd.len() - 1]).unwrap();
        assert_eq!(
            serde_json::json!({
                "id": 2,
                "method": "Target.resume",
                "params": {"targetId": "t-1"},
                "pageProxyId": "page-1"
            }),
            parsed
        );

        let inner = encode_inner_command(CallId::new(3), "Page.enable", &page::Enable {}).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&inner).unwrap();
        assert_eq!(
            serde_json::json!({"id": 3, "method": "Page.enable", "params": {}}),
            parsed
        );
    }

    #[test]
    fn negative_ids_parameterless_events_error_replies_and_unrecognized_events_are_handled() {
        assert_eq!(
            Err(Malformed::InvalidCallId(-1)),
            Incoming::parse(br#"{"id":-1,"result":{}}"#)
        );
        assert_eq!(
            Err(Malformed::InvalidCallId(-9999)),
            InnerIncoming::parse(br#"{"id":-9999,"result":{}}"#)
        );
        assert_eq!(
            Ok(InnerIncoming::Event {
                event: Event::Dom(dom::Event::DocumentUpdated(Box::new(
                    dom::DocumentUpdatedEvent {}
                ))),
            }),
            InnerIncoming::parse(br#"{"method":"DOM.documentUpdated"}"#)
        );
        assert_eq!(
            Ok(Incoming::Event {
                page_proxy_id: None,
                event: Event::Dom(dom::Event::DocumentUpdated(Box::new(
                    dom::DocumentUpdatedEvent {}
                ))),
            }),
            Incoming::parse(br#"{"method":"DOM.documentUpdated"}"#)
        );
        assert_eq!(
            Ok(Incoming::Reply {
                page_proxy_id: Some(PageProxyId("p1".to_owned())),
                id: CallId::FIRST,
                outcome: Err(ReplyError {
                    code: -32601,
                    message: "not found".to_owned(),
                }),
            }),
            Incoming::parse(
                br#"{"id":1,"pageProxyId":"p1","error":{"code":-32601,"message":"not found"}}"#
            )
        );
        assert_eq!(
            Ok(InnerIncoming::Event {
                event: Event::Unrecognized(Unrecognized {
                    method: "Page.futureThing".to_owned(),
                    detail: None,
                }),
            }),
            InnerIncoming::parse(br#"{"method":"Page.futureThing","params":{}}"#)
        );
        assert_eq!(
            Err(Malformed::NeitherReplyNorEvent),
            Incoming::parse(br#"{"result":{}}"#)
        );
    }
}
