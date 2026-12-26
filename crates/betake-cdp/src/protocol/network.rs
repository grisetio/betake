use std::collections::HashMap;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::command::{PageScope, command};
use crate::event::events;
use crate::protocol::Empty;
use crate::protocol::page::FrameId;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RequestId(String);

impl RequestId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LoaderId(String);

impl LoaderId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum ResourceType {
    Document,
    Stylesheet,
    Image,
    Media,
    Font,
    Script,
    TextTrack,
    #[serde(rename = "XHR")]
    Xhr,
    Fetch,
    Prefetch,
    EventSource,
    WebSocket,
    Manifest,
    Ping,
    Preflight,
    #[serde(other)]
    Other,
}

const TEXT_OPCODE: f64 = 1.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct Enable {}

command!(Enable => "Network.enable", PageScope, Empty);

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Request {
    pub url: String,
    pub method: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Response {
    pub url: String,
    pub status: u16,
    pub mime_type: String,
    #[serde(default)]
    pub headers: HashMap<String, Value>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .and_then(|(_, value)| value.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestWillBeSent {
    pub request_id: RequestId,
    pub loader_id: LoaderId,
    pub request: Request,
    #[serde(rename = "type")]
    pub kind: Option<ResourceType>,
    #[serde(default)]
    pub frame_id: Option<FrameId>,
    pub timestamp: f64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseReceived {
    pub request_id: RequestId,
    #[serde(default)]
    pub loader_id: Option<LoaderId>,
    #[serde(rename = "type")]
    pub kind: ResourceType,
    pub response: Response,
    #[serde(default)]
    pub frame_id: Option<FrameId>,
    pub timestamp: f64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadingFinished {
    pub request_id: RequestId,
    pub encoded_data_length: f64,
    pub timestamp: f64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadingFailed {
    pub request_id: RequestId,
    #[serde(rename = "type")]
    pub kind: ResourceType,
    pub error_text: String,
    pub canceled: Option<bool>,
    pub timestamp: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestServedFromCache {
    pub request_id: RequestId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetResponseBody {
    pub request_id: RequestId,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseBody {
    pub body: String,
    pub base64_encoded: bool,
}

impl ResponseBody {
    pub fn bytes(self) -> Option<Vec<u8>> {
        if self.base64_encoded {
            base64::engine::general_purpose::STANDARD
                .decode(self.body)
                .ok()
        } else {
            Some(self.body.into_bytes())
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketCreated {
    pub request_id: RequestId,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketFrame {
    pub opcode: f64,
    pub payload_data: String,
}

impl WebSocketFrame {
    pub fn size(&self) -> usize {
        if self.opcode == TEXT_OPCODE {
            return self.payload_data.len();
        }
        let digits = self.payload_data.trim_end_matches('=');
        digits.len() * 3 / 4
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketFrameReceived {
    pub request_id: RequestId,
    pub response: WebSocketFrame,
}

command!(GetResponseBody => "Network.getResponseBody", PageScope, ResponseBody);

events! {
    "Network.requestWillBeSent" => RequestWillBeSent,
    "Network.responseReceived" => ResponseReceived,
    "Network.loadingFinished" => LoadingFinished,
    "Network.loadingFailed" => LoadingFailed,
    "Network.requestServedFromCache" => RequestServedFromCache,
    "Network.webSocketCreated" => WebSocketCreated,
    "Network.webSocketFrameReceived" => WebSocketFrameReceived,
}

#[cfg(test)]
mod tests {
    use super::{Event, RequestServedFromCache, Response, ResponseBody};

    #[test]
    fn a_web_socket_frame_counts_the_bytes_it_carried() {
        for (opcode, payload, size) in [
            (1, "h\u{e9}", 3),
            (2, "AAE=", 2),
            (2, "AAEC", 3),
            (2, "", 0),
        ] {
            let Some(Ok(Event::WebSocketFrameReceived(received))) = Event::decode(
                "Network.webSocketFrameReceived",
                serde_json::json!({
                    "requestId": "S1",
                    "timestamp": 1.0,
                    "response": {"opcode": opcode, "mask": false, "payloadData": payload},
                }),
            ) else {
                panic!("the frame did not decode");
            };
            assert_eq!(size, received.response.size(), "{opcode} {payload}");
        }
    }

    #[test]
    fn a_request_served_from_cache_names_its_request() {
        let Some(Ok(Event::RequestServedFromCache(served))) = Event::decode(
            "Network.requestServedFromCache",
            serde_json::json!({"requestId": "R1"}),
        ) else {
            panic!("the cached request did not decode");
        };
        assert_eq!(
            RequestServedFromCache {
                request_id: serde_json::from_value(serde_json::json!("R1")).unwrap(),
            },
            served
        );
    }

    #[test]
    fn a_response_header_is_found_whatever_its_case_and_a_non_text_value_is_ignored() {
        let response: Response = serde_json::from_value(serde_json::json!({
            "url": "http://lab/file.json",
            "status": 200,
            "mimeType": "application/json",
            "headers": {"content-length": "12", "X-Odd": 3},
        }))
        .unwrap();
        assert_eq!(Some("12"), response.header("Content-Length"));
        assert_eq!(None, response.header("x-odd"));
        assert_eq!(None, response.header("content-encoding"));
    }

    #[test]
    fn a_response_body_reads_as_bytes_whether_or_not_it_was_sent_encoded() {
        let plain = ResponseBody {
            body: "{}".to_owned(),
            base64_encoded: false,
        };
        let encoded = ResponseBody {
            body: "AAE=".to_owned(),
            base64_encoded: true,
        };
        let broken = ResponseBody {
            body: "%%".to_owned(),
            base64_encoded: true,
        };
        assert_eq!(Some(b"{}".to_vec()), plain.bytes());
        assert_eq!(Some(vec![0, 1]), encoded.bytes());
        assert_eq!(None, broken.bytes());
    }
}
