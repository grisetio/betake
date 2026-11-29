#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::rc::Rc;
use std::str::FromStr;
use std::time::Duration;

use betake_adapter_protocol::types::{EncodedCodec, EncodedHeader, EncodedProfile, Frame};
use betake_core::handoff::message::{MAX_PATH_POINTS, NAMED_KEYS, ViewerInput};
use betake_core::handoff::window::ViewerArea;
use betake_core::handoff_machine::{ViewAccess, ViewEntry, ViewFallback, ViewerId};
use betake_core::{Span, Wall};
use betake_firefox::wire::frame::{
    Frame as PipeFrame, FrameDecoder, encode_binary, encode_message,
};
use betake_firefox::wire::json::{Json as WireJson, Number as WireNumber, Object as WireObject};
use betake_installation::TailnetSettings;
use betake_protocol::{Object, Value};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::process::{Child, Command};
use tokio::sync::{Notify, mpsc, oneshot, watch};

use crate::adapter_client::EngineError;
use crate::clock::Clock;
use crate::engine::StreamItem;
use crate::handoff::driver::{
    BoxFuture, FieldReporter, HandoffDriver, InputSender, PENDING_INPUTS, VIEWER_GRACE_SPAN,
    WindowFit, finish_forwarding, forward_viewer_input,
};
use crate::handoff::{ActiveHandoff, HandoffView, ViewError};
use crate::json::text;
use crate::tasks::Tasks;

#[cfg(test)]
pub const MIN_ENCODED_BITRATE: i64 = 150_000;
pub const TAILNET_STATE_FILE: &str = "tailscaled.state";
pub const TAILNET_LOCK_FILE: &str = "node.lock";
pub const SETUP_POLL: Span = Span::from_millis(1_000);
pub const HELPER_STOP_WAIT: Duration = Duration::from_secs(5);
pub const HELPER_ANSWER_WAIT: Duration = Duration::from_secs(10);
const KEY_EXPIRY_WARNING_US: i64 = 14 * 86_400 * 1_000_000;
const MICROS_PER_DAY: i64 = 86_400 * 1_000_000;
const READ_BYTES: usize = 64 * 1024;

pub const NODE_OFFLINE: &str =
    "the live view is unavailable because the tailnet node is offline or still starting";
pub const NODE_KEY_EXPIRED: &str = "the live view is unavailable because the tailnet node key \
     expired; the person must run betake setup at a terminal";
pub const NODE_TAGGED: &str = "the live view is unavailable because the tailnet node was tagged, \
     so it no longer belongs to the person; they must remove the tag and run betake setup at a \
     terminal";
pub const NODE_NEEDS_LOGIN: &str = "the live view is unavailable because the tailnet node needs \
     sign-in; the person must run betake setup at a terminal";
pub const NODE_NEEDS_SETUP: &str = "the live view is unavailable because the tailnet needs \
     MagicDNS and HTTPS certificates turned on; the person must turn them on and run betake setup \
     at a terminal";
pub const NODE_NOT_SET_UP: &str = "the live view opens only on betake's tailnet node, which is \
     not set up; the person must run betake setup once at a terminal to put the live view on their \
     tailnet";
pub const STATE_UNSAFE: &str = "the live view is unavailable because the tailnet node's state \
     directory or one of its parents is not owned by this user or is open to others";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewTransport {
    WebRtc,
    WebSocket,
}

impl ViewTransport {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "webrtc" => Some(Self::WebRtc),
            "websocket" => Some(Self::WebSocket),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BitrateCaps {
    minimum: i64,
    initial: i64,
    maximum: i64,
}

impl BitrateCaps {
    pub const PRODUCTION: Self = Self {
        minimum: 150_000,
        initial: 2_500_000,
        maximum: 8_000_000,
    };

    #[cfg(test)]
    pub const fn new(minimum: i64, initial: i64, maximum: i64) -> Option<Self> {
        if minimum < MIN_ENCODED_BITRATE || minimum > initial || initial > maximum {
            return None;
        }
        Some(Self {
            minimum,
            initial,
            maximum,
        })
    }

    pub const fn initial(self) -> i64 {
        self.initial
    }

    fn wire(self) -> WireObject {
        WireObject::new()
            .with("min", self.minimum)
            .with("initial", self.initial)
            .with("max", self.maximum)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct UnsafeStateError(pub String);

pub fn is_tailnet_configured(settings: &TailnetSettings) -> bool {
    settings.state_dir.join(TAILNET_STATE_FILE).is_file()
}

pub fn is_setup_finished(state_dir: &Path) -> bool {
    if !state_dir.join(TAILNET_STATE_FILE).is_file() {
        return false;
    }
    let lock = state_dir.join(TAILNET_LOCK_FILE);
    match fs::symlink_metadata(&lock) {
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        Ok(metadata) if metadata.is_file() => {
            fs::File::open(&lock).is_ok_and(|file| file.try_lock_shared().is_ok())
        }
        Ok(_) => false,
    }
}

pub fn check_state_directory(path: &Path, uid: Option<u32>) -> Result<PathBuf, UnsafeStateError> {
    let owner = uid.unwrap_or_else(|| rustix::process::getuid().as_raw());
    let resolved = fs::canonicalize(path).map_err(|_| {
        UnsafeStateError(format!(
            "the tailnet state {} is unreadable",
            path.display()
        ))
    })?;
    let metadata = fs::symlink_metadata(&resolved).map_err(|_| {
        UnsafeStateError(format!(
            "the tailnet state {} is unreadable",
            path.display()
        ))
    })?;
    if !metadata.is_dir() {
        return Err(UnsafeStateError(format!(
            "the tailnet state {} is not a directory",
            resolved.display()
        )));
    }
    if metadata.uid() != owner {
        return Err(UnsafeStateError(format!(
            "the tailnet state {} is not owned by this user",
            resolved.display()
        )));
    }
    if (metadata.permissions().mode() & 0o077) != 0 {
        return Err(UnsafeStateError(format!(
            "the tailnet state {} is open to group or others",
            resolved.display()
        )));
    }
    for parent in resolved.ancestors().skip(1) {
        let metadata = fs::symlink_metadata(parent).map_err(|_| {
            UnsafeStateError(format!(
                "the tailnet state {} is unreadable",
                path.display()
            ))
        })?;
        let mode = metadata.permissions().mode();
        if metadata.uid() != owner && metadata.uid() != 0 {
            return Err(UnsafeStateError(format!(
                "the tailnet state's parent {} is owned by another user",
                parent.display()
            )));
        }
        if (mode & 0o022) != 0 && !(metadata.uid() == 0 && (mode & 0o1000) != 0) {
            return Err(UnsafeStateError(format!(
                "the tailnet state's parent {} is writable by group or others",
                parent.display()
            )));
        }
    }
    Ok(resolved)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeState {
    Starting,
    Running,
    Offline,
    NeedsLogin,
    NeedsSetup,
    UnsafeState,
}

impl NodeState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Offline => "offline",
            Self::NeedsLogin => "needs_login",
            Self::NeedsSetup => "needs_setup",
            Self::UnsafeState => "unsafe_state",
        }
    }

