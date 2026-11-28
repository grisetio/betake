use std::io;
use std::marker::PhantomData;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::rc::Rc;
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use betake_adapter_protocol::types::{
    LaunchConfiguration as ProtocolLaunchConfiguration, LaunchFailureCause, MachineReport,
    StreamEndReason,
};
use betake_adapter_protocol::{Operation, ops};
use betake_core::downloads::DOWNLOAD_MAX_BYTES;
use betake_firefox::addon_files::read_addons;
use betake_firefox::app_files::find_app;
use betake_firefox::launch::{
    Addons, Browser as LaunchBrowser, Build, FRAME_CAPTURE_GATE, LaunchConfig, LaunchError,
    PatchedBuild, Platform as LaunchPlatform, PrefValue, Release, check_patched_build,
    check_startup_report, launch_configuration, launch_install, plan_launch, read_release,
    reported_graphics, stream_source,
};
use betake_firefox::lifecycle::{
    BrowserProfile, Child as LifecycleChild, Extension as LifecycleExtension, Launched, Lifecycle,
    LifecycleError, Phase, Shell, Unlaunched,
};
use betake_firefox::preparation::{
    Addon as PreparedAddon, AddonId, LaunchFiles, Platform as PreparePlatform, Policies, Pref,
    PrepareError, PreparedInstallation, ProfileLayout, experiment_path, prepare, prepare_profile,
};
use betake_firefox::wire::command::{Command as FirefoxCommand, DataWatch, FrameSource};
use betake_firefox::wire::error::{ErrorCode as EngineErrorCode, Outcome as EngineOutcome};
use betake_firefox::wire::json::Json as WireJson;
use betake_private_fs::PrivateFsError;
use betake_profile_guard::{
    Clock as GuardClock, ProcessProbe, ProcessTable, PsProcessTable, SystemClock, SystemProbe,
};
use betake_protocol::{FiniteF64, Integer, JsonString, Object, Value};
use rustix::process::{Pid, Signal, kill_process};
use tokio::net::UnixStream;
use tokio::process::{Child, Command};
use tokio::sync::{OwnedMutexGuard, oneshot};
use tokio::time::{sleep, timeout};

use crate::adapter::{Adapter, admitted, to_protocol_configuration};
use crate::channel::{
    CallError, ChannelListener, ExtensionChannel, HandshakeFailure, PeerFailure,
    default_channel_parent, handshake, verify_peer,
};
use crate::clock::SystemWallClock;
use crate::config::Config;
use crate::extension_wire::{CHANNEL_ENV, FrameDecoder, failure as extension_failure};
use crate::failure::{Failure, UNEXPECTED_FAILURE_DETAIL, from_launch_error, from_lifecycle_error};
use crate::machine::{MachineSource, SystemMachine};
use crate::private::BrowserKind;
use crate::private_files::{PrivateFs, browser_output_stdio, ensure_installation_directories};
use crate::request::Request;

const LAUNCH_RPC_TIMEOUT: Duration = Duration::from_secs(30);
const EXPERIMENT_POLL: Duration = Duration::from_millis(50);
const GRACEFUL_EXIT: Duration = Duration::from_secs(10);
const KILLED_EXIT: Duration = Duration::from_secs(5);
const STRIPPED_ENVIRONMENT_PREFIXES: [&[u8]; 2] = [b"MOZ_", b"XRE_"];

type Turn = OwnedMutexGuard<()>;
pub(crate) type SharedMachine = Arc<StdMutex<Box<dyn MachineSource>>>;
type LocalBoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

pub(crate) fn system_machine(config: &Config) -> Option<SharedMachine> {
    config.measures_machine().then(|| {
        Arc::new(StdMutex::new(
            Box::new(SystemMachine::new(&config.data_dir)) as Box<dyn MachineSource>,
        ))
    })
}

pub(crate) enum Browser {
    Scripted(ScriptedBrowser),
    Real(RealBrowser),
}

impl Default for Browser {
    fn default() -> Self {
        Self::Scripted(ScriptedBrowser::default())
    }
}

impl Browser {
    pub(crate) fn new_with_machine(config: &Config, machine: Option<SharedMachine>) -> Self {
        if config.scripted_browser.is_some() {
            let source =
                if config.is_patched() && config.patch_gates.get(FRAME_CAPTURE_GATE) == Some("1") {
                    FrameSource::Compositor
                } else {
                    FrameSource::Snapshot
                };
            return Self::Scripted(ScriptedBrowser {
                process: None,
                channel: None,
                stream_source: source,
            });
        }
        Self::real_with(
            config,
            machine,
            Arc::new(PsProcessTable::from_process_environment()),
            Arc::new(SystemProbe::from_process_environment()),
            Arc::new(SystemClock::default()),
        )
    }

    pub(crate) fn real_with<T, P, C>(
        config: &Config,
        machine: Option<SharedMachine>,
        table: Arc<T>,
        probe: Arc<P>,
        clock: Arc<C>,
    ) -> Self
    where
        T: ProcessTable + Send + Sync + 'static,
        P: ProcessProbe + Send + Sync + 'static,
        C: GuardClock + Send + Sync + 'static,
    {
        let platform = LaunchPlatform::current();
        let profile = BrowserProfile {
            profile_dir: config.profile_dir(),
            authority_path: config.profile_authority_path(),
            executable: platform.executable(&launch_install(&config.browser_home())),
            owner_pid: std::process::id(),
            policy: config.shutdown_policy,
        };
        let shell = FirefoxShell {
            config: config.clone(),
            machine: machine.clone(),
            prepared: None,
            outcome: None,
            abort: None,
            _marker: PhantomData,
        };
        let driver = RealLifecycleImpl {
            lifecycle: Lifecycle::new(shell, profile, table, probe, clock),
            config: config.clone(),
            machine,
        };
        Self::Real(RealBrowser {
            driver: Some(Box::new(driver)),
            channel: None,
            stream_source: FrameSource::Snapshot,
        })
    }

    pub(crate) fn channel(&self) -> Option<Rc<ExtensionChannel>> {
        match self {
            Self::Scripted(browser) => browser.channel.clone(),
            Self::Real(browser) => browser.channel.clone(),
        }
    }

    pub(crate) fn stream_source(&self) -> FrameSource {
        match self {
            Self::Scripted(browser) => browser.stream_source,
            Self::Real(browser) => browser.stream_source,
        }
    }
}

#[derive(Debug)]
pub(crate) struct ScriptedBrowser {
    pub(crate) process: Option<Child>,
    pub(crate) channel: Option<Rc<ExtensionChannel>>,
    pub(crate) stream_source: FrameSource,
}

impl Default for ScriptedBrowser {
    fn default() -> Self {
        Self {
            process: None,
            channel: None,
            stream_source: FrameSource::Snapshot,
        }
    }
}

pub(crate) struct RealBrowser {
    driver: Option<Box<dyn RealLifecycle>>,
    channel: Option<Rc<ExtensionChannel>>,
    stream_source: FrameSource,
}

struct StartedReal {
    channel: Rc<ExtensionChannel>,
    stream_source: FrameSource,
    stopped_configuration: ProtocolLaunchConfiguration,
    running_configuration: ProtocolLaunchConfiguration,
    reports: Vec<MachineReport>,
}

trait RealLifecycle {
    fn phase(&self) -> Phase;
    fn start<'a>(
        &'a mut self,
        adapter: Rc<Adapter>,
        request: Rc<Request>,
    ) -> LocalBoxFuture<'a, Result<StartedReal, Failure>>;
    fn stop<'a>(&'a mut self, ignore_close_error: bool) -> LocalBoxFuture<'a, Result<(), Failure>>;
}

