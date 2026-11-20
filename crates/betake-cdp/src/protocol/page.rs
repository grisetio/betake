use base64::Engine as _;
use serde::{Deserialize, Deserializer, Serialize};

use crate::command::{PageScope, command};
use crate::event::events;
use crate::protocol::Empty;
use crate::protocol::network::LoaderId;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FrameId(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct Enable {}

command!(Enable => "Page.enable", PageScope, Empty);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Navigate {
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Navigated {
    pub frame_id: FrameId,
    pub loader_id: Option<LoaderId>,
    pub error_text: Option<String>,
}

command!(Navigate => "Page.navigate", PageScope, Navigated);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageFormat {
    Png,
    Jpeg,
    Webp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CaptureScreenshot {
    pub format: ImageFormat,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Screenshot {
    #[serde(deserialize_with = "base64_bytes")]
    pub data: Vec<u8>,
}

fn base64_bytes<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
    let text = String::deserialize(deserializer)?;
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(serde::de::Error::custom)
}

command!(CaptureScreenshot => "Page.captureScreenshot", PageScope, Screenshot);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct GetLayoutMetrics {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutViewport {
    pub page_x: i64,
    pub page_y: i64,
    pub client_width: u32,
    pub client_height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutMetrics {
    pub css_layout_viewport: LayoutViewport,
}

command!(GetLayoutMetrics => "Page.getLayoutMetrics", PageScope, LayoutMetrics);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct Crash {}

command!(Crash => "Page.crash", PageScope, Empty);

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Frame {
    pub id: FrameId,
    pub parent_id: Option<FrameId>,
    pub loader_id: LoaderId,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FrameNavigated {
    pub frame: Frame,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct DomContentEventFired {
    pub timestamp: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct LoadEventFired {
    pub timestamp: f64,
}

events! {
    "Page.frameNavigated" => FrameNavigated,
    "Page.domContentEventFired" => DomContentEventFired,
    "Page.loadEventFired" => LoadEventFired,
}