    fn parse_reported(text: &str) -> Option<Self> {
        match text {
            "starting" => Some(Self::Starting),
            "running" => Some(Self::Running),
            "offline" => Some(Self::Offline),
            "needs_login" => Some(Self::NeedsLogin),
            "needs_setup" => Some(Self::NeedsSetup),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeReport {
    pub state: NodeState,
    pub tagged: bool,
    pub key_expiry: Option<Wall>,
}

impl NodeReport {
    pub const fn new(state: NodeState, tagged: bool, key_expiry: Option<Wall>) -> Self {
        Self {
            state,
            tagged,
            key_expiry,
        }
    }

    pub fn parse(message: &WireObject) -> Option<Self> {
        let state_text = match message.get("state") {
            Some(WireJson::String(text)) => text.as_str(),
            _ => return None,
        };
        let state = NodeState::parse_reported(state_text)?;
        let tagged = match message.get("tagged") {
            Some(WireJson::Bool(tagged)) => *tagged,
            _ => return None,
        };
        let key_expiry = match message.get("key_expiry") {
            None | Some(WireJson::Null) => None,
            Some(WireJson::String(expiry)) => Some(parse_timestamp(expiry)?),
            Some(_) => return None,
        };
        Some(Self {
            state,
            tagged,
            key_expiry,
        })
    }

    pub const fn needs_person(self) -> bool {
        self.tagged
            || matches!(
                self.state,
                NodeState::NeedsLogin | NodeState::NeedsSetup | NodeState::UnsafeState
            )
    }

    pub const fn expired(self, now: Wall) -> bool {
        match self.key_expiry {
            Some(expiry) => expiry.as_micros() <= now.as_micros(),
            None => false,
        }
    }

    pub const fn unavailable(self, now: Wall) -> Option<&'static str> {
        if matches!(self.state, NodeState::UnsafeState) {
            return Some(STATE_UNSAFE);
        }
        if self.tagged {
            return Some(NODE_TAGGED);
        }
        if self.expired(now) {
            return Some(NODE_KEY_EXPIRED);
        }
        if matches!(self.state, NodeState::NeedsLogin) {
            return Some(NODE_NEEDS_LOGIN);
        }
        if matches!(self.state, NodeState::NeedsSetup) {
            return Some(NODE_NEEDS_SETUP);
        }
        if !matches!(self.state, NodeState::Running) {
            return Some(NODE_OFFLINE);
        }
        None
    }

    pub fn warning(self, now: Wall) -> Option<String> {
        let expiry = self.key_expiry?;
        if self.expired(now) {
            return None;
        }
        let left = expiry.as_micros().saturating_sub(now.as_micros());
        if left > KEY_EXPIRY_WARNING_US {
            return None;
        }
        let days = left.div_euclid(MICROS_PER_DAY);
        let date = format_utc_date(expiry)?;
        Some(format!(
            "the tailnet node key expires on {date}, in {days} days; the person should run \
             betake setup again or turn key expiry off for the node in the tailnet's admin \
             console before then"
        ))
    }
}

fn parse_timestamp(text: &str) -> Option<Wall> {
    let timestamp = Timestamp::from_str(text).ok()?;
    Some(Wall::from_micros(timestamp.as_microsecond()))
}

fn format_utc_date(wall: Wall) -> Option<String> {
    let ts = Timestamp::from_microsecond(wall.as_micros()).ok()?;
    let dt = TimeZone::UTC.to_datetime(ts);
    Some(format!(
        "{:04}-{:02}-{:02}",
        dt.year(),
        dt.month(),
        dt.day()
    ))
}

fn format_utc_iso(wall: Wall) -> Option<String> {
    let ts = Timestamp::from_microsecond(wall.as_micros()).ok()?;
    let dt = TimeZone::UTC.to_datetime(ts);
    let micros = wall.as_micros().rem_euclid(1_000_000);
    if micros == 0 {
        Some(format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+00:00",
            dt.year(),
            dt.month(),
            dt.day(),
            dt.hour(),
            dt.minute(),
            dt.second(),
        ))
    } else {
        Some(format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:06}+00:00",
            dt.year(),
            dt.month(),
            dt.day(),
            dt.hour(),
            dt.minute(),
            dt.second(),
            micros,
        ))
    }
}

pub struct TailnetNotSetUp;

impl HandoffView for TailnetNotSetUp {
    fn start(&self) {}

