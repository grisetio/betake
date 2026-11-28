use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::rc::Rc;
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use betake_adapter_protocol::types::{LaunchFailureCause, StreamEndReason};
use betake_adapter_protocol::{Event, Operation, TabId};
use betake_core::downloads::DOWNLOAD_MAX_BYTES;
use betake_core::supervision::SupervisionPolicy;
use betake_core::time::Span;
use betake_firefox::addon_files::read_addons;
use betake_firefox::launch::{
    Build, FRAME_CAPTURE_GATE, LaunchConfig, LaunchError, PatchedBuild, Platform as LaunchPlatform,
    check_patched_build, check_startup_report, plan_launch, read_release, stream_source,
};
use betake_firefox::lifecycle::{EXIT_REAP_LIMIT, QUIT_LIMIT};
use betake_firefox::preparation::{
    Platform as PreparePlatform, PreparedInstallation, Scratch, experiment_path, prepare,
};
use betake_firefox::wire::command::{Command as FirefoxCommand, DataWatch, FrameSource};
use betake_profile_guard::{
    BrowserProcesses, Clock as GuardClock, CloseOutcome, ProcessTable, PsProcessTable, SystemClock,
};
use betake_protocol::Object;
use rustix::process::{Pid, Signal, kill_process};
use tokio::process::{Child, Command};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::adapter::{Adapter, admitted};
use crate::channel::{ChannelListener, ExtensionChannel, default_channel_parent};
use crate::clock::{self, SystemWallClock};
use crate::config::Config;
use crate::failure::{Failure, from_launch_error};
use crate::lifecycle::{
    SharedMachine, connect_real, connect_scripted, find_app_checked, from_prepare_error,
    launch_rpc, not_started, prepare_profile_files_into, quit, run_blocking, spawn_scripted,
    wire_to_protocol_value,
};
use crate::private_files::{PrivateFs, browser_output_stdio};
use crate::request::Request;

const GRACEFUL_EXIT: Duration = Duration::from_secs(10);
const KILLED_EXIT: Duration = Duration::from_secs(5);
const PROBE_MIN_TIMEOUT: Duration = Duration::from_millis(1);
const CLOSE_JAR_LIMIT: Duration = Duration::from_secs(5);
const MAX_SYMLINK_DEPTH: usize = 40;

pub(crate) type LocalBoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;
pub(crate) type ScratchFactory = Box<dyn FnMut() -> Result<Scratch, Failure>>;
#[cfg(test)]
pub(crate) type ProbeOverride = Rc<dyn Fn(Duration) -> LocalBoxFuture<'static, ProbeOutcome>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum BrowserKind {
    Main,
    Private,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProbeOutcome {
    Healthy,
    TimedOut,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PrivateCaller {
    External,
    Idle,
    Watchdog,
    Probe,
    Retire,
}

#[derive(Debug)]
struct JarEntry {
    id: u64,
    context: u64,
    tabs: BTreeSet<TabId>,
    opening: usize,
}

#[derive(Debug, Default)]
pub(crate) struct PrivateJars {
    jars: BTreeMap<String, JarEntry>,
    tab_jars: BTreeMap<TabId, String>,
    next_id: u64,
    next_close_id: u64,
    closing: BTreeMap<u64, JoinHandle<()>>,
}

impl PrivateJars {
    #[cfg(test)]
    pub(crate) fn names(&self) -> Vec<String> {
        self.jars.keys().cloned().collect()
    }

    pub(crate) fn existing_opening(&mut self, name: &str) -> Option<(u64, u64)> {
        let entry = self.jars.get_mut(name)?;
        entry.opening += 1;
        Some((entry.id, entry.context))
    }

    pub(crate) fn insert_opening(&mut self, name: String, context: u64) -> (u64, u64) {
        self.next_id += 1;
        let id = self.next_id;
        self.jars.insert(
            name,
            JarEntry {
                id,
                context,
                tabs: BTreeSet::new(),
                opening: 1,
            },
        );
        (id, context)
    }

    pub(crate) fn jar_named(&self, context: u64) -> Option<String> {
        self.jars
            .iter()
            .find_map(|(name, entry)| (entry.context == context).then(|| name.clone()))
    }

    pub(crate) fn has_tab(&self, tab_id: &TabId) -> bool {
        self.tab_jars.contains_key(tab_id)
    }

    pub(crate) fn register(&mut self, tab_id: &TabId, context: u64) {
        let Some(name) = self.jar_named(context) else {
            return;
        };
        if let Some(entry) = self.jars.get_mut(&name) {
            entry.tabs.insert(tab_id.clone());
            self.tab_jars.insert(tab_id.clone(), name);
        }
    }

    pub(crate) fn finish_opening(&mut self, name: &str, entry_id: u64) -> Option<u64> {
        let should_close = self
            .jars
            .get_mut(name)
            .filter(|entry| entry.id == entry_id)
            .is_some_and(|entry| {
                entry.opening = entry.opening.saturating_sub(1);
                entry.tabs.is_empty() && entry.opening == 0
            });
        if should_close {
            self.jars.remove(name).map(|entry| entry.context)
        } else {
            None
        }
    }

    pub(crate) fn forget_tab(&mut self, tab_id: &TabId) -> Option<u64> {
        let name = self.tab_jars.remove(tab_id)?;
        let should_close = self.jars.get_mut(&name).is_some_and(|entry| {
            entry.tabs.remove(tab_id);
            entry.tabs.is_empty() && entry.opening == 0
        });
        if should_close {
            self.jars.remove(&name).map(|entry| entry.context)
        } else {
            None
        }
    }

    pub(crate) fn track_closing(&mut self, handle: JoinHandle<()>) -> u64 {
        self.next_close_id += 1;
        let id = self.next_close_id;
        self.closing.insert(id, handle);
        id
    }

    pub(crate) fn finish_closing(&mut self, id: u64) {
        self.closing.remove(&id);
    }

    pub(crate) fn take_closing(&mut self) -> Vec<JoinHandle<()>> {
        self.jars.clear();
        self.tab_jars.clear();
        std::mem::take(&mut self.closing).into_values().collect()
    }
}

pub(crate) struct PrivateState {
    pub(crate) idle_stop: Duration,
    pub(crate) supervision: SupervisionPolicy,
    pub(crate) opening: usize,
    pub(crate) idle_since: Duration,
    pub(crate) failures: u32,
    pub(crate) next_start_at: Option<Duration>,
    pub(crate) idle_task: Option<JoinHandle<()>>,
    pub(crate) watchdog_task: Option<JoinHandle<()>>,
    pub(crate) probe_task: Option<JoinHandle<()>>,
    pub(crate) retire_task: Option<JoinHandle<()>>,
}

impl PrivateState {
    pub(crate) fn new(idle_stop: Duration, supervision: SupervisionPolicy) -> Self {
        Self {
            idle_stop,
            supervision,
            opening: 0,
            idle_since: Duration::ZERO,
            failures: 0,
            next_start_at: None,
            idle_task: None,
            watchdog_task: None,
            probe_task: None,
            retire_task: None,
        }
    }
}

struct ScratchEntry {
    generation: u64,
    scratch: Scratch,
}

#[derive(Default)]
pub(crate) struct ScratchSlot {
    next_generation: u64,
    current: Option<ScratchEntry>,
}

impl ScratchSlot {
    #[cfg(test)]
    pub(crate) fn from_scratch(scratch: Option<Scratch>) -> Self {
        let mut slot = Self::default();
        if let Some(scratch) = scratch {
            let _ = slot.install(scratch);
        }
        slot
    }

    pub(crate) fn install(&mut self, scratch: Scratch) -> (u64, Option<Scratch>) {
        self.next_generation = self.next_generation.saturating_add(1);
        let generation = self.next_generation;
        let previous = self
            .current
            .replace(ScratchEntry {
                generation,
                scratch,
            })
            .map(|entry| entry.scratch);
        (generation, previous)
    }

    pub(crate) fn take(&mut self) -> Option<Scratch> {
        self.current.take().map(|entry| entry.scratch)
    }

    pub(crate) fn take_generation(&mut self, generation: u64) -> Option<Scratch> {
        if self
            .current
            .as_ref()
            .is_some_and(|entry| entry.generation == generation)
        {
            self.current.take().map(|entry| entry.scratch)
        } else {
            None
        }
    }

    pub(crate) fn is_some(&self) -> bool {
        self.current.is_some()
    }

    pub(crate) fn profile_dir(&self) -> Option<PathBuf> {
        self.current.as_ref().map(|entry| entry.scratch.profile())
    }

    #[cfg(test)]
    pub(crate) fn path(&self) -> Option<PathBuf> {
        self.current
            .as_ref()
            .map(|entry| entry.scratch.path().to_path_buf())
    }
}

pub(crate) fn default_scratch_factory() -> ScratchFactory {
    Box::new(|| Scratch::create(&PrivateFs, &std::env::temp_dir()).map_err(from_prepare_error))
}

pub(crate) fn remove_scratch(mut scratch: Scratch) {
    scratch.retire();
    if let Some(command) = scratch.access_list_reset(PreparePlatform::current())
        && let Some((program, args)) = command.split_first()
    {
        let _ = std::process::Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    scratch.remove();
}

async fn remove_scratch_async(scratch: Scratch) {
    let _ = tokio::task::spawn_blocking(move || remove_scratch(scratch)).await;
}

fn remove_shared_scratch_sync(shared: &Rc<RefCell<ScratchSlot>>) {
    if let Some(scratch) = shared.borrow_mut().take() {
        remove_scratch(scratch);
    }
}

async fn remove_shared_scratch_async(shared: &Rc<RefCell<ScratchSlot>>) {
    let scratch = shared.borrow_mut().take();
    if let Some(scratch) = scratch {
        remove_scratch_async(scratch).await;
    }
}

fn remove_scratch_generation_sync(shared: &Rc<RefCell<ScratchSlot>>, generation: u64) {
    if let Some(scratch) = shared.borrow_mut().take_generation(generation) {
        remove_scratch(scratch);
    }
}

async fn remove_scratch_generation_async(shared: &Rc<RefCell<ScratchSlot>>, generation: u64) {
    let scratch = shared.borrow_mut().take_generation(generation);
    if let Some(scratch) = scratch {
        remove_scratch_async(scratch).await;
    }
}

pub(crate) fn resolve_lenient(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| path.to_path_buf(), |cwd| cwd.join(path))
    };
    let mut resolved = PathBuf::new();
    let mut pending: VecDeque<OsString> = VecDeque::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(prefix) => resolved.push(prefix.as_os_str()),
            Component::RootDir => resolved.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => pending.push_back(OsString::from("..")),
            Component::Normal(part) => pending.push_back(part.to_os_string()),
        }
    }
    let mut symlinks_followed = 0usize;
    while let Some(part) = pending.pop_front() {
        if part == ".." {
            let _ = resolved.pop();
            continue;
        }
        resolved.push(&part);
        if symlinks_followed < MAX_SYMLINK_DEPTH
            && let Ok(target) = std::fs::read_link(&resolved)
        {
            symlinks_followed += 1;
            let mut replacement = Vec::new();
            if target.is_absolute() {
                resolved.clear();
                for component in target.components() {
                    match component {
                        Component::Prefix(prefix) => resolved.push(prefix.as_os_str()),
                        Component::RootDir => resolved.push(Component::RootDir.as_os_str()),
                        Component::CurDir => {}
                        Component::ParentDir => replacement.push(OsString::from("..")),
                        Component::Normal(name) => replacement.push(name.to_os_string()),
                    }
                }
            } else {
                let _ = resolved.pop();
                for component in target.components() {
                    match component {
                        Component::Prefix(_) | Component::RootDir | Component::CurDir => {}
                        Component::ParentDir => replacement.push(OsString::from("..")),
                        Component::Normal(name) => replacement.push(name.to_os_string()),
                    }
                }
            }
            for item in replacement.into_iter().rev() {
                pending.push_front(item);
            }
        }
    }
    resolved
}

