use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use betake_adapter_protocol::types::{
    Capability, Dialog, Frame, HistoryDirection, LaunchConfiguration, LaunchFailed, LoadState,
    NavigationFailureReason, ShownDocument, ShownFile, WindowRoom, WindowSize,
};
use serde_json::Value;

use crate::mirror::Mirror;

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
        dialog: Dialog,
    },
    DialogClosed {
        page: PageKey,
    },
    FileChooserOpened {
        page: PageKey,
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
}