struct RealLifecycleImpl<T, P, C>
where
    T: ProcessTable + Send + Sync + 'static,
    P: ProcessProbe + Send + Sync + 'static,
    C: GuardClock + Send + Sync + 'static,
{
    lifecycle: Lifecycle<FirefoxShell<T, P, C>>,
    config: Config,
    machine: Option<SharedMachine>,
}

impl<T, P, C> RealLifecycle for RealLifecycleImpl<T, P, C>
where
    T: ProcessTable + Send + Sync + 'static,
    P: ProcessProbe + Send + Sync + 'static,
    C: GuardClock + Send + Sync + 'static,
{
    fn phase(&self) -> Phase {
        self.lifecycle.phase()
    }

    fn start<'a>(
        &'a mut self,
        adapter: Rc<Adapter>,
        request: Rc<Request>,
    ) -> LocalBoxFuture<'a, Result<StartedReal, Failure>> {
        Box::pin(async move {
            if self.lifecycle.phase() == Phase::Running {
                return Err(Failure::AlreadyStarted);
            }
            if self.lifecycle.phase() == Phase::Stuck {
                match self.lifecycle.stop().await {
                    Ok(()) | Err(LifecycleError::CloseFailed(_)) => {}
                    Err(error) => return Err(from_lifecycle_error(error, None)),
                }
            }
            let prepared =
                prepare_installation(&self.config, &adapter, &request, self.machine.clone())
                    .await?;
            adapter.pin_release_if_unset(&prepared.release);
            {
                let shell = self.lifecycle.shell_mut();
                shell.prepared = Some(prepared);
                shell.outcome = None;
                shell.abort = None;
            }
            let started = self.lifecycle.start().await;
            let (outcome, abort) = {
                let shell = self.lifecycle.shell_mut();
                shell.prepared = None;
                (shell.outcome.take(), shell.abort.take())
            };
            match started {
                Ok(()) => outcome.ok_or_else(|| {
                    Failure::BrowserCrashed("the browser did not complete launch".to_owned())
                }),
                Err(error) => Err(from_lifecycle_error(error, abort)),
            }
        })
    }

    fn stop<'a>(&'a mut self, ignore_close_error: bool) -> LocalBoxFuture<'a, Result<(), Failure>> {
        Box::pin(async move {
            match self.lifecycle.stop().await {
                Ok(()) => Ok(()),
                Err(LifecycleError::CloseFailed(_)) if ignore_close_error => Ok(()),
                Err(error) => Err(from_lifecycle_error(error, None)),
            }
        })
    }
}

struct PreparedInstallationState {
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    platform: LaunchPlatform,
    app: PathBuf,
    release: Release,
    addons: Addons,
}

struct FirefoxShell<T, P, C> {
    config: Config,
    machine: Option<SharedMachine>,
    prepared: Option<PreparedInstallationState>,
    outcome: Option<StartedReal>,
    abort: Option<Failure>,
    _marker: PhantomData<(T, P, C)>,
}

struct TokioChild(Child);

impl LifecycleChild for TokioChild {
    fn terminate(&mut self) {
        if let Some(pid) = self
            .0
            .id()
            .and_then(|pid| i32::try_from(pid).ok())
            .and_then(Pid::from_raw)
        {
            let _ = kill_process(pid, Signal::TERM);
        }
    }

    async fn wait(&mut self) -> io::Result<()> {
        self.0.wait().await.map(|_| ())
    }
}

struct ChannelHandle(Rc<ExtensionChannel>);

impl LifecycleExtension for ChannelHandle {
    fn is_open(&self) -> bool {
        self.0.is_open()
    }

    async fn send(
        &mut self,
        command: FirefoxCommand,
        limit: Duration,
    ) -> Result<WireJson, EngineOutcome> {
        let mut pending = self
            .0
            .request_command(&command)
            .map_err(|_| EngineOutcome::Failed {
                code: EngineErrorCode::BrowserCrashed,
                detail: "the browser channel closed".to_owned(),
            })?;
        match timeout(limit, pending.reply()).await {
            Ok(Ok(Ok(value))) => Ok(value),
            Ok(Ok(Err(error))) => Err(error.outcome()),
            Ok(Err(_)) => Err(EngineOutcome::Failed {
                code: EngineErrorCode::BrowserCrashed,
                detail: "the browser channel closed".to_owned(),
            }),
            Err(_) => {
                pending.abandon();
                Err(EngineOutcome::DeadlineExpired)
            }
        }
    }

    async fn close(&mut self) {
        self.0.close();
    }
}