    fn refusal(&self) -> Option<&'static str> {
        Some(NODE_NOT_SET_UP)
    }

    fn admit(
        &self,
        _handoff: Rc<ActiveHandoff>,
    ) -> BoxFuture<'_, Result<Option<String>, ViewError>> {
        Box::pin(async { Err(ViewError::Refused(NODE_NOT_SET_UP.to_owned())) })
    }

    fn entry(&self, _handoff: &ActiveHandoff) -> ViewEntry {
        ViewEntry {
            access: ViewAccess::Unavailable(Some(NODE_NOT_SET_UP.to_owned())),
            warning: None,
        }
    }

    fn status(&self) -> Object {
        let mut status = Object::new();
        status.insert("mode", text("tailnet"));
        status.insert("node", text("not_set_up"));
        status.insert("unavailable", text(NODE_NOT_SET_UP));
        status
    }

    fn revoke(&self, _handoff: &ActiveHandoff) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

struct AwaitedNode {
    state_dir: PathBuf,
    view: TailnetView,
    clock: Clock,
    set_up: Cell<bool>,
}

impl AwaitedNode {
    fn set_up(&self) -> bool {
        if !self.set_up.get() && is_setup_finished(&self.state_dir) {
            self.set_up.set(true);
            self.view.start();
        }
        self.set_up.get()
    }

    async fn wait_for_setup(&self) {
        while !self.set_up() {
            self.clock
                .sleep_until(self.clock.monotonic().saturating_add(SETUP_POLL))
                .await;
        }
    }
}

pub struct TailnetAwaitingSetup {
    node: Rc<AwaitedNode>,
    watch: Tasks,
}

impl TailnetAwaitingSetup {
    pub fn new(state_dir: PathBuf, view: TailnetView, clock: Clock) -> Self {
        Self {
            node: Rc::new(AwaitedNode {
                state_dir,
                view,
                clock,
                set_up: Cell::new(false),
            }),
            watch: Tasks::default(),
        }
    }
}

impl HandoffView for TailnetAwaitingSetup {
    fn start(&self) {
        if self.node.set_up() {
            self.node.view.start();
            return;
        }
        let node = Rc::clone(&self.node);
        self.watch.spawn(async move { node.wait_for_setup().await });
    }

    fn refusal(&self) -> Option<&'static str> {
        if self.node.set_up() {
            self.node.view.refusal()
        } else {
            TailnetNotSetUp.refusal()
        }
    }

    fn admit(
        &self,
        handoff: Rc<ActiveHandoff>,
    ) -> BoxFuture<'_, Result<Option<String>, ViewError>> {
        if self.node.set_up() {
            self.node.view.admit(handoff)
        } else {
            Box::pin(async { Err(ViewError::Refused(NODE_NOT_SET_UP.to_owned())) })
        }
    }

    fn entry(&self, handoff: &ActiveHandoff) -> ViewEntry {
        if self.node.set_up() {
            self.node.view.entry(handoff)
        } else {
            TailnetNotSetUp.entry(handoff)
        }
    }

    fn status(&self) -> Object {
        if self.node.set_up() {
            self.node.view.status()
        } else {
            TailnetNotSetUp.status()
        }
    }

    fn revoke(&self, handoff: &ActiveHandoff) -> BoxFuture<'_, ()> {
        self.node.view.revoke(handoff)
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.watch.abort();
            self.watch.drain().await;
            self.node.view.close().await;
        })
    }
}

pub trait AsyncPipe: AsyncRead + AsyncWrite + Unpin {}
impl<T: AsyncRead + AsyncWrite + Unpin> AsyncPipe for T {}

pub trait HelperProcess {
    fn start_kill(&mut self);
    fn wait(&mut self) -> BoxFuture<'_, ()>;
}

struct ChildProcess(Child);

impl HelperProcess for ChildProcess {
    fn start_kill(&mut self) {
        let _ = self.0.start_kill();
    }

    fn wait(&mut self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let _ = self.0.wait().await;
        })
    }
}

pub struct HelperConnection {
    pub pipe: Box<dyn AsyncPipe>,
    pub process: Box<dyn HelperProcess>,
}

#[derive(Debug, Error)]
pub enum SpawnError {
    #[error(transparent)]
    UnsafeState(#[from] UnsafeStateError),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

pub type HelperSpawner = Rc<dyn Fn() -> BoxFuture<'static, Result<HelperConnection, SpawnError>>>;

pub fn helper_spawner(command: Vec<OsString>, state_dir: Option<PathBuf>) -> HelperSpawner {
    Rc::new(move || {
        let command = command.clone();
        let state_dir = state_dir.clone();
        Box::pin(async move {
            if let Some(dir) = &state_dir {
                check_state_directory(dir, None)?;
            }
            let Some((program, args)) = command.split_first() else {
                return Err(SpawnError::Io(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "empty helper command",
                )));
            };
            let (ours, theirs) = StdUnixStream::pair()?;
            ours.set_nonblocking(true)?;
            let child = spawn_helper_process(program, args, Stdio::from(OwnedFd::from(theirs)))?;
            let pipe = UnixStream::from_std(ours)?;
            Ok(HelperConnection {
                pipe: Box::new(pipe),
                process: Box::new(ChildProcess(child)),
            })
        })
    })
}

fn spawn_helper_process(
    program: &OsString,
    args: &[OsString],
    pipe: Stdio,
) -> std::io::Result<Child> {
    Command::new(program)
        .args(args)
        .arg("-pipe-fd")
        .arg("0")
        .stdin(pipe)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
}

pub fn tailnet_spawner(settings: &TailnetSettings) -> HelperSpawner {
    let command = vec![
        settings.helper.as_os_str().to_owned(),
        OsString::from("serve"),
        OsString::from("-state"),
        settings.state_dir.as_os_str().to_owned(),
    ];
    helper_spawner(command, Some(settings.state_dir.clone()))
}

struct Viewing {
    handoff: Rc<ActiveHandoff>,
    fit: Rc<WindowFit>,
    link: RefCell<Option<String>>,
    opened: RefCell<Option<oneshot::Sender<Result<String, String>>>>,
    pending_tx: RefCell<Option<InputSender>>,
    forwarder_done: Rc<Notify>,
    forwarder_finished: Rc<Cell<bool>>,
    transports_tx: RefCell<mpsc::UnboundedSender<Option<ViewTransport>>>,
    encoded: Cell<bool>,
    watched: Cell<bool>,
    stop: watch::Sender<bool>,
    tasks: RefCell<Tasks>,
}

impl Viewing {
    fn new(handoff: Rc<ActiveHandoff>, fit: Rc<WindowFit>) -> Self {
        let (transports_tx, _) = mpsc::unbounded_channel();
        let (stop, _) = watch::channel(false);
        Self {
            handoff,
            fit,
            link: RefCell::new(None),
            opened: RefCell::new(None),
            pending_tx: RefCell::new(None),
            forwarder_done: Rc::new(Notify::new()),
            forwarder_finished: Rc::new(Cell::new(true)),
            transports_tx: RefCell::new(transports_tx),
            encoded: Cell::new(false),
            watched: Cell::new(false),
            stop,
            tasks: RefCell::new(Tasks::default()),
        }
    }

