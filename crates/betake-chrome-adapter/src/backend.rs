use std::collections::{HashMap, HashSet};
use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use betake_adapter_protocol::Bytes;
use betake_adapter_protocol::types::{
    BrowserMode, Capability, Cookie, DownloadWait, HistoryDirection, LaunchConfiguration,
    LaunchFailed, LaunchFailureCause, LoadState, MediaBody, PasskeyCredential, ShownDocument,
    ShownFile, UploadFile, WindowRoom, WindowSize,
};
use betake_cdp::protocol::browser::{
    self, Bounds, CancelDownload, DownloadBehavior, DownloadGuid, DownloadState,
    GetWindowForTarget, SetDownloadBehavior, SetWindowBounds, WindowForTarget, WindowState,
};
use betake_cdp::protocol::storage::GetCookies;
use betake_cdp::protocol::target::{
    self, BrowserContextId, CloseTarget, CreateBrowserContext, CreateTarget, DetachFromTarget,
    DisposeBrowserContext, SessionId, SetAutoAttach, SetDiscoverTargets, TargetFilterEntry,
    TargetId, TargetInfo, TargetType,
};
use betake_cdp::protocol::webauthn::AuthenticatorId;
use betake_cdp::{Browser, DIRECTORY_VARIABLE, Event as CdpEvent, EventStream, Executable, Page};
use betake_core::downloads::DOWNLOAD_MAX_BYTES;
use betake_lab_adapter::{
    Backend, BackendEvent, CapturedJson, Chosen, DialogKey, DownloadEnd, DownloadKey,
    EvaluateFailure, Evaluation, EventSink, Failure, FrameInfo, FrameKey, KeyEvent, MediaArrival,
    MediaExpectation, MouseEvent, NavigateFailure, PageKey, PasskeyHandle, ScreenshotClip,
};
use serde_json::Value;
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::download_folder::DownloadFolder;
use crate::error::{launch_failed, map_failure};
use crate::page::ChromePage;
use crate::pin::{EMPTY_IDENTITY_DIGEST, pinned_version, verify_version};

const GRACEFUL_CLOSE_TIMEOUT: Duration = Duration::from_millis(500);
const PASSKEY_POLL: Duration = Duration::from_millis(100);
const WINDOW_SETTLE: Duration = Duration::from_secs(1);
const WINDOW_POLL: Duration = Duration::from_millis(20);
const UPLOADS: &str = "betake-uploads";
const UNWRITTEN: &str = "the file could not be written for the browser";
const DOWNLOADS: &str = "betake-downloads";
const UNREAD: &str = "the download could not be read";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

enum BrowserControl {
    Barrier(oneshot::Sender<()>),
}

struct AttachedNewPage {
    cdp: Page,
    waiting_for_debugger: bool,
    url: String,
    title: String,
}

#[derive(Default)]
struct BrowserState {
    pages: HashMap<PageKey, Arc<ChromePage>>,
    targets: HashMap<TargetId, PageKey>,
    contexts: HashMap<BrowserContextId, HashSet<TargetId>>,
    target_contexts: HashMap<TargetId, BrowserContextId>,
    pending_opens: HashMap<BrowserContextId, oneshot::Sender<AttachedNewPage>>,
    closing: HashMap<TargetId, Vec<oneshot::Sender<()>>>,
    uploads: HashMap<PageKey, Vec<PathBuf>>,
    downloads: HashMap<String, ChromeDownload>,
}

struct ChromeDownload {
    guid: DownloadGuid,
    context: BrowserContextId,
    running: bool,
    too_large: bool,
}

struct Forgotten {
    page: Option<(PageKey, Arc<ChromePage>)>,
    uploads: Vec<PathBuf>,
    dispose: Option<BrowserContextId>,
    closers: Vec<oneshot::Sender<()>>,
}

impl BrowserState {
    fn clear(&mut self) -> Vec<Arc<ChromePage>> {
        self.pending_opens.clear();
        self.closing.clear();
        self.targets.clear();
        self.uploads.clear();
        self.downloads.clear();
        self.contexts.clear();
        self.target_contexts.clear();
        self.pages.drain().map(|(_, page)| page).collect()
    }

    fn track(&mut self, info: &TargetInfo) {
        if info.kind != TargetType::Page {
            return;
        }
        if let Some(context_id) = &info.browser_context_id
            && let Some(members) = self.contexts.get_mut(context_id)
        {
            members.insert(info.target_id.clone());
            self.target_contexts
                .insert(info.target_id.clone(), context_id.clone());
        }
    }

    fn forget(&mut self, target_id: &TargetId) -> Forgotten {
        let page = self
            .targets
            .remove(target_id)
            .and_then(|key| self.pages.remove(&key).map(|page| (key, page)));
        let closers = self.closing.remove(target_id).unwrap_or_default();
        let uploads = page
            .as_ref()
            .and_then(|(key, _)| self.uploads.remove(key))
            .unwrap_or_default();
        let dispose = self.target_contexts.remove(target_id).filter(|context_id| {
            let emptied = self.contexts.get_mut(context_id).is_some_and(|members| {
                members.remove(target_id);
                members.is_empty()
            });
            emptied && !self.pending_opens.contains_key(context_id)
        });
        if let Some(context_id) = &dispose {
            self.contexts.remove(context_id);
        }
        Forgotten {
            page,
            uploads,
            dispose,
            closers,
        }
    }