impl<T, P, C> Shell for FirefoxShell<T, P, C>
where
    T: ProcessTable + Send + Sync + 'static,
    P: ProcessProbe + Send + Sync + 'static,
    C: GuardClock + Send + Sync + 'static,
{
    type Table = T;
    type Probe = P;
    type Clock = C;
    type Child = TokioChild;
    type Extension = ChannelHandle;

    fn blocking<R, W>(&self, work: W) -> impl Future<Output = R> + 'static
    where
        R: Send + 'static,
        W: FnOnce() -> R + Send + 'static,
    {
        let handle = tokio::task::spawn_blocking(work);
        async move {
            match handle.await {
                Ok(value) => value,
                Err(error) => match error.try_into_panic() {
                    Ok(payload) => std::panic::resume_unwind(payload),
                    Err(_) => std::future::pending().await,
                },
            }
        }
    }

    async fn within<F: Future>(&self, limit: Duration, work: F) -> Option<F::Output> {
        timeout(limit, work).await.ok()
    }

    async fn launch(
        &mut self,
    ) -> Result<Launched<Self::Child, Self::Extension>, Unlaunched<Self::Child, Self::Extension>>
    {
        let Some(prepared) = self.prepared.take() else {
            return Err(self.fail_launch(
                Failure::BrowserCrashed("installation was not prepared".to_owned()),
                None,
                None,
            ));
        };
        let adapter = Rc::clone(&prepared.adapter);
        let request = Rc::clone(&prepared.request);
        if let Err(failure) = admitted(&request) {
            return Err(self.fail_launch(failure, None, None));
        }

        let identity = match &self.machine {
            Some(machine) => {
                let machine = Arc::clone(machine);
                let measured = adapter
                    .bounded(&request, async move {
                        run_blocking(move || {
                            machine
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .current()
                                .map_err(|error| Failure::MachineSetup(error.to_string()))
                        })
                        .await
                    })
                    .await;
                match measured {
                    Ok(identity) => Some(identity),
                    Err(failure) => return Err(self.fail_launch(failure, None, None)),
                }
            }
            None => self.config.machine_identity.clone(),
        };

        let build = if self.config.is_patched() {
            Build::Patched(Box::new(PatchedBuild {
                app: prepared.app.clone(),
                gates: self.config.patch_gates.clone(),
                identity,
            }))
        } else {
            Build::Signed
        };
        let launch_config = LaunchConfig {
            platform: prepared.platform,
            build: build.clone(),
            profile_dir: self.config.profile_dir(),
            browser_home: self.config.browser_home(),
            extra_prefs: self.config.firefox_prefs.clone(),
            refuse_nonlocal_connections: self.config.refuse_nonlocal_connections,
        };
        let channel_parent = self
            .config
            .channel_parent
            .clone()
            .unwrap_or_else(default_channel_parent);
        let listener = match ChannelListener::open(&channel_parent) {
            Ok(listener) => listener,
            Err(source) => {
                return Err(self.fail_launch(
                    from_launch_error(&LaunchError::OsAt {
                        path: channel_parent,
                        source,
                    }),
                    None,
                    None,
                ));
            }
        };
        let launch = match plan_launch(
            &launch_config,
            prepared.addons.clone(),
            &listener.path(),
            std::env::vars_os(),
            &SystemWallClock,
        ) {
            Ok(launch) => launch,
            Err(error) => return Err(self.fail_launch(from_launch_error(&error), None, None)),
        };

        let prep_config = self.config.clone();
        let prep_app = prepared.app.clone();
        let prep_addons = prepared.addons.clone();
        let prep_prefs = launch.prefs.clone();
        let prep_policies = launch.policies.clone();
        let prepared_files = adapter
            .bounded(&request, async move {
                run_blocking(move || {
                    prepare_profile_files(
                        &prep_config,
                        &prep_app,
                        &prep_addons,
                        &prep_prefs,
                        &prep_policies,
                    )
                })
                .await
            })
            .await;
        if let Err(failure) = prepared_files {
            return Err(self.fail_launch(failure, None, None));
        }

        if let Err(failure) = admitted(&request) {
            return Err(self.fail_launch(failure, None, None));
        }
        let (stdout, stderr) = match browser_output_stdio(self.config.browser_output.as_deref()) {
            Ok(streams) => streams,
            Err(source) => {
                let error = match &self.config.browser_output {
                    Some(path) => LaunchError::OsAt {
                        path: path.clone(),
                        source,
                    },
                    None => LaunchError::Os(source),
                };
                return Err(self.fail_launch(from_launch_error(&error), None, None));
            }
        };
        let Some(executable) = launch.arguments.first() else {
            return Err(self.fail_launch(
                Failure::BrowserCrashed("launch plan carries no executable".to_owned()),
                None,
                None,
            ));
        };
        let mut command = Command::new(executable);
        command
            .args(launch.arguments.get(1..).unwrap_or_default())
            .env_clear()
            .envs(&launch.environment)
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr)
            .kill_on_drop(true);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(source) => {
                return Err(self.fail_launch(
                    from_launch_error(&LaunchError::OsAt {
                        path: PathBuf::from(executable),
                        source,
                    }),
                    None,
                    None,
                ));
            }
        };
        let expected_pid = child.id();

        let experiment = experiment_path(&self.config.profile_dir());
        let connected = connect_real(
            &adapter,
            &request,
            &listener,
            &mut child,
            &experiment,
            self.config.launch_timeout,
            self.config.handshake_timeout,
        )
        .await;
        drop(listener);
        let (stream, decoder) = match connected {
            Ok(connected) => connected,
            Err(failure) => return Err(self.fail_launch(failure, Some(TokioChild(child)), None)),
        };

        let (channel, reader) = ExtensionChannel::establish(stream, decoder);
        let reader_channel = Rc::clone(&channel);
        let reader_adapter = Rc::clone(&adapter);
        tokio::task::spawn_local(async move {
            reader
                .run(
                    &reader_channel,
                    |event| {
                        if reader_adapter.is_active_channel_for(BrowserKind::Main, &reader_channel)
                        {
                            reader_adapter.extension_event(BrowserKind::Main, event);
                        }
                    },
                    |header, payload| {
                        if reader_adapter.is_active_channel_for(BrowserKind::Main, &reader_channel)
                        {
                            reader_adapter.extension_binary(
                                BrowserKind::Main,
                                &reader_channel,
                                header,
                                payload,
                            );
                        }
                    },
                )
                .await;
            reader_adapter.channel_closed(BrowserKind::Main, &reader_channel);
        });

        let report =
            match launch_rpc(&adapter, &request, &channel, &FirefoxCommand::StartupReport).await {
                Ok(report) => report,
                Err(failure) => {
                    return Err(self.fail_launch(
                        failure,
                        Some(TokioChild(child)),
                        Some(ChannelHandle(channel)),
                    ));
                }
            };
        let Some(expected_pid) = expected_pid else {
            return Err(self.fail_launch(
                Failure::ExitedWhileStarting,
                Some(TokioChild(child)),
                Some(ChannelHandle(channel)),
            ));
        };
        let report = wire_to_protocol_value(&report);
        let patches = match check_startup_report(
            &report,
            &build,
            &prepared.release,
            expected_pid,
            launch.web_serial,
        ) {
            Ok(patches) => patches,
            Err(error) => {
                return Err(self.fail_launch(
                    from_launch_error(&error),
                    Some(TokioChild(child)),
                    Some(ChannelHandle(channel)),
                ));
            }
        };

        if let Some(machine) = &self.machine
            && let Err(failure) = observe_machine(&adapter, &request, &channel, machine).await
        {
            return Err(self.fail_launch(
                failure,
                Some(TokioChild(child)),
                Some(ChannelHandle(channel)),
            ));
        }

        let download_limit = FirefoxCommand::DownloadLimit {
            max_bytes: u64::try_from(DOWNLOAD_MAX_BYTES).unwrap_or(u64::MAX),
        };
        if let Err(failure) = launch_rpc(&adapter, &request, &channel, &download_limit).await {
            return Err(self.fail_launch(
                failure,
                Some(TokioChild(child)),
                Some(ChannelHandle(channel)),
            ));
        }

        let data_watch = FirefoxCommand::DataWatch(DataWatch::default_watch());
        if let Err(failure) = launch_rpc(&adapter, &request, &channel, &data_watch).await {
            return Err(self.fail_launch(
                failure,
                Some(TokioChild(child)),
                Some(ChannelHandle(channel)),
            ));
        }

        let reports = self
            .machine
            .as_ref()
            .map(|machine| {
                machine
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take_reports()
            })
            .unwrap_or_default();
        let stopped_configuration = to_protocol_configuration(&launch_configuration(
            &build,
            &prepared.release,
            prepared.addons.ids(),
            LaunchBrowser::Stopped,
        ));
        let running_configuration = to_protocol_configuration(&launch_configuration(
            &build,
            &prepared.release,
            prepared.addons.ids(),
            LaunchBrowser::Running {
                patches: patches.as_ref(),
            },
        ));
        let source = if self.config.is_patched() {
            stream_source(patches.as_ref(), &self.config.patch_gates)
        } else {
            FrameSource::Snapshot
        };
        self.outcome = Some(StartedReal {
            channel: Rc::clone(&channel),
            stream_source: source,
            stopped_configuration,
            running_configuration,
            reports,
        });
        Ok(Launched {
            child: TokioChild(child),
            extension: ChannelHandle(channel),
        })
    }
}

impl<T, P, C> FirefoxShell<T, P, C> {
    fn fail_launch(
        &mut self,
        failure: Failure,
        child: Option<TokioChild>,
        extension: Option<ChannelHandle>,
    ) -> Unlaunched<TokioChild, ChannelHandle> {
        let detail = failure.to_string();
        self.abort = Some(failure);
        Unlaunched {
            error: LaunchError::failed(detail),
            child,
            extension,
        }
    }
}

pub(crate) async fn run_blocking<T, W>(work: W) -> Result<T, Failure>
where
    T: Send + 'static,
    W: FnOnce() -> Result<T, Failure> + Send + 'static,
{
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result,
        Err(error) => Err(Failure::BrowserCrashed(error.to_string())),
    }
}

