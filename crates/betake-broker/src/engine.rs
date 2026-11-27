use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::rc::Rc;

use betake_adapter_protocol::types::{AdapterError, LaunchConfiguration, ObservationFailure};
use betake_adapter_protocol::{Call, Event, StreamId, ops};
use betake_core::browser::{LaunchError, MachineRefusal};
use betake_core::{Deadline, ErrorCode, LaunchFailureCause};
use betake_private_fs::PrivateDir;
use thiserror::Error;
use tokio::sync::Notify;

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
            AdapterError::LaunchFailed(failure) => Self::Failed {
                code: ErrorCode::BrowserCrashed,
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
            machine: None,
        },
        EngineError::Adapter(AdapterError::MachineSetupFailed(failure)) => LaunchError {
            code: ErrorCode::IdentityIncompatible,
            cause: LaunchFailureCause::IdentityIncompatible,
            machine: Some(MachineRefusal {
                code: ErrorCode::IdentityIncompatible,
                detail: failure.detail,
            }),
        },
        EngineError::Adapter(AdapterError::DeadlineExpired) => LaunchError {
            code: ErrorCode::BrowserCrashed,
            cause: LaunchFailureCause::Timeout,
            machine: None,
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
                machine: None,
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
        machine: None,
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
}

#[derive(Debug, Default)]
pub struct Inbox {
    events: RefCell<VecDeque<PageEvent>>,
    changed: RefCell<Vec<betake_adapter_protocol::TabId>>,
    arrived: Notify,
}

impl Inbox {
    pub fn take(&self) -> Option<PageEvent> {
        self.events.borrow_mut().pop_front()
    }

    pub fn take_changed(&self) -> Vec<betake_adapter_protocol::TabId> {
        std::mem::take(&mut *self.changed.borrow_mut())
    }

    pub async fn arrived(&self) {
        self.arrived.notified().await;
    }
}

struct Forward(Rc<Inbox>);

impl EngineEvents for Forward {
    fn event(&mut self, event: Event) {
        if let Event::DocumentChanged { tab_id } = event {
            self.0.changed.borrow_mut().push(tab_id);
            return;
        }
        let page = if let Event::PageOpened { opened } = event {
            PageEvent::Opened(opened)
        } else if let Event::PageClosed { tab_id } = event {
            PageEvent::Closed(tab_id)
        } else if let Event::TabNavigated { tab_id, url } = event {
            PageEvent::Navigated { tab: tab_id, url }
        } else {
            return;
        };
        self.0.events.borrow_mut().push_back(page);
        self.0.arrived.notify_one();
    }

    fn stream_lost(&mut self, _stream: StreamId) {}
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
    pub inbox: Rc<Inbox>,
}

impl Engine {
    pub fn new(launcher: Option<Launcher>, clock: Clock) -> Self {
        Self {
            launcher,
            clock,
            live: RefCell::new(None),
            drivers: Tasks::default(),
            inbox: Rc::new(Inbox::default()),
        }
    }

    fn alive(&self) -> Option<EngineLink> {
        self.live
            .borrow()
            .as_ref()
            .filter(|link| link.ended().is_none())
            .cloned()
    }

    async fn connected(&self) -> Result<EngineLink, LaunchError> {
        if let Some(link) = self.alive() {
            return Ok(link);
        }
        let Some(launcher) = &self.launcher else {
            return Err(LaunchError {
                code: ErrorCode::BrowserCrashed,
                cause: LaunchFailureCause::FileMissing,
                machine: None,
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
                machine: None,
            });
        }
        let (link, driver) = connect(
            &launcher.command,
            Rc::new(self.clock.clone()),
            Box::new(Forward(Rc::clone(&self.inbox))),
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
