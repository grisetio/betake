mod area;
mod credentials;
mod dialogs;
mod documents;
mod fault;
mod find;
mod frames;
mod geometry;
mod rendered;
mod reply;
mod run;
mod script;
mod signals;
mod snapshot;
mod target;
mod view;
mod viewer;
mod waits;

use std::future::Future;

use betake_adapter_protocol::types::AdapterError;

use crate::wire::command::Command;
use crate::wire::ids::TabHandle;
use crate::wire::json::Json;

pub use credentials::{authenticator, cookies, passkey_add, passkey_used};
pub use documents::{
    DATA_EMBEDDED_MAX_SCRIPTS, DATA_META_MAX_TAGS, PAGE_DATA_WAIT_MS, embedded_scripts, meta_tags,
};
pub use frames::{FRAME_DEPTH_LIMIT, FRAME_READ_LIMIT};
pub use rendered::{PAGE_TEXT_FAILURE_DETAIL, VIEWER_LOADING_DETAIL};
pub use signals::{
    ABCK_COOKIE, BODY_PREFIX_LIMIT, MAX_PENDING_LOADS_PER_TAB, PROTECTION_COOKIE_PATTERNS,
    PageLoads, document_key, protection_cookie_names,
};
pub use snapshot::FRAME_READY_MS;
pub use target::{TARGETS_TOO_LARGE_DETAIL, TOP_FRAME, Target};
pub use view::{CSS_PIXEL_SCALE, LOOK_CLICKABLE_LIMIT, LOOK_FRAME_LIMIT};
pub use viewer::{VIEWER_LEFT_DETAIL, VIEWER_TEXT_CUT_DETAIL};
pub use waits::{REPLACEMENT_POLL_MS, WAIT_POLL_MS};

pub use betake_core::downloads::DOWNLOAD_MAX_BYTES;
pub use betake_observation::HARD_OUTPUT_BYTES;
pub const MEDIA_WAIT_MS: u64 = 2000;

pub trait Host {
    fn call(&mut self, command: Command) -> impl Future<Output = Result<Json, AdapterError>>;

    fn reveal(&mut self, target: &Target) -> impl Future<Output = Result<(), AdapterError>>;

    fn pause(&mut self, ms: u64) -> impl Future<Output = ()>;

    fn now_ms(&self) -> u64;

    fn engine_timeout_ms(&self) -> u64;

    fn requests_holding(&self) -> usize;
}

pub struct Page<'host, H> {
    host: &'host mut H,
    tab: TabHandle,
}

impl<'host, H: Host> Page<'host, H> {
    pub fn new(host: &'host mut H, tab: TabHandle) -> Self {
        Self { host, tab }
    }
}