    async fn stop_tasks(&self) {
        self.opened.borrow_mut().take();
        self.stop.send_replace(true);
        self.pending_tx.borrow_mut().take();
        let tasks = std::mem::take(&mut *self.tasks.borrow_mut());
        tasks.abort_and_drain().await;
    }
}

struct TailnetState {
    outbox: Option<mpsc::UnboundedSender<Vec<u8>>>,
    host: Option<String>,
    ready: bool,
    report: NodeReport,
    supervisor_running: bool,
    closing: bool,
    viewings: HashMap<String, Rc<Viewing>>,
}

pub struct TailnetView {
    driver: Rc<dyn HandoffDriver>,
    spawner: HelperSpawner,
    caps: BitrateCaps,
    profile: EncodedProfile,
    clock: Clock,
    grace: Span,
    state: Rc<RefCell<TailnetState>>,
    supervisor_tasks: Tasks,
    aux_tasks: Rc<Tasks>,
}

impl TailnetView {
    pub fn new(
        driver: Rc<dyn HandoffDriver>,
        spawner: HelperSpawner,
        caps: BitrateCaps,
        clock: Clock,
    ) -> Self {
        Self::with_options(
            driver,
            spawner,
            caps,
            EncodedProfile::ConstrainedBaseline,
            clock,
            VIEWER_GRACE_SPAN,
        )
    }

    pub fn with_options(
        driver: Rc<dyn HandoffDriver>,
        spawner: HelperSpawner,
        caps: BitrateCaps,
        profile: EncodedProfile,
        clock: Clock,
        grace: Span,
    ) -> Self {
        Self {
            driver,
            spawner,
            caps,
            profile,
            clock,
            grace,
            state: Rc::new(RefCell::new(TailnetState {
                outbox: None,
                host: None,
                ready: false,
                report: NodeReport::new(NodeState::Offline, false, None),
                supervisor_running: false,
                closing: false,
                viewings: HashMap::new(),
            })),
            supervisor_tasks: Tasks::default(),
            aux_tasks: Rc::new(Tasks::default()),
        }
    }

    #[cfg(test)]
    pub fn serving(&self) -> bool {
        self.state.borrow().ready
    }

    #[cfg(test)]
    pub fn host(&self) -> Option<String> {
        self.state.borrow().host.clone()
    }

    #[cfg(test)]
    pub fn report(&self) -> NodeReport {
        self.state.borrow().report
    }

    fn send_frame(&self, frame: Vec<u8>) {
        if let Some(outbox) = &self.state.borrow().outbox {
            let _ = outbox.send(frame);
        }
    }

    async fn open_viewing(&self, viewing: Rc<Viewing>) -> Result<String, OpenError> {
        open_viewing_inner(
            &self.state,
            &self.driver,
            &self.clock,
            self.caps,
            self.profile,
            viewing,
        )
        .await
    }
}

enum OpenError {
    Stopped,
    Timeout,
    Refused(String),
}

#[expect(
    clippy::disallowed_methods,
    reason = "the tailnet helper process is watched on real time, so a wedged helper is given up whatever the broker clock says"
)]
async fn open_viewing_inner(
    state: &Rc<RefCell<TailnetState>>,
    driver: &Rc<dyn HandoffDriver>,
    clock: &Clock,
    caps: BitrateCaps,
    profile: EncodedProfile,
    viewing: Rc<Viewing>,
) -> Result<String, OpenError> {
    let outbox = state.borrow().outbox.clone().ok_or(OpenError::Stopped)?;
    let (tx, rx) = oneshot::channel();
    *viewing.opened.borrow_mut() = Some(tx);

    let mut keys: Vec<WireJson> = NAMED_KEYS.iter().map(|key| WireJson::from(*key)).collect();
    keys.sort_by(|left, right| match (left, right) {
        (WireJson::String(a), WireJson::String(b)) => a.cmp(b),
        _ => std::cmp::Ordering::Equal,
    });
    let message = WireObject::new()
        .with("type", "open")
        .with("handoff", viewing.handoff.token())
        .with("site", viewing.handoff.site())
        .with("reason", viewing.handoff.reason())
        .with("named_keys", WireJson::Array(keys))
        .with("path_points", i64::try_from(MAX_PATH_POINTS).unwrap_or(128))
        .with("profile", profile.as_str())
        .with("caps", WireJson::Object(caps.wire()));
    let frame = encode_message(&message).map_err(|_| OpenError::Stopped)?;
    outbox.send(frame).map_err(|_| OpenError::Stopped)?;

    let link = match tokio::time::timeout(HELPER_ANSWER_WAIT, rx).await {
        Ok(Ok(Ok(link))) => link,
        Ok(Ok(Err(detail))) => return Err(OpenError::Refused(detail)),
        Ok(Err(_)) => return Err(OpenError::Stopped),
        Err(_) => {
            viewing.opened.borrow_mut().take();
            return Err(OpenError::Timeout);
        }
    };
    *viewing.link.borrow_mut() = Some(link.clone());

    let (pending_tx, pending_rx) = mpsc::channel(PENDING_INPUTS);
    *viewing.pending_tx.borrow_mut() = Some(pending_tx);
    viewing.forwarder_finished.set(false);
    viewing.stop.send_replace(false);
    let (transports_tx, transports_rx) = mpsc::unbounded_channel();
    *viewing.transports_tx.borrow_mut() = transports_tx;

    let report_outbox = outbox.clone();
    let report_token = viewing.handoff.token().to_owned();
    let reporter: FieldReporter = Rc::new(move |message: Object| {
        let outbox = report_outbox.clone();
        let token = report_token.clone();
        Box::pin(async move {
            let control = WireObject::new()
                .with("type", "control")
                .with("handoff", token)
                .with(
                    "message",
                    WireJson::Object(protocol_to_wire_object(&message)),
                );
            if let Ok(frame) = encode_message(&control) {
                let _ = outbox.send(frame);
            }
        })
    });

    let forward_driver = Rc::clone(driver);
    let forward_handoff = Rc::clone(&viewing.handoff);
    let forward_clock = clock.clone();
    let forward_done = Rc::clone(&viewing.forwarder_done);
    let forward_flag = Rc::clone(&viewing.forwarder_finished);
    viewing.tasks.borrow().spawn(async move {
        forward_viewer_input(
            forward_driver,
            forward_handoff,
            forward_clock,
            pending_rx,
            Some(reporter),
        )
        .await;
        forward_flag.set(true);
        forward_done.notify_waiters();
    });

    let stream_driver = Rc::clone(driver);
    let stream_state = Rc::clone(state);
    let stream_viewing = Rc::clone(&viewing);
    viewing.tasks.borrow().spawn(async move {
        run_stream(
            stream_driver,
            stream_state,
            stream_viewing,
            transports_rx,
            caps,
            profile,
        )
        .await;
    });

    Ok(link)
}