    fn abandon(&mut self, context_id: &BrowserContextId) {
        self.pending_opens.remove(context_id);
        for target_id in self.contexts.remove(context_id).unwrap_or_default() {
            self.target_contexts.remove(&target_id);
        }
    }
}

struct Running {
    browser: Arc<Browser>,
    scratch: PathBuf,
    downloads: Arc<DownloadFolder>,
    uploads: AtomicU64,
    events: EventSink,
    state: Arc<Mutex<BrowserState>>,
    control: mpsc::UnboundedSender<BrowserControl>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl Running {
    fn page(&self, page_key: PageKey) -> Result<Arc<ChromePage>, Failure> {
        lock(&self.state)
            .pages
            .get(&page_key)
            .cloned()
            .ok_or(Failure::Gone)
    }

    async fn window(&self, page: &ChromePage) -> Result<WindowForTarget, Failure> {
        self.browser
            .call(GetWindowForTarget {
                target_id: page.target_id().clone(),
            })
            .await
            .map_err(map_failure)
    }

    async fn resize(&self, window: &WindowForTarget, bounds: Bounds) -> Result<(), Failure> {
        self.browser
            .call(SetWindowBounds {
                window_id: window.window_id,
                bounds,
            })
            .await
            .map(drop)
            .map_err(map_failure)
    }

    async fn sync_browser_events(&self) {
        let (tx, rx) = oneshot::channel();
        if self.control.send(BrowserControl::Barrier(tx)).is_ok() {
            drop(rx.await);
        }
    }

    async fn shutdown(&self) {
        if let Some(handle) = lock(&self.task).take() {
            handle.abort();
        }
        let pages = lock(&self.state).clear();
        for page in pages {
            page.shutdown(Failure::Stopped);
        }
        drop(
            tokio::time::timeout(GRACEFUL_CLOSE_TIMEOUT, self.browser.call(browser::Close {}))
                .await,
        );
        self.browser.shutdown().await;
    }
}

#[derive(Clone, Default)]
pub struct ChromeBackend {
    executable: Option<Executable>,
    lifecycle: Arc<AsyncMutex<()>>,
    running: Arc<Mutex<Option<Arc<Running>>>>,
}

impl ChromeBackend {
    pub fn from_environment() -> Self {
        Self::default()
    }

    pub fn with_executable(executable: Executable) -> Self {
        Self {
            executable: Some(executable),
            lifecycle: Arc::new(AsyncMutex::new(())),
            running: Arc::new(Mutex::new(None)),
        }
    }

    fn resolve_executable(&self) -> Result<Executable, LaunchFailed> {
        if let Some(executable) = &self.executable {
            return Ok(executable.clone());
        }
        match Executable::from_environment() {
            Ok(Some(executable)) => Ok(executable),
            Ok(None) => Err(LaunchFailed {
                cause: LaunchFailureCause::FileMissing,
                detail: format!("{DIRECTORY_VARIABLE} is not set"),
            }),
            Err(error) => Err(launch_failed(error)),
        }
    }

    fn current(&self) -> Result<Arc<Running>, Failure> {
        lock(&self.running).clone().ok_or(Failure::Stopped)
    }

    async fn stop_running(&self) {
        let existing = lock(&self.running).take();
        if let Some(running) = existing {
            running.shutdown().await;
        }
    }
}

struct PendingOpenGuard {
    state: Arc<Mutex<BrowserState>>,
    browser: Arc<Browser>,
    context_id: Option<BrowserContextId>,
}

impl PendingOpenGuard {
    fn disarm(&mut self) {
        self.context_id = None;
    }
}

impl Drop for PendingOpenGuard {
    fn drop(&mut self) {
        let Some(context_id) = self.context_id.take() else {
            return;
        };
        lock(&self.state).abandon(&context_id);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let browser = Arc::clone(&self.browser);
            handle.spawn(async move {
                drop(
                    browser
                        .call(DisposeBrowserContext {
                            browser_context_id: context_id,
                        })
                        .await,
                );
            });
        }
    }
}

async fn browser_event_loop(
    browser: Arc<Browser>,
    mut stream: EventStream,
    mut controls: mpsc::UnboundedReceiver<BrowserControl>,
    state: Arc<Mutex<BrowserState>>,
    events: EventSink,
    running_slot: Arc<Mutex<Option<Arc<Running>>>>,
) {
    loop {
        tokio::select! {
            biased;
            control = controls.recv() => {
                match control {
                    Some(BrowserControl::Barrier(done)) => {
                        loop {
                            match stream.try_next() {
                                Ok(Some(event)) => handle_browser_event(&browser, event, &state, &events),
                                Ok(None) => break,
                                Err(_) => {
                                    handle_browser_disconnect(&browser, &state, &events, &running_slot);
                                    let _ = done.send(());
                                    return;
                                }
                            }
                        }
                        let _ = done.send(());
                    }
                    None => return,
                }
            }
            next = stream.next() => {
                match next {
                    Ok(event) => handle_browser_event(&browser, event, &state, &events),
                    Err(_) => {
                        handle_browser_disconnect(&browser, &state, &events, &running_slot);
                        return;
                    }
                }
            }
        }
    }
}

