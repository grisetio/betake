use std::io;
use std::os::fd::AsFd;
use std::path::Path;
use std::process::Stdio;
use std::rc::Rc;
use std::time::Duration;

use betake_adapter_protocol::types::LaunchFailureCause;
use betake_adapter_protocol::{Operation, ops};
use betake_protocol::Object;
use tokio::net::UnixStream;
use tokio::process::{Child, Command};
use tokio::sync::MutexGuard;
use tokio::time::{sleep, timeout};

use crate::adapter::Adapter;
use crate::channel::{ChannelListener, ExtensionChannel, HandshakeFailure, handshake};
use crate::extension_wire::{CHANNEL_ENV, FrameDecoder};
use crate::failure::Failure;
use crate::request::Request;

const LAUNCH_TIMEOUT: Duration = Duration::from_secs(90);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const GRACEFUL_EXIT: Duration = Duration::from_secs(10);
const KILLED_EXIT: Duration = Duration::from_secs(5);
const STRIPPED_ENVIRONMENT_PREFIXES: [&[u8]; 2] = [b"MOZ_", b"XRE_"];

#[derive(Debug, Default)]
pub struct Browser {
    pub(crate) process: Option<Child>,
    pub(crate) channel: Option<Rc<ExtensionChannel>>,
}

fn refused(detail: &'static str) -> Failure {
    Failure::Launch {
        cause: LaunchFailureCause::ChannelRefused,
        detail,
    }
}

impl From<HandshakeFailure> for Failure {
    fn from(failure: HandshakeFailure) -> Self {
        match failure {
            HandshakeFailure::Malformed => refused("the browser's hello was malformed"),
            HandshakeFailure::NoValidHello => refused("the browser sent no valid hello"),
            HandshakeFailure::NoCommonVersion => Self::Launch {
                cause: LaunchFailureCause::DriverProtocolIncompatible,
                detail: "the browser's driver speaks no protocol version this broker supports",
            },
        }
    }
}

const OS_ERROR_CAUSES: [(io::ErrorKind, LaunchFailureCause); 9] = [
    (io::ErrorKind::NotFound, LaunchFailureCause::FileMissing),
    (
        io::ErrorKind::NotADirectory,
        LaunchFailureCause::FileMissing,
    ),
    (
        io::ErrorKind::PermissionDenied,
        LaunchFailureCause::PermissionDenied,
    ),
    (
        io::ErrorKind::ReadOnlyFilesystem,
        LaunchFailureCause::ReadOnlyFilesystem,
    ),
    (io::ErrorKind::StorageFull, LaunchFailureCause::NoSpace),
    (io::ErrorKind::QuotaExceeded, LaunchFailureCause::NoSpace),
    (io::ErrorKind::AddrInUse, LaunchFailureCause::AddressInUse),
    (io::ErrorKind::TimedOut, LaunchFailureCause::Timeout),
    (io::ErrorKind::Other, LaunchFailureCause::OsError),
];

fn not_started(error: &io::Error) -> Failure {
    let kind = error.kind();
    Failure::Launch {
        cause: OS_ERROR_CAUSES
            .iter()
            .find(|(known, _)| *known == kind)
            .map_or(LaunchFailureCause::OsError, |(_, cause)| *cause),
        detail: "the browser could not be started",
    }
}

fn spawn(executable: &Path, channel: &Path) -> io::Result<Child> {
    let inherited = std::env::vars_os().filter(|(name, _)| {
        let name = name.as_encoded_bytes();
        name != CHANNEL_ENV.as_bytes()
            && !STRIPPED_ENVIRONMENT_PREFIXES
                .iter()
                .any(|prefix| name.starts_with(prefix))
    });
    Command::new(executable)
        .env_clear()
        .envs(inherited)
        .env(CHANNEL_ENV, channel)
        .stdin(Stdio::null())
        .stdout(Stdio::from(io::stderr().as_fd().try_clone_to_owned()?))
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
}

async fn connect(
    adapter: &Adapter,
    request: &Request,
    listener: &ChannelListener,
    process: &mut Child,
) -> Result<(UnixStream, FrameDecoder), Failure> {
    let unidentified = || refused("the channel peer could not be identified");
    let accepting = async {
        tokio::select! {
            biased;
            accepted = listener.accept() => accepted.map_err(|_| unidentified()),
            _ = process.wait() => Err(Failure::ExitedWhileStarting),
            () = sleep(LAUNCH_TIMEOUT) => Err(Failure::Launch {
                cause: LaunchFailureCause::ExperimentUnavailable,
                detail: "the browser never connected its driver",
            }),
        }
    };
    let mut stream = adapter.bounded(request, accepting).await?;
    let peer = stream
        .peer_cred()
        .map_err(|_| unidentified())?
        .pid()
        .and_then(|pid| u32::try_from(pid).ok());
    if peer.is_none() || peer != process.id() {
        return Err(refused(
            "a process other than the browser reached the channel",
        ));
    }
    let shaking = async {
        timeout(HANDSHAKE_TIMEOUT, handshake(&mut stream))
            .await
            .map_err(|_| Failure::Launch {
                cause: LaunchFailureCause::Timeout,
                detail: "the browser did not finish its handshake",
            })?
            .map_err(Failure::from)
    };
    let decoder = adapter.bounded(request, shaking).await?;
    Ok((stream, decoder))
}