async fn run_stream(
    driver: Rc<dyn HandoffDriver>,
    state: Rc<RefCell<TailnetState>>,
    viewing: Rc<Viewing>,
    mut transports: mpsc::UnboundedReceiver<Option<ViewTransport>>,
    caps: BitrateCaps,
    profile: EncodedProfile,
) {
    let tab_id = viewing.handoff.tab_id();
    let token = viewing.handoff.token().to_owned();
    let mut stop = viewing.stop.subscribe();
    let mut current: Option<ViewTransport> = tokio::select! {
        biased;
        _ = stop.wait_for(|stopped| *stopped) => return,
        transport = transports.recv() => match transport {
            Some(transport) => transport,
            None => return,
        }
    };
    loop {
        let Some(transport) = current else {
            current = tokio::select! {
                biased;
                _ = stop.wait_for(|stopped| *stopped) => return,
                transport = transports.recv() => match transport {
                    Some(transport) => transport,
                    None => return,
                }
            };
            continue;
        };
        let opened = tokio::select! {
            biased;
            _ = stop.wait_for(|stopped| *stopped) => return,
            opened = async {
                match transport {
                    ViewTransport::WebRtc => {
                        driver
                            .open_encoded_stream(
                                tab_id,
                                EncodedCodec::H264,
                                true,
                                profile,
                                Some(caps.initial()),
                            )
                            .await
                    }
                    ViewTransport::WebSocket => driver.open_frame_stream(tab_id).await,
                }
            } => opened,
        };
        match opened {
            Ok(mut stream) => {
                viewing.encoded.set(transport == ViewTransport::WebRtc);
                let next = loop {
                    tokio::select! {
                        biased;
                        _ = stop.wait_for(|stopped| *stopped) => {
                            viewing.encoded.set(false);
                            return;
                        }
                        transport = transports.recv() => {
                            break transport;
                        }
                        item = stream.recv() => {
                            match item {
                                Some(StreamItem::Frame(frame)) => {
                                    send_media_frame(&state, &token, &frame);
                                }
                                Some(StreamItem::Encoded(message)) => {
                                    send_media_encoded(&state, &token, &message);
                                }
                                None => {
                                    let mut wait_stop = viewing.stop.subscribe();
                                    break tokio::select! {
                                        biased;
                                        _ = wait_stop.wait_for(|stopped| *stopped) => {
                                            viewing.encoded.set(false);
                                            return;
                                        }
                                        transport = transports.recv() => transport,
                                    };
                                }
                            }
                        }
                    }
                };
                viewing.encoded.set(false);
                tokio::select! {
                    biased;
                    _ = stop.wait_for(|stopped| *stopped) => return,
                    () = stream.close() => {}
                }
                match next {
                    Some(transport) => current = transport,
                    None => return,
                }
            }
            Err(EngineError::Adapter(
                betake_adapter_protocol::types::AdapterError::UnsupportedCodec,
            )) => {
                viewing.handoff.view_fell_back(ViewFallback::NoH264);
                let fallback = WireObject::new()
                    .with("type", "fallback")
                    .with("handoff", token.as_str())
                    .with("reason", ViewFallback::NoH264.as_str());
                if let Ok(frame) = encode_message(&fallback)
                    && let Some(outbox) = &state.borrow().outbox
                {
                    let _ = outbox.send(frame);
                }
                current = tokio::select! {
                    biased;
                    _ = stop.wait_for(|stopped| *stopped) => return,
                    transport = transports.recv() => match transport {
                        Some(transport) => transport,
                        None => return,
                    }
                };
            }
            Err(_) => {
                current = tokio::select! {
                    biased;
                    _ = stop.wait_for(|stopped| *stopped) => return,
                    transport = transports.recv() => match transport {
                        Some(transport) => transport,
                        None => return,
                    }
                };
            }
        }
    }
}