pub(crate) fn claim_private_profile(
    persistent_profile_dir: &Path,
    scratch: Scratch,
) -> Result<(PreparedInstallation, Scratch), Failure> {
    if persistent_profile_dir.exists() {
        let installation = match prepare(&PrivateFs, persistent_profile_dir) {
            Ok(installation) => installation,
            Err(error) => {
                remove_scratch(scratch);
                return Err(from_prepare_error(error));
            }
        };
        match scratch.claim_profile(&PrivateFs, installation) {
            Ok((claimed, _)) => Ok((claimed, scratch)),
            Err(error) => {
                remove_scratch(scratch);
                Err(from_prepare_error(error))
            }
        }
    } else {
        let persistent = resolve_lenient(persistent_profile_dir);
        let profile = resolve_lenient(&scratch.profile());
        if profile.starts_with(&persistent) {
            remove_scratch(scratch);
            return Err(Failure::PrivateProfileInsidePersistent);
        }
        match prepare(&PrivateFs, &scratch.profile()) {
            Ok(claimed) => Ok((claimed, scratch)),
            Err(error) => {
                remove_scratch(scratch);
                Err(from_prepare_error(error))
            }
        }
    }
}

pub(crate) trait PrivateLifecycle {
    fn start<'a>(
        &'a mut self,
        adapter: Rc<Adapter>,
        request: Rc<Request>,
    ) -> LocalBoxFuture<'a, Result<(Rc<ExtensionChannel>, FrameSource), Failure>>;
    fn stop<'a>(&'a mut self) -> LocalBoxFuture<'a, Result<(), Failure>>;
    fn abort_exit_watch(&mut self);
    fn has_instance(&self) -> bool;
}

pub(crate) struct PrivateBrowser {
    driver: Option<Box<dyn PrivateLifecycle>>,
    channel: Option<Rc<ExtensionChannel>>,
    stream_source: FrameSource,
    generation: u64,
    scratch: Rc<RefCell<ScratchSlot>>,
    #[cfg(test)]
    running_override: Option<Rc<Cell<bool>>>,
    #[cfg(test)]
    probe_override: Option<ProbeOverride>,
}

impl Drop for PrivateBrowser {
    fn drop(&mut self) {
        if let Some(driver) = self.driver.as_mut() {
            driver.abort_exit_watch();
        }
        if let Some(channel) = self.channel.take() {
            channel.close();
        }
        remove_shared_scratch_sync(&self.scratch);
    }
}

