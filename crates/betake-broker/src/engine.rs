use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::PathBuf;
use std::rc::Rc;

use betake_adapter_protocol::types::{
    AdapterError, Cover, EncodedMessage, Frame, LaunchConfiguration, MachineReport,
    ObservationFailure,
};
use betake_adapter_protocol::{Call, Event, StreamId, TabId, ops};
use betake_core::browser::{LaunchError, MachineRefusal, Refusal};
use betake_core::{Deadline, ErrorCode, GateError, LaunchFailureCause};
use betake_private_fs::PrivateDir;
use thiserror::Error;
use tokio::sync::{Notify, mpsc};

use crate::adapter_client::{
    AdapterCommand, ConnectError, EngineError, EngineEvents, EngineLink, Mirrors, connect,
};
use crate::clock::Clock;
use crate::tasks::Tasks;

pub const UNEXPECTED_FAILURE: &str = "request failed unexpectedly";

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EngineFailure {
    #[error("the browser is not running")]
    NotRunning,
    #[error("the browser channel closed")]
    Lost,
    #[error("{detail}")]
    Failed { code: ErrorCode, detail: String },
    #[error("{detail}")]
    Driver {
        code: ErrorCode,
        detail: String,
        stage: betake_journal::DiagnosticStage,
        cause: betake_journal::SanitizedCause,
    },
    #[error("the ref is covered by {}", .0.role)]
    Covered(Box<Cover>),
    #[error("the adapter reported that its deadline passed")]
    DeadlineExpired,
    #[error("{UNEXPECTED_FAILURE}")]
    Observation(ObservationFailure),
    #[error("{}", betake_observation::VIEWER_DETAIL)]
    ViewerShown,
    #[error("{UNEXPECTED_FAILURE}")]
    Unexpected,
}

impl EngineFailure {
    pub const fn code(&self) -> ErrorCode {
        match self {
            Self::NotRunning | Self::Lost | Self::Observation(_) | Self::Unexpected => {
                ErrorCode::BrowserCrashed
            }
            Self::ViewerShown => ErrorCode::ObservationFailed,
            Self::Failed { code, .. } | Self::Driver { code, .. } => *code,
            Self::Covered(_) => ErrorCode::InvalidTarget,
            Self::DeadlineExpired => ErrorCode::WaitTimeout,
        }
    }
}

pub fn core_code(code: &str) -> Option<ErrorCode> {
    ErrorCode::ALL
        .into_iter()
        .find(|known| known.as_str() == code)
}

impl From<EngineError> for EngineFailure {
    fn from(error: EngineError) -> Self {
        match error {
            EngineError::Lost | EngineError::Violation(_) => Self::Lost,
            EngineError::Adapter(error) => Self::from(error),
            EngineError::Unsupported(operation) => Self::Failed {
                code: ErrorCode::UnsupportedOperation,
                detail: format!(
                    "the browser adapter does not support {}",
                    operation.as_str()
                ),
            },
            EngineError::Backpressure => Self::Failed {
                code: ErrorCode::BrowserUnavailable,
                detail: error.to_string(),
            },
            EngineError::Unsendable(_) => Self::Unexpected,
        }
    }
}