pub(crate) fn find_app_checked(
    browser_dir: &Path,
    platform: LaunchPlatform,
) -> Result<PathBuf, LaunchError> {
    let executable = platform.executable(browser_dir);
    match std::fs::metadata(&executable) {
        Ok(metadata) if metadata.is_file() => return Ok(browser_dir.to_path_buf()),
        Ok(_) => {}
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) => {}
        Err(source) => {
            return Err(LaunchError::OsAt {
                path: executable,
                source,
            });
        }
    }
    let _ = std::fs::read_dir(browser_dir).map_err(|source| LaunchError::OsAt {
        path: browser_dir.to_path_buf(),
        source,
    })?;
    find_app(browser_dir, platform)
}

async fn prepare_installation(
    config: &Config,
    adapter: &Rc<Adapter>,
    request: &Rc<Request>,
    machine: Option<SharedMachine>,
) -> Result<PreparedInstallationState, Failure> {
    let config = config.clone();
    let pinned = adapter.pinned_release();
    let (platform, app, release, addons) = adapter
        .bounded(request, async move {
            run_blocking(move || {
                let platform = LaunchPlatform::current();
                let app = find_app_checked(&config.browser_dir, platform)
                    .map_err(|error| from_launch_error(&error))?;
                let release =
                    read_release(&app, platform).map_err(|error| from_launch_error(&error))?;
                let expected = config.expected_release.as_ref().or(pinned.as_ref());
                if let Some(expected) = expected
                    && release != *expected
                {
                    return Err(Failure::launch(
                        LaunchFailureCause::BrowserVersionMismatch,
                        format!(
                            "the browser on disk is Firefox {} build {}, not the {} build {} \
                             the broker started with; restart the broker",
                            release.version, release.build_id, expected.version, expected.build_id
                        ),
                    ));
                }
                let addons = read_addons(&config.addon_paths, config.disable_addons)
                    .map_err(|error| from_launch_error(&error))?;
                let profile_dir = config.profile_dir();
                match ensure_installation_directories(&[
                    &config.data_dir,
                    &config.runtime_dir,
                    &profile_dir,
                ]) {
                    Ok(()) => {}
                    Err(PrivateFsError::Os { path, source }) => {
                        return Err(from_launch_error(&LaunchError::OsAt { path, source }));
                    }
                    Err(_) => {
                        return Err(Failure::IdentityIncompatible(
                            "installation directory is missing, unsafe, or incompatible".to_owned(),
                        ));
                    }
                }
                if config.is_patched() {
                    check_patched_build(&app, &release, config.parsed_release_line(), platform)
                        .map_err(|error| from_launch_error(&error))?;
                }
                if let Some(machine) = machine {
                    machine
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .apply()
                        .map_err(|error| Failure::MachineSetup(error.to_string()))?;
                }
                Ok((platform, app, release, addons))
            })
            .await
        })
        .await?;
    Ok(PreparedInstallationState {
        adapter: Rc::clone(adapter),
        request: Rc::clone(request),
        platform,
        app,
        release,
        addons,
    })
}

fn prepare_profile_files(
    config: &Config,
    app: &Path,
    addons: &Addons,
    prefs: &betake_firefox::launch::Prefs,
    policies: &Object,
) -> Result<(), Failure> {
    let files = PrivateFs;
    let profile_dir = config.profile_dir();
    let browser_home = config.browser_home();
    let installation = prepare(&files, &profile_dir).map_err(from_prepare_error)?;
    prepare_profile_files_into(
        installation,
        &browser_home,
        config.firefox_app_copy_dir.as_deref(),
        app,
        addons,
        config.phishing_list.as_deref(),
        prefs,
        policies,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "main and private profile preparation share every layout input directly"
)]
pub(crate) fn prepare_profile_files_into(
    installation: PreparedInstallation,
    browser_home: &Path,
    app_copy_home: Option<&Path>,
    app: &Path,
    addons: &Addons,
    phishing_list: Option<&Path>,
    prefs: &betake_firefox::launch::Prefs,
    policies: &Object,
) -> Result<(), Failure> {
    let files = PrivateFs;
    let prepared_addons: Vec<PreparedAddon> = addons
        .iter()
        .map(|(id, path)| {
            Ok(PreparedAddon {
                id: AddonId::new(id)?,
                directory: path.to_path_buf(),
            })
        })
        .collect::<Result<_, PrepareError>>()
        .map_err(from_prepare_error)?;
    let prepared_prefs: Vec<(String, Pref)> = prefs
        .iter()
        .map(|(name, value)| {
            let value = match value {
                PrefValue::Bool(flag) => Pref::Bool(*flag),
                PrefValue::Integer(integer) => Pref::Integer(*integer),
                PrefValue::Text(text) => Pref::Text(text.clone()),
            };
            (name.to_owned(), value)
        })
        .collect();
    let policies = Policies::from_launch_object(policies);
    let layout = ProfileLayout {
        browser_home,
        app_copy_home,
        app,
        platform: PreparePlatform::current(),
        addons: &prepared_addons,
        phishing_list,
    };
    let launch_files = LaunchFiles {
        prefs: &prepared_prefs,
        policies: &policies,
    };
    prepare_profile(&files, installation, &layout, &launch_files)
        .map(|_| ())
        .map_err(from_prepare_error)
}

pub(crate) fn from_prepare_error(error: PrepareError) -> Failure {
    match error {
        PrepareError::Io { path, source } => from_launch_error(&LaunchError::OsAt { path, source }),
        PrepareError::PrivateFiles(source) => match source.downcast_ref::<PrivateFsError>() {
            Some(PrivateFsError::Os { path, source }) => {
                let cloned = source.raw_os_error().map_or_else(
                    || io::Error::from(source.kind()),
                    io::Error::from_raw_os_error,
                );
                from_launch_error(&LaunchError::OsAt {
                    path: path.clone(),
                    source: cloned,
                })
            }
            Some(_) => Failure::IdentityIncompatible(
                "installation directory is missing, unsafe, or incompatible".to_owned(),
            ),
            None => Failure::BrowserCrashed(UNEXPECTED_FAILURE_DETAIL.to_owned()),
        },
        PrepareError::PrivateProfileInsidePersistent => Failure::PrivateProfileInsidePersistent,
        PrepareError::PhishingListUnreadable { .. }
        | PrepareError::PhishingListEmpty(_)
        | PrepareError::PhishingListUnlisted(_)
        | PrepareError::PhishingListWithoutSources
        | PrepareError::PhishingListNotTaken { .. }
        | PrepareError::AddonIdNotAFileName(_)
        | PrepareError::NotJson(_)
        | PrepareError::PathNotUnicode(_) => {
            Failure::BrowserCrashed(UNEXPECTED_FAILURE_DETAIL.to_owned())
        }
    }
}

async fn await_removal(path: &Path) {
    loop {
        if matches!(
            std::fs::symlink_metadata(path),
            Err(error) if error.kind() == io::ErrorKind::NotFound
        ) {
            return;
        }
        sleep(EXPERIMENT_POLL).await;
    }
}