fn send_media_frame(state: &Rc<RefCell<TailnetState>>, token: &str, frame: &Frame) {
    let media = WireObject::new()
        .with("type", "frame")
        .with("codec", "jpeg")
        .with("width", frame.width)
        .with("height", frame.height);
    let header = WireObject::new()
        .with("type", "media")
        .with("handoff", token)
        .with("media", WireJson::Object(media));
    if let Ok(encoded) = encode_binary(&header, &frame.jpeg)
        && let Some(outbox) = &state.borrow().outbox
    {
        let _ = outbox.send(encoded);
    }
}

fn send_media_encoded(
    state: &Rc<RefCell<TailnetState>>,
    token: &str,
    message: &betake_adapter_protocol::types::EncodedMessage,
) {
    let media = encoded_header_object(&message.header);
    let header = WireObject::new()
        .with("type", "media")
        .with("handoff", token)
        .with("media", WireJson::Object(media));
    if let Ok(encoded) = encode_binary(&header, &message.payload)
        && let Some(outbox) = &state.borrow().outbox
    {
        let _ = outbox.send(encoded);
    }
}

fn wire_f64(value: f64) -> WireJson {
    WireNumber::from_f64(value).map_or(WireJson::Null, WireJson::Number)
}

fn encoded_header_object(header: &EncodedHeader) -> WireObject {
    match header {
        EncodedHeader::Frame(unit) => {
            let source = WireObject::new()
                .with("x", unit.source.x)
                .with("y", unit.source.y)
                .with("width", unit.source.width)
                .with("height", unit.source.height);
            WireObject::new()
                .with("type", "frame")
                .with("stream", unit.stream)
                .with("codec", unit.codec.as_str())
                .with("composite", unit.composite)
                .with("timestamp_us", unit.timestamp_us)
                .with("key", unit.key)
                .with("width", unit.width)
                .with("height", unit.height)
                .with("profile", unit.profile.as_str())
                .with("source", WireJson::Object(source))
                .with(
                    "device_pixel_ratio",
                    wire_f64(unit.device_pixel_ratio.get()),
                )
        }
        EncodedHeader::Still(still) => WireObject::new()
            .with("type", "still")
            .with("stream", still.stream)
            .with("codec", still.codec.as_str())
            .with("composite", still.composite)
            .with("x", still.x)
            .with("y", still.y)
            .with("width", still.width)
            .with("height", still.height)
            .with(
                "device_pixel_ratio",
                wire_f64(still.device_pixel_ratio.get()),
            ),
    }
}

fn protocol_to_wire_value(value: &Value) -> WireJson {
    match value {
        Value::Null => WireJson::Null,
        Value::Bool(flag) => WireJson::Bool(*flag),
        Value::Integer(number) => WireJson::Number(WireNumber::from(number.as_i64().unwrap_or(0))),
        Value::Float(number) => wire_f64(number.get()),
        Value::String(text) => WireJson::String(
            text.to_utf8()
                .unwrap_or_else(|| String::from_utf16_lossy(text.units())),
        ),
        Value::Array(items) => WireJson::Array(items.iter().map(protocol_to_wire_value).collect()),
        Value::Object(object) => WireJson::Object(protocol_to_wire_object(object)),
    }
}

fn protocol_to_wire_object(object: &Object) -> WireObject {
    let mut out = WireObject::new();
    for (key, value) in object.iter() {
        let name = key
            .to_utf8()
            .unwrap_or_else(|| String::from_utf16_lossy(key.units()));
        out.set(name, protocol_to_wire_value(value));
    }
    out
}

impl HandoffView for TailnetView {
    fn start(&self) {
        {
            let mut state = self.state.borrow_mut();
            if state.closing || state.supervisor_running {
                return;
            }
            if !state.report.needs_person() {
                state.report = NodeReport::new(NodeState::Starting, false, None);
            }
            state.supervisor_running = true;
        }
        let spawner = Rc::clone(&self.spawner);
        let state = Rc::clone(&self.state);
        let driver = Rc::clone(&self.driver);
        let clock = self.clock.clone();
        let aux_tasks = Rc::clone(&self.aux_tasks);
        let caps = self.caps;
        let profile = self.profile;
        self.supervisor_tasks.spawn(async move {
            supervise(spawner, state, driver, clock, aux_tasks, caps, profile).await;
        });
    }

