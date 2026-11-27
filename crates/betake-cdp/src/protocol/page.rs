use base64::Engine as _;
use serde::{Deserialize, Deserializer, Serialize};

use crate::command::{PageScope, command};
use crate::event::events;
use crate::protocol::Empty;
use crate::protocol::network::LoaderId;
use crate::protocol::runtime::ExecutionContextId;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FrameId(String);

impl FrameId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct Enable {}

command!(Enable => "Page.enable", PageScope, Empty);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SetLifecycleEventsEnabled {
    pub enabled: bool,
}

command!(
    SetLifecycleEventsEnabled => "Page.setLifecycleEventsEnabled",
    PageScope,
    Empty
);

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reload {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ignore_cache: Option<bool>,
}

command!(Reload => "Page.reload", PageScope, Empty);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct StopLoading {}

command!(StopLoading => "Page.stopLoading", PageScope, Empty);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct GetNavigationHistory {}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavigationEntry {
    pub id: i64,
    pub url: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavigationHistory {
    pub current_index: i64,
    pub entries: Vec<NavigationEntry>,
}

impl NavigationHistory {
    pub fn entry_at(&self, offset: i64) -> Option<&NavigationEntry> {
        let index = usize::try_from(self.current_index.checked_add(offset)?).ok()?;
        self.entries.get(index)
    }

    pub fn current_entry(&self) -> Option<&NavigationEntry> {
        self.entry_at(0)
    }
}

command!(
    GetNavigationHistory => "Page.getNavigationHistory",
    PageScope,
    NavigationHistory
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NavigateToHistoryEntry {
    pub entry_id: i64,
}

command!(
    NavigateToHistoryEntry => "Page.navigateToHistoryEntry",
    PageScope,
    Empty
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct GetFrameTree {}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameTree {
    pub frame: Frame,
    #[serde(default)]
    pub child_frames: Vec<FrameTree>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameTreeResult {
    pub frame_tree: FrameTree,
}

command!(GetFrameTree => "Page.getFrameTree", PageScope, FrameTreeResult);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateIsolatedWorld {
    pub frame_id: FrameId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub world_name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IsolatedWorld {
    pub execution_context_id: ExecutionContextId,
}

command!(
    CreateIsolatedWorld => "Page.createIsolatedWorld",
    PageScope,
    IsolatedWorld
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageFormat {
    Png,
    Jpeg,
    Webp,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Viewport {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub scale: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureScreenshot {
    pub format: ImageFormat,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clip: Option<Viewport>,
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

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisualViewport {
    pub page_x: f64,
    pub page_y: f64,
    pub client_width: f64,
    pub client_height: f64,
    pub scale: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutMetrics {
    #[serde(default)]
    pub layout_viewport: Option<LayoutViewport>,
    pub css_layout_viewport: LayoutViewport,
    #[serde(default)]
    pub css_visual_viewport: Option<VisualViewport>,
}

command!(GetLayoutMetrics => "Page.getLayoutMetrics", PageScope, LayoutMetrics);

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Frame {
    pub id: FrameId,
    pub parent_id: Option<FrameId>,
    pub loader_id: LoaderId,
    pub url: String,
    #[serde(default)]
    pub url_fragment: Option<String>,
}

impl Frame {
    pub fn full_url(&self) -> String {
        match &self.url_fragment {
            Some(fragment) => format!("{}{fragment}", self.url),
            None => self.url.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum NavigationType {
    Navigation,
    BackForwardCacheRestore,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FrameNavigated {
    pub frame: Frame,
    #[serde(rename = "type", default)]
    pub kind: Option<NavigationType>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavigatedWithinDocument {
    pub frame_id: FrameId,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameStoppedLoading {
    pub frame_id: FrameId,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEvent {
    pub frame_id: FrameId,
    pub loader_id: LoaderId,
    pub name: String,
    pub timestamp: f64,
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
    "Page.navigatedWithinDocument" => NavigatedWithinDocument,
    "Page.frameStoppedLoading" => FrameStoppedLoading,
    "Page.lifecycleEvent" => LifecycleEvent,
    "Page.domContentEventFired" => DomContentEventFired,
    "Page.loadEventFired" => LoadEventFired,
}

#[cfg(test)]
mod tests {
    use super::{
        CaptureScreenshot, CreateIsolatedWorld, FrameId, ImageFormat, LayoutMetrics,
        NavigationHistory, Viewport,
    };

    #[test]
    fn a_clipped_screenshot_serializes_its_viewport_and_layout_metrics_read_visual_viewport() {
        let clipped = CaptureScreenshot {
            format: ImageFormat::Png,
            clip: Some(Viewport {
                x: 10.0,
                y: 20.0,
                width: 300.0,
                height: 200.0,
                scale: 2.0,
            }),
        };
        assert_eq!(
            serde_json::json!({
                "format": "png",
                "clip": {
                    "x": 10.0,
                    "y": 20.0,
                    "width": 300.0,
                    "height": 200.0,
                    "scale": 2.0,
                },
            }),
            serde_json::to_value(clipped).unwrap()
        );
        let unclipped = CaptureScreenshot {
            format: ImageFormat::Png,
            clip: None,
        };
        assert_eq!(
            serde_json::json!({"format": "png"}),
            serde_json::to_value(unclipped).unwrap()
        );
        let metrics: LayoutMetrics = serde_json::from_value(serde_json::json!({
            "layoutViewport": {"pageX": 0, "pageY": 1000, "clientWidth": 1600, "clientHeight": 1200},
            "cssLayoutViewport": {"pageX": 0, "pageY": 500, "clientWidth": 800, "clientHeight": 600},
            "cssVisualViewport": {"pageX": 1.5, "pageY": 500.5, "clientWidth": 800.0, "clientHeight": 600.0, "scale": 1.0},
        }))
        .unwrap();
        let layout = metrics.layout_viewport.unwrap();
        assert_eq!((layout.client_width, layout.client_height), (1600, 1200));
        let visual = metrics.css_visual_viewport.unwrap();
        assert_eq!((visual.page_x, visual.page_y), (1.5, 500.5));
    }

    #[test]
    fn an_isolated_world_is_requested_without_universal_access() {
        let request = CreateIsolatedWorld {
            frame_id: FrameId::new("F"),
            world_name: Some("betake".to_owned()),
        };
        assert_eq!(
            serde_json::json!({"frameId": "F", "worldName": "betake"}),
            serde_json::to_value(request).unwrap()
        );
    }

    #[test]
    fn a_history_without_a_current_entry_has_no_current_or_neighbouring_entry() {
        let history: NavigationHistory =
            serde_json::from_value(serde_json::json!({"currentIndex": -1, "entries": []})).unwrap();
        assert_eq!(None, history.current_entry());
        assert_eq!(None, history.entry_at(-1));
        assert_eq!(None, history.entry_at(1));
    }

    #[test]
    fn a_history_finds_the_entries_around_its_current_one() {
        let history: NavigationHistory = serde_json::from_value(serde_json::json!({
            "currentIndex": 1,
            "entries": [
                {"id": 7, "url": "http://a/", "title": "A"},
                {"id": 8, "url": "http://b/", "title": "B"},
            ],
        }))
        .unwrap();
        assert_eq!(Some(8), history.current_entry().map(|entry| entry.id));
        assert_eq!(Some(7), history.entry_at(-1).map(|entry| entry.id));
        assert_eq!(None, history.entry_at(1));
    }
}