impl PrivateBrowser {
    pub(crate) fn new(config: &Config, machine: Option<SharedMachine>) -> Self {
        let scratch = Rc::new(RefCell::new(ScratchSlot::default()));
        if config.scripted_browser.is_some() {
            return Self {
                driver: Some(Box::new(ScriptedPrivateLifecycle {
                    config: config.clone(),
                    scratch_factory: default_scratch_factory(),
                    scratch: Rc::clone(&scratch),
                    channel: None,
                    child_pid: None,
                    exit_rx: None,
                    exit_watch: None,
                })),
                channel: None,
                stream_source: FrameSource::Snapshot,
                generation: 0,
                scratch,
                #[cfg(test)]
                running_override: None,
                #[cfg(test)]
                probe_override: None,
            };
        }
        Self::real_with(
            config,
            machine,
            Arc::new(PsProcessTable::from_process_environment()),
            Arc::new(SystemClock::default()),
            default_scratch_factory(),
        )
    }

    pub(crate) fn real_with<T, C>(
        config: &Config,
        machine: Option<SharedMachine>,
        table: Arc<T>,
        clock: Arc<C>,
        scratch_factory: ScratchFactory,
    ) -> Self
    where
        T: ProcessTable + Send + Sync + 'static,
        C: GuardClock + Send + Sync + 'static,
    {
        let scratch = Rc::new(RefCell::new(ScratchSlot::default()));
        Self {
            driver: Some(Box::new(RealPrivateLifecycle {
                config: config.clone(),
                machine,
                table,
                clock,
                scratch_factory,
                scratch: Rc::clone(&scratch),
                channel: None,
                processes: None,
                child_pid: None,
                exit_rx: None,
                exit_watch: None,
            })),
            channel: None,
            stream_source: FrameSource::Snapshot,
            generation: 0,
            scratch,
            #[cfg(test)]
            running_override: None,
            #[cfg(test)]
            probe_override: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn fake(
        driver: Box<dyn PrivateLifecycle>,
        running_override: Rc<Cell<bool>>,
        probe_override: Option<ProbeOverride>,
        scratch: Rc<RefCell<ScratchSlot>>,
    ) -> Self {
        Self {
            driver: Some(driver),
            channel: None,
            stream_source: FrameSource::Snapshot,
            generation: 0,
            scratch,
            running_override: Some(running_override),
            probe_override,
        }
    }

    pub(crate) fn channel(&self) -> Option<Rc<ExtensionChannel>> {
        self.channel.clone()
    }

    pub(crate) fn stream_source(&self) -> FrameSource {
        self.stream_source
    }

    pub(crate) fn set_stream_source(&mut self, stream_source: FrameSource) {
        self.stream_source = stream_source;
    }

    pub(crate) fn is_running(&self) -> bool {
        #[cfg(test)]
        if let Some(running) = &self.running_override {
            return running.get()
                && self
                    .channel
                    .as_ref()
                    .is_some_and(|channel| channel.is_open());
        }
        self.channel
            .as_ref()
            .is_some_and(|channel| channel.is_open())
    }

    pub(crate) fn has_stale_state(&self) -> bool {
        self.channel.is_some()
            || self.scratch.borrow().is_some()
            || self
                .driver
                .as_ref()
                .is_some_and(|driver| driver.has_instance())
    }

    pub(crate) fn profile_dir(&self) -> Option<PathBuf> {
        self.scratch.borrow().profile_dir()
    }

    #[cfg(test)]
    pub(crate) fn scratch_path(&self) -> Option<PathBuf> {
        self.scratch.borrow().path()
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn set_channel(&mut self, channel: Option<Rc<ExtensionChannel>>) {
        if channel.is_some() {
            self.generation = self.generation.saturating_add(1);
        } else {
            self.stream_source = FrameSource::Snapshot;
        }
        self.channel = channel;
    }

    pub(crate) fn take_driver(&mut self) -> Option<Box<dyn PrivateLifecycle>> {
        self.driver.take()
    }

    pub(crate) fn restore_driver(&mut self, driver: Box<dyn PrivateLifecycle>) {
        self.driver = Some(driver);
    }

    pub(crate) fn cleanup_scratch_sync(&self) {
        remove_shared_scratch_sync(&self.scratch);
    }

    pub(crate) fn scratch_slot(&self) -> Rc<RefCell<ScratchSlot>> {
        Rc::clone(&self.scratch)
    }
}

struct ChildExitWatch {
    pid: Option<u32>,
    exit_rx: watch::Receiver<Option<()>>,
    task: JoinHandle<()>,
}

fn spawn_exit_watch(
    mut child: Child,
    scratch: Rc<RefCell<ScratchSlot>>,
    generation: u64,
) -> ChildExitWatch {
    let pid = child.id();
    let (exit_tx, exit_rx) = watch::channel(None);
    let task = tokio::task::spawn_local(async move {
        let _ = child.wait().await;
        exit_tx.send_replace(Some(()));
        remove_scratch_generation_async(&scratch, generation).await;
    });
    ChildExitWatch { pid, exit_rx, task }
}

fn terminate_pid(pid: Option<u32>) {
    if let Some(pid) = pid
        .and_then(|pid| i32::try_from(pid).ok())
        .and_then(Pid::from_raw)
    {
        let _ = kill_process(pid, Signal::TERM);
    }
}

fn kill_pid(pid: Option<u32>) {
    if let Some(pid) = pid
        .and_then(|pid| i32::try_from(pid).ok())
        .and_then(Pid::from_raw)
    {
        let _ = kill_process(pid, Signal::KILL);
    }
}

async fn wait_exit(exit_rx: &mut watch::Receiver<Option<()>>, limit: Duration) -> bool {
    clock::within(limit, exit_rx.wait_for(Option::is_some))
        .await
        .is_some()
}

struct ScratchDropGuard {
    scratch: Rc<RefCell<ScratchSlot>>,
    generation: u64,
    armed: Cell<bool>,
}

impl ScratchDropGuard {
    fn new(scratch: Rc<RefCell<ScratchSlot>>, generation: u64) -> Self {
        Self {
            scratch,
            generation,
            armed: Cell::new(true),
        }
    }

    fn disarm(&self) {
        self.armed.set(false);
    }
}

impl Drop for ScratchDropGuard {
    fn drop(&mut self) {
        if self.armed.get() {
            remove_scratch_generation_sync(&self.scratch, self.generation);
        }
    }
}

struct ScriptedPrivateLifecycle {
    config: Config,
    scratch_factory: ScratchFactory,
    scratch: Rc<RefCell<ScratchSlot>>,
    channel: Option<Rc<ExtensionChannel>>,
    child_pid: Option<u32>,
    exit_rx: Option<watch::Receiver<Option<()>>>,
    exit_watch: Option<JoinHandle<()>>,
}

impl PrivateLifecycle for ScriptedPrivateLifecycle {
    fn abort_exit_watch(&mut self) {
        if let Some(watch) = self.exit_watch.take() {
            watch.abort();
        }
    }

    fn has_instance(&self) -> bool {
        self.channel.is_some()
            || self.child_pid.is_some()
            || self.exit_rx.is_some()
            || self.exit_watch.is_some()
            || self.scratch.borrow().is_some()
    }

    fn start<'a>(
        &'a mut self,
        adapter: Rc<Adapter>,
        request: Rc<Request>,
    ) -> LocalBoxFuture<'a, Result<(Rc<ExtensionChannel>, FrameSource), Failure>> {
        Box::pin(async move {
            let scratch = (self.scratch_factory)()?;
            let persistent_profile_dir = self.config.profile_dir();
            let (_, scratch) =
                run_blocking(move || claim_private_profile(&persistent_profile_dir, scratch))
                    .await?;
            let (generation, previous) = self.scratch.borrow_mut().install(scratch);
            if let Some(previous) = previous {
                remove_scratch_async(previous).await;
            }
            let scratch_guard = ScratchDropGuard::new(Rc::clone(&self.scratch), generation);

            let executable = self
                .config
                .scripted_browser
                .as_deref()
                .ok_or(Failure::Unsupported(Operation::CreateTab))?;
            let channel_parent = self
                .config
                .channel_parent
                .clone()
                .unwrap_or_else(default_channel_parent);
            let listener =
                ChannelListener::open(&channel_parent).map_err(|error| not_started(&error))?;
            let mut process = spawn_scripted(executable, &listener.path())
                .map_err(|error| not_started(&error))?;
            let connected = connect_scripted(
                &adapter,
                &request,
                &listener,
                &mut process,
                self.config.launch_timeout,
                self.config.handshake_timeout,
            )
            .await;
            drop(listener);
            match connected {
                Ok((stream, decoder)) => {
                    let (channel, reader) = ExtensionChannel::establish(stream, decoder);
                    let reader_channel = Rc::clone(&channel);
                    let reader_adapter = Rc::clone(&adapter);
                    tokio::task::spawn_local(async move {
                        reader
                            .run(
                                &reader_channel,
                                |event| {
                                    if reader_adapter.is_active_channel_for(
                                        BrowserKind::Private,
                                        &reader_channel,
                                    ) {
                                        reader_adapter.extension_event(BrowserKind::Private, event);
                                    }
                                },
                                |header, payload| {
                                    if reader_adapter.is_active_channel_for(
                                        BrowserKind::Private,
                                        &reader_channel,
                                    ) {
                                        reader_adapter.extension_binary(
                                            BrowserKind::Private,
                                            &reader_channel,
                                            header,
                                            payload,
                                        );
                                    }
                                },
                            )
                            .await;
                        reader_adapter.channel_closed(BrowserKind::Private, &reader_channel);
                    });
                    if let Some(old_watch) = self.exit_watch.take() {
                        old_watch.abort();
                    }
                    let watch = spawn_exit_watch(process, Rc::clone(&self.scratch), generation);
                    let source = if self.config.is_patched()
                        && self.config.patch_gates.get(FRAME_CAPTURE_GATE) == Some("1")
                    {
                        FrameSource::Compositor
                    } else {
                        FrameSource::Snapshot
                    };
                    self.channel = Some(Rc::clone(&channel));
                    self.child_pid = watch.pid;
                    self.exit_rx = Some(watch.exit_rx);
                    self.exit_watch = Some(watch.task);
                    scratch_guard.disarm();
                    Ok((channel, source))
                }
                Err(failure) => {
                    let _ = process.start_kill();
                    let exited = clock::within(KILLED_EXIT, process.wait()).await.is_some();
                    remove_scratch_generation_async(&self.scratch, generation).await;
                    scratch_guard.disarm();
                    if exited {
                        Err(failure)
                    } else {
                        Err(Failure::StartLeftAProcess)
                    }
                }
            }
        })
    }

    fn stop<'a>(&'a mut self) -> LocalBoxFuture<'a, Result<(), Failure>> {
        Box::pin(async move {
            let channel = self.channel.take();
            let pid = self.child_pid.take();
            let mut exit_rx = self.exit_rx.take();
            let exit_watch = self.exit_watch.take();
            let mut exited = true;
            if let Some(exit_rx) = exit_rx.as_mut() {
                let asked = match &channel {
                    Some(channel) if channel.is_open() => {
                        let leaving = async {
                            quit(channel).await;
                            exit_rx.wait_for(Option::is_some).await.is_ok()
                        };
                        clock::within(GRACEFUL_EXIT, leaving).await.unwrap_or(false)
                    }
                    Some(_) | None => false,
                };
                if !asked {
                    kill_pid(pid);
                    exited = wait_exit(exit_rx, KILLED_EXIT).await;
                }
            }
            if let Some(channel) = channel {
                channel.close();
            }
            if let Some(watch) = exit_watch {
                watch.abort();
                let _ = watch.await;
            }
            remove_shared_scratch_async(&self.scratch).await;
            if exited {
                Ok(())
            } else {
                Err(Failure::DidNotExit)
            }
        })
    }
}