fn handle_browser_disconnect(
    browser: &Arc<Browser>,
    state: &Mutex<BrowserState>,
    events: &EventSink,
    running_slot: &Mutex<Option<Arc<Running>>>,
) {
    let was_current = {
        let mut slot = lock(running_slot);
        if slot
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(&current.browser, browser))
        {
            slot.take();
            true
        } else {
            false
        }
    };
    let pages = lock(state).clear();
    for page in pages {
        page.shutdown(Failure::Stopped);
    }
    if was_current {
        events.send(BackendEvent::Stopped);
    }
}

fn detach(browser: &Arc<Browser>, session_id: SessionId) {
    browser.discard_session(&session_id);
    let browser = Arc::clone(browser);
    tokio::spawn(async move {
        drop(
            browser
                .call(DetachFromTarget {
                    session_id: Some(session_id),
                })
                .await,
        );
    });
}

fn dispose_then_release(
    browser: &Arc<Browser>,
    dispose: Option<BrowserContextId>,
    closers: Vec<oneshot::Sender<()>>,
) {
    let release = move || {
        for closer in closers {
            closer.send(()).ok();
        }
    };
    let Some(browser_context_id) = dispose else {
        release();
        return;
    };
    let browser = Arc::clone(browser);
    tokio::spawn(async move {
        drop(
            browser
                .call(DisposeBrowserContext { browser_context_id })
                .await,
        );
        release();
    });
}

fn handle_browser_event(
    browser: &Arc<Browser>,
    event: CdpEvent,
    state: &Mutex<BrowserState>,
    events: &EventSink,
) {
    let target_event = match event {
        CdpEvent::Target(target_event) => target_event,
        CdpEvent::Browser(browser_event) => {
            handle_download_event(browser, browser_event, state, events);
            return;
        }
        CdpEvent::Page(_)
        | CdpEvent::Network(_)
        | CdpEvent::Runtime(_)
        | CdpEvent::Unrecognized(_) => return,
    };
    match target_event {
        target::Event::AttachedToTarget(attached) => {
            if attached.target_info.kind != TargetType::Page {
                detach(browser, attached.session_id);
                return;
            }
            let context_id = attached.target_info.browser_context_id.clone();
            let pending = {
                let mut guard = lock(state);
                guard.track(&attached.target_info);
                context_id
                    .as_ref()
                    .and_then(|ctx| guard.pending_opens.remove(ctx))
            };
            if let Some(reply) = pending {
                if let Ok(cdp) =
                    browser.attach_claimed(attached.target_info.target_id, attached.session_id)
                {
                    drop(reply.send(AttachedNewPage {
                        cdp,
                        waiting_for_debugger: attached.waiting_for_debugger,
                        url: attached.target_info.url,
                        title: attached.target_info.title,
                    }));
                }
                return;
            }
            let opener = {
                let guard = lock(state);
                let opener_page = attached
                    .target_info
                    .opener_id
                    .as_ref()
                    .and_then(|id| guard.targets.get(id).copied());
                let known_context = context_id
                    .as_ref()
                    .is_some_and(|ctx| guard.contexts.contains_key(ctx));
                if opener_page.is_some() || known_context {
                    Some(opener_page)
                } else {
                    None
                }
            };
            let Some(opener_page) = opener else {
                detach(browser, attached.session_id);
                return;
            };
            let Ok(cdp) =
                browser.attach_claimed(attached.target_info.target_id.clone(), attached.session_id)
            else {
                return;
            };
            let popup_key = events.new_page();
            let initial_url = if attached.target_info.url.is_empty() {
                "about:blank".to_owned()
            } else {
                attached.target_info.url
            };
            let initial_title = attached.target_info.title;
            let Ok(popup_page) = ChromePage::spawn(
                popup_key,
                cdp,
                events.clone(),
                initial_url.clone(),
                initial_title.clone(),
                true,
            ) else {
                return;
            };
            {
                let mut guard = lock(state);
                guard.pages.insert(popup_key, Arc::clone(&popup_page));
                guard
                    .targets
                    .insert(attached.target_info.target_id, popup_key);
            }
            events.send(BackendEvent::PageOpened {
                page: popup_key,
                opener: opener_page,
                url: initial_url,
                title: initial_title,
            });
            let waiting_for_debugger = attached.waiting_for_debugger;
            tokio::spawn(async move {
                drop(popup_page.enable(waiting_for_debugger).await);
            });
        }
        target::Event::TargetInfoChanged(changed) => {
            let page = {
                let guard = lock(state);
                guard
                    .targets
                    .get(&changed.target_info.target_id)
                    .and_then(|key| guard.pages.get(key))
                    .cloned()
            };
            if let Some(page) = page {
                page.update_title(changed.target_info.title);
            }
        }
        target::Event::TargetCreated(created) => lock(state).track(&created.target_info),
        target::Event::TargetDestroyed(destroyed) => {
            let forgotten = lock(state).forget(&destroyed.target_id);
            if let Some((page_key, page)) = forgotten.page {
                page.shutdown(Failure::Gone);
                events.send(BackendEvent::PageClosed { page: page_key });
            }
            if !forgotten.uploads.is_empty() {
                tokio::task::spawn_blocking(move || {
                    for folder in forgotten.uploads {
                        drop(std::fs::remove_dir_all(folder));
                    }
                });
            }
            dispose_then_release(browser, forgotten.dispose, forgotten.closers);
        }
        target::Event::TargetCrashed(crashed) => {
            let page = {
                let guard = lock(state);
                guard
                    .targets
                    .get(&crashed.target_id)
                    .and_then(|key| guard.pages.get(key))
                    .cloned()
            };
            if let Some(page) = page {
                page.fail_pending(Failure::Gone);
            }
        }
        target::Event::DetachedFromTarget(_) => {}
    }
}

