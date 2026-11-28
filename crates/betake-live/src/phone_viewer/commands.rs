use betake_cdp::protocol::Empty;
use betake_cdp::protocol::runtime::EvaluationResult;
use betake_cdp::protocol::target::{BrowserContextId, CreatedBrowserContext};
use betake_cdp::{BrowserScope, Command, PageScope};
use serde::Serialize;

macro_rules! command {
    ($command:ty => $method:literal, $scope:ty, $returns:ty) => {
        impl Command for $command {
            const METHOD: &'static str = $method;
            type Scope = $scope;
            type Returns = $returns;
        }
    };
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateProxiedContext {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy_server: Option<String>,
}

command!(
    CreateProxiedContext => "Target.createBrowserContext",
    BrowserScope,
    CreatedBrowserContext
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrantPermissions {
    pub permissions: Vec<&'static str>,
    pub browser_context_id: BrowserContextId,
}

command!(GrantPermissions => "Browser.grantPermissions", BrowserScope, Empty);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Evaluate {
    pub expression: String,
    pub return_by_value: bool,
    pub await_promise: bool,
    pub user_gesture: bool,
}

command!(Evaluate => "Runtime.evaluate", PageScope, EvaluationResult);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum OrientationType {
    PortraitPrimary,
    LandscapePrimary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ScreenOrientation {
    #[serde(rename = "type")]
    pub kind: OrientationType,
    pub angle: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetDeviceMetricsOverride {
    pub width: u32,
    pub height: u32,
    pub device_scale_factor: f64,
    pub mobile: bool,
    pub screen_width: u32,
    pub screen_height: u32,
    pub screen_orientation: ScreenOrientation,
}

command!(
    SetDeviceMetricsOverride => "Emulation.setDeviceMetricsOverride",
    PageScope,
    Empty
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SetTouchEmulationEnabled {
    pub enabled: bool,
}

command!(
    SetTouchEmulationEnabled => "Emulation.setTouchEmulationEnabled",
    PageScope,
    Empty
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SetFocusEmulationEnabled {
    pub enabled: bool,
}

command!(
    SetFocusEmulationEnabled => "Emulation.setFocusEmulationEnabled",
    PageScope,
    Empty
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserAgentMetadata {
    pub platform: &'static str,
    pub platform_version: &'static str,
    pub architecture: &'static str,
    pub model: &'static str,
    pub mobile: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetUserAgentOverride {
    pub user_agent: &'static str,
    pub user_agent_metadata: UserAgentMetadata,
}

command!(
    SetUserAgentOverride => "Emulation.setUserAgentOverride",
    PageScope,
    Empty
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct MediaFeature {
    pub name: &'static str,
    pub value: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SetEmulatedMedia {
    pub media: &'static str,
    pub features: Vec<MediaFeature>,
}

command!(SetEmulatedMedia => "Emulation.setEmulatedMedia", PageScope, Empty);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SetIgnoreCertificateErrors {
    pub ignore: bool,
}

command!(
    SetIgnoreCertificateErrors => "Security.setIgnoreCertificateErrors",
    PageScope,
    Empty
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AddScriptToEvaluateOnNewDocument {
    pub source: String,
}

command!(
    AddScriptToEvaluateOnNewDocument => "Page.addScriptToEvaluateOnNewDocument",
    PageScope,
    Empty
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum TouchType {
    #[serde(rename = "touchStart")]
    Start,
    #[serde(rename = "touchMove")]
    Move,
    #[serde(rename = "touchEnd")]
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct TouchPoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchTouchEvent {
    #[serde(rename = "type")]
    pub kind: TouchType,
    pub touch_points: Vec<TouchPoint>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<f64>,
}

command!(DispatchTouchEvent => "Input.dispatchTouchEvent", PageScope, Empty);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImeSetComposition {
    pub text: String,
    pub selection_start: usize,
    pub selection_end: usize,
}

command!(ImeSetComposition => "Input.imeSetComposition", PageScope, Empty);