    fn refusal(&self) -> Option<&'static str> {
        None
    }

    fn admit(
        &self,
        handoff: Rc<ActiveHandoff>,
    ) -> BoxFuture<'_, Result<Option<String>, ViewError>> {
        Box::pin(async move {
            let fit = Rc::new(WindowFit::new(
                Rc::clone(&self.driver),
                self.clock.clone(),
                handoff.tab_id(),
                self.grace,
            ));
            let token = handoff.token().to_owned();
            let viewing = Rc::new(Viewing::new(handoff, fit));
            self.state
                .borrow_mut()
                .viewings
                .insert(token.clone(), Rc::clone(&viewing));
            self.start();
            if !self.state.borrow().ready {
                return Ok(None);
            }
            match self.open_viewing(Rc::clone(&viewing)).await {
                Ok(link) => Ok(Some(link)),
                Err(OpenError::Stopped | OpenError::Timeout) => {
                    viewing.opened.borrow_mut().take();
                    Ok(None)
                }
                Err(OpenError::Refused(detail)) => {
                    self.state.borrow_mut().viewings.remove(&token);
                    Err(ViewError::Refused(detail))
                }
            }
        })
    }

    fn entry(&self, handoff: &ActiveHandoff) -> ViewEntry {
        let now = self.clock.wall();
        let state = self.state.borrow();
        let warning = state.report.warning(now);
        let mut reason = state.report.unavailable(now);
        let link = state
            .viewings
            .get(handoff.token())
            .filter(|_| state.ready)
            .and_then(|viewing| viewing.link.borrow().clone());
        if reason.is_none() && link.is_none() {
            reason = Some(NODE_OFFLINE);
        }
        let access = match (reason, link) {
            (Some(reason), _) => ViewAccess::Unavailable(Some(reason.to_owned())),
            (None, Some(link)) => ViewAccess::Link(link),
            (None, None) => ViewAccess::Unavailable(Some(NODE_OFFLINE.to_owned())),
        };
        ViewEntry { access, warning }
    }

    fn status(&self) -> Object {
        let now = self.clock.wall();
        let state = self.state.borrow();
        let report = state.report;
        let mut result = Object::new();
        result.insert("mode", text("tailnet"));
        result.insert("node", text(report.state.as_str()));
        result.insert("tagged", Value::Bool(report.tagged));
        if let Some(host) = &state.host {
            result.insert("host", text(host.as_str()));
        }
        if let Some(expiry) = report.key_expiry
            && let Some(formatted) = format_utc_iso(expiry)
        {
            result.insert("key_expiry", text(formatted));
        }
        let unavailable = report
            .unavailable(now)
            .or_else(|| (!state.ready).then_some(NODE_OFFLINE));
        if let Some(unavailable) = unavailable {
            result.insert("unavailable", text(unavailable));
        }
        if let Some(warning) = report.warning(now) {
            result.insert("warning", text(warning));
        }
        result
    }

    fn revoke(&self, handoff: &ActiveHandoff) -> BoxFuture<'_, ()> {
        let token = handoff.token().to_owned();
        let outcome = handoff
            .ending()
            .unwrap_or(betake_core::handoff_machine::HandoffOutcome::Closed);
        Box::pin(async move {
            let viewing = self.state.borrow_mut().viewings.remove(&token);
            let Some(viewing) = viewing else {
                return;
            };
            if viewing.link.borrow().is_some() {
                let close = WireObject::new()
                    .with("type", "close")
                    .with("handoff", token.as_str())
                    .with("outcome", outcome.as_str());
                if let Ok(frame) = encode_message(&close) {
                    self.send_frame(frame);
                }
            }
            let pending_tx = viewing.pending_tx.borrow().clone();
            if let Some(pending_tx) = pending_tx {
                finish_forwarding(
                    &pending_tx,
                    &viewing.forwarder_done,
                    &viewing.forwarder_finished,
                    &self.clock,
                )
                .await;
            }
            viewing.stop_tasks().await;
            viewing.fit.restore().await;
        })
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let viewings: Vec<Rc<Viewing>> = {
                let mut state = self.state.borrow_mut();
                state.closing = true;
                state.outbox = None;
                state.viewings.drain().map(|(_, viewing)| viewing).collect()
            };
            for viewing in viewings {
                viewing.handoff.finish_closed();
                viewing.stop_tasks().await;
                viewing.fit.restore().await;
            }
            self.supervisor_tasks.drain().await;
            self.aux_tasks.drain().await;
        })
    }
}

async fn supervise(
    spawner: HelperSpawner,
    state: Rc<RefCell<TailnetState>>,
    driver: Rc<dyn HandoffDriver>,
    clock: Clock,
    aux_tasks: Rc<Tasks>,
    caps: BitrateCaps,
    profile: EncodedProfile,
) {
    let connection = match spawner().await {
        Ok(connection) => connection,
        Err(SpawnError::UnsafeState(_)) => {
            let mut guard = state.borrow_mut();
            guard.report = NodeReport::new(NodeState::UnsafeState, false, None);
            guard.supervisor_running = false;
            return;
        }
        Err(SpawnError::Io(_)) => {
            let mut guard = state.borrow_mut();
            guard.report = NodeReport::new(NodeState::Offline, false, None);
            guard.supervisor_running = false;
            return;
        }
    };

    let (outbox_tx, mut outbox_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    state.borrow_mut().outbox = Some(outbox_tx);

    let (mut reader, mut writer) = tokio::io::split(connection.pipe);
    let mut process = connection.process;

    let write_loop = async {
        while let Some(frame) = outbox_rx.recv().await {
            if writer.write_all(&frame).await.is_err() || writer.flush().await.is_err() {
                break;
            }
        }
        let _ = writer.shutdown().await;
    };

    let read_loop = async {
        let mut decoder = FrameDecoder::new();
        let mut chunk = vec![0_u8; READ_BYTES];
        loop {
            match reader.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    decoder.push(chunk.get(..read).unwrap_or_default());
                    loop {
                        match decoder.next_frame() {
                            Ok(Some(PipeFrame::Message(message))) => {
                                dispatch_helper_message(
                                    &state, &driver, &clock, &aux_tasks, caps, profile, &message,
                                )
                                .await;
                            }
                            Ok(Some(PipeFrame::Binary(_))) => {}
                            Ok(None) => break,
                            Err(_) => return,
                        }
                    }
                }
            }
        }
    };

    tokio::select! {
        biased;
        () = read_loop => {}
        () = write_loop => {}
    }

    drop(reader);
    drop(writer);

    let viewings: Vec<Rc<Viewing>> = {
        let mut guard = state.borrow_mut();
        guard.outbox = None;
        guard.ready = false;
        guard.host = None;
        guard.viewings.values().cloned().collect()
    };
    for viewing in viewings {
        viewing.opened.borrow_mut().take();
        viewing.watched.set(false);
        viewing.handoff.viewer_closed(ViewerId::new(1));
        viewing.fit.viewer_gone();
        viewing.stop_tasks().await;
        *viewing.link.borrow_mut() = None;
        let (transports_tx, _) = mpsc::unbounded_channel();
        *viewing.transports_tx.borrow_mut() = transports_tx;
    }
    {
        let mut guard = state.borrow_mut();
        if !guard.report.needs_person() {
            guard.report = NodeReport::new(NodeState::Offline, false, None);
        }
    }
    stop_helper_process(&mut *process).await;
    state.borrow_mut().supervisor_running = false;
}

