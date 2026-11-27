use serde::{Deserialize, Serialize};

use crate::command::{BrowserScope, PageScope, command};
use crate::event::events;
use crate::protocol::Empty;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TargetId(String);

impl TargetId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(String);

impl SessionId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BrowserContextId(String);

impl BrowserContextId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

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
    #[serde(default)]
    pub browser_context_id: Option<BrowserContextId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateBrowserContext {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dispose_on_detach: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedBrowserContext {
    pub browser_context_id: BrowserContextId,
}

command!(
    CreateBrowserContext => "Target.createBrowserContext",
    BrowserScope,
    CreatedBrowserContext
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisposeBrowserContext {
    pub browser_context_id: BrowserContextId,
}

command!(DisposeBrowserContext => "Target.disposeBrowserContext", BrowserScope, Empty);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTarget {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub browser_context_id: Option<BrowserContextId>,
}

impl CreateTarget {
    pub fn blank() -> Self {
        Self {
            url: "about:blank".to_owned(),
            browser_context_id: None,
        }
    }

    pub fn blank_in_context(browser_context_id: BrowserContextId) -> Self {
        Self {
            url: "about:blank".to_owned(),
            browser_context_id: Some(browser_context_id),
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
pub struct DetachFromTarget {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
}

command!(DetachFromTarget => "Target.detachFromTarget", BrowserScope, Empty);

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetFilterEntry {
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclude: Option<bool>,
}

impl TargetFilterEntry {
    pub fn include(kind: &str) -> Self {
        Self {
            kind: Some(kind.to_owned()),
            exclude: Some(false),
        }
    }

    pub fn exclude_all() -> Self {
        Self {
            kind: None,
            exclude: Some(true),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetAutoAttach {
    pub auto_attach: bool,
    pub wait_for_debugger_on_start: bool,
    pub flatten: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filter: Option<Vec<TargetFilterEntry>>,
}

command!(SetAutoAttach => "Target.setAutoAttach", BrowserScope, Empty);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct SetSessionAutoAttach(pub SetAutoAttach);

command!(SetSessionAutoAttach => "Target.setAutoAttach", PageScope, Empty);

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
    #[serde(default)]
    pub waiting_for_debugger: bool,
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
