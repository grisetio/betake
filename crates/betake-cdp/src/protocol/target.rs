use serde::{Deserialize, Serialize};

use crate::command::{BrowserScope, command};
use crate::event::events;
use crate::protocol::Empty;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TargetId(String);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetType {
    Page,
    BackgroundPage,
    ServiceWorker,
    SharedWorker,
    Worker,
    Iframe,
    Browser,
    Webview,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetInfo {
    pub target_id: TargetId,
    #[serde(rename = "type")]
    pub kind: TargetType,
    pub title: String,
    pub url: String,
    pub attached: bool,
    pub opener_id: Option<TargetId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CreateTarget {
    pub url: String,
}

impl CreateTarget {
    pub fn blank() -> Self {
        Self {
            url: "about:blank".to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedTarget {
    pub target_id: TargetId,
}

command!(CreateTarget => "Target.createTarget", BrowserScope, CreatedTarget);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachToTarget {
    target_id: TargetId,
    flatten: bool,
}

impl AttachToTarget {
    pub fn new(target_id: TargetId) -> Self {
        Self {
            target_id,
            flatten: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attached {
    pub session_id: SessionId,
}

command!(AttachToTarget => "Target.attachToTarget", BrowserScope, Attached);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloseTarget {
    pub target_id: TargetId,
}

command!(CloseTarget => "Target.closeTarget", BrowserScope, Empty);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SetDiscoverTargets {
    pub discover: bool,
}

command!(SetDiscoverTargets => "Target.setDiscoverTargets", BrowserScope, Empty);

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetCreated {
    pub target_info: TargetInfo,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetInfoChanged {
    pub target_info: TargetInfo,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetDestroyed {
    pub target_id: TargetId,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetCrashed {
    pub target_id: TargetId,
    pub status: String,
    pub error_code: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachedToTarget {
    pub session_id: SessionId,
    pub target_info: TargetInfo,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetachedFromTarget {
    pub session_id: SessionId,
}

events! {
    "Target.targetCreated" => TargetCreated,
    "Target.targetInfoChanged" => TargetInfoChanged,
    "Target.targetDestroyed" => TargetDestroyed,
    "Target.targetCrashed" => TargetCrashed,
    "Target.attachedToTarget" => AttachedToTarget,
    "Target.detachedFromTarget" => DetachedFromTarget,
}
