use serde::{Deserialize, Serialize};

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

events! {
    "Network.requestWillBeSent" => RequestWillBeSent,
    "Network.responseReceived" => ResponseReceived,
    "Network.loadingFinished" => LoadingFinished,
    "Network.loadingFailed" => LoadingFailed,
}