impl From<AdapterError> for EngineFailure {
    fn from(error: AdapterError) -> Self {
        match error {
            AdapterError::Failed(failure) => {
                core_code(failure.code.as_str()).map_or(Self::Unexpected, |code| Self::Failed {
                    code,
                    detail: failure.detail,
                })
            }
            AdapterError::DriverFailure(failure) => {
                let named = (
                    core_code(failure.code.as_str()),
                    betake_journal::DiagnosticStage::parse(failure.stage.as_str()),
                    betake_journal::SanitizedCause::parse(failure.cause.as_str()),
                );
                match named {
                    (Some(code), Some(stage), Some(cause)) => Self::Driver {
                        code,
                        detail: failure.detail,
                        stage,
                        cause,
                    },
                    _ => Self::Unexpected,
                }
            }
            AdapterError::Covered(cover) => Self::Covered(cover),
            AdapterError::LaunchFailed(failure) => Self::Failed {
                code: ErrorCode::BrowserCrashed,
                detail: failure.detail,
            },
            AdapterError::AddonRefused(failure) => Self::Failed {
                code: ErrorCode::BrowserCannotStart,
                detail: failure.detail,
            },
            AdapterError::MachineSetupFailed(failure) => Self::Failed {
                code: ErrorCode::IdentityIncompatible,
                detail: failure.detail,
            },
            AdapterError::DeadlineExpired => Self::DeadlineExpired,
            AdapterError::NavigationFailed(failure) => Self::Driver {
                code: ErrorCode::NavigationFailed,
                detail: format!("navigation failed: {}", failure.reason.as_str()),
                stage: betake_journal::DiagnosticStage::Navigation,
                cause: betake_journal::SanitizedCause::NavigationFailure,
            },
            AdapterError::ObservationFailed(failure) => Self::Observation(failure.failure),
            AdapterError::ViewerShown => Self::ViewerShown,
            AdapterError::UnsupportedCodec
            | AdapterError::Cancelled
            | AdapterError::Unexpected(_) => Self::Unexpected,
        }
    }
}

const PROTOCOL_CAUSES: [(ErrorCode, LaunchFailureCause); 3] = [
    (ErrorCode::ProfileInUse, LaunchFailureCause::ProfileInUse),
    (
        ErrorCode::IdentityIncompatible,
        LaunchFailureCause::IdentityIncompatible,
    ),
    (
        ErrorCode::SecurityUpdatePending,
        LaunchFailureCause::SecurityUpdatePending,
    ),
];

const SPAWN_CAUSES: [(io::ErrorKind, LaunchFailureCause); 6] = [
    (io::ErrorKind::NotFound, LaunchFailureCause::FileMissing),
    (
        io::ErrorKind::PermissionDenied,
        LaunchFailureCause::PermissionDenied,
    ),
    (
        io::ErrorKind::ReadOnlyFilesystem,
        LaunchFailureCause::ReadOnlyFilesystem,
    ),
    (io::ErrorKind::StorageFull, LaunchFailureCause::NoSpace),
    (
        io::ErrorKind::OutOfMemory,
        LaunchFailureCause::ResourcesExhausted,
    ),
    (io::ErrorKind::AddrInUse, LaunchFailureCause::AddressInUse),
];

fn cause_of_protocol_code(code: ErrorCode) -> Option<LaunchFailureCause> {
    PROTOCOL_CAUSES
        .into_iter()
        .find(|(known, _)| *known == code)
        .map(|(_, cause)| cause)
}

fn cause_of_spawn(error: &io::Error) -> LaunchFailureCause {
    SPAWN_CAUSES
        .into_iter()
        .find(|(kind, _)| *kind == error.kind())
        .map_or(LaunchFailureCause::OsError, |(_, cause)| cause)
}

fn launch_error(error: EngineError) -> LaunchError {
    match error {
        EngineError::Adapter(AdapterError::LaunchFailed(failure)) => LaunchError {
            code: ErrorCode::BrowserCrashed,
            cause: LaunchFailureCause::parse(failure.cause.as_str())
                .unwrap_or(LaunchFailureCause::Unclassified),
            refusal: None,
        },
        EngineError::Adapter(AdapterError::AddonRefused(failure)) => {
            let cause = LaunchFailureCause::parse(failure.cause.as_str())
                .unwrap_or(LaunchFailureCause::Unclassified);
            LaunchError {
                code: ErrorCode::BrowserCannotStart,
                cause,
                refusal: Some(Refusal::Gate(GateError::AddonRefused {
                    cause,
                    detail: failure.detail,
                })),
            }
        }
        EngineError::Adapter(AdapterError::MachineSetupFailed(failure)) => LaunchError {
            code: ErrorCode::IdentityIncompatible,
            cause: LaunchFailureCause::IdentityIncompatible,
            refusal: Some(Refusal::Machine(MachineRefusal {
                code: ErrorCode::IdentityIncompatible,
                detail: failure.detail,
            })),
        },
        EngineError::Adapter(AdapterError::DeadlineExpired) => LaunchError {
            code: ErrorCode::BrowserCrashed,
            cause: LaunchFailureCause::Timeout,
            refusal: None,
        },
        other @ (EngineError::Adapter(_)
        | EngineError::Unsupported(_)
        | EngineError::Unsendable(_)
        | EngineError::Lost
        | EngineError::Backpressure
        | EngineError::Violation(_)) => {
            let code = EngineFailure::from(other).code();
            LaunchError {
                code,
                cause: cause_of_protocol_code(code).unwrap_or(LaunchFailureCause::Unclassified),
                refusal: None,
            }
        }
    }
}