struct RealPrivateLifecycle<T, C>
where
    T: ProcessTable + Send + Sync + 'static,
    C: GuardClock + Send + Sync + 'static,
{
    config: Config,
    machine: Option<SharedMachine>,
    table: Arc<T>,
    clock: Arc<C>,
    scratch_factory: ScratchFactory,
    scratch: Rc<RefCell<ScratchSlot>>,
    channel: Option<Rc<ExtensionChannel>>,
    processes: Option<Arc<StdMutex<BrowserProcesses>>>,
    child_pid: Option<u32>,
    exit_rx: Option<watch::Receiver<Option<()>>>,
    exit_watch: Option<JoinHandle<()>>,
}

impl<T, C> RealPrivateLifecycle<T, C>
where
    T: ProcessTable + Send + Sync + 'static,
    C: GuardClock + Send + Sync + 'static,
{
    async fn close_tracked_processes(
        &self,
        processes: &Arc<StdMutex<BrowserProcesses>>,
        pid: Option<u32>,
        channel: Option<&Rc<ExtensionChannel>>,
        mut exit_rx: Option<&mut watch::Receiver<Option<()>>>,
        mut child: Option<&mut Child>,
    ) -> bool {
        let table = Arc::clone(&self.table);
        let clock = Arc::clone(&self.clock);
        let window = {
            let processes = Arc::clone(processes);
            let table = Arc::clone(&table);
            let clock = Arc::clone(&clock);
            run_blocking(move || {
                Ok(processes
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .begin_close_scratch(&*table, &*clock))
            })
            .await
            .ok()
            .and_then(Result::ok)
        };
        let Some(window) = window else {
            return true;
        };
        let graceful_limit = self.config.shutdown_policy.graceful_timeout();
        if let Some(child_ref) = child.as_mut() {
            let step = async {
                match channel {
                    None => terminate_pid(child_ref.id()),
                    Some(ch) if ch.is_open() => {
                        let _ = clock::within(QUIT_LIMIT, quit(ch)).await;
                    }
                    Some(_) => {}
                }
                let _ = child_ref.wait().await;
            };
            let _ = clock::within(graceful_limit, step).await;
        } else if let Some(exit_rx_ref) = exit_rx.as_mut() {
            let step = async {
                match channel {
                    None => terminate_pid(pid),
                    Some(ch) if ch.is_open() => {
                        let _ = clock::within(QUIT_LIMIT, quit(ch)).await;
                    }
                    Some(_) => {}
                }
                let _ = exit_rx_ref.wait_for(Option::is_some).await;
            };
            let _ = clock::within(graceful_limit, step).await;
        }
        let outcome = {
            let processes = Arc::clone(processes);
            run_blocking(move || {
                Ok(processes
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .finish_close(window, &*table, &*clock))
            })
            .await
            .ok()
            .and_then(Result::ok)
        };
        matches!(outcome, Some(CloseOutcome::Exited { .. }))
    }

    async fn release_failed_launch(
        &mut self,
        failure: Failure,
        mut child: Option<Child>,
        channel: Option<Rc<ExtensionChannel>>,
        processes: Option<Arc<StdMutex<BrowserProcesses>>>,
        generation: u64,
    ) -> Failure {
        let child_pid = child.as_ref().and_then(Child::id);
        let mut exited = true;
        if let Some(processes) = processes {
            exited = self
                .close_tracked_processes(
                    &processes,
                    child_pid,
                    channel.as_ref(),
                    None,
                    child.as_mut(),
                )
                .await;
            if !exited {
                self.processes = Some(processes);
                self.child_pid = None;
            }
        } else if let Some(child_ref) = child.as_mut() {
            terminate_pid(child_ref.id());
            if clock::within(EXIT_REAP_LIMIT, child_ref.wait())
                .await
                .is_none()
            {
                let _ = child_ref.start_kill();
                exited = clock::within(KILLED_EXIT, child_ref.wait()).await.is_some();
            }
        }
        if let Some(channel) = channel {
            channel.close();
        }
        if exited && let Some(child_ref) = child.as_mut() {
            let _ = clock::within(EXIT_REAP_LIMIT, child_ref.wait()).await;
        }
        remove_scratch_generation_async(&self.scratch, generation).await;
        if exited {
            failure
        } else {
            Failure::StartLeftAProcess
        }
    }
}