fn handle_download_event(
    browser: &Arc<Browser>,
    event: browser::Event,
    state: &Mutex<BrowserState>,
    events: &EventSink,
) {
    match event {
        browser::Event::DownloadWillBegin(began) => {
            let found = {
                let guard = lock(state);
                guard.pages.iter().find_map(|(key, page)| {
                    let owns = page.target_id().as_str() == began.frame_id.as_str()
                        || page.owns_frame(&began.frame_id);
                    let context = guard.target_contexts.get(page.target_id())?;
                    owns.then(|| (*key, Arc::clone(page), context.clone()))
                })
            };
            let Some((page_key, page, context)) = found else {
                return;
            };
            let declared = page.download_began(&began.url);
            lock(state).downloads.insert(
                began.guid.as_str().to_owned(),
                ChromeDownload {
                    guid: began.guid.clone(),
                    context,
                    running: true,
                    too_large: false,
                },
            );
            events.send(BackendEvent::DownloadStarted {
                page: page_key,
                download: DownloadKey::new(began.guid.as_str()),
                suggested: began.suggested_filename,
                declared,
            });
        }
        browser::Event::DownloadProgress(progress) => {
            let past_limit =
                progress.received_bytes.max(progress.total_bytes) > DOWNLOAD_MAX_BYTES as f64;
            let (end, cancel) = {
                let mut guard = lock(state);
                let Some(download) = guard.downloads.get_mut(progress.guid.as_str()) else {
                    return;
                };
                match progress.state {
                    DownloadState::InProgress if past_limit && !download.too_large => {
                        download.too_large = true;
                        let cancel = CancelDownload {
                            guid: download.guid.clone(),
                            browser_context_id: download.context.clone(),
                        };
                        (DownloadEnd::TooLarge, Some(cancel))
                    }
                    DownloadState::InProgress => return,
                    DownloadState::Completed => {
                        download.running = false;
                        if past_limit || download.too_large {
                            (DownloadEnd::TooLarge, None)
                        } else {
                            (DownloadEnd::Completed, None)
                        }
                    }
                    DownloadState::Canceled => {
                        download.running = false;
                        (DownloadEnd::Failed, None)
                    }
                }
            };
            if let Some(cancel) = cancel {
                let browser = Arc::clone(browser);
                tokio::spawn(async move { drop(browser.call(cancel).await) });
            }
            events.send(BackendEvent::DownloadEnded {
                download: DownloadKey::new(progress.guid.as_str()),
                end,
            });
        }
    }
}