fn connect_error(error: &ConnectError) -> LaunchError {
    LaunchError {
        code: ErrorCode::BrowserCrashed,
        cause: match error {
            ConnectError::Spawn(error) => cause_of_spawn(error),
            ConnectError::Refused { .. } | ConnectError::NoWelcome | ConnectError::Silent => {
                error.cause().unwrap_or(LaunchFailureCause::Unclassified)
            }
        },
        refusal: None,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PageEvent {
    Opened(betake_adapter_protocol::types::PageOpened),
    Closed(betake_adapter_protocol::TabId),
    Navigated {
        tab: betake_adapter_protocol::TabId,
        url: String,
    },
    MachineReport(MachineReport),
}

#[derive(Debug, Clone, PartialEq)]
pub enum StreamItem {
    Frame(Frame),
    Encoded(EncodedMessage),
}

type StreamSinks = Rc<RefCell<HashMap<StreamId, mpsc::UnboundedSender<StreamItem>>>>;

pub struct StreamGuard {
    link: EngineLink,
    stream: StreamId,
    sinks: StreamSinks,
    receiver: mpsc::UnboundedReceiver<StreamItem>,
    closed: bool,
}

impl StreamGuard {
    pub async fn recv(&mut self) -> Option<StreamItem> {
        self.receiver.recv().await
    }

    pub async fn close(mut self) {
        self.closed = true;
        self.sinks.borrow_mut().remove(&self.stream);
        if let Ok(closing) = self.link.request(
            ops::StreamClose {
                stream: self.stream,
            },
            None,
        ) {
            let _ = closing.await;
        }
    }
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        if !self.closed {
            self.sinks.borrow_mut().remove(&self.stream);
            if let Ok(closing) = self.link.request(
                ops::StreamClose {
                    stream: self.stream,
                },
                None,
            ) {
                closing.detach();
            }
        }
    }
}

#[derive(Debug, Default)]
pub struct Inbox {
    events: RefCell<VecDeque<PageEvent>>,
    changed: RefCell<Vec<betake_adapter_protocol::TabId>>,
    downloads: RefCell<Vec<betake_adapter_protocol::TabId>>,
    pub download_wait_changed: Notify,
    arrived: Notify,
}

impl Inbox {
    pub fn take(&self) -> Option<PageEvent> {
        self.events.borrow_mut().pop_front()
    }

    pub fn take_changed(&self) -> Vec<betake_adapter_protocol::TabId> {
        std::mem::take(&mut *self.changed.borrow_mut())
    }

    pub fn take_downloads(&self) -> Vec<betake_adapter_protocol::TabId> {
        std::mem::take(&mut *self.downloads.borrow_mut())
    }

    pub fn wake(&self) {
        self.arrived.notify_one();
    }

    pub async fn arrived(&self) {
        self.arrived.notified().await;
    }
}

struct Forward {
    inbox: Rc<Inbox>,
    sinks: StreamSinks,
}

impl EngineEvents for Forward {
    fn event(&mut self, event: Event) {
        match event {
            Event::DocumentChanged { tab_id } => {
                self.inbox.changed.borrow_mut().push(tab_id);
            }
            Event::PageOpened { opened } => {
                self.inbox
                    .events
                    .borrow_mut()
                    .push_back(PageEvent::Opened(opened));
                self.inbox.arrived.notify_one();
            }
            Event::PageClosed { tab_id } => {
                self.inbox
                    .events
                    .borrow_mut()
                    .push_back(PageEvent::Closed(tab_id));
                self.inbox.arrived.notify_one();
            }
            Event::TabNavigated { tab_id, url } => {
                self.inbox
                    .events
                    .borrow_mut()
                    .push_back(PageEvent::Navigated { tab: tab_id, url });
                self.inbox.arrived.notify_one();
            }
            Event::MachineReport { report } => {
                self.inbox
                    .events
                    .borrow_mut()
                    .push_back(PageEvent::MachineReport(report));
                self.inbox.arrived.notify_one();
            }
            Event::StreamFrame { stream, frame } => {
                if let Some(sender) = self.sinks.borrow().get(&stream) {
                    let _ = sender.send(StreamItem::Frame(frame));
                }
            }
            Event::StreamEncoded { stream, message } => {
                if let Some(sender) = self.sinks.borrow().get(&stream) {
                    let _ = sender.send(StreamItem::Encoded(message));
                }
            }
            Event::DownloadStarted { tab_id } => {
                self.inbox.downloads.borrow_mut().push(tab_id);
                self.inbox.arrived.notify_one();
            }
            Event::DialogOpened { held: true, .. } => {
                self.inbox.download_wait_changed.notify_waiters();
            }
            Event::StreamEnded { stream, .. } => {
                self.sinks.borrow_mut().remove(&stream);
            }
            Event::LaunchConfiguration { .. }
            | Event::PageLoaded { .. }
            | Event::NetworkRequestStarted { .. }
            | Event::NetworkRequestEnded { .. }
            | Event::InputVisible { .. }
            | Event::PointerHeld { .. }
            | Event::DialogOpened { held: false, .. }
            | Event::DialogClosed { .. }
            | Event::FileChooserOpened { .. }
            | Event::ExternalAppRequested { .. }
            | Event::PrintRequested { .. } => {}
        }
    }

    fn stream_lost(&mut self, stream: StreamId) {
        self.sinks.borrow_mut().remove(&stream);
    }
}

pub const CONFIG_NAME: &str = "adapter-firefox.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchConfig {
    pub directory: PathBuf,
    pub contents: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launcher {
    pub command: AdapterCommand,
    pub config: Option<LaunchConfig>,
}

pub struct Engine {
    launcher: Option<Launcher>,
    clock: Clock,
    live: RefCell<Option<EngineLink>>,
    drivers: Tasks,
    sinks: StreamSinks,
    pub inbox: Rc<Inbox>,
}

impl Engine {
    pub fn new(launcher: Option<Launcher>, clock: Clock) -> Self {
        Self {
            launcher,
            clock,
            live: RefCell::new(None),
            drivers: Tasks::default(),
            sinks: Rc::new(RefCell::new(HashMap::new())),
            inbox: Rc::new(Inbox::default()),
        }
    }

    pub fn alive(&self) -> Option<EngineLink> {
        self.live
            .borrow()
            .as_ref()
            .filter(|link| link.ended().is_none())
            .cloned()
    }

    pub async fn open_stream<C: Call<Output = ()>>(
        &self,
        call: C,
    ) -> Result<StreamGuard, EngineError> {
        struct OpenGuard {
            link: EngineLink,
            stream: StreamId,
            sinks: StreamSinks,
            armed: bool,
        }
        impl Drop for OpenGuard {
            fn drop(&mut self) {
                if self.armed {
                    self.sinks.borrow_mut().remove(&self.stream);
                    if let Ok(closing) = self.link.request(
                        ops::StreamClose {
                            stream: self.stream,
                        },
                        None,
                    ) {
                        closing.detach();
                    }
                }
            }
        }

        let link = self.alive().ok_or(EngineError::Lost)?;
        let opening = link.request(call, None)?;
        let stream = StreamId::from(opening.id());
        let (sender, receiver) = mpsc::unbounded_channel();
        self.sinks.borrow_mut().insert(stream, sender);
        let mut guard = OpenGuard {
            link: link.clone(),
            stream,
            sinks: Rc::clone(&self.sinks),
            armed: true,
        };
        match opening.await {
            Ok(()) => {
                guard.armed = false;
                Ok(StreamGuard {
                    link,
                    stream,
                    sinks: Rc::clone(&self.sinks),
                    receiver,
                    closed: false,
                })
            }
            Err(error) => {
                guard.armed = false;
                self.sinks.borrow_mut().remove(&stream);
                Err(error)
            }
        }
    }

    pub async fn open_frame_stream(&self, tab: &TabId) -> Result<StreamGuard, EngineError> {
        self.open_stream(ops::StreamFramesOpen {
            tab_id: tab.clone(),
        })
        .await
    }

    pub async fn open_encoded_stream(
        &self,
        call: ops::StreamEncodedOpen,
    ) -> Result<StreamGuard, EngineError> {
        self.open_stream(call).await
    }

    async fn connected(&self) -> Result<EngineLink, LaunchError> {
        if let Some(link) = self.alive() {
            return Ok(link);
        }
        let Some(launcher) = &self.launcher else {
            return Err(LaunchError {
                code: ErrorCode::BrowserCrashed,
                cause: LaunchFailureCause::FileMissing,
                refusal: None,
            });
        };
        let _busy = self.clock.busy();
        if let Some(config) = &launcher.config
            && PrivateDir::ensure(&config.directory)
                .and_then(|directory| directory.replace(CONFIG_NAME, &config.contents))
                .is_err()
        {
            return Err(LaunchError {
                code: ErrorCode::BrowserCrashed,
                cause: LaunchFailureCause::OsError,
                refusal: None,
            });
        }
        let (link, driver) = connect(
            &launcher.command,
            Rc::new(self.clock.clone()),
            Box::new(Forward {
                inbox: Rc::clone(&self.inbox),
                sinks: Rc::clone(&self.sinks),
            }),
        )
        .await
        .map_err(|error| connect_error(&error))?;
        self.clock.watch(&link);
        self.drivers.spawn(async move {
            let _ = driver.run().await;
        });
        *self.live.borrow_mut() = Some(link.clone());
        Ok(link)
    }

    async fn launch<C: Call<Output = ()>>(&self, call: C) -> Result<EngineLink, LaunchError> {
        let link = self.connected().await?;
        let launched = link.request(call, None).map_err(launch_error)?.await;
        launched.map_err(launch_error)?;
        Ok(link)
    }

    pub async fn start(&self) -> Result<EngineLink, LaunchError> {
        self.launch(ops::Start {}).await
    }

    pub async fn recover(&self) -> Result<EngineLink, LaunchError> {
        if let Some(link) = self.alive() {
            link.with_mirrors(Mirrors::reset);
        }
        self.launch(ops::Recover {}).await
    }

    pub async fn stop(&self) -> Result<(), ErrorCode> {
        let Some(link) = self.alive() else {
            return Ok(());
        };
        link.with_mirrors(Mirrors::reset);
        match link.request(ops::Stop {}, None) {
            Ok(stopping) => stopping
                .await
                .map_err(|error| EngineFailure::from(error).code()),
            Err(error) => Err(EngineFailure::from(error).code()),
        }
    }

    pub async fn check_health(&self, link: &EngineLink) -> Result<(), EngineFailure> {
        link.request(ops::CheckHealth {}, None)?.await?;
        Ok(())
    }

    pub fn launch_configuration(&self) -> Option<LaunchConfiguration> {
        self.alive()
            .and_then(|link| link.with_mirrors(|mirrors| mirrors.launch_configuration().cloned()))
    }

    pub async fn close(&self) {
        let link = self.live.borrow_mut().take();
        if let Some(link) = link {
            link.close();
        }
        self.drivers.drain().await;
    }
}

pub async fn call<C: Call>(
    link: &EngineLink,
    call: C,
    deadline: Option<&Deadline>,
) -> Result<C::Output, EngineFailure> {
    Ok(link.request(call, deadline)?.await?)
}

pub fn launch_configuration_row(
    configuration: &LaunchConfiguration,
) -> Option<betake_journal::LaunchConfiguration> {
    Some(betake_journal::LaunchConfiguration {
        browser_mode: betake_journal::BrowserMode::parse(configuration.browser_mode.as_str())?,
        browser_build: betake_journal::BrowserBuild::new(&configuration.browser_build).ok()?,
        addons: configuration
            .addons
            .iter()
            .map(|addon| betake_journal::Addon::new(addon).ok())
            .collect::<Option<Vec<_>>>()?,
        identity_digest: betake_journal::IdentityDigest::new(&configuration.identity_digest)
            .ok()?,
    })
}
