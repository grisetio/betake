use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use betake_adapter_protocol::Bytes;
use betake_adapter_protocol::types::{
    Capability, Cookie, Dialog, DownloadWait, Frame, HistoryDirection, JsonResponse,
    LaunchConfiguration, LaunchFailed, LoadState, MediaBody, NavigationFailureReason,
    PasskeyCredential, ShownDocument, ShownFile, UploadFile, WindowRoom, WindowSize,
};
use serde_json::Value;

use crate::mirror::Mirror;

pub const MOD_ALT: u32 = 1;
pub const MOD_CTRL: u32 = 2;
pub const MOD_META: u32 = 4;
pub const MOD_SHIFT: u32 = 8;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenshotClip {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub scale: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    None,
    Left,
    Middle,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MouseEvent {
    Move {
        x: f64,
        y: f64,
        buttons: u32,
        modifiers: u32,
    },
    Press {
        x: f64,
        y: f64,
        button: MouseButton,
        buttons: u32,
        click_count: i64,
        modifiers: u32,
    },
    Release {
        x: f64,
        y: f64,
        button: MouseButton,
        buttons: u32,
        click_count: i64,
        modifiers: u32,
    },
    Wheel {
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
        modifiers: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEventKind {
    Down,
    RawDown,
    Up,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyEvent {
    pub kind: KeyEventKind,
    pub key: String,
    pub code: String,
    pub key_code: u16,
    pub location: u8,
    pub modifiers: u32,
    pub text: Option<String>,
    pub unmodified_text: Option<String>,
    pub commands: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PageKey(u64);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FrameKey(Arc<str>);

impl FrameKey {
    pub fn new(key: &str) -> Self {
        Self(Arc::from(key))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameInfo {
    pub frame: FrameKey,
    pub parent: Option<FrameKey>,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Evaluation {
    pub function: String,
    pub argument: Value,
    pub owners: Vec<FrameKey>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DialogKey(pub u64);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PasskeyHandle(Arc<str>);

impl PasskeyHandle {
    pub fn new(key: &str) -> Self {
        Self(Arc::from(key))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

const NO_PASSKEYS: &str = "this engine has no virtual authenticator";
const NO_COOKIES: &str = "this engine does not read cookies";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DownloadKey(Arc<str>);

impl DownloadKey {
    pub fn new(key: &str) -> Self {
        Self(Arc::from(key))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadEnd {
    Completed,
    Failed,
    TooLarge,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CapturedJson {
    pub responses: Vec<JsonResponse>,
    pub loading: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MediaExpectation(pub u64);

#[derive(Debug, Clone, PartialEq)]
pub enum MediaArrival {
    Body(MediaBody),
    Revalidated,
    MemoryCached,
    Unloaded,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Chosen {
    pub reply: Value,
    pub answered: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Failure {
    #[error("the page or frame is gone")]
    Gone,
    #[error("the browser is not running")]
    Stopped,
    #[error("the browser failed the request: {0}")]
    Engine(String),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EvaluateFailure {
    #[error("the function threw: {0}")]
    Thrown(String),
    #[error(transparent)]
    Failure(#[from] Failure),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NavigateFailure {
    #[error("the navigation was refused: {0}")]
    Refused(NavigationFailureReason),
    #[error(transparent)]
    Failure(#[from] Failure),
}

#[derive(Debug, Clone, PartialEq)]
pub enum BackendEvent {
    PageOpened {
        page: PageKey,
        opener: Option<PageKey>,
        url: String,
        title: String,
    },
    PageClosed {
        page: PageKey,
    },
    Navigated {
        page: PageKey,
        url: String,
    },
    DocumentChanged {
        page: PageKey,
    },
    Titled {
        page: PageKey,
        title: String,
    },
    Loaded {
        page: PageKey,
        url: String,
        status: Option<i64>,
    },
    RequestStarted {
        page: PageKey,
        request: String,
    },
    RequestEnded {
        page: PageKey,
        request: String,
    },
    DialogOpened {
        page: PageKey,
        key: DialogKey,
        dialog: Dialog,
    },
    DialogClosed {
        page: PageKey,
        key: DialogKey,
    },
    FileChooserOpened {
        page: PageKey,
    },
    DownloadStarted {
        page: PageKey,
        download: DownloadKey,
        suggested: String,
        declared: Option<String>,
    },
    DownloadEnded {
        download: DownloadKey,
        end: DownloadEnd,
    },
    Frame {
        page: PageKey,
        frame: Frame,
    },
    Stopped,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct PageKeys(Arc<AtomicU64>);

impl PageKeys {
    pub(crate) fn next(&self) -> PageKey {
        PageKey(self.0.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Debug, Clone)]
pub struct EventSink {
    mirror: Arc<Mirror>,
}

impl EventSink {
    pub(crate) fn new(mirror: Arc<Mirror>) -> Self {
        Self { mirror }
    }

    pub fn new_page(&self) -> PageKey {
        self.mirror.pages.next()
    }

    pub fn send(&self, event: BackendEvent) {
        self.mirror.apply(event);
    }
}

pub trait Backend: Send + Sync + 'static {
    const ENGINE: &'static str;
    const CAPABILITIES: &'static [Capability];

    fn version(&self) -> String;

    fn start(
        &self,
        events: EventSink,
    ) -> impl Future<Output = Result<LaunchConfiguration, LaunchFailed>> + Send;

    fn stop(&self) -> impl Future<Output = ()> + Send;

    fn round_trip(&self) -> impl Future<Output = Result<(), Failure>> + Send;

    fn open_page(&self, page: PageKey) -> impl Future<Output = Result<(), Failure>> + Send;

    fn close_page(&self, page: PageKey) -> impl Future<Output = Result<(), Failure>> + Send;

    fn navigate(
        &self,
        page: PageKey,
        url: &str,
        wait_until: LoadState,
    ) -> impl Future<Output = Result<(), NavigateFailure>> + Send;

    fn reload(
        &self,
        page: PageKey,
        wait_until: LoadState,
    ) -> impl Future<Output = Result<(), NavigateFailure>> + Send;

    fn traverse_history(
        &self,
        page: PageKey,
        direction: HistoryDirection,
        wait_until: LoadState,
    ) -> impl Future<Output = Result<(), NavigateFailure>> + Send;

    fn frames(&self, page: PageKey)
    -> impl Future<Output = Result<Vec<FrameInfo>, Failure>> + Send;

    fn evaluate(
        &self,
        page: PageKey,
        frame: &FrameKey,
        evaluation: Evaluation,
    ) -> impl Future<Output = Result<Value, EvaluateFailure>> + Send;

    fn shown_document(
        &self,
        page: PageKey,
    ) -> impl Future<Output = Result<ShownDocument, Failure>> + Send;

    fn shown_file(
        &self,
        page: PageKey,
    ) -> impl Future<Output = Result<Option<ShownFile>, Failure>> + Send;

    fn answer_dialog(
        &self,
        page: PageKey,
        key: DialogKey,
        accept: bool,
        text: Option<String>,
    ) -> impl Future<Output = Result<(), Failure>> + Send;

    fn start_frames(&self, page: PageKey) -> impl Future<Output = Result<(), Failure>> + Send;

    fn stop_frames(&self, page: PageKey) -> impl Future<Output = Result<(), Failure>> + Send;

    fn window_room(
        &self,
        page: PageKey,
    ) -> impl Future<Output = Result<Option<WindowRoom>, Failure>> + Send;

    fn size_window(
        &self,
        page: PageKey,
        size: Option<WindowSize>,
    ) -> impl Future<Output = Result<(), Failure>> + Send;

    fn capture_screenshot(
        &self,
        page: PageKey,
        clip: ScreenshotClip,
    ) -> impl Future<Output = Result<Bytes, Failure>> + Send;

    fn dispatch_mouse(
        &self,
        page: PageKey,
        events: Vec<MouseEvent>,
    ) -> impl Future<Output = Result<(), Failure>> + Send;

    fn dispatch_key(
        &self,
        page: PageKey,
        event: KeyEvent,
    ) -> impl Future<Output = Result<(), Failure>> + Send;

    fn insert_text(
        &self,
        page: PageKey,
        text: &str,
    ) -> impl Future<Output = Result<(), Failure>> + Send;

    fn laid_out_segments(
        &self,
        _page: PageKey,
        _frame: &FrameKey,
        _document: &str,
        _handle: &str,
    ) -> impl Future<Output = Result<Option<Vec<String>>, Failure>> + Send {
        std::future::ready(Ok(None))
    }

    fn upload(
        &self,
        page: PageKey,
        frame: &FrameKey,
        click: Evaluation,
        file: UploadFile,
    ) -> impl Future<Output = Result<Chosen, EvaluateFailure>> + Send;

    fn await_download(
        &self,
        page: PageKey,
        since: Duration,
        wait: Duration,
    ) -> impl Future<Output = Result<DownloadWait, Failure>> + Send;

    fn read_download(
        &self,
        download: &DownloadKey,
    ) -> impl Future<Output = Result<Option<Bytes>, Failure>> + Send;

    fn discard_download(&self, download: &DownloadKey) -> impl Future<Output = ()> + Send;

    fn json_responses(
        &self,
        page: PageKey,
        wait: Duration,
    ) -> impl Future<Output = Result<CapturedJson, Failure>> + Send;

    fn received_media(
        &self,
        page: PageKey,
        url: &str,
        wait: Duration,
    ) -> impl Future<Output = Result<Option<MediaBody>, Failure>> + Send;

    fn expect_media(
        &self,
        page: PageKey,
        url: &str,
    ) -> impl Future<Output = Result<MediaExpectation, Failure>> + Send;

    fn media_arrival(
        &self,
        page: PageKey,
        expected: MediaExpectation,
        drawn: bool,
        wait: Duration,
    ) -> impl Future<Output = Result<MediaArrival, Failure>> + Send;

    fn add_passkey(
        &self,
        _page: PageKey,
        _credential: &PasskeyCredential,
    ) -> impl Future<Output = Result<PasskeyHandle, Failure>> + Send {
        std::future::ready(Err(Failure::Engine(NO_PASSKEYS.to_owned())))
    }

    fn passkey_asserted(
        &self,
        _page: PageKey,
        _handle: &PasskeyHandle,
        _sign_count: i64,
        _wait: Duration,
    ) -> impl Future<Output = Result<bool, Failure>> + Send {
        std::future::ready(Err(Failure::Engine(NO_PASSKEYS.to_owned())))
    }

    fn remove_passkey(
        &self,
        _page: PageKey,
        _handle: PasskeyHandle,
    ) -> impl Future<Output = Result<(), Failure>> + Send {
        std::future::ready(Err(Failure::Engine(NO_PASSKEYS.to_owned())))
    }

    fn owner_sandboxed(
        &self,
        _page: PageKey,
        _frame: &FrameKey,
        _parent: &FrameKey,
    ) -> impl Future<Output = Result<bool, Failure>> + Send {
        std::future::ready(Ok(false))
    }

    fn cookies(&self, _domain: &str) -> impl Future<Output = Result<Vec<Cookie>, Failure>> + Send {
        std::future::ready(Err(Failure::Engine(NO_COOKIES.to_owned())))
    }
}