pub(crate) async fn connect_real(
    adapter: &Adapter,
    request: &Request,
    listener: &ChannelListener,
    process: &mut Child,
    experiment: &Path,
    launch_timeout: Duration,
    handshake_timeout: Duration,
) -> Result<(UnixStream, FrameDecoder), Failure> {
    let unidentified = || refused("the channel peer could not be identified");
    let accepting = async {
        tokio::select! {
            biased;
            accepted = listener.accept() => accepted.map_err(|_| unidentified()),
            () = await_removal(experiment) => Err(Failure::launch(
                LaunchFailureCause::ExperimentsDisabled,
                "the browser refused the driver's experiment",
            )),
            _ = process.wait() => Err(Failure::ExitedWhileStarting),
            () = sleep(launch_timeout) => Err(Failure::launch(
                LaunchFailureCause::ExperimentUnavailable,
                "the browser never connected its driver",
            )),
        }
    };
    let mut stream = adapter.bounded(request, accepting).await?;
    match verify_peer(&stream, process.id()) {
        Ok(()) => {}
        Err(PeerFailure::Unidentified) => return Err(unidentified()),
        Err(PeerFailure::WrongPeer) => {
            return Err(refused(
                "a process other than the browser reached the channel",
            ));
        }
    }
    let shaking = async {
        timeout(handshake_timeout, handshake(&mut stream))
            .await
            .map_err(|_| {
                Failure::launch(
                    LaunchFailureCause::Timeout,
                    "the browser did not finish its handshake",
                )
            })?
            .map_err(Failure::from)
    };
    let decoder = adapter.bounded(request, shaking).await?;
    Ok((stream, decoder))
}

async fn observe_machine(
    adapter: &Adapter,
    request: &Request,
    channel: &Rc<ExtensionChannel>,
    machine: &SharedMachine,
) -> Result<(), Failure> {
    match launch_rpc(adapter, request, channel, &FirefoxCommand::WebglRenderer).await {
        Ok(graphics_report) => {
            let graphics = reported_graphics(&wire_to_protocol_value(&graphics_report));
            let machine = Arc::clone(machine);
            adapter
                .bounded(request, async move {
                    run_blocking(move || {
                        machine
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .observe_graphics(graphics)
                            .map_err(|error| Failure::MachineSetup(error.to_string()))
                    })
                    .await
                })
                .await
        }
        Err(failure @ (Failure::Cancelled | Failure::DeadlineExpired)) => Err(failure),
        Err(_) => Ok(()),
    }
}

pub(crate) fn wire_to_protocol_value(value: &WireJson) -> Value {
    match value {
        WireJson::Null => Value::Null,
        WireJson::Bool(flag) => Value::Bool(*flag),
        WireJson::Number(number) => match number.as_i64() {
            Some(integer) => Value::Integer(Integer::from(integer)),
            None => number
                .as_f64()
                .and_then(FiniteF64::new)
                .map_or(Value::Null, Value::Float),
        },
        WireJson::String(text) => Value::String(JsonString::from(text.as_str())),
        WireJson::Array(items) => Value::Array(items.iter().map(wire_to_protocol_value).collect()),
        WireJson::Object(fields) => {
            let mut object = Object::new();
            for (key, item) in fields.iter() {
                object.insert(key, wire_to_protocol_value(item));
            }
            Value::Object(object)
        }
    }
}

pub(crate) async fn launch_rpc(
    adapter: &Adapter,
    request: &Request,
    channel: &Rc<ExtensionChannel>,
    command: &FirefoxCommand,
) -> Result<WireJson, Failure> {
    admitted(request)?;
    let mut pending = channel
        .request_command(command)
        .map_err(|error| match error {
            CallError::Lost => Failure::ExitedWhileStarting,
            CallError::Wire(error) => Failure::Wire(error),
        })?;
    let waiting = async {
        match timeout(LAUNCH_RPC_TIMEOUT, pending.reply()).await {
            Ok(Ok(Ok(value))) => Ok(value),
            Ok(Ok(Err(error))) => Err(extension_failure(&error)),
            Ok(Err(_)) => Err(Failure::ExitedWhileStarting),
            Err(_) => Err(Failure::launch(
                LaunchFailureCause::Timeout,
                "the browser did not answer during launch",
            )),
        }
    };
    let outcome = adapter.bounded(request, waiting).await;
    if outcome.is_err() {
        pending.abandon();
    }
    outcome
}

fn refused(detail: &'static str) -> Failure {
    Failure::launch(LaunchFailureCause::ChannelRefused, detail)
}