#[expect(
    clippy::disallowed_methods,
    reason = "the tailnet helper process is watched on real time, so a wedged helper is given up whatever the broker clock says"
)]
async fn stop_helper_process(process: &mut dyn HelperProcess) {
    if tokio::time::timeout(HELPER_STOP_WAIT, process.wait())
        .await
        .is_err()
    {
        process.start_kill();
        let _ = tokio::time::timeout(HELPER_STOP_WAIT, process.wait()).await;
    }
}

async fn dispatch_helper_message(
    state: &Rc<RefCell<TailnetState>>,
    driver: &Rc<dyn HandoffDriver>,
    clock: &Clock,
    aux_tasks: &Rc<Tasks>,
    caps: BitrateCaps,
    profile: EncodedProfile,
    message: &WireObject,
) {
    let Some(WireJson::String(kind)) = message.get("type") else {
        return;
    };
    if kind == "node" {
        if let Some(report) = NodeReport::parse(message) {
            state.borrow_mut().report = report;
        }
        return;
    }
    if kind == "ready" {
        if let Some(WireJson::String(host)) = message.get("host")
            && !host.is_empty()
        {
            let waiting: Vec<Rc<Viewing>> = {
                let mut guard = state.borrow_mut();
                guard.host = Some(host.clone());
                guard.ready = true;
                guard
                    .viewings
                    .values()
                    .filter(|viewing| {
                        viewing.link.borrow().is_none() && viewing.opened.borrow().is_none()
                    })
                    .cloned()
                    .collect()
            };
            for viewing in waiting {
                let state = Rc::clone(state);
                let driver = Rc::clone(driver);
                let clock = clock.clone();
                aux_tasks.spawn(async move {
                    if open_viewing_inner(
                        &state,
                        &driver,
                        &clock,
                        caps,
                        profile,
                        Rc::clone(&viewing),
                    )
                    .await
                    .is_err()
                        && viewing.link.borrow().is_none()
                    {
                        viewing.opened.borrow_mut().take();
                    }
                });
            }
        }
        return;
    }
    let viewing = match message.get("handoff") {
        Some(WireJson::String(name)) => state.borrow().viewings.get(name).cloned(),
        _ => None,
    };
    if kind == "refused" {
        let detail = match message.get("detail") {
            Some(WireJson::String(detail)) => detail.clone(),
            _ => "the tailnet helper refused".to_owned(),
        };
        if let Some(viewing) = viewing
            && let Some(sender) = viewing.opened.borrow_mut().take()
        {
            let _ = sender.send(Err(detail));
        }
        return;
    }
    let Some(viewing) = viewing else {
        return;
    };
    match kind.as_str() {
        "opened" => {
            if let Some(WireJson::String(link)) = message.get("link")
                && let Some(sender) = viewing.opened.borrow_mut().take()
            {
                let _ = sender.send(Ok(link.clone()));
            }
        }
        "input" => {
            if let Some(WireJson::String(payload)) = message.get("message")
                && let Ok(parsed) = ViewerInput::parse(payload)
            {
                let pending_tx = viewing.pending_tx.borrow().clone();
                if let Some(pending_tx) = pending_tx {
                    let _ = pending_tx.send(Some(parsed)).await;
                }
            }
        }
        "report" => {
            if let Some(WireJson::String(payload)) = message.get("message")
                && let Ok(area) = ViewerArea::parse(payload)
            {
                viewing.fit.report(area);
            }
        }
        "viewer" => {
            if let Some(WireJson::String(transport)) = message.get("transport")
                && let Some(transport) = ViewTransport::parse(transport)
            {
                let _ = viewing.transports_tx.borrow().send(Some(transport));
                viewing.watched.set(true);
                let _ = viewing.handoff.viewer_arrives(ViewerId::new(1), None);
                viewing.fit.viewer_present();
            }
        }
        "viewer_gone" => {
            viewing.watched.set(false);
            viewing.handoff.viewer_closed(ViewerId::new(1));
            let _ = viewing.transports_tx.borrow().send(None);
            viewing.fit.viewer_gone();
        }
        "fallback" => {
            if let Some(WireJson::String(reason)) = message.get("reason")
                && let Some(fallback) = parse_fallback(reason)
            {
                viewing.handoff.view_fell_back(fallback);
            }
        }
        "keyframe" => {
            spawn_control(driver, aux_tasks, &viewing, None, None, true);
        }
        "bitrate" => {
            if let Some(WireJson::Number(number)) = message.get("bitrate")
                && let Some(bitrate) = number.as_i64()
            {
                spawn_control(driver, aux_tasks, &viewing, Some(bitrate), None, false);
            }
        }
        "frame_rate" => {
            if let Some(WireJson::Number(number)) = message.get("max_fps")
                && let Some(max_fps) = number.as_i64()
                && max_fps > 0
            {
                spawn_control(driver, aux_tasks, &viewing, None, Some(max_fps), false);
            }
        }
        _ => {}
    }
}

fn parse_fallback(reason: &str) -> Option<ViewFallback> {
    match reason {
        "no_candidates" => Some(ViewFallback::NoCandidates),
        "ice_timeout" => Some(ViewFallback::IceTimeout),
        "no_h264" => Some(ViewFallback::NoH264),
        _ => None,
    }
}

fn spawn_control(
    driver: &Rc<dyn HandoffDriver>,
    aux_tasks: &Rc<Tasks>,
    viewing: &Rc<Viewing>,
    bitrate: Option<i64>,
    max_fps: Option<i64>,
    keyframe: bool,
) {
    if !viewing.encoded.get() {
        return;
    }
    let driver = Rc::clone(driver);
    let tab_id = viewing.handoff.tab_id();
    aux_tasks.spawn(async move {
        let _ = driver
            .stream_control(tab_id, bitrate, max_fps, keyframe)
            .await;
    });
}