impl Backend for ChromeBackend {
    const ENGINE: &'static str = "chrome";
    const CAPABILITIES: &'static [Capability] = &[
        Capability::Core,
        Capability::Observe,
        Capability::PageScript,
        Capability::View,
        Capability::Input,
        Capability::PageData,
        Capability::PageActivity,
        Capability::Uploads,
        Capability::Dialogs,
        Capability::Downloads,
        Capability::FrameStream,
        Capability::Window,
        Capability::Credentials,
        Capability::Passkeys,
        Capability::Cookies,
    ];

    fn version(&self) -> String {
        pinned_version().to_owned()
    }

    async fn start(&self, events: EventSink) -> Result<LaunchConfiguration, LaunchFailed> {
        let _guard = self.lifecycle.lock().await;
        self.stop_running().await;
        let executable = self.resolve_executable()?;
        let mut browser = Browser::launch(&executable).await.map_err(launch_failed)?;
        let pinned = match verify_version(browser.version()) {
            Ok(pinned) => pinned,
            Err(mismatch) => {
                browser.close().await;
                return Err(mismatch);
            }
        };
        let downloads = match DownloadFolder::create(browser.profile().join(DOWNLOADS)) {
            Ok(downloads) => Arc::new(downloads),
            Err(error) => {
                browser.close().await;
                return Err(LaunchFailed {
                    cause: LaunchFailureCause::Unclassified,
                    detail: format!("the download folder could not be made: {error}"),
                });
            }
        };
        let setup = async {
            browser.call(SetDiscoverTargets { discover: true }).await?;
            browser
                .call(SetAutoAttach {
                    auto_attach: true,
                    wait_for_debugger_on_start: true,
                    flatten: true,
                    filter: Some(vec![
                        TargetFilterEntry::include("page"),
                        TargetFilterEntry::exclude_all(),
                    ]),
                })
                .await
        }
        .await;
        if let Err(error) = setup {
            browser.close().await;
            return Err(launch_failed(error));
        }
        let Some(stream) = browser.take_events() else {
            browser.close().await;
            return Err(LaunchFailed {
                cause: LaunchFailureCause::Unclassified,
                detail: "browser event stream was already taken".to_owned(),
            });
        };
        let browser = Arc::new(browser);
        let state = Arc::new(Mutex::new(BrowserState::default()));
        let (control, controls) = mpsc::unbounded_channel();
        let handle = tokio::spawn(browser_event_loop(
            Arc::clone(&browser),
            stream,
            controls,
            Arc::clone(&state),
            events.clone(),
            Arc::clone(&self.running),
        ));
        let running = Arc::new(Running {
            scratch: browser.profile().to_owned(),
            downloads,
            uploads: AtomicU64::new(0),
            browser,
            events,
            state,
            control,
            task: Mutex::new(Some(handle)),
        });
        *lock(&self.running) = Some(running);
        Ok(LaunchConfiguration {
            browser_mode: BrowserMode::Headless,
            browser_build: format!("chrome-for-testing-{pinned}"),
            addons: Vec::new(),
            identity_digest: EMPTY_IDENTITY_DIGEST.to_owned(),
        })
    }

    async fn stop(&self) {
        let _guard = self.lifecycle.lock().await;
        self.stop_running().await;
    }

    async fn round_trip(&self) -> Result<(), Failure> {
        let running = self.current()?;
        running
            .browser
            .call(browser::GetVersion {})
            .await
            .map_err(map_failure)?;
        running.sync_browser_events().await;
        let pages: Vec<Arc<ChromePage>> = lock(&running.state).pages.values().cloned().collect();
        for page in pages {
            match page.round_trip().await {
                Ok(()) | Err(Failure::Gone) => {}
                Err(error @ (Failure::Stopped | Failure::Engine(_))) => return Err(error),
            }
        }
        Ok(())
    }

    async fn open_page(&self, page_key: PageKey) -> Result<(), Failure> {
        let running = self.current()?;
        let context_id = running
            .browser
            .call(CreateBrowserContext {
                dispose_on_detach: Some(true),
            })
            .await
            .map_err(map_failure)?
            .browser_context_id;
        let (tx, rx) = oneshot::channel();
        {
            let mut state = lock(&running.state);
            state.pending_opens.insert(context_id.clone(), tx);
            state.contexts.insert(context_id.clone(), HashSet::new());
        }
        let mut guard = PendingOpenGuard {
            state: Arc::clone(&running.state),
            browser: Arc::clone(&running.browser),
            context_id: Some(context_id.clone()),
        };
        running
            .browser
            .call(SetDownloadBehavior {
                behavior: DownloadBehavior::AllowAndName,
                browser_context_id: context_id.clone(),
                download_path: running.downloads.path().to_owned(),
                events_enabled: true,
            })
            .await
            .map_err(map_failure)?;
        running
            .browser
            .call(CreateTarget::blank_in_context(context_id.clone()))
            .await
            .map_err(map_failure)?;
        let attached = rx.await.map_err(|_| Failure::Stopped)?;
        let target_id = attached.cdp.target().clone();
        let page = ChromePage::spawn(
            page_key,
            attached.cdp,
            running.events.clone(),
            if attached.url.is_empty() {
                "about:blank".to_owned()
            } else {
                attached.url
            },
            attached.title,
            false,
        )?;
        {
            let mut state = lock(&running.state);
            if !state.target_contexts.contains_key(&target_id) {
                drop(state);
                page.shutdown(Failure::Gone);
                return Err(Failure::Gone);
            }
            state.pages.insert(page_key, Arc::clone(&page));
            state.targets.insert(target_id, page_key);
        }
        guard.disarm();
        if let Err(error) = page.enable(attached.waiting_for_debugger).await {
            drop(self.close_page(page_key).await);
            return Err(error);
        }
        page.mark_ready().await;
        Ok(())
    }

    async fn close_page(&self, page_key: PageKey) -> Result<(), Failure> {
        let running = self.current()?;
        let (target_id, mut closed) = {
            let mut state = lock(&running.state);
            let target_id = state
                .pages
                .get(&page_key)
                .ok_or(Failure::Gone)?
                .target_id()
                .clone();
            let (closer, closed) = oneshot::channel();
            let closers = state.closing.entry(target_id.clone()).or_default();
            closers.retain(|sender| !sender.is_closed());
            closers.push(closer);
            (target_id, closed)
        };
        if let Err(error) = running.browser.call(CloseTarget { target_id }).await {
            running.sync_browser_events().await;
            return closed.try_recv().map_err(|_| map_failure(error));
        }
        closed.await.map_err(|_| Failure::Stopped)
    }

    async fn navigate(
        &self,
        page_key: PageKey,
        url: &str,
        _: LoadState,
    ) -> Result<(), NavigateFailure> {
        let running = self.current()?;
        let page = running.page(page_key)?;
        page.navigate(url).await?;
        running.sync_browser_events().await;
        Ok(())
    }

    async fn reload(&self, page_key: PageKey, _: LoadState) -> Result<(), NavigateFailure> {
        let running = self.current()?;
        let page = running.page(page_key)?;
        page.reload().await?;
        running.sync_browser_events().await;
        Ok(())
    }

    async fn traverse_history(
        &self,
        page_key: PageKey,
        direction: HistoryDirection,
        _: LoadState,
    ) -> Result<(), NavigateFailure> {
        let running = self.current()?;
        let page = running.page(page_key)?;
        page.traverse_history(direction).await?;
        running.sync_browser_events().await;
        Ok(())
    }

    async fn frames(&self, page_key: PageKey) -> Result<Vec<FrameInfo>, Failure> {
        let running = self.current()?;
        running.page(page_key)?.frames().await
    }

    async fn evaluate(
        &self,
        page_key: PageKey,
        frame: &FrameKey,
        evaluation: Evaluation,
    ) -> Result<Value, EvaluateFailure> {
        let running = self.current()?;
        running.page(page_key)?.evaluate(frame, evaluation).await
    }

    async fn shown_document(&self, page_key: PageKey) -> Result<ShownDocument, Failure> {
        let running = self.current()?;
        running.page(page_key)?.shown_document().await
    }

    async fn shown_file(&self, page_key: PageKey) -> Result<Option<ShownFile>, Failure> {
        let running = self.current()?;
        running.page(page_key)?.shown_file().await
    }

    async fn answer_dialog(
        &self,
        page_key: PageKey,
        key: DialogKey,
        accept: bool,
        text: Option<String>,
    ) -> Result<(), Failure> {
        let running = self.current()?;
        running
            .page(page_key)?
            .answer_dialog(key, accept, text)
            .await
    }

    async fn start_frames(&self, page_key: PageKey) -> Result<(), Failure> {
        let running = self.current()?;
        running.page(page_key)?.start_frames().await
    }

    async fn stop_frames(&self, page_key: PageKey) -> Result<(), Failure> {
        let running = self.current()?;
        running.page(page_key)?.stop_frames().await
    }

    async fn window_room(&self, page_key: PageKey) -> Result<Option<WindowRoom>, Failure> {
        let running = self.current()?;
        let page = running.page(page_key)?;
        let window = running.window(&page).await?;
        let normal = lock(&page.normal).unwrap_or(window.bounds);
        let Some([inner_width, inner_height, screen_bottom]) = sides(&page.viewport().await?)
        else {
            return Ok(None);
        };
        let (Some(width), Some(height)) = (window.bounds.width, window.bounds.height) else {
            return Ok(None);
        };
        let (Some(normal_width), Some(normal_height)) = (normal.width, normal.height) else {
            return Ok(None);
        };
        Ok(Some(WindowRoom {
            normal: WindowSize {
                width: normal_width,
                height: normal_height,
            },
            chrome: WindowSize {
                width: (width - inner_width).max(0),
                height: (height - inner_height).max(0),
            },
            available_height: (screen_bottom - normal.top.unwrap_or(0)).max(0),
        }))
    }

    async fn size_window(
        &self,
        page_key: PageKey,
        size: Option<WindowSize>,
    ) -> Result<(), Failure> {
        let running = self.current()?;
        let page = running.page(page_key)?;
        let window = running.window(&page).await?;
        let normal = *lock(&page.normal);
        let restoring = size.is_none();
        let wanted = match size {
            Some(size) => Bounds {
                width: Some(size.width),
                height: Some(size.height),
                ..Bounds::default()
            },
            None => {
                let Some(normal) = normal else {
                    return Ok(());
                };
                Bounds {
                    window_state: None,
                    ..normal
                }
            }
        };
        if window
            .bounds
            .window_state
            .is_some_and(|state| state != WindowState::Normal)
        {
            running
                .resize(
                    &window,
                    Bounds {
                        window_state: Some(WindowState::Normal),
                        ..Bounds::default()
                    },
                )
                .await?;
        }
        running.resize(&window, wanted).await?;
        {
            let mut normal = lock(&page.normal);
            if restoring {
                *normal = None;
            } else {
                normal.get_or_insert(window.bounds);
            }
        }
        let settle = tokio::time::Instant::now() + WINDOW_SETTLE;
        while tokio::time::Instant::now() < settle {
            let now = running.window(&page).await?.bounds;
            if now.width == wanted.width && now.height == wanted.height {
                break;
            }
            tokio::time::sleep(WINDOW_POLL).await;
        }
        Ok(())
    }

    async fn capture_screenshot(
        &self,
        page_key: PageKey,
        clip: ScreenshotClip,
    ) -> Result<Bytes, Failure> {
        let running = self.current()?;
        running.page(page_key)?.capture_screenshot(clip).await
    }

    async fn dispatch_mouse(
        &self,
        page_key: PageKey,
        events: Vec<MouseEvent>,
    ) -> Result<(), Failure> {
        let running = self.current()?;
        running.page(page_key)?.dispatch_mouse(events).await
    }

    async fn dispatch_key(&self, page_key: PageKey, event: KeyEvent) -> Result<(), Failure> {
        let running = self.current()?;
        running.page(page_key)?.dispatch_key(event).await
    }

    async fn add_passkey(
        &self,
        page_key: PageKey,
        credential: &PasskeyCredential,
    ) -> Result<PasskeyHandle, Failure> {
        let running = self.current()?;
        let id = running.page(page_key)?.add_passkey(credential).await?;
        Ok(PasskeyHandle::new(id.as_str()))
    }

    async fn passkey_asserted(
        &self,
        page_key: PageKey,
        handle: &PasskeyHandle,
        sign_count: i64,
        wait: Duration,
    ) -> Result<bool, Failure> {
        let page = self.current()?.page(page_key)?;
        let id = AuthenticatorId::new(handle.as_str());
        let watched = tokio::time::timeout(wait, async {
            loop {
                if page.passkey_used(&id, sign_count).await? {
                    return Ok::<bool, Failure>(true);
                }
                tokio::time::sleep(PASSKEY_POLL).await;
            }
        })
        .await;
        watched.unwrap_or(Ok(false))
    }

    async fn remove_passkey(
        &self,
        page_key: PageKey,
        handle: PasskeyHandle,
    ) -> Result<(), Failure> {
        let page = self.current()?.page(page_key)?;
        page.remove_passkey(AuthenticatorId::new(handle.as_str()))
            .await
    }

    async fn owner_sandboxed(
        &self,
        page_key: PageKey,
        frame: &FrameKey,
        parent: &FrameKey,
    ) -> Result<bool, Failure> {
        let running = self.current()?;
        running.page(page_key)?.owner_sandboxed(frame, parent).await
    }

    async fn cookies(&self, domain: &str) -> Result<Vec<Cookie>, Failure> {
        let running = self.current()?;
        let contexts: Vec<BrowserContextId> =
            lock(&running.state).contexts.keys().cloned().collect();
        let mut reads = vec![
            running
                .browser
                .call(GetCookies {
                    browser_context_id: None,
                })
                .await
                .map_err(map_failure)?,
        ];
        for context in contexts {
            if let Ok(read) = running
                .browser
                .call(GetCookies {
                    browser_context_id: Some(context),
                })
                .await
            {
                reads.push(read);
            }
        }
        Ok(crate::passkeys::cookies(reads, domain))
    }

    async fn insert_text(&self, page_key: PageKey, text: &str) -> Result<(), Failure> {
        let running = self.current()?;
        running.page(page_key)?.insert_text(text).await
    }

    async fn laid_out_segments(
        &self,
        page_key: PageKey,
        frame: &FrameKey,
        document: &str,
        handle: &str,
    ) -> Result<Option<Vec<String>>, Failure> {
        let running = self.current()?;
        running
            .page(page_key)?
            .laid_out_segments(frame, document, handle)
            .await
    }

    async fn upload(
        &self,
        page_key: PageKey,
        frame: &FrameKey,
        click: Evaluation,
        file: UploadFile,
    ) -> Result<Chosen, EvaluateFailure> {
        let running = self.current()?;
        let page = running.page(page_key)?;
        if !upload_named(&file.name) {
            return Err(Failure::Engine(UNWRITTEN.to_owned()).into());
        }
        let folder = running
            .scratch
            .join(UPLOADS)
            .join(running.uploads.fetch_add(1, Ordering::Relaxed).to_string());
        let path = folder.join(&file.name);
        let mut written = UploadFolder::new(folder);
        let wrote = tokio::task::spawn_blocking(written.writer(path.clone(), file.content)).await;
        if !matches!(wrote, Ok(Ok(()))) {
            written.remove().await;
            return Err(Failure::Engine(UNWRITTEN.to_owned()).into());
        }
        let chosen = page.upload(frame, click, path).await;
        if matches!(chosen, Ok(Chosen { answered: true, .. })) {
            let mut state = lock(&running.state);
            if state.pages.contains_key(&page_key)
                && let Some(folder) = written.keep()
            {
                state.uploads.entry(page_key).or_default().push(folder);
            }
        }
        written.remove().await;
        chosen
    }

    async fn await_download(
        &self,
        page_key: PageKey,
        since: Duration,
        wait: Duration,
    ) -> Result<DownloadWait, Failure> {
        let running = self.current()?;
        running.sync_browser_events().await;
        running.page(page_key)?.await_download(since, wait).await
    }

    async fn read_download(&self, download: &DownloadKey) -> Result<Option<Bytes>, Failure> {
        let running = self.current()?;
        let known = lock(&running.state)
            .downloads
            .contains_key(download.as_str());
        if !known {
            return Err(Failure::Gone);
        }
        let folder = Arc::clone(&running.downloads);
        let guid = download.as_str().to_owned();
        match tokio::task::spawn_blocking(move || folder.read(&guid, DOWNLOAD_MAX_BYTES)).await {
            Ok(Ok(content)) => Ok(content),
            Ok(Err(_)) | Err(_) => Err(Failure::Engine(UNREAD.to_owned())),
        }
    }

    async fn json_responses(
        &self,
        page_key: PageKey,
        wait: Duration,
    ) -> Result<CapturedJson, Failure> {
        let running = self.current()?;
        running.page(page_key)?.json_responses(wait).await
    }

    async fn received_media(
        &self,
        page_key: PageKey,
        url: &str,
        wait: Duration,
    ) -> Result<Option<MediaBody>, Failure> {
        let running = self.current()?;
        running.page(page_key)?.received_media(url, wait).await
    }

    async fn expect_media(
        &self,
        page_key: PageKey,
        url: &str,
    ) -> Result<MediaExpectation, Failure> {
        let running = self.current()?;
        Ok(running.page(page_key)?.expect_media(url))
    }

    async fn media_arrival(
        &self,
        page_key: PageKey,
        expected: MediaExpectation,
        drawn: bool,
        wait: Duration,
    ) -> Result<MediaArrival, Failure> {
        let running = self.current()?;
        running
            .page(page_key)?
            .media_arrival(expected, drawn, wait)
            .await
    }

    async fn discard_download(&self, download: &DownloadKey) {
        let Ok(running) = self.current() else {
            return;
        };
        let Some(removed) = lock(&running.state).downloads.remove(download.as_str()) else {
            return;
        };
        if removed.running {
            drop(
                running
                    .browser
                    .call(CancelDownload {
                        guid: removed.guid,
                        browser_context_id: removed.context,
                    })
                    .await,
            );
        }
        let folder = Arc::clone(&running.downloads);
        let guid = download.as_str().to_owned();
        drop(tokio::task::spawn_blocking(move || folder.remove(&guid)).await);
    }
}