impl From<HandshakeFailure> for Failure {
    fn from(failure: HandshakeFailure) -> Self {
        match failure {
            HandshakeFailure::Malformed => refused("the browser's hello was malformed"),
            HandshakeFailure::NoValidHello => refused("the browser sent no valid hello"),
            HandshakeFailure::NoCommonVersion => Self::launch(
                LaunchFailureCause::DriverProtocolIncompatible,
                "the browser's driver speaks no protocol version this broker supports",
            ),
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

pub(crate) fn not_started(error: &io::Error) -> Failure {
    let kind = error.kind();
    Failure::launch(
        OS_ERROR_CAUSES
            .iter()
            .find(|(known, _)| *known == kind)
            .map_or(LaunchFailureCause::OsError, |(_, cause)| *cause),
        "the browser could not be started",
    )
}

pub(crate) fn spawn_scripted(executable: &Path, channel: &Path) -> io::Result<Child> {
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

pub(crate) async fn connect_scripted(
    adapter: &Adapter,
    request: &Request,
    listener: &ChannelListener,
    process: &mut Child,
    launch_timeout: Duration,
    handshake_timeout: Duration,
) -> Result<(UnixStream, FrameDecoder), Failure> {
    let unidentified = || refused("the channel peer could not be identified");
    let accepting = async {
        tokio::select! {
            biased;
            accepted = listener.accept() => accepted.map_err(|_| unidentified()),
            _ = process.wait() => Err(Failure::ExitedWhileStarting),
            () = sleep(launch_timeout) => Err(Failure::launch(
                LaunchFailureCause::ExperimentUnavailable,
                "the browser never connected its driver",
            )),
        }
    };
    let mut stream = adapter.bounded(request, accepting).await?;
    match verify_peer(&stream, process.id()) {
        Ok(()) => {}
        Err(PeerFailure::Unidentified) => return Err(unidentified()),
        Err(PeerFailure::WrongPeer) => {
            return Err(refused(
                "a process other than the browser reached the channel",
            ));
        }
    }
    let shaking = async {
        timeout(handshake_timeout, handshake(&mut stream))
            .await
            .map_err(|_| {
                Failure::launch(
                    LaunchFailureCause::Timeout,
                    "the browser did not finish its handshake",
                )
            })?
            .map_err(Failure::from)
    };
    let decoder = adapter.bounded(request, shaking).await?;
    Ok((stream, decoder))
}

pub(crate) async fn quit(channel: &Rc<ExtensionChannel>) {
    if let Ok(mut pending) = channel.request("quit", Object::new()) {
        let _ = pending.reply().await;
    }
}

impl Adapter {
    fn take_scripted(&self) -> Option<ScriptedBrowser> {
        self.reset_browser_tabs(BrowserKind::Main);
        match &mut *self.browser.borrow_mut() {
            Browser::Scripted(browser) => Some(ScriptedBrowser {
                process: browser.process.take(),
                channel: browser.channel.take(),
                stream_source: browser.stream_source,
            }),
            Browser::Real(_) => None,
        }
    }

    fn take_real_driver(&self) -> Option<Box<dyn RealLifecycle>> {
        self.reset_browser_tabs(BrowserKind::Main);
        match &mut *self.browser.borrow_mut() {
            Browser::Real(real) => {
                real.channel = None;
                real.stream_source = FrameSource::Snapshot;
                real.driver.take()
            }
            Browser::Scripted(_) => None,
        }
    }

    fn restore_real_driver(&self, driver: Box<dyn RealLifecycle>) {
        if let Browser::Real(real) = &mut *self.browser.borrow_mut() {
            real.driver = Some(driver);
        }
        self.clear_running_configuration();
    }

    fn finish_real_start(&self, driver: Box<dyn RealLifecycle>, started: StartedReal) {
        if let Browser::Real(real) = &mut *self.browser.borrow_mut() {
            real.driver = Some(driver);
            real.channel = Some(started.channel);
            real.stream_source = started.stream_source;
        }
        self.emit_machine_reports(started.reports);
        self.set_launch_configurations(
            Some(started.stopped_configuration),
            Some(started.running_configuration),
        );
    }

    pub(crate) async fn close_browser(&self) -> Result<(), Failure> {
        if let Some(scripted) = self.take_scripted() {
            return self.end_scripted(scripted).await;
        }
        let Some(mut driver) = self.take_real_driver() else {
            return Ok(());
        };
        let closed = driver.stop(false).await;
        self.restore_real_driver(driver);
        closed
    }

    async fn close_within(
        self: &Rc<Self>,
        request: &Request,
        turn: Turn,
        ignore_close_error: bool,
    ) -> Result<Turn, Failure> {
        if let Some(scripted) = self.take_scripted() {
            let adapter = Rc::clone(self);
            let mut closing = tokio::task::spawn_local(async move {
                let closed = adapter.end_scripted(scripted).await;
                (closed, turn)
            });
            let ending = async { (&mut closing).await.map_err(|_| Failure::DidNotExit) };
            let (closed, turn) = self.bounded(request, ending).await?;
            return closed.map(|()| turn);
        }

        let Some(mut driver) = self.take_real_driver() else {
            return Ok(turn);
        };
        self.clear_running_configuration();
        let adapter = Rc::clone(self);
        let (done, arrived) = oneshot::channel();
        tokio::task::spawn_local(async move {
            let closed = driver.stop(ignore_close_error).await;
            adapter.restore_real_driver(driver);
            let _ = done.send((closed, turn));
        });
        let ending = async { arrived.await.map_err(|_| Failure::DidNotExit) };
        let (closed, turn) = self.bounded(request, ending).await?;
        closed.map(|()| turn)
    }

    async fn end_scripted(
        &self,
        ScriptedBrowser {
            process,
            channel,
            stream_source: _,
        }: ScriptedBrowser,
    ) -> Result<(), Failure> {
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
                if let Browser::Scripted(browser) = &mut *self.browser.borrow_mut() {
                    browser.process = Some(survivor);
                }
                Err(Failure::DidNotExit)
            }
        }
    }

    async fn start_browser(
        self: &Rc<Self>,
        request: &Rc<Request>,
        turn: Turn,
    ) -> Result<(), Failure> {
        if self.config.scripted_browser.is_some() {
            return self.start_scripted_browser(request, turn).await;
        }
        self.start_real_browser(request, turn).await
    }

    async fn start_real_browser(
        self: &Rc<Self>,
        request: &Rc<Request>,
        turn: Turn,
    ) -> Result<(), Failure> {
        if self.channel().is_ok() {
            return Err(Failure::AlreadyStarted);
        }
        let Some(mut driver) = self.take_real_driver() else {
            return Err(Failure::BrowserCrashed(
                "the browser lifecycle is unavailable".to_owned(),
            ));
        };
        if driver.phase() == Phase::Running {
            self.restore_real_driver(driver);
            return Err(Failure::AlreadyStarted);
        }
        let adapter = Rc::clone(self);
        let request_bg = Rc::clone(request);
        let (done, arrived) = oneshot::channel();
        tokio::task::spawn_local(async move {
            let outcome = driver
                .start(Rc::clone(&adapter), Rc::clone(&request_bg))
                .await;
            match outcome {
                Ok(started) => match admitted(&request_bg) {
                    Ok(()) => {
                        adapter.finish_real_start(driver, started);
                        let _ = done.send(Ok(()));
                    }
                    Err(failure) => {
                        let _ = driver.stop(true).await;
                        adapter.restore_real_driver(driver);
                        let _ = done.send(Err(failure));
                    }
                },
                Err(failure) => {
                    adapter.restore_real_driver(driver);
                    let _ = done.send(Err(failure));
                }
            }
            drop(turn);
        });
        arrived
            .await
            .map_err(|_| Failure::BrowserCrashed("the launch task ended".to_owned()))?
    }

    async fn start_scripted_browser(
        self: &Rc<Self>,
        request: &Request,
        turn: Turn,
    ) -> Result<(), Failure> {
        if self.channel().is_ok() {
            return Err(Failure::AlreadyStarted);
        }
        let turn = self.close_within(request, turn, true).await?;
        let executable = self
            .config
            .scripted_browser
            .as_deref()
            .ok_or(Failure::Unsupported(Operation::Start))?;
        let channel_parent = self
            .config
            .channel_parent
            .clone()
            .unwrap_or_else(default_channel_parent);
        let listener =
            ChannelListener::open(&channel_parent).map_err(|error| not_started(&error))?;
        let mut process =
            spawn_scripted(executable, &listener.path()).map_err(|error| not_started(&error))?;
        let connected = connect_scripted(
            self,
            request,
            &listener,
            &mut process,
            self.config.launch_timeout,
            self.config.handshake_timeout,
        )
        .await;
        drop(listener);
        if let Browser::Scripted(browser) = &mut *self.browser.borrow_mut() {
            browser.process = Some(process);
        }
        match connected {
            Ok((stream, decoder)) => {
                let (channel, reader) = ExtensionChannel::establish(stream, decoder);
                if let Browser::Scripted(browser) = &mut *self.browser.borrow_mut() {
                    browser.channel = Some(Rc::clone(&channel));
                }
                let reader_channel = Rc::clone(&channel);
                let adapter = Rc::clone(self);
                tokio::task::spawn_local(async move {
                    reader
                        .run(
                            &reader_channel,
                            |event| {
                                if adapter.is_active_channel_for(BrowserKind::Main, &reader_channel)
                                {
                                    adapter.extension_event(BrowserKind::Main, event);
                                }
                            },
                            |header, payload| {
                                if adapter.is_active_channel_for(BrowserKind::Main, &reader_channel)
                                {
                                    adapter.extension_binary(
                                        BrowserKind::Main,
                                        &reader_channel,
                                        header,
                                        payload,
                                    );
                                }
                            },
                        )
                        .await;
                    adapter.channel_closed(BrowserKind::Main, &reader_channel);
                });
                Ok(())
            }
            Err(failure) => Err(match self.close_within(request, turn, true).await {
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
    let _stopping_main = adapter.enter_stopping(BrowserKind::Main);
    let _stopping_private = adapter.enter_stopping(BrowserKind::Private);
    adapter
        .end_all_streams(StreamEndReason::EngineStopped)
        .await;
    let private_adapter = Rc::clone(&adapter);
    let private_stop = tokio::task::spawn_local(async move {
        let _ = private_adapter.stop_private().await;
    });
    let main = adapter.close_within(&request, turn, false).await;
    let _ = adapter
        .bounded(&request, async {
            let _ = private_stop.await;
            Ok(())
        })
        .await;
    main.map(|_| ())
}

pub async fn recover(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    _: ops::Recover,
) -> Result<(), Failure> {
    let turn = lifecycle_turn(&adapter, &request).await?;
    let stopping_main = adapter.enter_stopping(BrowserKind::Main);
    let _stopping_private = adapter.enter_stopping(BrowserKind::Private);
    adapter
        .end_all_streams(StreamEndReason::EngineStopped)
        .await;
    let private_adapter = Rc::clone(&adapter);
    let private_stop = tokio::task::spawn_local(async move {
        let _ = private_adapter.stop_private().await;
    });
    let main = async {
        let turn = adapter.close_within(&request, turn, true).await?;
        drop(stopping_main);
        adapter.start_browser(&request, turn).await
    }
    .await;
    let _ = adapter
        .bounded(&request, async {
            let _ = private_stop.await;
            Ok(())
        })
        .await;
    main
}

pub async fn check_health(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    _: ops::CheckHealth,
) -> Result<(), Failure> {
    let channel = adapter.channel()?;
    if request.cancel.observe() {
        return Err(Failure::Cancelled);
    }
    if request.deadline().expired() {
        return Err(Failure::ProbeFailed);
    }
    let mut pending = channel
        .request("ping", Object::new())
        .map_err(|_| Failure::ProbeFailed)?;
    let outcome = tokio::select! {
        biased;
        reply = pending.reply() => match reply {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(_)) | Err(_) => Err(Failure::ProbeFailed),
        },
        () = request.cancel.observed() => Err(Failure::Cancelled),
        () = adapter.closed() => Err(Failure::Cancelled),
        () = request.deadline().elapsed() => Err(Failure::ProbeFailed),
    };
    if outcome.is_err() {
        pending.abandon();
    }
    outcome
}

pub async fn sync(adapter: Rc<Adapter>, request: Rc<Request>, _: ops::Sync) -> Result<(), Failure> {
    let main = async {
        if adapter.channel().is_err() {
            return Ok(());
        }
        match adapter.exchange(&request, "ping", Object::new()).await {
            Ok(_) => Ok(()),
            Err(failure) if failure.answered_by_the_browser() => Ok(()),
            Err(failure) => Err(failure),
        }
    };
    let private = async {
        if adapter.channel_for(BrowserKind::Private).is_err() {
            return;
        }
        let _ = adapter
            .exchange_on(BrowserKind::Private, &request, "ping", Object::new())
            .await;
    };
    let (main, ()) = tokio::join!(main, private);
    main
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use betake_adapter_protocol::{DeadlineMs, Json, RequestId};
    use betake_firefox::launch::{
        Area, Graphics as LaunchGraphics, MachineIdentity as LaunchIdentity, Size,
    };
    use betake_machine::MachineSetupError;
    use betake_profile_guard::{
        ProcessRecord, RecordedTable, ShutdownPolicy, Signal as GuardSignal,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::task::LocalSet;

    use super::*;
    use crate::config::Config;
    use crate::extension_wire::encode_message;
    use crate::outbox::Outbox;

    fn test_config(root: &Path, browser_dir: PathBuf) -> Config {
        Config {
            data_dir: root.join("data"),
            runtime_dir: root.join("runtime"),
            browser_dir,
            addon_paths: Vec::new(),
            disable_addons: true,
            phishing_list: None,
            engine: "firefox-patched".into(),
            release_line: "rapid".into(),
            expected_release: None,
            firefox_prefs: betake_firefox::launch::Prefs::new(),
            refuse_nonlocal_connections: false,
            machine_identity: None,
            browser_output: None,
            private_idle_stop: crate::config::DEFAULT_PRIVATE_IDLE_STOP,
            firefox_app_copy_dir: None,
            isolated_test_root: None,
            profile_dir: None,
            profile_authority_path: None,
            channel_parent: None,
            patch_gates: betake_firefox::launch::PatchGates::default(),
            launch_timeout: Duration::from_millis(120),
            handshake_timeout: Duration::from_millis(120),
            shutdown_policy: ShutdownPolicy::new(
                Duration::from_millis(50),
                Duration::from_millis(50),
                Duration::from_millis(50),
                Duration::from_millis(10),
            )
            .unwrap(),
            scripted_browser: None,
        }
    }

    fn running_adapter() -> (Rc<Adapter>, UnixStream) {
        let mut config = test_config(Path::new(""), PathBuf::new());
        config.scripted_browser = Some(PathBuf::from("/no/scripted"));
        let adapter = Adapter::new(config, Outbox::start(io::sink()).unwrap());
        let (ours, theirs) = UnixStream::pair().unwrap();
        let (channel, _) = ExtensionChannel::establish(ours, FrameDecoder::default());
        if let Browser::Scripted(browser) = &mut *adapter.browser.borrow_mut() {
            browser.channel = Some(channel);
        }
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

    fn unique_temp_dir(name: &str) -> PathBuf {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("betake-lc-{name}-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn write_fake_app(browser_dir: &Path, script_body: &str) {
        let platform = LaunchPlatform::current();
        let app = match platform {
            LaunchPlatform::MacOs => browser_dir.join("Firefox.app"),
            LaunchPlatform::Linux => browser_dir.to_path_buf(),
        };
        let executable = platform.executable(&app);
        std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
        std::fs::write(&executable, script_body).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        let ini = platform.application_ini(&app);
        std::fs::create_dir_all(ini.parent().unwrap()).unwrap();
        std::fs::write(&ini, "[App]\nVersion=160.0\nBuildID=20261101000000\n").unwrap();
        let manifest = platform.patch_manifest(&app);
        std::fs::write(
            &manifest,
            r#"{"format": 1, "tag": "FIREFOX_160_0_RELEASE", "patches": []}"#,
        )
        .unwrap();
    }

    fn sample_identity(width: u32) -> LaunchIdentity {
        LaunchIdentity {
            screen: Size { width, height: 900 },
            available: Area {
                left: 0,
                top: 25,
                width,
                height: 875,
            },
            pixel_ratio: 2,
            colour_depth: 24,
            hdr: false,
            refresh_rate: 60,
            graphics: None,
            fonts: vec!["Helvetica".into()],
            logical_cores: 8,
            time_zone: "UTC".into(),
            languages: vec!["en-US".into()],
        }
    }

    struct FakeMachine {
        identities: Vec<LaunchIdentity>,
        observed: Arc<StdMutex<Vec<Option<LaunchGraphics>>>>,
        reports: Vec<MachineReport>,
    }

    impl MachineSource for FakeMachine {
        fn apply(&mut self) -> Result<(), MachineSetupError> {
            Ok(())
        }

        fn current(&mut self) -> Result<LaunchIdentity, MachineSetupError> {
            if self.identities.len() > 1 {
                Ok(self.identities.remove(0))
            } else {
                Ok(self.identities[0].clone())
            }
        }

        fn observe_graphics(
            &mut self,
            graphics: Option<LaunchGraphics>,
        ) -> Result<(), MachineSetupError> {
            self.observed.lock().unwrap().push(graphics);
            self.reports.push(MachineReport {
                previous: None,
                identity: Json::Null,
                built_in_display: false,
            });
            Ok(())
        }

        fn take_reports(&mut self) -> Vec<MachineReport> {
            std::mem::take(&mut self.reports)
        }
    }

    #[tokio::test]
    async fn a_browser_surviving_sigkill_keeps_the_authority_file_and_refuses_next_start() {
        LocalSet::new()
            .run_until(async {
                let root = unique_temp_dir("stuck");
                let browser_dir = root.join("browser");
                write_fake_app(&browser_dir, "#!/bin/sh\nexec sleep 60\n");

                let mut config = test_config(&root, browser_dir);
                config.machine_identity = Some(sample_identity(1440));
                let authority_path = config.profile_authority_path();
                let profile_dir = config.profile_dir();
                let executable =
                    LaunchPlatform::current().executable(&launch_install(&config.browser_home()));

                let table = Arc::new(RecordedTable::default());
                let stuck_pid: i64 = 999_001;
                let command = format!(
                    "{} -headless -no-remote -profile {}",
                    executable.display(),
                    profile_dir.display()
                );
                let table_for_observer = Arc::clone(&table);
                let inserted = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let inserted_obs = Arc::clone(&inserted);
                table.observe(move || {
                    if inserted_obs.swap(true, Ordering::SeqCst) {
                        return;
                    }
                    table_for_observer.put([ProcessRecord {
                        pid: stuck_pid,
                        parent_pid: i64::from(std::process::id()),
                        started: "Mon Jan  1 00:00:00 2026".into(),
                        command: command.clone(),
                        defunct: false,
                    }]);
                    table_for_observer.make_immune([
                        (stuck_pid, GuardSignal::Terminate),
                        (stuck_pid, GuardSignal::Kill),
                    ]);
                });

                let browser = Browser::real_with(
                    &config,
                    None,
                    Arc::clone(&table),
                    Arc::new(SystemProbe::from_process_environment()),
                    Arc::new(SystemClock::default()),
                );
                let adapter =
                    Adapter::with_browser(config, Outbox::start(io::sink()).unwrap(), browser);
                let req = |id: i64| {
                    Rc::new(Request::received(
                        RequestId::new(id).unwrap(),
                        DeadlineMs::new(10_000).unwrap(),
                    ))
                };

                let first = start(Rc::clone(&adapter), req(1), ops::Start {}).await;
                assert_eq!(first, Err(Failure::StartLeftAProcess));
                assert!(
                    authority_path.is_file(),
                    "authority file must remain while a surviving process holds the profile"
                );
                assert!(
                    table.sent().contains(&(stuck_pid, GuardSignal::Terminate))
                        && table.sent().contains(&(stuck_pid, GuardSignal::Kill)),
                    "sent signals: {:?}",
                    table.sent()
                );

                let second = start(Rc::clone(&adapter), req(2), ops::Start {}).await;
                assert_eq!(second, Err(Failure::DidNotExit));
                assert!(authority_path.is_file());

                let third = recover(Rc::clone(&adapter), req(3), ops::Recover {}).await;
                assert_eq!(third, Err(Failure::DidNotExit));
                assert!(authority_path.is_file());

                table.exit([stuck_pid]);
                let stopped = stop(Rc::clone(&adapter), req(4), ops::Stop {}).await;
                assert_eq!(stopped, Ok(()));
                assert!(
                    !authority_path.exists(),
                    "authority file must be removed once the surviving process exits"
                );

                let _ = std::fs::remove_dir_all(&root);
            })
            .await;
    }

    #[tokio::test]
    async fn observe_machine_records_reported_graphics_and_ignores_extension_errors() {
        LocalSet::new()
            .run_until(async {
                let (adapter, _unused) = running_adapter();
                let observed = Arc::new(StdMutex::new(Vec::new()));
                let machine: SharedMachine = Arc::new(StdMutex::new(Box::new(FakeMachine {
                    identities: vec![sample_identity(1440)],
                    observed: Arc::clone(&observed),
                    reports: Vec::new(),
                })));

                let (ours, mut theirs) = UnixStream::pair().unwrap();
                let (channel, reader) = ExtensionChannel::establish(ours, FrameDecoder::default());
                let reader_channel = Rc::clone(&channel);
                tokio::task::spawn_local(async move {
                    reader.run(&reader_channel, |_| {}, |_, _| {}).await;
                });

                let responder = tokio::task::spawn_local(async move {
                    let mut buf = [0u8; 4096];
                    let _ = theirs.read(&mut buf).await.unwrap();
                    let ok = encode_message(
                        br#"{"type":"response","id":1,"result":{"vendor":"Apple","renderer":"Apple M3"}}"#,
                    )
                    .unwrap();
                    theirs.write_all(&ok).await.unwrap();

                    let _ = theirs.read(&mut buf).await.unwrap();
                    let err = encode_message(
                        br#"{"type":"response","id":2,"error":{"class":"unsupported"}}"#,
                    )
                    .unwrap();
                    theirs.write_all(&err).await.unwrap();
                });

                let request = Request::received(
                    RequestId::new(1).unwrap(),
                    DeadlineMs::new(10_000).unwrap(),
                );
                assert_eq!(
                    observe_machine(&adapter, &request, &channel, &machine).await,
                    Ok(())
                );
                assert_eq!(
                    observe_machine(&adapter, &request, &channel, &machine).await,
                    Ok(())
                );
                responder.await.unwrap();

                assert_eq!(
                    *observed.lock().unwrap(),
                    vec![LaunchGraphics::new("Apple", "Apple M3")]
                );
                assert_eq!(machine.lock().unwrap().take_reports().len(), 1);
            })
            .await;
    }

    #[tokio::test]
    async fn each_launch_presents_the_machine_as_measured_then() {
        LocalSet::new()
            .run_until(async {
                let root = unique_temp_dir("machine-present");
                let browser_dir = root.join("browser");
                let widths_log = root.join("widths.log");
                write_fake_app(
                    &browser_dir,
                    &format!(
                        "#!/bin/sh\nprintf '%s\\n' \"$MOZ_HEADLESS_WIDTH\" >> '{}'\nexit 1\n",
                        widths_log.display()
                    ),
                );
                let mut config = test_config(&root, browser_dir);
                config.launch_timeout = Duration::from_secs(5);
                let machine: SharedMachine = Arc::new(StdMutex::new(Box::new(FakeMachine {
                    identities: vec![sample_identity(1280), sample_identity(1920)],
                    observed: Arc::new(StdMutex::new(Vec::new())),
                    reports: Vec::new(),
                })));
                let browser = Browser::real_with(
                    &config,
                    Some(machine),
                    Arc::new(PsProcessTable::from_process_environment()),
                    Arc::new(SystemProbe::from_process_environment()),
                    Arc::new(SystemClock::default()),
                );
                let adapter =
                    Adapter::with_browser(config, Outbox::start(io::sink()).unwrap(), browser);
                let req = |id: i64| {
                    Rc::new(Request::received(
                        RequestId::new(id).unwrap(),
                        DeadlineMs::new(10_000).unwrap(),
                    ))
                };

                assert_eq!(
                    start(Rc::clone(&adapter), req(1), ops::Start {}).await,
                    Err(Failure::ExitedWhileStarting)
                );
                assert_eq!(
                    start(Rc::clone(&adapter), req(2), ops::Start {}).await,
                    Err(Failure::ExitedWhileStarting)
                );

                let widths: Vec<String> = std::fs::read_to_string(&widths_log)
                    .unwrap()
                    .lines()
                    .map(str::to_owned)
                    .collect();
                assert_eq!(widths, ["2560", "3840"]);

                let _ = std::fs::remove_dir_all(&root);
            })
            .await;
    }

    #[test]
    fn prepare_missing_file_errors_keep_the_missing_path() {
        let io_path = PathBuf::from("/tmp/prepare-missing/.app.lock");
        let io_failure = from_prepare_error(PrepareError::Io {
            path: io_path.clone(),
            source: io::Error::from(io::ErrorKind::NotFound),
        });
        assert!(
            matches!(
                &io_failure,
                Failure::Launch {
                    cause: LaunchFailureCause::FileMissing,
                    detail,
                } if detail.contains(&io_path.display().to_string())
            ),
            "{io_failure:?}"
        );

        let private_path = PathBuf::from("/tmp/prepare-missing/profile");
        let private_failure =
            from_prepare_error(PrepareError::PrivateFiles(Box::new(PrivateFsError::Os {
                path: private_path.clone(),
                source: io::Error::from(io::ErrorKind::NotFound),
            })));
        assert!(
            matches!(
                &private_failure,
                Failure::Launch {
                    cause: LaunchFailureCause::FileMissing,
                    detail,
                } if detail.contains(&private_path.display().to_string())
            ),
            "{private_failure:?}"
        );
    }
}
