use base64::Engine as _;
use serde::{Deserialize, Deserializer, Serialize};

use crate::command::{PageScope, command};
use crate::event::events;
use crate::protocol::Empty;
use crate::protocol::dom::BackendNodeId;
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandleJavaScriptDialog {
    pub accept: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_text: Option<String>,
}

command!(
    HandleJavaScriptDialog => "Page.handleJavaScriptDialog",
    PageScope,
    Empty
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SetInterceptFileChooserDialog {
    pub enabled: bool,
}

command!(
    SetInterceptFileChooserDialog => "Page.setInterceptFileChooserDialog",
    PageScope,
    Empty
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartScreencast {
    pub format: ImageFormat,
    pub quality: u8,
    pub every_nth_frame: u32,
}

command!(StartScreencast => "Page.startScreencast", PageScope, Empty);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct StopScreencast {}

command!(StopScreencast => "Page.stopScreencast", PageScope, Empty);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ScreencastSession(i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreencastFrameAck {
    pub session_id: ScreencastSession,
}

command!(ScreencastFrameAck => "Page.screencastFrameAck", PageScope, Empty);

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
pub struct FrameRequestedNavigation {
    pub frame_id: FrameId,
    pub url: String,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DialogType {
    Alert,
    Confirm,
    Prompt,
    Beforeunload,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JavascriptDialogOpening {
    pub url: String,
    pub message: String,
    #[serde(rename = "type")]
    pub kind: DialogType,
    #[serde(default)]
    pub default_prompt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JavascriptDialogClosed {
    pub result: bool,
    #[serde(default)]
    pub user_input: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChooserOpened {
    pub frame_id: FrameId,
    #[serde(default)]
    pub backend_node_id: Option<BackendNodeId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreencastFrameMetadata {
    pub device_width: f64,
    pub device_height: f64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreencastFrame {
    #[serde(deserialize_with = "base64_bytes")]
    pub data: Vec<u8>,
    pub metadata: ScreencastFrameMetadata,
    pub session_id: ScreencastSession,
}

events! {
    "Page.frameNavigated" => FrameNavigated,
    "Page.frameRequestedNavigation" => FrameRequestedNavigation,
    "Page.navigatedWithinDocument" => NavigatedWithinDocument,
    "Page.frameStoppedLoading" => FrameStoppedLoading,
    "Page.lifecycleEvent" => LifecycleEvent,
    "Page.domContentEventFired" => DomContentEventFired,
    "Page.loadEventFired" => LoadEventFired,
    "Page.javascriptDialogOpening" => JavascriptDialogOpening,
    "Page.javascriptDialogClosed" => JavascriptDialogClosed,
    "Page.fileChooserOpened" => FileChooserOpened,
    "Page.screencastFrame" => ScreencastFrame,
}

#[cfg(test)]
mod tests {
    use super::{
        CaptureScreenshot, CreateIsolatedWorld, DialogType, Event, FrameId,
        FrameRequestedNavigation, ImageFormat, JavascriptDialogOpening, LayoutMetrics,
        NavigationHistory, ScreencastFrame, Viewport,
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
    fn a_requested_navigation_names_its_frame_and_url() {
        let Some(Ok(Event::FrameRequestedNavigation(requested))) = Event::decode(
            "Page.frameRequestedNavigation",
            serde_json::json!({"frameId": "F1", "reason": "anchorClick", "url": "http://lab/report", "disposition": "currentTab"}),
        ) else {
            panic!("the requested navigation did not decode");
        };
        assert_eq!(
            FrameRequestedNavigation {
                frame_id: FrameId::new("F1"),
                url: "http://lab/report".to_owned(),
            },
            requested
        );
    }

    #[test]
    fn a_prompt_names_its_default_and_an_alert_may_leave_it_out() {
        let Some(Ok(Event::JavascriptDialogOpening(prompt))) = Event::decode(
            "Page.javascriptDialogOpening",
            serde_json::json!({"url": "http://lab/", "message": "Name?", "type": "prompt", "hasBrowserHandler": false, "defaultPrompt": "Ada"}),
        ) else {
            panic!("the prompt did not decode");
        };
        assert_eq!(
            JavascriptDialogOpening {
                url: "http://lab/".to_owned(),
                message: "Name?".to_owned(),
                kind: DialogType::Prompt,
                default_prompt: Some("Ada".to_owned()),
            },
            prompt
        );
        let Some(Ok(Event::JavascriptDialogOpening(alert))) = Event::decode(
            "Page.javascriptDialogOpening",
            serde_json::json!({"url": "http://lab/", "message": "Hi", "type": "alert", "hasBrowserHandler": false}),
        ) else {
            panic!("the alert did not decode");
        };
        assert_eq!(None, alert.default_prompt);
    }

    #[test]
    fn a_screencast_frame_carries_its_picture_its_size_and_the_session_to_acknowledge() {
        let Some(Ok(Event::ScreencastFrame(frame))) = Event::decode(
            "Page.screencastFrame",
            serde_json::json!({
                "data": "/9j/2Q==",
                "metadata": {"offsetTop": 0, "pageScaleFactor": 1, "deviceWidth": 800, "deviceHeight": 600, "scrollOffsetX": 0, "scrollOffsetY": 0},
                "sessionId": 4,
            }),
        ) else {
            panic!("the frame did not decode");
        };
        let ScreencastFrame {
            data,
            metadata,
            session_id,
        } = frame;
        assert_eq!(vec![0xff, 0xd8, 0xff, 0xd9], data);
        assert_eq!(
            (800.0, 600.0),
            (metadata.device_width, metadata.device_height)
        );
        assert_eq!(
            serde_json::json!(4),
            serde_json::to_value(session_id).unwrap()
        );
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