impl<T, C> PrivateLifecycle for RealPrivateLifecycle<T, C>
where
    T: ProcessTable + Send + Sync + 'static,
    C: GuardClock + Send + Sync + 'static,
{
    fn abort_exit_watch(&mut self) {
        if let Some(watch) = self.exit_watch.take() {
            watch.abort();
        }
    }

    fn has_instance(&self) -> bool {
        self.channel.is_some()
            || self.exit_rx.is_some()
            || self.exit_watch.is_some()
            || self.scratch.borrow().is_some()
    }

    fn start<'a>(
        &'a mut self,
        adapter: Rc<Adapter>,
        request: Rc<Request>,
    ) -> LocalBoxFuture<'a, Result<(Rc<ExtensionChannel>, FrameSource), Failure>> {
        Box::pin(async move {
            admitted(&request)?;
            if let Some(stuck_processes) = self.processes.take() {
                self.child_pid = None;
                let closed = adapter
                    .bounded(&request, async {
                        Ok(self
                            .close_tracked_processes(&stuck_processes, None, None, None, None)
                            .await)
                    })
                    .await;
                match closed {
                    Ok(true) => {}
                    Ok(false) => {
                        self.processes = Some(stuck_processes);
                        return Err(Failure::DidNotExit);
                    }
                    Err(failure) => {
                        self.processes = Some(stuck_processes);
                        return Err(failure);
                    }
                }
            }
            let scratch = (self.scratch_factory)()?;
            let persistent_profile_dir = self.config.profile_dir();
            let (claimed, scratch) =
                run_blocking(move || claim_private_profile(&persistent_profile_dir, scratch))
                    .await?;
            let profile_dir = scratch.profile();
            let browser_home = scratch.browser_home();
            let (generation, previous) = self.scratch.borrow_mut().install(scratch);
            if let Some(previous) = previous {
                remove_scratch_async(previous).await;
            }
            let scratch_guard = ScratchDropGuard::new(Rc::clone(&self.scratch), generation);

            let config_meta = self.config.clone();
            let pinned = adapter.pinned_release();
            let prepared_meta = adapter
                .bounded(&request, async move {
                    run_blocking(move || {
                        let platform = LaunchPlatform::current();
                        let app = find_app_checked(&config_meta.browser_dir, platform)
                            .map_err(|error| from_launch_error(&error))?;
                        let release = read_release(&app, platform)
                            .map_err(|error| from_launch_error(&error))?;
                        let expected = config_meta.expected_release.as_ref().or(pinned.as_ref());
                        if let Some(expected) = expected
                            && release != *expected
                        {
                            return Err(Failure::launch(
                                LaunchFailureCause::BrowserVersionMismatch,
                                format!(
                                    "the browser on disk is Firefox {} build {}, not the {} build {} \
                                     the broker started with; restart the broker",
                                    release.version,
                                    release.build_id,
                                    expected.version,
                                    expected.build_id
                                ),
                            ));
                        }
                        let addons =
                            read_addons(&config_meta.addon_paths, config_meta.disable_addons)
                                .map_err(|error| from_launch_error(&error))?;
                        if config_meta.is_patched() {
                            check_patched_build(
                                &app,
                                &release,
                                config_meta.parsed_release_line(),
                                platform,
                            )
                            .map_err(|error| from_launch_error(&error))?;
                        }
                        Ok((platform, app, release, addons))
                    })
                    .await
                })
                .await;
            let (platform, app, release, addons) = match prepared_meta {
                Ok(meta) => meta,
                Err(failure) => {
                    remove_scratch_generation_async(&self.scratch, generation).await;
                    scratch_guard.disarm();
                    return Err(failure);
                }
            };
            adapter.pin_release_if_unset(&release);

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
                        Err(failure) => {
                            remove_scratch_generation_async(&self.scratch, generation).await;
                            scratch_guard.disarm();
                            return Err(failure);
                        }
                    }
                }
                None => self.config.machine_identity.clone(),
            };

            let build = if self.config.is_patched() {
                Build::Patched(Box::new(PatchedBuild {
                    app: app.clone(),
                    gates: self.config.patch_gates.clone(),
                    identity,
                }))
            } else {
                Build::Signed
            };
            let launch_config = LaunchConfig {
                platform,
                build: build.clone(),
                profile_dir: profile_dir.clone(),
                browser_home: browser_home.clone(),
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
                    remove_scratch_generation_async(&self.scratch, generation).await;
                    scratch_guard.disarm();
                    return Err(from_launch_error(&LaunchError::OsAt {
                        path: channel_parent,
                        source,
                    }));
                }
            };
            let launch = match plan_launch(
                &launch_config,
                addons.clone(),
                &listener.path(),
                std::env::vars_os(),
                &SystemWallClock,
            ) {
                Ok(launch) => launch,
                Err(error) => {
                    remove_scratch_generation_async(&self.scratch, generation).await;
                    scratch_guard.disarm();
                    return Err(from_launch_error(&error));
                }
            };

            let app_copy_home = self
                .config
                .firefox_app_copy_dir
                .clone()
                .unwrap_or_else(|| self.config.browser_home());
            let prep_browser_home = browser_home.clone();
            let prep_app = app.clone();
            let prep_addons = addons.clone();
            let prep_phishing = self.config.phishing_list.clone();
            let prep_prefs = launch.prefs.clone();
            let prep_policies = launch.policies.clone();
            let mut prep_task = tokio::task::spawn_blocking(move || {
                prepare_profile_files_into(
                    claimed,
                    &prep_browser_home,
                    Some(&app_copy_home),
                    &prep_app,
                    &prep_addons,
                    prep_phishing.as_deref(),
                    &prep_prefs,
                    &prep_policies,
                )
            });
            let mut prep_finished = false;
            let prepared_files = adapter
                .bounded(&request, async {
                    let outcome = (&mut prep_task).await;
                    prep_finished = true;
                    match outcome {
                        Ok(result) => result,
                        Err(error) => Err(Failure::BrowserCrashed(error.to_string())),
                    }
                })
                .await;
            let prepared_files = match prepared_files {
                Ok(()) => admitted(&request),
                Err(failure) => {
                    if !prep_finished {
                        let _ = prep_task.await;
                    }
                    Err(failure)
                }
            };
            if let Err(failure) = prepared_files {
                remove_scratch_generation_async(&self.scratch, generation).await;
                scratch_guard.disarm();
                return Err(failure);
            }

            let (stdout, stderr) = match browser_output_stdio(self.config.browser_output.as_deref())
            {
                Ok(streams) => streams,
                Err(source) => {
                    remove_scratch_generation_async(&self.scratch, generation).await;
                    scratch_guard.disarm();
                    let error = match &self.config.browser_output {
                        Some(path) => LaunchError::OsAt {
                            path: path.clone(),
                            source,
                        },
                        None => LaunchError::Os(source),
                    };
                    return Err(from_launch_error(&error));
                }
            };
            let Some(executable) = launch.arguments.first() else {
                remove_scratch_generation_async(&self.scratch, generation).await;
                scratch_guard.disarm();
                return Err(Failure::BrowserCrashed(
                    "launch plan carries no executable".to_owned(),
                ));
            };
            let processes = Arc::new(StdMutex::new(BrowserProcesses::new(
                &profile_dir,
                std::process::id(),
                self.config.shutdown_policy,
            )));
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
                    remove_scratch_generation_async(&self.scratch, generation).await;
                    scratch_guard.disarm();
                    return Err(from_launch_error(&LaunchError::OsAt {
                        path: PathBuf::from(executable),
                        source,
                    }));
                }
            };
            let expected_pid = child.id();

            let experiment = experiment_path(&profile_dir);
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
                Err(failure) => {
                    scratch_guard.disarm();
                    return Err(self
                        .release_failed_launch(
                            failure,
                            Some(child),
                            None,
                            Some(processes),
                            generation,
                        )
                        .await);
                }
            };

            let (channel, reader) = ExtensionChannel::establish(stream, decoder);
            let reader_channel = Rc::clone(&channel);
            let reader_adapter = Rc::clone(&adapter);
            tokio::task::spawn_local(async move {
                reader
                    .run(
                        &reader_channel,
                        |event| {
                            if reader_adapter
                                .is_active_channel_for(BrowserKind::Private, &reader_channel)
                            {
                                reader_adapter.extension_event(BrowserKind::Private, event);
                            }
                        },
                        |header, payload| {
                            if reader_adapter
                                .is_active_channel_for(BrowserKind::Private, &reader_channel)
                            {
                                reader_adapter.extension_binary(
                                    BrowserKind::Private,
                                    &reader_channel,
                                    header,
                                    payload,
                                );
                            }
                        },
                    )
                    .await;
                reader_adapter.channel_closed(BrowserKind::Private, &reader_channel);
            });

            let report = match launch_rpc(
                &adapter,
                &request,
                &channel,
                &FirefoxCommand::StartupReport,
            )
            .await
            {
                Ok(report) => report,
                Err(failure) => {
                    scratch_guard.disarm();
                    return Err(self
                        .release_failed_launch(
                            failure,
                            Some(child),
                            Some(channel),
                            Some(processes),
                            generation,
                        )
                        .await);
                }
            };
            let Some(expected_pid) = expected_pid else {
                scratch_guard.disarm();
                return Err(self
                    .release_failed_launch(
                        Failure::ExitedWhileStarting,
                        Some(child),
                        Some(channel),
                        Some(processes),
                        generation,
                    )
                    .await);
            };
            let report = wire_to_protocol_value(&report);
            let patches = match check_startup_report(
                &report,
                &build,
                &release,
                expected_pid,
                launch.web_serial,
            ) {
                Ok(patches) => patches,
                Err(error) => {
                    scratch_guard.disarm();
                    return Err(self
                        .release_failed_launch(
                            from_launch_error(&error),
                            Some(child),
                            Some(channel),
                            Some(processes),
                            generation,
                        )
                        .await);
                }
            };

            let download_limit = FirefoxCommand::DownloadLimit {
                max_bytes: u64::try_from(DOWNLOAD_MAX_BYTES).unwrap_or(u64::MAX),
            };
            if let Err(failure) = launch_rpc(&adapter, &request, &channel, &download_limit).await {
                scratch_guard.disarm();
                return Err(self
                    .release_failed_launch(
                        failure,
                        Some(child),
                        Some(channel),
                        Some(processes),
                        generation,
                    )
                    .await);
            }

            let data_watch = FirefoxCommand::DataWatch(DataWatch::default_watch());
            if let Err(failure) = launch_rpc(&adapter, &request, &channel, &data_watch).await {
                scratch_guard.disarm();
                return Err(self
                    .release_failed_launch(
                        failure,
                        Some(child),
                        Some(channel),
                        Some(processes),
                        generation,
                    )
                    .await);
            }

            {
                let processes = Arc::clone(&processes);
                let table = Arc::clone(&self.table);
                let _ = run_blocking(move || {
                    processes
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .adopt(&*table);
                    Ok(())
                })
                .await;
            }

            if let Some(old_watch) = self.exit_watch.take() {
                old_watch.abort();
            }
            let watch = spawn_exit_watch(child, Rc::clone(&self.scratch), generation);
            let source = if self.config.is_patched() {
                stream_source(patches.as_ref(), &self.config.patch_gates)
            } else {
                FrameSource::Snapshot
            };
            self.channel = Some(Rc::clone(&channel));
            self.processes = Some(processes);
            self.child_pid = watch.pid;
            self.exit_rx = Some(watch.exit_rx);
            self.exit_watch = Some(watch.task);
            scratch_guard.disarm();
            Ok((channel, source))
        })
    }

    fn stop<'a>(&'a mut self) -> LocalBoxFuture<'a, Result<(), Failure>> {
        Box::pin(async move {
            let channel = self.channel.take();
            let processes = self.processes.take();
            let pid = self.child_pid.take();
            let mut exit_rx = self.exit_rx.take();
            let exit_watch = self.exit_watch.take();

            let mut exited = true;
            if let Some(processes) = processes {
                exited = self
                    .close_tracked_processes(
                        &processes,
                        pid,
                        channel.as_ref(),
                        exit_rx.as_mut(),
                        None,
                    )
                    .await;
                if !exited {
                    self.processes = Some(processes);
                    self.child_pid = None;
                }
            } else if let Some(exit_rx_ref) = exit_rx.as_mut() {
                if let Some(ch) = &channel
                    && ch.is_open()
                {
                    let _ = clock::within(QUIT_LIMIT, quit(ch)).await;
                }
                if !wait_exit(exit_rx_ref, self.config.shutdown_policy.graceful_timeout()).await {
                    kill_pid(pid);
                    exited = wait_exit(exit_rx_ref, KILLED_EXIT).await;
                }
            }
            if let Some(channel) = channel {
                channel.close();
            }
            if exited && let Some(exit_rx_ref) = exit_rx.as_mut() {
                let _ = wait_exit(exit_rx_ref, EXIT_REAP_LIMIT).await;
            }
            if let Some(watch) = exit_watch {
                watch.abort();
                let _ = watch.await;
            }
            remove_shared_scratch_async(&self.scratch).await;
            if exited {
                Ok(())
            } else {
                Err(Failure::DidNotExit)
            }
        })
    }
}

