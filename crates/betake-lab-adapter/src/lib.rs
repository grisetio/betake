mod backend;
mod credentials;
pub mod fake;
mod files;
mod input;
mod keys;
mod lifecycle;
mod media;
mod mirror;
mod observe;
mod page;
mod reads;
mod refusal;
mod scripts;
mod server;
mod tabs;
mod target;
mod text;
mod tree;
mod values;
mod view;

pub use backend::{
    Backend, BackendEvent, CapturedJson, Chosen, DialogKey, DownloadEnd, DownloadKey,
    EvaluateFailure, Evaluation, EventSink, Failure, FrameInfo, FrameKey, KeyEvent, KeyEventKind,
    MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT, MediaArrival, MediaExpectation, MouseButton,
    MouseEvent, NavigateFailure, PageKey, PasskeyHandle, ScreenshotClip,
};
pub use server::{SERVED, ServeError, declared, serve};