struct UploadFolder {
    folder: Option<PathBuf>,
    abandoned: Arc<Mutex<bool>>,
}

impl UploadFolder {
    fn new(folder: PathBuf) -> Self {
        Self {
            folder: Some(folder),
            abandoned: Arc::new(Mutex::new(false)),
        }
    }

    fn writer(
        &self,
        path: PathBuf,
        content: Bytes,
    ) -> impl FnOnce() -> io::Result<()> + Send + 'static + use<> {
        let folder = self.folder.clone();
        let abandoned = Arc::clone(&self.abandoned);
        move || {
            let abandoned = lock(&abandoned);
            match folder {
                Some(folder) if !*abandoned => write_upload(&folder, &path, &content),
                Some(_) | None => Err(io::Error::from(io::ErrorKind::NotFound)),
            }
        }
    }

    fn keep(&mut self) -> Option<PathBuf> {
        self.folder.take()
    }

    fn remover(&mut self) -> Option<impl FnOnce() + Send + 'static + use<>> {
        let folder = self.folder.take()?;
        let abandoned = Arc::clone(&self.abandoned);
        Some(move || {
            let mut abandoned = lock(&abandoned);
            *abandoned = true;
            drop(std::fs::remove_dir_all(folder));
        })
    }

    async fn remove(mut self) {
        if let Some(remove) = self.remover() {
            drop(tokio::task::spawn_blocking(remove).await);
        }
    }
}