struct DriverGuard {
    adapter: Rc<Adapter>,
    driver: Option<Box<dyn PrivateLifecycle>>,
    clean_on_drop: bool,
}

impl DriverGuard {
    fn restore(mut self) {
        self.clean_on_drop = false;
        if let Some(driver) = self.driver.take() {
            self.adapter.private.borrow_mut().restore_driver(driver);
        }
    }
}

impl Drop for DriverGuard {
    fn drop(&mut self) {
        if let Some(mut driver) = self.driver.take() {
            if self.clean_on_drop {
                driver.abort_exit_watch();
            }
            self.adapter.private.borrow_mut().restore_driver(driver);
        }
        if self.clean_on_drop {
            if let Some(channel) = self.adapter.private.borrow_mut().channel.take() {
                channel.close();
            }
            self.adapter.private.borrow().cleanup_scratch_sync();
        }
    }
}

pub(crate) struct PrivateOpeningGuard {
    adapter: Rc<Adapter>,
}

impl PrivateOpeningGuard {
    pub(crate) fn new(adapter: Rc<Adapter>) -> Self {
        Self { adapter }
    }
}

impl Drop for PrivateOpeningGuard {
    fn drop(&mut self) {
        {
            let mut state = self.adapter.private_state.borrow_mut();
            state.opening = state.opening.saturating_sub(1);
        }
        self.adapter.note_private_closed();
    }
}