async fn quit(channel: &Rc<ExtensionChannel>) {
    if let Ok(mut pending) = channel.request("quit", Object::new()) {
        let _ = pending.reply().await;
    }
}

impl Adapter {
    pub(crate) async fn close_browser(&self) -> Result<(), Failure> {
        let Browser { process, channel } = std::mem::take(&mut *self.browser.borrow_mut());
        self.tabs.borrow_mut().clear();
        let exited = match process {
            None => None,
            Some(mut process) => {
                let asked = match &channel {
                    Some(channel) => {
                        let leaving = async {
                            if channel.is_open() {
                                quit(channel).await;
                            }
                            process.wait().await
                        };
                        timeout(GRACEFUL_EXIT, leaving).await.is_ok()
                    }
                    None => false,
                };
                let exited = asked || {
                    let _ = process.start_kill();
                    timeout(KILLED_EXIT, process.wait()).await.is_ok()
                };
                (!exited).then_some(process)
            }
        };
        if let Some(channel) = channel {
            channel.close();
        }
        match exited {
            None => Ok(()),
            Some(survivor) => {
                self.browser.borrow_mut().process = Some(survivor);
                Err(Failure::DidNotExit)
            }
        }
    }

    async fn start_browser(self: &Rc<Self>, request: &Request) -> Result<(), Failure> {
        if self.channel().is_ok() {
            return Err(Failure::AlreadyStarted);
        }
        self.close_browser().await?;
        let executable = self
            .config
            .scripted_browser
            .as_deref()
            .ok_or(Failure::Unsupported(Operation::Start))?;
        let listener =
            ChannelListener::open(&std::env::temp_dir()).map_err(|error| not_started(&error))?;
        let mut process =
            spawn(executable, &listener.path()).map_err(|error| not_started(&error))?;
        let connected = connect(self, request, &listener, &mut process).await;
        drop(listener);
        self.browser.borrow_mut().process = Some(process);
        match connected {
            Ok((stream, decoder)) => {
                let (channel, reader) = ExtensionChannel::establish(stream, decoder);
                self.browser.borrow_mut().channel = Some(Rc::clone(&channel));
                let adapter = Rc::clone(self);
                tokio::task::spawn_local(async move {
                    reader
                        .run(&channel, |event| adapter.extension_event(&event))
                        .await;
                });
                Ok(())
            }
            Err(failure) => match self.close_browser().await {
                Ok(()) => Err(failure),
                Err(_) => Err(Failure::StartLeftAProcess),
            },
        }
    }
}

async fn lifecycle_turn<'a>(
    adapter: &'a Adapter,
    request: &Request,
) -> Result<MutexGuard<'a, ()>, Failure> {
    adapter
        .bounded(request, async { Ok(adapter.lifecycle.lock().await) })
        .await
}

pub async fn start(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    _: ops::Start,
) -> Result<(), Failure> {
    let _turn = lifecycle_turn(&adapter, &request).await?;
    adapter.start_browser(&request).await
}

pub async fn stop(adapter: Rc<Adapter>, request: Rc<Request>, _: ops::Stop) -> Result<(), Failure> {
    let _turn = lifecycle_turn(&adapter, &request).await?;
    adapter.close_browser().await
}

pub async fn recover(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    _: ops::Recover,
) -> Result<(), Failure> {
    let _turn = lifecycle_turn(&adapter, &request).await?;
    adapter.close_browser().await?;
    adapter.start_browser(&request).await
}

pub async fn check_health(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    _: ops::CheckHealth,
) -> Result<(), Failure> {
    adapter.channel()?;
    match adapter.exchange(&request, "ping", Object::new()).await {
        Ok(_) => Ok(()),
        Err(failure @ (Failure::Cancelled | Failure::DeadlineExpired)) => Err(failure),
        Err(_) => Err(Failure::ProbeFailed),
    }
}

pub async fn sync(adapter: Rc<Adapter>, request: Rc<Request>, _: ops::Sync) -> Result<(), Failure> {
    if adapter.channel().is_err() {
        return Ok(());
    }
    match adapter.exchange(&request, "ping", Object::new()).await {
        Err(Failure::Cancelled) => Err(Failure::Cancelled),
        Err(Failure::DeadlineExpired) => Err(Failure::DeadlineExpired),
        Ok(_) | Err(_) => Ok(()),
    }
}
