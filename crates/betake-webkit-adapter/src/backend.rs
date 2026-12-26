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
    BrowserMode, Capability, DownloadWait, HistoryDirection, LaunchConfiguration, LaunchFailed,
    LaunchFailureCause, LoadState, MediaBody, ShownDocument, ShownFile, UploadFile, WindowRoom,
    WindowSize,
};
use betake_core::downloads::DOWNLOAD_MAX_BYTES;
use betake_lab_adapter::{
    Backend, BackendEvent, CapturedJson, Chosen, DialogKey, DownloadEnd, DownloadKey,
    EvaluateFailure, Evaluation, EventSink, Failure, FrameInfo, FrameKey, JsonWait, KeyEvent,
    MediaArrival, MediaExpectation, MouseEvent, NavigateFailure, PageKey, ScreenshotClip,
};
use betake_webkit::protocol::playwright::{
    self, CancelDownload, ClosePage, ContextId, CreateContext, CreatePage, DeleteContext, GetInfo,
    PageProxyId, SetDownloadBehavior, SetDownloadBehaviorBehavior,
};
use betake_webkit::{
    Browser, BrowserEventStream, DIRECTORY_VARIABLE, Event as WebKitEvent, Executable,
    LaunchOptions, Page as WebKitPageHandle, protocol_path_from_environment,
};
use serde_json::Value;
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::download_folder::DownloadFolder;
use crate::error::{launch_failed, map_failure};
use crate::page::WebKitPage;
use crate::pin::{EMPTY_IDENTITY_DIGEST, pinned_version, verify_protocol_file};

pub const PROXY_VARIABLE: &str = "BETAKE_LAB_PROXY";

const GRACEFUL_CLOSE_TIMEOUT: Duration = Duration::from_millis(500);
const UPLOADS: &str = "betake-uploads";
const UNWRITTEN: &str = "the file could not be written for the browser";
const DOWNLOADS: &str = "betake-downloads";
const UNREAD: &str = "the download could not be read";
const UNSUPPORTED: &str = "this capability is not supported by webkit";