pub(crate) struct JarOpeningGuard {
    adapter: Rc<Adapter>,
    name: String,
    entry_id: u64,
}

impl JarOpeningGuard {
    pub(crate) fn new(adapter: Rc<Adapter>, name: String, entry_id: u64) -> Self {
        Self {
            adapter,
            name,
            entry_id,
        }
    }
}

impl Drop for JarOpeningGuard {
    fn drop(&mut self) {
        let to_close = self
            .adapter
            .private_jars
            .borrow_mut()
            .finish_opening(&self.name, self.entry_id);
        if let Some(context) = to_close {
            self.adapter.spawn_close_jar(context);
        }
    }
}

fn span_duration(span: Span) -> Duration {
    Duration::from_micros(span.as_micros())
}

fn duration_span(duration: Duration) -> Span {
    Span::from_micros(u64::try_from(duration.as_micros()).unwrap_or(u64::MAX))
}

impl Adapter {
    pub(crate) fn private_running(&self) -> bool {
        self.private.borrow().is_running()
    }

    pub(crate) fn spawn_close_jar(self: &Rc<Self>, context: u64) {
        let Some(channel) = self
            .private
            .borrow()
            .channel()
            .filter(|channel| channel.is_open())
        else {
            return;
        };
        let adapter = Rc::clone(self);
        let id_cell = Rc::new(Cell::new(0u64));
        let task_id = Rc::clone(&id_cell);
        let handle = tokio::task::spawn_local(async move {
            if channel.is_open() {
                let mut params = Object::new();
                params.insert(
                    "jar",
                    betake_protocol::Value::Integer(betake_protocol::Integer::from(
                        i64::try_from(context).unwrap_or(i64::MAX),
                    )),
                );
                if let Ok(mut pending) = channel.request("close_jar", params)
                    && clock::within(CLOSE_JAR_LIMIT, pending.reply())
                        .await
                        .is_none()
                {
                    pending.abandon();
                }
            }
            let id = task_id.get();
            if id != 0 {
                adapter.private_jars.borrow_mut().finish_closing(id);
            }
        });
        let id = self.private_jars.borrow_mut().track_closing(handle);
        id_cell.set(id);
    }

    pub(crate) fn note_private_failure(&self) {
        let now = self.now();
        let mut state = self.private_state.borrow_mut();
        state.failures = state.failures.saturating_add(1);
        let delay = state.supervision.restart_delay(state.failures);
        state.next_start_at = Some(now + span_duration(delay));
    }

    pub(crate) fn note_private_closed(self: &Rc<Self>) {
        if self.tabs.borrow().has_private_tabs()
            || self.private_state.borrow().opening > 0
            || !self.private_running()
        {
            return;
        }
        let now = self.now();
        let mut state = self.private_state.borrow_mut();
        state.idle_since = now;
        if state.idle_task.as_ref().is_none_or(JoinHandle::is_finished) {
            let adapter = Rc::clone(self);
            state.idle_task = Some(tokio::task::spawn_local(async move {
                adapter.stop_when_idle().await;
            }));
        }
    }

    async fn stop_when_idle(self: Rc<Self>) {
        loop {
            let target = {
                let state = self.private_state.borrow();
                state.idle_since + state.idle_stop
            };
            self.sleep_until(target).await;
            let _guard = self.private_lock.lock().await;
            let is_idle =
                !self.tabs.borrow().has_private_tabs() && self.private_state.borrow().opening == 0;
            if !is_idle || !self.private_running() {
                return;
            }
            let target = {
                let state = self.private_state.borrow();
                state.idle_since + state.idle_stop
            };
            if self.now() >= target {
                {
                    let mut state = self.private_state.borrow_mut();
                    state.failures = 0;
                    state.next_start_at = None;
                }
                let _ = self.stop_private_locked(PrivateCaller::Idle).await;
                return;
            }
        }
    }

    async fn watch_private(self: Rc<Self>, generation: u64) {
        loop {
            let interval = span_duration(self.private_state.borrow().supervision.watchdog_interval);
            self.sleep_until(self.now() + interval).await;
            if self.private.borrow().generation() != generation {
                return;
            }
            if !self.private_is_healthy_for(generation).await {
                self.retire_private_for(PrivateCaller::Watchdog, generation)
                    .await;
                return;
            }
        }
    }

    async fn probe_private_once(&self, limit: Duration) -> ProbeOutcome {
        #[cfg(test)]
        {
            let override_fn = self.private.borrow().probe_override.clone();
            if let Some(override_fn) = override_fn {
                return override_fn(limit).await;
            }
        }
        let Some(channel) = self
            .private
            .borrow()
            .channel()
            .filter(|channel| channel.is_open())
        else {
            return ProbeOutcome::Failed;
        };
        let Ok(mut pending) = channel.request("ping", Object::new()) else {
            return ProbeOutcome::Failed;
        };
        match clock::within(limit, pending.reply()).await {
            Some(Ok(Ok(_))) => ProbeOutcome::Healthy,
            Some(Ok(Err(_)) | Err(_)) => ProbeOutcome::Failed,
            None => {
                pending.abandon();
                ProbeOutcome::TimedOut
            }
        }
    }

    async fn private_is_healthy_for(&self, generation: u64) -> bool {
        let policy = self.private_state.borrow().supervision;
        let timeout_ms = (policy.probe_timeout.as_secs_f64() * 1000.0).round_ties_even();
        let timeout = Duration::from_millis(timeout_ms.max(1.0) as u64).max(PROBE_MIN_TIMEOUT);
        let pause = span_duration(policy.probe_retry_pause);
        for attempt in 0..policy.probe_attempts.get() {
            if attempt > 0 {
                self.sleep_until(self.now() + pause).await;
            }
            if self.private.borrow().generation() != generation {
                return true;
            }
            match self.probe_private_once(timeout).await {
                ProbeOutcome::Healthy => return true,
                ProbeOutcome::TimedOut => continue,
                ProbeOutcome::Failed => return false,
            }
        }
        false
    }