impl Drop for UploadFolder {
    fn drop(&mut self) {
        let Some(remove) = self.remover() else {
            return;
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn_blocking(remove)),
            Err(_) => remove(),
        }
    }
}

fn upload_named(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\0'])
}

fn write_upload(folder: &Path, path: &Path, content: &[u8]) -> io::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)?;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?
        .write_all(content)
}

fn sides(viewport: &Value) -> Option<[i64; 3]> {
    let read = |index: usize| {
        viewport
            .get(index)
            .and_then(Value::as_f64)
            .filter(|side| side.is_finite())
            .map(|side| side.round_ties_even() as i64)
    };
    Some([read(0)?, read(1)?, read(2)?])
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use betake_adapter_protocol::Bytes;

    use super::UploadFolder;

    fn scratch(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("betake-upload-{}-{name}", std::process::id()))
    }

    fn content() -> Bytes {
        Bytes::from_static(b"hello")
    }

    #[tokio::test]
    async fn an_upload_folder_removed_before_its_write_runs_is_never_written() {
        let folder = scratch("abandoned");
        let written = UploadFolder::new(folder.clone());
        let write = written.writer(folder.join("a.txt"), content());
        written.remove().await;
        assert!(tokio::task::spawn_blocking(write).await.unwrap().is_err());
        assert!(!folder.exists());
    }

    #[tokio::test]
    async fn an_upload_folder_is_gone_once_removed_unless_it_was_kept() {
        let folder = scratch("written");
        let written = UploadFolder::new(folder.clone());
        let write = written.writer(folder.join("a.txt"), content());
        tokio::task::spawn_blocking(write).await.unwrap().unwrap();
        assert_eq!(std::fs::read(folder.join("a.txt")).unwrap(), b"hello");
        written.remove().await;
        assert!(!folder.exists());

        let folder = scratch("kept");
        let mut kept = UploadFolder::new(folder.clone());
        let write = kept.writer(folder.join("a.txt"), content());
        tokio::task::spawn_blocking(write).await.unwrap().unwrap();
        assert_eq!(kept.keep().as_ref(), Some(&folder));
        kept.remove().await;
        assert!(folder.exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[tokio::test]
    async fn an_upload_folder_dropped_while_its_write_is_pending_is_left_empty() {
        let folder = scratch("dropped");
        let written = UploadFolder::new(folder.clone());
        let write = written.writer(folder.join("a.txt"), content());
        drop(written);
        drop(tokio::task::spawn_blocking(write).await.unwrap());
        for _ in 0..100 {
            if !folder.exists() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{} outlived its upload", folder.display());
    }
}
