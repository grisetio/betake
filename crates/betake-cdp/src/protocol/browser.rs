use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::command::{BrowserScope, command};
use crate::event::events;
use crate::protocol::Empty;
use crate::protocol::page::FrameId;
use crate::protocol::target::{BrowserContextId, TargetId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct GetVersion {}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Version {
    pub protocol_version: String,
    pub product: String,
    pub revision: String,
    pub user_agent: String,
    pub js_version: String,
}

command!(GetVersion => "Browser.getVersion", BrowserScope, Version);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct Close {}

command!(Close => "Browser.close", BrowserScope, Empty);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct Crash {}

command!(Crash => "Browser.crash", BrowserScope, Empty);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WindowId(i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WindowState {
    Normal,
    Minimized,
    Maximized,
    Fullscreen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bounds {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_state: Option<WindowState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetWindowForTarget {
    pub target_id: TargetId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowForTarget {
    pub window_id: WindowId,
    pub bounds: Bounds,
}

command!(
    GetWindowForTarget => "Browser.getWindowForTarget",
    BrowserScope,
    WindowForTarget
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetWindowBounds {
    pub window_id: WindowId,
    pub bounds: Bounds,
}

command!(SetWindowBounds => "Browser.setWindowBounds", BrowserScope, Empty);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DownloadBehavior {
    Deny,
    AllowAndName,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetDownloadBehavior {
    pub behavior: DownloadBehavior,
    pub browser_context_id: BrowserContextId,
    pub download_path: PathBuf,
    pub events_enabled: bool,
}

command!(
    SetDownloadBehavior => "Browser.setDownloadBehavior",
    BrowserScope,
    Empty
);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DownloadGuid(String);

impl DownloadGuid {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelDownload {
    pub guid: DownloadGuid,
    pub browser_context_id: BrowserContextId,
}

command!(CancelDownload => "Browser.cancelDownload", BrowserScope, Empty);

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadWillBegin {
    pub frame_id: FrameId,
    pub guid: DownloadGuid,
    pub url: String,
    pub suggested_filename: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DownloadState {
    InProgress,
    Completed,
    Canceled,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgress {
    pub guid: DownloadGuid,
    pub received_bytes: f64,
    #[serde(default)]
    pub total_bytes: f64,
    pub state: DownloadState,
}

events! {
    "Browser.downloadWillBegin" => DownloadWillBegin,
    "Browser.downloadProgress" => DownloadProgress,
}

#[cfg(test)]
mod tests {
    use super::{
        Bounds, DownloadBehavior, DownloadState, Event, SetDownloadBehavior, SetWindowBounds,
        WindowState,
    };

    #[test]
    fn a_download_reports_its_frame_and_name_then_its_progress() {
        let Some(Ok(Event::DownloadWillBegin(began))) = Event::decode(
            "Browser.downloadWillBegin",
            serde_json::json!({"frameId": "F1", "guid": "g-1", "url": "http://lab/a.zip", "suggestedFilename": "a.zip"}),
        ) else {
            panic!("the start did not decode");
        };
        assert_eq!(
            ("F1", "g-1", "a.zip"),
            (
                began.frame_id.as_str(),
                began.guid.as_str(),
                began.suggested_filename.as_str()
            )
        );
        let Some(Ok(Event::DownloadProgress(progress))) = Event::decode(
            "Browser.downloadProgress",
            serde_json::json!({"guid": "g-1", "totalBytes": 4, "receivedBytes": 4, "state": "completed", "filePath": "/x/g-1"}),
        ) else {
            panic!("the progress did not decode");
        };
        assert_eq!(
            (4.0, 4.0, DownloadState::Completed),
            (
                progress.received_bytes,
                progress.total_bytes,
                progress.state
            )
        );
        let Some(Ok(Event::DownloadProgress(untotalled))) = Event::decode(
            "Browser.downloadProgress",
            serde_json::json!({"guid": "g-1", "receivedBytes": 0, "state": "inProgress"}),
        ) else {
            panic!("a progress without its total did not decode");
        };
        assert_eq!(0.0, untotalled.total_bytes);
    }

    #[test]
    fn downloads_are_named_by_the_browser_into_a_given_folder_with_events() {
        let request = SetDownloadBehavior {
            behavior: DownloadBehavior::AllowAndName,
            browser_context_id: serde_json::from_value(serde_json::json!("C1")).unwrap(),
            download_path: "/scratch/downloads".into(),
            events_enabled: true,
        };
        assert_eq!(
            serde_json::json!({
                "behavior": "allowAndName",
                "browserContextId": "C1",
                "downloadPath": "/scratch/downloads",
                "eventsEnabled": true,
            }),
            serde_json::to_value(request).unwrap()
        );
    }

    #[test]
    fn a_window_is_resized_by_its_sides_alone_and_restored_by_its_state() {
        let window_id = serde_json::from_value(serde_json::json!(3)).unwrap();
        let resize = SetWindowBounds {
            window_id,
            bounds: Bounds {
                width: Some(800),
                height: Some(600),
                ..Bounds::default()
            },
        };
        let restore = SetWindowBounds {
            window_id,
            bounds: Bounds {
                window_state: Some(WindowState::Normal),
                ..Bounds::default()
            },
        };
        assert_eq!(
            serde_json::json!({"windowId": 3, "bounds": {"width": 800, "height": 600}}),
            serde_json::to_value(resize).unwrap()
        );
        assert_eq!(
            serde_json::json!({"windowId": 3, "bounds": {"windowState": "normal"}}),
            serde_json::to_value(restore).unwrap()
        );
    }
}