    pub(crate) fn probe_private_soon(self: &Rc<Self>) {
        let generation = self.private.borrow().generation();
        let mut state = self.private_state.borrow_mut();
        if state
            .probe_task
            .as_ref()
            .is_some_and(|task| !task.is_finished())
        {
            return;
        }
        let adapter = Rc::clone(self);
        state.probe_task = Some(tokio::task::spawn_local(async move {
            if !adapter.private_is_healthy_for(generation).await {
                adapter
                    .retire_private_for(PrivateCaller::Probe, generation)
                    .await;
            }
        }));
    }

    pub(crate) fn retire_private_soon(self: &Rc<Self>) {
        let generation = self.private.borrow().generation();
        let mut state = self.private_state.borrow_mut();
        if state
            .retire_task
            .as_ref()
            .is_some_and(|task| !task.is_finished())
        {
            return;
        }
        let adapter = Rc::clone(self);
        state.retire_task = Some(tokio::task::spawn_local(async move {
            adapter
                .retire_private_for(PrivateCaller::Retire, generation)
                .await;
        }));
    }

    #[cfg(test)]
    pub(crate) async fn retire_private(self: &Rc<Self>, caller: PrivateCaller) {
        let _guard = self.private_lock.lock().await;
        self.retire_private_locked(caller).await;
    }

    pub(crate) fn hold_private_active(self: &Rc<Self>) -> PrivateOpeningGuard {
        self.private_state.borrow_mut().opening += 1;
        PrivateOpeningGuard::new(Rc::clone(self))
    }

    async fn retire_private_for(self: &Rc<Self>, caller: PrivateCaller, expected_generation: u64) {
        let _guard = self.private_lock.lock().await;
        if self.private.borrow().generation() != expected_generation {
            return;
        }
        if !self.private_running()
            && !self.private.borrow().has_stale_state()
            && !self.tabs.borrow().has_private_tabs()
        {
            return;
        }
        self.retire_private_locked(caller).await;
    }

    async fn retire_private_locked(self: &Rc<Self>, caller: PrivateCaller) {
        let _stopping = self.enter_stopping(BrowserKind::Private);
        let lost = self.forget_all_private_tabs();
        for tab_id in lost {
            self.emit(Event::PageClosed { tab_id });
        }
        self.note_private_failure();
        let _ = self.stop_private_locked(caller).await;
    }

    pub(crate) async fn stop_private(self: &Rc<Self>) -> Result<(), Failure> {
        let _guard = self.private_lock.lock().await;
        self.stop_private_locked(PrivateCaller::External).await
    }

    fn cancel_private_tasks(&self, caller: PrivateCaller) {
        let mut state = self.private_state.borrow_mut();
        let cancel = |slot: &mut Option<JoinHandle<()>>, kind: PrivateCaller| {
            if let Some(handle) = slot.take()
                && kind != caller
            {
                handle.abort();
            }
        };
        cancel(&mut state.idle_task, PrivateCaller::Idle);
        cancel(&mut state.watchdog_task, PrivateCaller::Watchdog);
        cancel(&mut state.probe_task, PrivateCaller::Probe);
        cancel(&mut state.retire_task, PrivateCaller::Retire);
    }

    pub(crate) async fn stop_private_locked(
        self: &Rc<Self>,
        caller: PrivateCaller,
    ) -> Result<(), Failure> {
        let _stopping = self.enter_stopping(BrowserKind::Private);
        self.cancel_private_tasks(caller);
        self.end_browser_streams(BrowserKind::Private, StreamEndReason::EngineStopped)
            .await;
        self.reset_browser_tabs(BrowserKind::Private);
        let closing_jars = self.private_jars.borrow_mut().take_closing();
        for handle in &closing_jars {
            handle.abort();
        }
        let driver = self.private.borrow_mut().take_driver();
        self.private.borrow_mut().set_channel(None);
        let scratch = self.private.borrow().scratch_slot();
        let mut guard = DriverGuard {
            adapter: Rc::clone(self),
            driver,
            clean_on_drop: true,
        };
        for handle in closing_jars {
            let _ = handle.await;
        }
        let result = match guard.driver.as_mut() {
            Some(driver) => driver.stop().await,
            None => Ok(()),
        };
        remove_shared_scratch_async(&scratch).await;
        guard.restore();
        result
    }

    pub(crate) async fn ensure_private_started(
        self: &Rc<Self>,
        request: &Rc<Request>,
    ) -> Result<PrivateOpeningGuard, Failure> {
        let lock = Arc::clone(&self.private_lock);
        let _guard = self
            .bounded(request, async { Ok(lock.lock_owned().await) })
            .await?;
        admitted(request)?;
        if self.private_running() {
            self.private_state.borrow_mut().opening += 1;
            return Ok(PrivateOpeningGuard::new(Rc::clone(self)));
        }
        if self.private.borrow().has_stale_state() || self.tabs.borrow().has_private_tabs() {
            self.retire_private_locked(PrivateCaller::External).await;
        }
        let now = self.now();
        {
            let state = self.private_state.borrow();
            if let Some(next_start_at) = state.next_start_at
                && now < next_start_at
            {
                let seconds = state
                    .supervision
                    .retry_hint_seconds(duration_span(next_start_at - now));
                return Err(Failure::PrivateUnavailable(seconds));
            }
        }
        let Some(driver) = self.private.borrow_mut().take_driver() else {
            return Err(Failure::BrowserCrashed(
                "the private browser lifecycle is unavailable".to_owned(),
            ));
        };
        let mut guard = DriverGuard {
            adapter: Rc::clone(self),
            driver: Some(driver),
            clean_on_drop: true,
        };
        let started = match guard.driver.as_mut() {
            Some(driver) => driver.start(Rc::clone(self), Rc::clone(request)).await,
            None => Err(Failure::PrivateNotRunning),
        };
        guard.restore();
        match started {
            Ok((channel, source)) => {
                let generation = {
                    let mut private = self.private.borrow_mut();
                    private.set_channel(Some(channel));
                    private.set_stream_source(source);
                    private.generation()
                };
                let adapter = Rc::clone(self);
                let mut state = self.private_state.borrow_mut();
                if let Some(old_watchdog) = state.watchdog_task.take() {
                    old_watchdog.abort();
                }
                state.watchdog_task = Some(tokio::task::spawn_local(async move {
                    adapter.watch_private(generation).await;
                }));
                state.opening += 1;
                Ok(PrivateOpeningGuard::new(Rc::clone(self)))
            }
            Err(failure) => {
                self.note_private_failure();
                if self.private.borrow().has_stale_state() || self.tabs.borrow().has_private_tabs()
                {
                    let _ = self.stop_private_locked(PrivateCaller::External).await;
                }
                Err(failure)
            }
        }
    }

    pub(crate) async fn run_private<T>(
        self: &Rc<Self>,
        work: impl Future<Output = Result<T, Failure>>,
    ) -> Result<T, Failure> {
        let outcome = work.await;
        if let Err(ref failure) = outcome
            && failure.is_browser_crashed()
        {
            self.probe_private_soon();
        }
        outcome
    }

    pub(crate) async fn run_for_browser<T>(
        self: &Rc<Self>,
        browser: BrowserKind,
        work: impl Future<Output = Result<T, Failure>>,
    ) -> Result<T, Failure> {
        match browser {
            BrowserKind::Main => work.await,
            BrowserKind::Private => self.run_private(work).await,
        }
    }
}

#[cfg(test)]
#[path = "private_tests.rs"]
mod tests;