pub fn normalize_proxy(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return Err(format!("invalid proxy address {raw:?}"));
    }
    if trimmed.contains("://") {
        Ok(trimmed.to_owned())
    } else {
        Ok(format!("http://{trimmed}"))
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

enum BrowserControl {
    Barrier(oneshot::Sender<()>),
}

struct PendingDownload {
    page: PageKey,
    page_handle: Arc<WebKitPage>,
    url: String,
    declared: Option<String>,
}

struct WebKitDownload {
    uuid: String,
    page_handle: Arc<WebKitPage>,
    running: bool,
}

#[derive(Default)]
struct BrowserState {
    pages: HashMap<PageKey, Arc<WebKitPage>>,
    proxies: HashMap<PageProxyId, PageKey>,
    contexts: HashMap<ContextId, HashSet<PageProxyId>>,
    proxy_contexts: HashMap<PageProxyId, ContextId>,
    pending_opens: HashMap<ContextId, oneshot::Sender<WebKitPageHandle>>,
    closing: HashMap<PageProxyId, Vec<oneshot::Sender<()>>>,
    uploads: HashMap<PageKey, Vec<PathBuf>>,
    pending_downloads: HashMap<String, PendingDownload>,
    downloads: HashMap<String, WebKitDownload>,
}

struct Forgotten {
    page: Option<(PageKey, Arc<WebKitPage>)>,
    uploads: Vec<PathBuf>,
    dispose: Option<ContextId>,
    closers: Vec<oneshot::Sender<()>>,
}

impl BrowserState {
    fn clear(&mut self) -> Vec<Arc<WebKitPage>> {
        self.pending_opens.clear();
        self.closing.clear();
        self.proxies.clear();
        self.uploads.clear();
        self.pending_downloads.clear();
        self.downloads.clear();
        self.contexts.clear();
        self.proxy_contexts.clear();
        self.pages.drain().map(|(_, page)| page).collect()
    }

    fn track(&mut self, context_id: &ContextId, proxy_id: &PageProxyId) {
        if let Some(members) = self.contexts.get_mut(context_id) {
            members.insert(proxy_id.clone());
            self.proxy_contexts
                .insert(proxy_id.clone(), context_id.clone());
        }
    }

    fn forget(&mut self, proxy_id: &PageProxyId) -> Forgotten {
        let page = self
            .proxies
            .remove(proxy_id)
            .and_then(|key| self.pages.remove(&key).map(|page| (key, page)));
        let closers = self.closing.remove(proxy_id).unwrap_or_default();
        let uploads = page
            .as_ref()
            .and_then(|(key, _)| self.uploads.remove(key))
            .unwrap_or_default();
        let dispose = self.proxy_contexts.remove(proxy_id).filter(|context_id| {
            let emptied = self.contexts.get_mut(context_id).is_some_and(|members| {
                members.remove(proxy_id);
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

    fn abandon(&mut self, context_id: &ContextId) {
        self.pending_opens.remove(context_id);
        for proxy_id in self.contexts.remove(context_id).unwrap_or_default() {
            self.proxy_contexts.remove(&proxy_id);
        }
    }
}

struct Running {
    browser: Arc<Browser>,
    proxy: Option<String>,
    scratch: PathBuf,
    downloads: Arc<DownloadFolder>,
    uploads: AtomicU64,
    events: EventSink,
    state: Arc<Mutex<BrowserState>>,
    control: mpsc::UnboundedSender<BrowserControl>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl Running {
    fn page(&self, page_key: PageKey) -> Result<Arc<WebKitPage>, Failure> {
        lock(&self.state)
            .pages
            .get(&page_key)
            .cloned()
            .ok_or(Failure::Gone)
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
            tokio::time::timeout(
                GRACEFUL_CLOSE_TIMEOUT,
                self.browser.call(playwright::Close {}),
            )
            .await,
        );
        self.browser.shutdown().await;
    }
}

#[derive(Clone, Default)]
pub struct WebKitBackend {
    executable: Option<Executable>,
    proxy: Option<String>,
    lifecycle: Arc<AsyncMutex<()>>,
    running: Arc<Mutex<Option<Arc<Running>>>>,
}

impl WebKitBackend {
    pub fn from_environment() -> Self {
        Self::default()
    }

    pub fn from_environment_with_proxy(proxy: impl Into<String>) -> Self {
        Self {
            executable: None,
            proxy: Some(proxy.into()),
            lifecycle: Arc::new(AsyncMutex::new(())),
            running: Arc::new(Mutex::new(None)),
        }
    }

    pub fn with_executable(executable: Executable) -> Self {
        Self {
            executable: Some(executable),
            proxy: None,
            lifecycle: Arc::new(AsyncMutex::new(())),
            running: Arc::new(Mutex::new(None)),
        }
    }

    pub fn with_executable_and_proxy(executable: Executable, proxy: impl Into<String>) -> Self {
        Self {
            executable: Some(executable),
            proxy: Some(proxy.into()),
            lifecycle: Arc::new(AsyncMutex::new(())),
            running: Arc::new(Mutex::new(None)),
        }
    }

    fn resolve_executable(&self) -> Result<(Executable, Option<PathBuf>), LaunchFailed> {
        if let Some(executable) = &self.executable {
            return Ok((executable.clone(), None));
        }
        match Executable::from_environment() {
            Ok(Some(executable)) => Ok((executable, protocol_path_from_environment())),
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
    context_id: Option<ContextId>,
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
                        .call(DeleteContext {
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
    downloads: Arc<DownloadFolder>,
    mut stream: BrowserEventStream,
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
                                Ok(Some(event)) => {
                                    handle_browser_event(&browser, &downloads, event, &state, &events);
                                }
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
                    Ok(event) => handle_browser_event(&browser, &downloads, event, &state, &events),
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

fn dispose_then_release(
    browser: &Arc<Browser>,
    dispose: Option<ContextId>,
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
        drop(browser.call(DeleteContext { browser_context_id }).await);
        release();
    });
}

fn fallback_filename(url: &str) -> String {
    let without_query = url.split(['?', '#']).next().unwrap_or_default();
    let candidate = without_query.rsplit('/').next().unwrap_or_default();
    if candidate.is_empty() {
        "download".to_owned()
    } else {
        candidate.to_owned()
    }
}

fn handle_browser_event(
    browser: &Arc<Browser>,
    downloads: &Arc<DownloadFolder>,
    event: WebKitEvent,
    state: &Mutex<BrowserState>,
    events: &EventSink,
) {
    let WebKitEvent::Playwright(pw_event) = event else {
        return;
    };
    match pw_event {
        playwright::Event::PageProxyCreated(created) => {
            let pending = {
                let mut guard = lock(state);
                guard.track(&created.browser_context_id, &created.page_proxy_id);
                guard.pending_opens.remove(&created.browser_context_id)
            };
            if let Some(reply) = pending {
                if let Ok(handle) = browser.claim_page(&created.page_proxy_id) {
                    drop(reply.send(handle));
                }
                return;
            }
            let opener = {
                let guard = lock(state);
                let opener_page = created
                    .opener_id
                    .as_ref()
                    .and_then(|id| guard.proxies.get(id).copied());
                let known_context = guard.contexts.contains_key(&created.browser_context_id);
                if opener_page.is_some() || known_context {
                    Some(opener_page)
                } else {
                    None
                }
            };
            let Some(opener_page) = opener else {
                browser.discard_page(&created.page_proxy_id);
                return;
            };
            let Ok(handle) = browser.claim_page(&created.page_proxy_id) else {
                return;
            };
            let popup_key = events.new_page();
            let Ok(popup_page) = WebKitPage::spawn(
                popup_key,
                Arc::clone(browser),
                handle,
                events.clone(),
                "about:blank".to_owned(),
                String::new(),
                true,
            ) else {
                return;
            };
            {
                let mut guard = lock(state);
                guard.pages.insert(popup_key, Arc::clone(&popup_page));
                guard.proxies.insert(created.page_proxy_id, popup_key);
            }
            events.send(BackendEvent::PageOpened {
                page: popup_key,
                opener: opener_page,
                url: "about:blank".to_owned(),
                title: String::new(),
            });
            tokio::spawn(async move {
                drop(popup_page.enable().await);
            });
        }
        playwright::Event::PageProxyDestroyed(destroyed) => {
            let forgotten = lock(state).forget(&destroyed.page_proxy_id);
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
        playwright::Event::ProvisionalLoadFailed(failed) => {
            let page = {
                let guard = lock(state);
                guard
                    .proxies
                    .get(&failed.page_proxy_id)
                    .and_then(|key| guard.pages.get(key))
                    .cloned()
            };
            if let Some(page) = page {
                page.provisional_load_failed(failed.loader_id, &failed.error);
            }
        }
        playwright::Event::DownloadCreated(created) => {
            let found = {
                let guard = lock(state);
                guard
                    .proxies
                    .get(&created.page_proxy_id)
                    .and_then(|key| guard.pages.get(key).map(|page| (*key, Arc::clone(page))))
            };
            let Some((page_key, page)) = found else {
                return;
            };
            let declared = page.download_created(created.uuid.clone(), &created.url);
            lock(state).pending_downloads.insert(
                created.uuid,
                PendingDownload {
                    page: page_key,
                    page_handle: page,
                    url: created.url,
                    declared,
                },
            );
        }
        playwright::Event::DownloadFilenameSuggested(suggested) => {
            let started = {
                let mut guard = lock(state);
                let Some(pending) = guard.pending_downloads.remove(&suggested.uuid) else {
                    return;
                };
                guard.downloads.insert(
                    suggested.uuid.clone(),
                    WebKitDownload {
                        uuid: suggested.uuid.clone(),
                        page_handle: Arc::clone(&pending.page_handle),
                        running: true,
                    },
                );
                let name = if suggested.suggested_filename.is_empty() {
                    fallback_filename(&pending.url)
                } else {
                    suggested.suggested_filename
                };
                let declared = pending
                    .declared
                    .or_else(|| pending.page_handle.download_mime_type(&pending.url));
                (
                    pending.page,
                    pending.page_handle,
                    suggested.uuid,
                    name,
                    declared,
                )
            };
            events.send(BackendEvent::DownloadStarted {
                page: started.0,
                download: DownloadKey::new(&started.2),
                suggested: started.3,
                declared: started.4,
            });
            started.1.download_started(&started.2);
        }
        playwright::Event::DownloadFinished(finished) => {
            let late_start = {
                let mut guard = lock(state);
                let removed = guard.pending_downloads.remove(&finished.uuid);
                if let Some(pending) = &removed {
                    guard.downloads.insert(
                        finished.uuid.clone(),
                        WebKitDownload {
                            uuid: finished.uuid.clone(),
                            page_handle: Arc::clone(&pending.page_handle),
                            running: false,
                        },
                    );
                }
                removed
            };
            if let Some(pending) = late_start {
                let declared = pending
                    .declared
                    .or_else(|| pending.page_handle.download_mime_type(&pending.url));
                events.send(BackendEvent::DownloadStarted {
                    page: pending.page,
                    download: DownloadKey::new(&finished.uuid),
                    suggested: fallback_filename(&pending.url),
                    declared,
                });
                pending.page_handle.download_started(&finished.uuid);
            } else {
                let mut guard = lock(state);
                let Some(download) = guard.downloads.get_mut(&finished.uuid) else {
                    return;
                };
                download.running = false;
            }
            let end = if !finished.error.is_empty() {
                DownloadEnd::Failed
            } else if downloads
                .exceeds(&finished.uuid, DOWNLOAD_MAX_BYTES)
                .unwrap_or(false)
            {
                DownloadEnd::TooLarge
            } else {
                DownloadEnd::Completed
            };
            events.send(BackendEvent::DownloadEnded {
                download: DownloadKey::new(&finished.uuid),
                end,
            });
        }
        playwright::Event::WindowOpen(_) => {}
    }
}

impl Backend for WebKitBackend {
    const ENGINE: &'static str = "webkit";
    const CAPABILITIES: &'static [Capability] = &[
        Capability::Core,
        Capability::Observe,
        Capability::PageScript,
        Capability::View,
        Capability::Input,
        Capability::Uploads,
        Capability::Dialogs,
        Capability::Downloads,
        Capability::Window,
    ];

    fn version(&self) -> String {
        pinned_version().to_owned()
    }

    async fn start(&self, events: EventSink) -> Result<LaunchConfiguration, LaunchFailed> {
        let _guard = self.lifecycle.lock().await;
        self.stop_running().await;
        let (executable, protocol_path) = self.resolve_executable()?;
        let pinned = match protocol_path {
            Some(path) => verify_protocol_file(&path)?,
            None => pinned_version(),
        };
        let options = match &self.proxy {
            Some(proxy) => LaunchOptions::with_proxy(proxy.clone()),
            None => LaunchOptions::default(),
        };
        let mut browser = Browser::launch_with(&executable, &options)
            .await
            .map_err(launch_failed)?;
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
            Arc::clone(&downloads),
            stream,
            controls,
            Arc::clone(&state),
            events.clone(),
            Arc::clone(&self.running),
        ));
        let running = Arc::new(Running {
            scratch: browser.profile().to_owned(),
            proxy: self.proxy.clone(),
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
            browser_build: format!("playwright-webkit-{pinned}"),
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
            .call(GetInfo {})
            .await
            .map_err(map_failure)?;
        running.sync_browser_events().await;
        let pages: Vec<Arc<WebKitPage>> = lock(&running.state).pages.values().cloned().collect();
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
        let mut create_context = CreateContext::default();
        create_context.proxy_server.clone_from(&running.proxy);
        let context_id = running
            .browser
            .call(create_context)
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
                behavior: Some(SetDownloadBehaviorBehavior::Allow),
                download_path: Some(running.downloads.path().to_string_lossy().into_owned()),
                browser_context_id: Some(context_id.clone()),
            })
            .await
            .map_err(map_failure)?;
        running
            .browser
            .call(CreatePage {
                browser_context_id: Some(context_id),
            })
            .await
            .map_err(map_failure)?;
        let handle = rx.await.map_err(|_| Failure::Stopped)?;
        let proxy_id = handle.proxy_id().clone();
        let page = WebKitPage::spawn(
            page_key,
            Arc::clone(&running.browser),
            handle,
            running.events.clone(),
            "about:blank".to_owned(),
            String::new(),
            false,
        )?;
        {
            let mut state = lock(&running.state);
            if !state.proxy_contexts.contains_key(&proxy_id) {
                drop(state);
                page.shutdown(Failure::Gone);
                return Err(Failure::Gone);
            }
            state.pages.insert(page_key, Arc::clone(&page));
            state.proxies.insert(proxy_id, page_key);
        }
        guard.disarm();
        if let Err(error) = page.enable().await {
            drop(self.close_page(page_key).await);
            return Err(error);
        }
        page.mark_ready().await;
        Ok(())
    }

    async fn close_page(&self, page_key: PageKey) -> Result<(), Failure> {
        let running = self.current()?;
        let (proxy_id, mut closed) = {
            let mut state = lock(&running.state);
            let proxy_id = state
                .pages
                .get(&page_key)
                .ok_or(Failure::Gone)?
                .proxy_id()
                .clone();
            let (closer, closed) = oneshot::channel();
            let closers = state.closing.entry(proxy_id.clone()).or_default();
            closers.retain(|sender| !sender.is_closed());
            closers.push(closer);
            (proxy_id, closed)
        };
        if let Err(error) = running.browser.call(ClosePage::new(proxy_id)).await {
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

    async fn start_frames(&self, _page_key: PageKey) -> Result<(), Failure> {
        Err(Failure::Engine(UNSUPPORTED.to_owned()))
    }

    async fn stop_frames(&self, _page_key: PageKey) -> Result<(), Failure> {
        Err(Failure::Engine(UNSUPPORTED.to_owned()))
    }

    async fn window_room(&self, page_key: PageKey) -> Result<Option<WindowRoom>, Failure> {
        let running = self.current()?;
        running.page(page_key)?.window_room().await
    }

    async fn size_window(
        &self,
        page_key: PageKey,
        size: Option<WindowSize>,
    ) -> Result<(), Failure> {
        let running = self.current()?;
        running.page(page_key)?.size_window(size).await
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

    async fn insert_text(&self, page_key: PageKey, text: &str) -> Result<(), Failure> {
        let running = self.current()?;
        running.page(page_key)?.insert_text(text).await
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
        let uuid = download.as_str().to_owned();
        match tokio::task::spawn_blocking(move || folder.read(&uuid, DOWNLOAD_MAX_BYTES)).await {
            Ok(Ok(content)) => Ok(content),
            Ok(Err(_)) | Err(_) => Err(Failure::Engine(UNREAD.to_owned())),
        }
    }

    async fn discard_download(&self, download: &DownloadKey) {
        let Ok(running) = self.current() else {
            return;
        };
        let (pending, removed) = {
            let mut state = lock(&running.state);
            let pending = state.pending_downloads.remove(download.as_str());
            let removed = state.downloads.remove(download.as_str());
            (pending, removed)
        };
        if let Some(pending) = pending {
            pending.page_handle.download_discarded(download.as_str());
        }
        if let Some(removed) = removed {
            removed.page_handle.download_discarded(download.as_str());
            if removed.running {
                drop(
                    running
                        .browser
                        .call(CancelDownload { uuid: removed.uuid })
                        .await,
                );
            }
        }
        let folder = Arc::clone(&running.downloads);
        let uuid = download.as_str().to_owned();
        drop(tokio::task::spawn_blocking(move || folder.remove(&uuid)).await);
    }

    async fn json_responses(
        &self,
        _page_key: PageKey,
        _wait: JsonWait,
    ) -> Result<CapturedJson, Failure> {
        Err(Failure::Engine(UNSUPPORTED.to_owned()))
    }

    async fn received_media(
        &self,
        _page_key: PageKey,
        _url: &str,
        _wait: Duration,
    ) -> Result<Option<MediaBody>, Failure> {
        Err(Failure::Engine(UNSUPPORTED.to_owned()))
    }

    async fn expect_media(
        &self,
        _page_key: PageKey,
        _url: &str,
    ) -> Result<MediaExpectation, Failure> {
        Err(Failure::Engine(UNSUPPORTED.to_owned()))
    }

    async fn media_arrival(
        &self,
        _page_key: PageKey,
        _expected: MediaExpectation,
        _drawn: bool,
        _wait: Duration,
    ) -> Result<MediaArrival, Failure> {
        Err(Failure::Engine(UNSUPPORTED.to_owned()))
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

#[cfg(test)]
mod tests {
    use betake_lab_adapter::Backend;
    use betake_registry::Engine;

    use super::{WebKitBackend, normalize_proxy};

    #[test]
    fn declared_engine_and_capabilities_exactly_match_betake_registry() {
        assert_eq!(WebKitBackend::ENGINE, Engine::WebKit.name());
        assert_eq!(WebKitBackend::CAPABILITIES, Engine::WebKit.capabilities());
        assert!(betake_lab_adapter::declared::<WebKitBackend>().is_ok());
    }

    #[test]
    fn normalize_proxy_adds_http_scheme_and_rejects_bad_values() {
        assert_eq!(
            normalize_proxy("127.0.0.1:3128"),
            Ok("http://127.0.0.1:3128".to_owned())
        );
        assert_eq!(
            normalize_proxy("http://127.0.0.1:3128"),
            Ok("http://127.0.0.1:3128".to_owned())
        );
        assert!(normalize_proxy("").is_err());
        assert!(normalize_proxy("   ").is_err());
        assert!(normalize_proxy("http://127.0.0.1:3128\nfoo").is_err());
    }
}
