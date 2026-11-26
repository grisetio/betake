use std::io;
use std::os::fd::AsFd;
use std::path::Path;
use std::process::Stdio;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use betake_adapter_protocol::types::LaunchFailureCause;
use betake_adapter_protocol::{Operation, ops};
use betake_protocol::Object;
use tokio::net::UnixStream;
use tokio::process::{Child, Command};
use tokio::sync::OwnedMutexGuard;
use tokio::time::{sleep, timeout};

use crate::adapter::{Adapter, admitted};
use crate::channel::{ChannelListener, ExtensionChannel, HandshakeFailure, handshake};
use crate::extension_wire::{CHANNEL_ENV, FrameDecoder};
use crate::failure::Failure;
use crate::request::Request;

const LAUNCH_TIMEOUT: Duration = Duration::from_secs(90);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const GRACEFUL_EXIT: Duration = Duration::from_secs(10);
const KILLED_EXIT: Duration = Duration::from_secs(5);
const STRIPPED_ENVIRONMENT_PREFIXES: [&[u8]; 2] = [b"MOZ_", b"XRE_"];

type Turn = OwnedMutexGuard<()>;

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
    fn take_browser(&self) -> Browser {
        self.tabs.borrow_mut().clear();
        std::mem::take(&mut *self.browser.borrow_mut())
    }

    pub(crate) async fn close_browser(&self) -> Result<(), Failure> {
        let browser = self.take_browser();
        self.end(browser).await
    }

    async fn close_within(self: &Rc<Self>, request: &Request, turn: Turn) -> Result<Turn, Failure> {
        let browser = self.take_browser();
        let adapter = Rc::clone(self);
        let mut closing = tokio::task::spawn_local(async move {
            let closed = adapter.end(browser).await;
            (closed, turn)
        });
        let ending = async { (&mut closing).await.map_err(|_| Failure::DidNotExit) };
        let (closed, turn) = self.bounded(request, ending).await?;
        closed.map(|()| turn)
    }

    async fn end(&self, Browser { process, channel }: Browser) -> Result<(), Failure> {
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

    async fn start_browser(self: &Rc<Self>, request: &Request, turn: Turn) -> Result<(), Failure> {
        if self.channel().is_ok() {
            return Err(Failure::AlreadyStarted);
        }
        let turn = self.close_within(request, turn).await?;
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
            Err(failure) => Err(match self.close_within(request, turn).await {
                Err(Failure::DidNotExit) => Failure::StartLeftAProcess,
                Ok(_) | Err(_) => failure,
            }),
        }
    }
}

async fn lifecycle_turn(adapter: &Adapter, request: &Request) -> Result<Turn, Failure> {
    let lifecycle = Arc::clone(&adapter.lifecycle);
    let turn = adapter
        .bounded(request, async { Ok(lifecycle.lock_owned().await) })
        .await?;
    admitted(request)?;
    Ok(turn)
}

pub async fn start(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    _: ops::Start,
) -> Result<(), Failure> {
    let turn = lifecycle_turn(&adapter, &request).await?;
    adapter.start_browser(&request, turn).await
}

pub async fn stop(adapter: Rc<Adapter>, request: Rc<Request>, _: ops::Stop) -> Result<(), Failure> {
    let turn = lifecycle_turn(&adapter, &request).await?;
    adapter.close_within(&request, turn).await?;
    Ok(())
}

pub async fn recover(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    _: ops::Recover,
) -> Result<(), Failure> {
    let turn = lifecycle_turn(&adapter, &request).await?;
    let turn = adapter.close_within(&request, turn).await?;
    adapter.start_browser(&request, turn).await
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
        Ok(_) => Ok(()),
        Err(failure) if failure.answered_by_the_browser() => Ok(()),
        Err(failure) => Err(failure),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use betake_adapter_protocol::{DeadlineMs, RequestId};
    use tokio::task::LocalSet;

    use super::*;
    use crate::config::Config;
    use crate::outbox::Outbox;

    fn running_adapter() -> (Rc<Adapter>, UnixStream) {
        let config = Config {
            data_dir: PathBuf::new(),
            runtime_dir: PathBuf::new(),
            browser_dir: PathBuf::new(),
            addon_paths: Vec::new(),
            disable_addons: true,
            phishing_list: None,
            engine: "firefox-patched".into(),
            release_line: "esr".into(),
            scripted_browser: None,
        };
        let adapter = Adapter::new(config, Outbox::start(io::sink()).unwrap());
        let (ours, theirs) = UnixStream::pair().unwrap();
        let (channel, _) = ExtensionChannel::establish(ours, FrameDecoder::default());
        adapter.browser.borrow_mut().channel = Some(channel);
        (adapter, theirs)
    }

    async fn cancelled_as_its_turn_comes<Running>(
        operation: impl FnOnce(Rc<Adapter>, Rc<Request>) -> Running,
    ) where
        Running: Future<Output = Result<(), Failure>> + 'static,
    {
        let (adapter, _browser) = running_adapter();
        let held = Arc::clone(&adapter.lifecycle).lock_owned().await;
        let request = Rc::new(Request::received(
            RequestId::new(1).unwrap(),
            DeadlineMs::new(30_000).unwrap(),
        ));
        let queued = tokio::task::spawn_local(operation(Rc::clone(&adapter), Rc::clone(&request)));
        tokio::task::yield_now().await;
        drop(held);
        request.cancel.raise();
        assert_eq!(queued.await.unwrap(), Err(Failure::Cancelled));
        assert!(adapter.channel().is_ok());
    }

    #[tokio::test]
    async fn a_queued_stop_or_recover_cancelled_as_its_turn_comes_leaves_the_browser_running() {
        LocalSet::new()
            .run_until(async {
                cancelled_as_its_turn_comes(|adapter, request| {
                    stop(adapter, request, ops::Stop {})
                })
                .await;
                cancelled_as_its_turn_comes(|adapter, request| {
                    recover(adapter, request, ops::Recover {})
                })
                .await;
            })
            .await;
    }
}
