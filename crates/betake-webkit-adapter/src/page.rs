use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use betake_adapter_protocol::Bytes;
use betake_adapter_protocol::types::{
    Dialog, DialogKind, DownloadWait, HistoryDirection, NavigationFailureReason, ShownDocument,
    ShownDocumentState, ShownFile, WindowRoom, WindowSize,
};
use betake_lab_adapter::{
    BackendEvent, Chosen, DialogKey, EvaluateFailure, Evaluation, EventSink, Failure, FrameInfo,
    FrameKey, KeyEvent, KeyEventKind, MouseButton, MouseEvent, NavigateFailure, PageKey,
    ScreenshotClip,
};
use betake_webkit::protocol::dialog;
use betake_webkit::protocol::dom;
use betake_webkit::protocol::emulation::{SetActiveAndFocused, SetDeviceMetricsOverride};
use betake_webkit::protocol::input::{
    self, DispatchKeyEventType, DispatchMouseEventButton, DispatchMouseEventType,
};
use betake_webkit::protocol::network::{self, FrameId, LoaderId, RequestId, Response};
use betake_webkit::protocol::page::{self, CoordinateSystem, ImageFormat, ResourceType};
use betake_webkit::protocol::playwright::{self, PageProxyId};
use betake_webkit::protocol::runtime::{
    self, CallArgument, ExecutionContextId, ExecutionContextType, RemoteObjectId,
};
use betake_webkit::protocol::target;
use betake_webkit::{
    Browser, Error as WebKitError, Event as WebKitEvent, Page as WebKitPageHandle, PageEvent,
    PageEventStream, TargetId,
};
use serde_json::Value;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::document::{self, Body, MainResponse, Shown};
use crate::error::{is_context_gone, is_refusal, map_failure, navigation_reason};
use crate::frames::{OwnerGroup, Worlds, flatten_frames, owner_objects};
use crate::loads::{Loads, Waited};

const ISOLATED_WORLD_NAME: &str = "betake";
const OWNER_GROUP: &str = "betake-owners";
const LOADER_RECORDS: usize = 32;
const SHOWN_BODY_WAIT: Duration = Duration::from_secs(2);
const SHOWN_BODY_POLL: Duration = Duration::from_millis(50);
const FILE_CHOOSER_WAIT: Duration = Duration::from_secs(3);
const DOWNLOAD_START_GRACE: Duration = Duration::from_millis(50);
const WORLD_WAIT: Duration = Duration::from_secs(3);
const TITLE_WAIT: Duration = Duration::from_secs(2);
const SCALE_RESTORE_WAIT: Duration = Duration::from_secs(2);
const DEFAULT_WIDTH: i64 = 1280;
const DEFAULT_HEIGHT: i64 = 800;
const VIEWPORT_FUNCTION: &str =
    "() => [innerWidth, innerHeight, (screen.availTop ?? 0) + screen.availHeight]";

type Chooser = oneshot::Sender<(TargetId, RemoteObjectId)>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

enum PageControl {
    Barrier(oneshot::Sender<()>),
}

async fn barrier(control: &mpsc::UnboundedSender<PageControl>) {
    let (tx, rx) = oneshot::channel();
    if control.send(PageControl::Barrier(tx)).is_ok() {
        drop(rx.await);
    }
}

enum Awaited {
    Loader(LoaderId),
    LoadAfter(u64),
    HistoryLoad(u64),
}

struct NavigationWaiter {
    id: u64,
    awaited: Awaited,
    reply: oneshot::Sender<Result<(), NavigateFailure>>,
}

impl NavigationWaiter {
    fn complete(self, result: Result<(), NavigateFailure>) {
        drop(self.reply.send(result));
    }
}

#[derive(Default)]
struct LoaderRecord {
    seen: u64,
    status: Option<i64>,
    dom_content_loaded: bool,
    failed: Option<NavigationFailureReason>,
    load_emitted: bool,
    document: Option<MainResponse>,
}

#[derive(Default)]
struct Loaders {
    next_seen: u64,
    order: VecDeque<LoaderId>,
    records: HashMap<LoaderId, LoaderRecord>,
}

impl Loaders {
    fn get(&self, loader_id: &LoaderId) -> Option<&LoaderRecord> {
        self.records.get(loader_id)
    }

    fn record(&mut self, loader_id: &LoaderId) -> &mut LoaderRecord {
        if !self.records.contains_key(loader_id) {
            while self.order.len() >= LOADER_RECORDS {
                let Some(oldest) = self.order.pop_front() else {
                    break;
                };
                self.records.remove(&oldest);
            }
            self.order.push_back(loader_id.clone());
            let seen = self.next_seen;
            self.next_seen = seen.saturating_add(1);
            self.records.insert(
                loader_id.clone(),
                LoaderRecord {
                    seen,
                    ..LoaderRecord::default()
                },
            );
        }
        self.records.entry(loader_id.clone()).or_default()
    }

    fn document(&mut self, request_id: &RequestId) -> Option<&mut MainResponse> {
        self.records
            .values_mut()
            .filter_map(|record| record.document.as_mut())
            .find(|document| document.request == *request_id)
    }

    fn mark(&self) -> u64 {
        self.next_seen
    }
}

enum Arrived {
    Pending,
    Loaded,
    Failed(NavigationFailureReason),
}

struct PageState {
    active_target: Option<TargetId>,
    provisional_target: Option<TargetId>,
    initialized_targets: HashSet<TargetId>,
    main_frame_id: Option<FrameId>,
    provisional_main_frame_id: Option<FrameId>,
    url: String,
    title: String,
    loader_id: Option<LoaderId>,
    loaders: Loaders,
    in_flight: HashMap<RequestId, TargetId>,
    pending_documents: HashMap<RequestId, LoaderId>,
    isolated_worlds: Worlds,
    waiter: Option<NavigationWaiter>,
    next_waiter: u64,
    ready_to_emit: bool,
    closed: bool,
    dialogs: Vec<(DialogKey, Option<TargetId>)>,
    dialog_keys: u64,
    loads: Loads,
    viewport: WindowSize,
    normal: Option<WindowSize>,
}

impl PageState {
    fn new(url: String, title: String, ready_to_emit: bool) -> Self {
        Self {
            active_target: None,
            provisional_target: None,
            initialized_targets: HashSet::new(),
            main_frame_id: None,
            provisional_main_frame_id: None,
            url,
            title,
            loader_id: None,
            loaders: Loaders::default(),
            in_flight: HashMap::new(),
            pending_documents: HashMap::new(),
            isolated_worlds: Worlds::default(),
            waiter: None,
            next_waiter: 0,
            ready_to_emit,
            closed: false,
            dialogs: Vec::new(),
            dialog_keys: 0,
            loads: Loads::default(),
            viewport: WindowSize {
                width: DEFAULT_WIDTH,
                height: DEFAULT_HEIGHT,
            },
            normal: None,
        }
    }

    fn accepts_target(&self, target_id: &TargetId) -> bool {
        self.active_target.as_ref() == Some(target_id)
            || self.provisional_target.as_ref() == Some(target_id)
            || (self.active_target.is_none() && self.provisional_target.is_none())
    }

    fn is_main_frame(&self, frame_id: &FrameId) -> bool {
        self.main_frame_id
            .as_ref()
            .is_some_and(|main| main == frame_id)
    }

    fn is_main_document(&mut self, target_id: &TargetId, frame_id: &FrameId) -> bool {
        if self.provisional_target.as_ref() == Some(target_id) {
            let provisional_main = self
                .provisional_main_frame_id
                .get_or_insert_with(|| frame_id.clone());
            return provisional_main == frame_id;
        }
        self.main_frame_id.is_none() || self.is_main_frame(frame_id)
    }

    fn take_dialogs_for(&mut self, target_id: &TargetId) -> Vec<DialogKey> {
        let mut closed = Vec::new();
        self.dialogs.retain(|(key, owner_target)| {
            let matches = owner_target
                .as_ref()
                .is_none_or(|owner_target| owner_target == target_id);
            if matches {
                closed.push(*key);
            }
            !matches
        });
        closed
    }

    fn arrival(&self, loader_id: &LoaderId) -> Arrived {
        match self.loaders.get(loader_id) {
            Some(LoaderRecord {
                failed: Some(reason),
                ..
            }) => Arrived::Failed(*reason),
            Some(LoaderRecord {
                dom_content_loaded: true,
                ..
            }) => Arrived::Loaded,
            Some(_) | None => Arrived::Pending,
        }
    }

    fn arm(
        &mut self,
        awaited: Awaited,
    ) -> Result<(u64, oneshot::Receiver<Result<(), NavigateFailure>>), Failure> {
        if self.closed {
            return Err(Failure::Gone);
        }
        let id = self.next_waiter;
        self.next_waiter = id.saturating_add(1);
        let (reply, rx) = oneshot::channel();
        let waiter = NavigationWaiter { id, awaited, reply };
        if let Some(previous) = self.waiter.replace(waiter) {
            previous.complete(Err(NavigateFailure::Refused(
                NavigationFailureReason::Aborted,
            )));
        }
        Ok((id, rx))
    }

    fn arm_next_load(
        &mut self,
        history: bool,
    ) -> Result<(u64, oneshot::Receiver<Result<(), NavigateFailure>>), Failure> {
        let mark = self.loaders.mark();
        let awaited = if history {
            Awaited::HistoryLoad(mark)
        } else {
            Awaited::LoadAfter(mark)
        };
        self.arm(awaited)
    }

    fn disarm(&mut self, id: u64) {
        if self.waiter.as_ref().is_some_and(|waiter| waiter.id == id) {
            self.waiter = None;
        }
    }

    fn complete_for_loader(&mut self, loader_id: &LoaderId, result: Result<(), NavigateFailure>) {
        let matches = match self.waiter.as_ref().map(|waiter| &waiter.awaited) {
            Some(Awaited::Loader(wanted)) => wanted == loader_id,
            Some(Awaited::LoadAfter(mark) | Awaited::HistoryLoad(mark)) => self
                .loaders
                .get(loader_id)
                .is_some_and(|record| record.seen >= *mark),
            None => false,
        };
        if matches && let Some(waiter) = self.waiter.take() {
            waiter.complete(result);
        }
    }

    fn complete_next_load(&mut self, result: Result<(), NavigateFailure>) {
        if self.waiter.as_ref().is_some_and(|waiter| {
            matches!(
                waiter.awaited,
                Awaited::LoadAfter(_) | Awaited::HistoryLoad(_)
            )
        }) && let Some(waiter) = self.waiter.take()
        {
            waiter.complete(result);
        }
    }

    fn complete_history_commit(&mut self) {
        if self
            .waiter
            .as_ref()
            .is_some_and(|waiter| matches!(waiter.awaited, Awaited::HistoryLoad(_)))
            && let Some(waiter) = self.waiter.take()
        {
            waiter.complete(Ok(()));
        }
    }

    fn fail_waiter(&mut self, failure: Failure) {
        if let Some(waiter) = self.waiter.take() {
            waiter.complete(Err(failure.into()));
        }
    }

    fn close(&mut self, failure: Failure) {
        self.closed = true;
        self.fail_waiter(failure);
        self.loads.wake();
    }

    fn main_frame_navigated(&mut self, frame_id: FrameId, loader_id: LoaderId, url: &str) {
        self.loaders.record(&loader_id);
        self.main_frame_id = Some(frame_id);
        self.loader_id = Some(loader_id);
        self.url = url.to_owned();
    }

    fn document_requested(&mut self, request_id: &RequestId, loader_id: &LoaderId) {
        self.loaders.record(loader_id);
        self.pending_documents
            .insert(request_id.clone(), loader_id.clone());
    }

    fn document_answered(
        &mut self,
        request_id: &RequestId,
        loader_id: &LoaderId,
        response: &Response,
    ) {
        let document = MainResponse::new(request_id.clone(), response);
        let record = self.loaders.record(loader_id);
        record.status = Some(response.status);
        record.document = Some(document);
    }

    fn document_body(&mut self, request_id: &RequestId, body: Body) {
        if let Some(document) = self.loaders.document(request_id) {
            document.body = body;
        }
    }

    fn shown(&self) -> Option<&MainResponse> {
        self.loaders
            .get(self.loader_id.as_ref()?)?
            .document
            .as_ref()
    }

    fn document_failed(&mut self, request_id: &RequestId, error_text: &str) {
        self.document_body(request_id, Body::Failed);
        if let Some(loader_id) = self.pending_documents.remove(request_id) {
            let reason = navigation_reason(error_text);
            self.loaders.record(&loader_id).failed = Some(reason);
            self.complete_for_loader(&loader_id, Err(NavigateFailure::Refused(reason)));
        }
    }

    fn provisional_failed(&mut self, loader_id: &LoaderId, error_text: &str) {
        let reason = navigation_reason(error_text);
        self.loaders.record(loader_id).failed = Some(reason);
        self.complete_for_loader(loader_id, Err(NavigateFailure::Refused(reason)));
    }

    fn content_loaded(&mut self, loader_id: &LoaderId) {
        self.loaders.record(loader_id).dom_content_loaded = true;
        self.complete_for_loader(loader_id, Ok(()));
    }

    fn take_load(&mut self, loader_id: &LoaderId) -> Option<(String, Option<i64>)> {
        if !self.ready_to_emit {
            return None;
        }
        let record = self.loaders.record(loader_id);
        if record.load_emitted {
            return None;
        }
        record.load_emitted = true;
        let status = record.status;
        Some((self.url.clone(), status))
    }

    fn drop_target_requests(&mut self, target_id: &TargetId) -> Vec<RequestId> {
        let dropped: Vec<RequestId> = self
            .in_flight
            .iter()
            .filter(|(_, owner)| *owner == target_id)
            .map(|(request, _)| request.clone())
            .collect();
        for request in &dropped {
            self.in_flight.remove(request);
            self.pending_documents.remove(request);
        }
        dropped
    }
}

struct Armed<'a> {
    state: &'a Mutex<PageState>,
    id: u64,
}

impl Drop for Armed<'_> {
    fn drop(&mut self) {
        lock(self.state).disarm(self.id);
    }
}

struct Awaiting<'a> {
    slot: &'a Mutex<Option<Chooser>>,
}

impl Drop for Awaiting<'_> {
    fn drop(&mut self) {
        lock(self.slot).take();
    }
}

struct SetUp<'a>(&'a watch::Sender<bool>);

impl Drop for SetUp<'_> {
    fn drop(&mut self) {
        self.0.send_replace(true);
    }
}

#[derive(Clone)]
struct Owner {
    page_key: PageKey,
    state: Arc<Mutex<PageState>>,
    events: EventSink,
    worlds_watch: watch::Sender<u64>,
    chooser: Arc<Mutex<Option<Chooser>>>,
}

impl Owner {
    fn notify_worlds(&self) {
        self.worlds_watch
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }
}

enum Called {
    Done(Value),
    ContextGone,
}

pub(crate) struct WebKitPage {
    page_key: PageKey,
    browser: Arc<Browser>,
    webkit: Arc<WebKitPageHandle>,
    events: EventSink,
    state: Arc<Mutex<PageState>>,
    worlds_watch: watch::Sender<u64>,
    chooser: Arc<Mutex<Option<Chooser>>>,
    uploading: AsyncMutex<()>,
    viewport_lock: Arc<AsyncMutex<()>>,
    groups: AtomicU64,
    navigation: AsyncMutex<()>,
    set_up: watch::Sender<bool>,
    control: mpsc::UnboundedSender<PageControl>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl WebKitPage {
    pub(crate) fn spawn(
        page_key: PageKey,
        browser: Arc<Browser>,
        mut webkit: WebKitPageHandle,
        events: EventSink,
        url: String,
        title: String,
        ready_to_emit: bool,
    ) -> Result<Arc<Self>, Failure> {
        let stream = webkit.take_events().ok_or(Failure::Gone)?;
        let webkit = Arc::new(webkit);
        let state = Arc::new(Mutex::new(PageState::new(url, title, ready_to_emit)));
        let (control, controls) = mpsc::unbounded_channel();
        let (worlds_watch, _) = watch::channel(0u64);
        let chooser = Arc::new(Mutex::new(None));
        let owner = Owner {
            page_key,
            state: Arc::clone(&state),
            events: events.clone(),
            worlds_watch: worlds_watch.clone(),
            chooser: Arc::clone(&chooser),
        };
        let handle = tokio::spawn(page_event_loop(
            Arc::clone(&webkit),
            stream,
            controls,
            owner,
        ));
        Ok(Arc::new(Self {
            page_key,
            browser,
            webkit,
            events,
            state,
            worlds_watch,
            chooser,
            uploading: AsyncMutex::new(()),
            viewport_lock: Arc::new(AsyncMutex::new(())),
            groups: AtomicU64::new(0),
            navigation: AsyncMutex::new(()),
            set_up: watch::Sender::new(false),
            control,
            task: Mutex::new(Some(handle)),
        }))
    }

    pub(crate) fn proxy_id(&self) -> &PageProxyId {
        self.webkit.proxy_id()
    }

    pub(crate) async fn enable(&self) -> Result<(), Failure> {
        let _set_up = SetUp(&self.set_up);
        let (target_id, paused) = self.webkit.wait_for_target().await.map_err(map_failure)?;
        let viewport = {
            let mut state = lock(&self.state);
            state.active_target = Some(target_id.clone());
            state.initialized_targets.insert(target_id.clone());
            state.viewport.clone()
        };
        let mut metrics = SetDeviceMetricsOverride::new(viewport.width, viewport.height, false);
        metrics.device_scale_factor = Some(1.0);
        tokio::try_join!(
            self.webkit.call_proxy(metrics),
            self.webkit
                .call_proxy(SetActiveAndFocused { active: Some(true) }),
            self.webkit.call_proxy(dialog::Enable {}),
        )
        .map_err(map_failure)?;
        if paused {
            tokio::try_join!(
                setup_target_domains(&self.webkit, &target_id, &viewport),
                self.webkit.call_proxy(target::Resume {
                    target_id: target_id.as_str().to_owned(),
                }),
            )
            .map_err(map_failure)?;
        } else {
            setup_target_domains(&self.webkit, &target_id, &viewport)
                .await
                .map_err(map_failure)?;
        }
        let tree = self
            .webkit
            .call_on_target(&target_id, page::GetResourceTree {})
            .await
            .map_err(map_failure)?;
        {
            let mut state = lock(&self.state);
            state.main_frame_id = Some(FrameId(tree.frame_tree.frame.id));
            state.loader_id = Some(tree.frame_tree.frame.loader_id);
        }
        Ok(())
    }

    pub(crate) async fn mark_ready(&self) {
        self.sync_events().await;
        lock(&self.state).ready_to_emit = true;
    }

    pub(crate) fn provisional_load_failed(&self, loader_id: LoaderId, error: &str) {
        lock(&self.state).provisional_failed(&loader_id, error);
    }

    pub(crate) fn download_created(&self, uuid: String, url: &str) -> Option<String> {
        lock(&self.state).loads.download_created(uuid, url)
    }

    pub(crate) fn download_mime_type(&self, url: &str) -> Option<String> {
        lock(&self.state).loads.download_mime_type(url)
    }

    pub(crate) fn download_started(&self, uuid: &str) {
        lock(&self.state).loads.download_started(uuid);
    }

    pub(crate) fn download_discarded(&self, uuid: &str) {
        lock(&self.state).loads.download_discarded(uuid);
    }

    pub(crate) fn update_title(&self, title: String) {
        let emit = {
            let mut state = lock(&self.state);
            if state.title == title {
                false
            } else {
                state.title.clone_from(&title);
                state.ready_to_emit
            }
        };
        if emit {
            self.events.send(BackendEvent::Titled {
                page: self.page_key,
                title,
            });
        }
    }

    pub(crate) fn shutdown(&self, failure: Failure) {
        lock(&self.state).close(failure);
        self.set_up.send_replace(true);
        self.worlds_watch
            .send_modify(|revision| *revision = revision.wrapping_add(1));
        if let Some(handle) = lock(&self.task).take() {
            handle.abort();
        }
    }

    async fn until_set_up(&self) -> Result<(), Failure> {
        let mut set_up = self.set_up.subscribe();
        if set_up.wait_for(|set_up| *set_up).await.is_err() || lock(&self.state).closed {
            return Err(Failure::Gone);
        }
        Ok(())
    }

    pub(crate) async fn sync_events(&self) {
        barrier(&self.control).await;
    }

    fn open(&self) -> Result<MutexGuard<'_, PageState>, Failure> {
        let state = lock(&self.state);
        if state.closed {
            Err(Failure::Gone)
        } else {
            Ok(state)
        }
    }

    fn active_target(&self) -> Result<TargetId, Failure> {
        self.webkit
            .target_id()
            .or_else(|| lock(&self.state).active_target.clone())
            .ok_or(Failure::Gone)
    }

    async fn read_document_title(&self) {
        if !lock(&self.state).dialogs.is_empty() {
            return;
        }
        let mut eval = runtime::Evaluate::new("document.title".to_owned());
        eval.return_by_value = Some(true);
        eval.do_not_pause_on_exceptions_and_mute_console = Some(true);
        if let Ok(Ok(result)) = tokio::time::timeout(TITLE_WAIT, self.webkit.call(eval)).await
            && result.was_thrown != Some(true)
            && let Some(title) = result
                .result
                .value
                .and_then(|value| value.as_str().map(str::to_owned))
        {
            self.update_title(title);
        }
    }

    pub(crate) async fn round_trip(&self) -> Result<(), Failure> {
        self.until_set_up().await?;
        self.sync_events().await;
        if !lock(&self.state).dialogs.is_empty() {
            return Ok(());
        }
        self.webkit
            .call(page::GetResourceTree {})
            .await
            .map_err(map_failure)?;
        self.sync_events().await;
        self.read_document_title().await;
        Ok(())
    }

    pub(crate) async fn navigate(&self, url: &str) -> Result<(), NavigateFailure> {
        self.until_set_up().await?;
        let _serial = self.navigation.lock().await;
        let navigated = self
            .browser
            .call(playwright::Navigate::new(
                url.to_owned(),
                self.webkit.proxy_id().clone(),
            ))
            .await
            .map_err(map_navigate_error)?;
        let Some(loader_id) = navigated.loader_id else {
            return self.finish_navigation().await;
        };
        let armed = {
            let mut state = lock(&self.state);
            if state.closed {
                return Err(Failure::Gone.into());
            }
            match state.arrival(&loader_id) {
                Arrived::Failed(reason) => return Err(NavigateFailure::Refused(reason)),
                Arrived::Loaded => None,
                Arrived::Pending => Some(state.arm(Awaited::Loader(loader_id))?),
            }
        };
        if let Some((id, rx)) = armed {
            let _armed = Armed {
                state: &self.state,
                id,
            };
            rx.await.map_err(|_| Failure::Gone)??;
        }
        self.finish_navigation().await
    }

    async fn load_next(
        &self,
        history: bool,
        issue: impl Future<Output = Result<(), WebKitError>>,
    ) -> Result<(), NavigateFailure> {
        self.sync_events().await;
        let (id, rx) = lock(&self.state).arm_next_load(history)?;
        let _armed = Armed {
            state: &self.state,
            id,
        };
        match issue.await {
            Ok(()) => {}
            Err(error) if history && is_refusal(&error) => return Ok(()),
            Err(error) => return Err(map_failure(error).into()),
        }
        rx.await.map_err(|_| Failure::Gone)??;
        self.finish_navigation().await
    }

    pub(crate) async fn reload(&self) -> Result<(), NavigateFailure> {
        self.until_set_up().await?;
        let _serial = self.navigation.lock().await;
        self.load_next(false, async {
            self.webkit.call(page::Reload::default()).await?;
            Ok(())
        })
        .await
    }

    pub(crate) async fn traverse_history(
        &self,
        direction: HistoryDirection,
    ) -> Result<(), NavigateFailure> {
        self.until_set_up().await?;
        let _serial = self.navigation.lock().await;
        self.load_next(true, async {
            match direction {
                HistoryDirection::Back => {
                    self.webkit.call(page::GoBack {}).await?;
                }
                HistoryDirection::Forward => {
                    self.webkit.call(page::GoForward {}).await?;
                }
            }
            Ok(())
        })
        .await
    }

    async fn finish_navigation(&self) -> Result<(), NavigateFailure> {
        self.sync_events().await;
        self.read_document_title().await;
        Ok(())
    }

    pub(crate) async fn frames(&self) -> Result<Vec<FrameInfo>, Failure> {
        self.until_set_up().await?;
        self.sync_events().await;
        let tree = self
            .webkit
            .call(page::GetResourceTree {})
            .await
            .map_err(map_failure)?;
        {
            let mut state = lock(&self.state);
            state.main_frame_id = Some(FrameId(tree.frame_tree.frame.id.clone()));
            state.loader_id = Some(tree.frame_tree.frame.loader_id.clone());
        }
        Ok(flatten_frames(&tree.frame_tree))
    }

    pub(crate) async fn evaluate(
        &self,
        frame: &FrameKey,
        evaluation: Evaluation,
    ) -> Result<Value, EvaluateFailure> {
        self.run(frame, evaluation, false).await
    }

    async fn run(
        &self,
        frame: &FrameKey,
        evaluation: Evaluation,
        gesture: bool,
    ) -> Result<Value, EvaluateFailure> {
        self.until_set_up().await?;
        let frame_id = FrameId(frame.as_str().to_owned());
        let mut retried = false;
        loop {
            let (target_id, context, global) = self.isolated_world(&frame_id).await?;
            match self
                .call_in(&target_id, &frame_id, context, global, &evaluation, gesture)
                .await?
            {
                Called::Done(value) => return Ok(value),
                Called::ContextGone if retried => return Err(Failure::Gone.into()),
                Called::ContextGone => retried = true,
            }
        }
    }

    async fn call_in(
        &self,
        target_id: &TargetId,
        frame_id: &FrameId,
        context: ExecutionContextId,
        global: RemoteObjectId,
        evaluation: &Evaluation,
        gesture: bool,
    ) -> Result<Called, EvaluateFailure> {
        let mut arguments = vec![CallArgument {
            value: Some(evaluation.argument.clone()),
            object_id: None,
        }];
        let mut held = None;
        if !evaluation.owners.is_empty() {
            let group = OwnerGroup::new(
                Arc::clone(&self.webkit),
                target_id.clone(),
                format!(
                    "{OWNER_GROUP}-{}",
                    self.groups.fetch_add(1, Ordering::Relaxed)
                ),
            );
            let owners = owner_objects(
                &self.webkit,
                target_id,
                &evaluation.owners,
                context,
                group.name(),
            )
            .await;
            if owners.iter().any(Option::is_some) {
                held = Some(group);
            } else {
                group.disarm();
            }
            arguments.extend(owners.into_iter().map(|owner| match owner {
                Some(object_id) => CallArgument {
                    value: None,
                    object_id: Some(object_id),
                },
                None => CallArgument {
                    value: Some(Value::Null),
                    object_id: None,
                },
            }));
        }
        let mut call = runtime::CallFunctionOn::new(global, evaluation.function.clone());
        call.arguments = Some(arguments);
        call.do_not_pause_on_exceptions_and_mute_console = Some(true);
        call.return_by_value = Some(true);
        call.await_promise = Some(true);
        call.emulate_user_gesture = gesture.then_some(true);
        let outcome = self.webkit.call_on_target(target_id, call).await;
        if let Some(group) = held {
            group.release().await;
        }
        let reply = match outcome {
            Ok(reply) => reply,
            Err(error) if is_context_gone(&error) => {
                lock(&self.state)
                    .isolated_worlds
                    .invalidate(target_id, frame_id, context);
                return Ok(Called::ContextGone);
            }
            Err(error) => return Err(EvaluateFailure::Failure(map_failure(error))),
        };
        if reply.was_thrown == Some(true) {
            let message = reply
                .result
                .description
                .or_else(|| reply.result.value.map(|value| value.to_string()))
                .unwrap_or_else(|| "the page script threw an exception".to_owned());
            return Err(EvaluateFailure::Thrown(message));
        }
        Ok(Called::Done(reply.result.value.unwrap_or(Value::Null)))
    }

    async fn isolated_world(
        &self,
        frame_id: &FrameId,
    ) -> Result<(TargetId, ExecutionContextId, RemoteObjectId), Failure> {
        let target_id = self.active_target()?;
        let world = self.wait_for_world(&target_id, frame_id).await?;
        let context = world.context;
        if let Some(global) = world.global {
            return Ok((target_id, context, global));
        }
        let mut eval = runtime::Evaluate::new("globalThis".to_owned());
        eval.context_id = Some(context);
        eval.return_by_value = Some(false);
        eval.do_not_pause_on_exceptions_and_mute_console = Some(true);
        let evaluated = self
            .webkit
            .call_on_target(&target_id, eval)
            .await
            .map_err(|error| {
                if is_context_gone(&error) {
                    lock(&self.state)
                        .isolated_worlds
                        .invalidate(&target_id, frame_id, context);
                    Failure::Gone
                } else {
                    map_failure(error)
                }
            })?;
        let Some(global) = evaluated.result.object_id else {
            return Err(Failure::Gone);
        };
        lock(&self.state)
            .isolated_worlds
            .set_global(&target_id, frame_id, context, global.clone());
        Ok((target_id, context, global))
    }

    async fn wait_for_world(
        &self,
        target_id: &TargetId,
        frame_id: &FrameId,
    ) -> Result<crate::frames::World, Failure> {
        if let Some(world) = lock(&self.state).isolated_worlds.get(target_id, frame_id) {
            return Ok(world.clone());
        }
        self.sync_events().await;
        if let Some(world) = lock(&self.state).isolated_worlds.get(target_id, frame_id) {
            return Ok(world.clone());
        }
        let mut changed = self.worlds_watch.subscribe();
        drop(
            self.webkit
                .call_on_target(
                    target_id,
                    page::CreateUserWorld {
                        name: ISOLATED_WORLD_NAME.to_owned(),
                    },
                )
                .await,
        );
        let deadline = tokio::time::Instant::now() + WORLD_WAIT;
        loop {
            {
                let state = lock(&self.state);
                if state.closed {
                    return Err(Failure::Gone);
                }
                if let Some(world) = state.isolated_worlds.get(target_id, frame_id) {
                    return Ok(world.clone());
                }
            }
            if tokio::time::timeout_at(deadline, changed.changed())
                .await
                .is_err()
            {
                return Err(Failure::Gone);
            }
        }
    }

    async fn shown_now(&self) -> Result<(String, Option<MainResponse>), Failure> {
        self.sync_events().await;
        let state = lock(&self.state);
        if state.closed {
            return Err(Failure::Gone);
        }
        Ok((state.url.clone(), state.shown().cloned()))
    }

    async fn shown_response(&self) -> Result<(String, Option<MainResponse>), Failure> {
        self.until_set_up().await?;
        let waited = tokio::time::Instant::now();
        loop {
            let (url, shown) = self.shown_now().await?;
            if document::shown(shown.as_ref()) != Shown::Answered(ShownDocumentState::Loading)
                || waited.elapsed() >= SHOWN_BODY_WAIT
            {
                return Ok((url, shown));
            }
            tokio::time::sleep(SHOWN_BODY_POLL).await;
        }
    }

    pub(crate) async fn shown_document(&self) -> Result<ShownDocument, Failure> {
        let (url, shown) = self.shown_response().await?;
        let response = match document::shown(shown.as_ref()) {
            Shown::Answered(state) => return Ok(document::answered(url, state)),
            Shown::Read(response) => response,
        };
        let body = match self
            .webkit
            .call(network::GetResponseBody {
                request_id: response.request.clone(),
            })
            .await
        {
            Ok(reply) => decode_body(reply.body, reply.base64_encoded),
            Err(error) if is_refusal(&error) => None,
            Err(error) => return Err(map_failure(error)),
        };
        Ok(document::read(url, response, body))
    }

    pub(crate) async fn shown_file(&self) -> Result<Option<ShownFile>, Failure> {
        self.until_set_up().await?;
        let (url, shown) = self.shown_now().await?;
        Ok(document::file(url, shown.as_ref()))
    }

    pub(crate) async fn answer_dialog(
        &self,
        key: DialogKey,
        accept: bool,
        text: Option<String>,
    ) -> Result<(), Failure> {
        self.until_set_up().await?;
        let present = {
            let mut state = lock(&self.state);
            let before = state.dialogs.len();
            state.dialogs.retain(|(open, _)| *open != key);
            state.dialogs.len() != before
        };
        if !present {
            return Ok(());
        }
        let mut command = dialog::HandleJavaScriptDialog::new(accept);
        command.prompt_text = text;
        match self.webkit.call_proxy(command).await {
            Ok(_) => Ok(()),
            Err(error) if is_refusal(&error) => Ok(()),
            Err(error) => Err(map_failure(error)),
        }
    }

    pub(crate) async fn window_room(&self) -> Result<Option<WindowRoom>, Failure> {
        self.until_set_up().await?;
        let _serial = self.viewport_lock.lock().await;
        let normal = {
            let state = self.open()?;
            state
                .normal
                .clone()
                .unwrap_or_else(|| state.viewport.clone())
        };
        let available_height = self
            .viewport_sides()
            .await
            .ok()
            .and_then(|value| sides(&value))
            .map_or(normal.height, |[_, _, screen_bottom]| {
                screen_bottom.max(normal.height)
            });
        Ok(Some(WindowRoom {
            normal,
            chrome: WindowSize {
                width: 0,
                height: 0,
            },
            available_height: available_height.max(0),
        }))
    }

    pub(crate) async fn size_window(&self, size: Option<WindowSize>) -> Result<(), Failure> {
        self.until_set_up().await?;
        let _serial = self.viewport_lock.lock().await;
        let (wanted, restoring) = {
            let state = self.open()?;
            match size {
                Some(size) => (size, false),
                None => match &state.normal {
                    Some(normal) => (normal.clone(), true),
                    None => return Ok(()),
                },
            }
        };
        let mut metrics = SetDeviceMetricsOverride::new(wanted.width, wanted.height, false);
        metrics.device_scale_factor = Some(1.0);
        self.webkit.call_proxy(metrics).await.map_err(map_failure)?;
        {
            let mut state = lock(&self.state);
            if restoring {
                state.normal = None;
            } else {
                let previous = state.viewport.clone();
                state.normal.get_or_insert(previous);
            }
            state.viewport = wanted;
        }
        Ok(())
    }

    async fn viewport_sides(&self) -> Result<Value, Failure> {
        let main = lock(&self.state)
            .main_frame_id
            .clone()
            .ok_or(Failure::Gone)?;
        let evaluation = Evaluation {
            function: VIEWPORT_FUNCTION.to_owned(),
            argument: Value::Null,
            owners: Vec::new(),
        };
        self.evaluate(&FrameKey::new(main.as_str()), evaluation)
            .await
            .map_err(|failure| match failure {
                EvaluateFailure::Failure(failure) => failure,
                EvaluateFailure::Thrown(thrown) => Failure::Engine(thrown),
            })
    }

    pub(crate) async fn capture_screenshot(&self, clip: ScreenshotClip) -> Result<Bytes, Failure> {
        self.until_set_up().await?;
        let serial = Arc::clone(&self.viewport_lock).lock_owned().await;
        let viewport = self.open()?.viewport.clone();
        let scaled = clip.scale.is_finite() && (clip.scale - 1.0).abs() > 0.01;
        let mut restore = ScaleRestore::new(Arc::clone(&self.webkit), viewport.clone(), serial);
        if scaled {
            restore.arm();
            let mut metrics = SetDeviceMetricsOverride::new(viewport.width, viewport.height, false);
            metrics.device_scale_factor = Some(clip.scale);
            self.webkit.call_proxy(metrics).await.map_err(map_failure)?;
        }
        let mut shot = page::SnapshotRect::new(
            clip.x.floor() as i64,
            clip.y.floor() as i64,
            (clip.width.round_ties_even() as i64).max(1),
            (clip.height.round_ties_even() as i64).max(1),
            CoordinateSystem::Viewport,
        );
        shot.omit_device_scale_factor = Some(!scaled);
        shot.format = Some(ImageFormat::Png);
        let captured = self.webkit.call(shot).await;
        if scaled {
            restore.restore_now().await;
        }
        drop(restore);
        let data_url = captured.map_err(map_failure)?.data_url;
        decode_data_url(&data_url).map(Bytes::from).ok_or_else(|| {
            Failure::Engine("the browser returned an invalid PNG data URL".to_owned())
        })
    }

    pub(crate) async fn dispatch_mouse(&self, events: Vec<MouseEvent>) -> Result<(), Failure> {
        self.until_set_up().await?;
        for event in events {
            match event {
                MouseEvent::Wheel {
                    x,
                    y,
                    delta_x,
                    delta_y,
                    modifiers,
                } => {
                    let mut wheel = input::DispatchWheelEvent::new(round_coord(x), round_coord(y));
                    wheel.modifiers = (modifiers != 0).then_some(i64::from(modifiers));
                    wheel.delta_x = Some(round_coord(delta_x));
                    wheel.delta_y = Some(round_coord(delta_y));
                    self.webkit.call_proxy(wheel).await.map_err(map_failure)?;
                }
                other @ (MouseEvent::Move { .. }
                | MouseEvent::Press { .. }
                | MouseEvent::Release { .. }) => {
                    let command = webkit_mouse_event(other);
                    self.webkit.call_proxy(command).await.map_err(map_failure)?;
                }
            }
        }
        Ok(())
    }

    pub(crate) async fn dispatch_key(&self, event: KeyEvent) -> Result<(), Failure> {
        self.until_set_up().await?;
        let vk = i64::from(webkit_vk(&event.code, event.key_code));
        let kind = match event.kind {
            KeyEventKind::Down | KeyEventKind::RawDown => DispatchKeyEventType::KeyDown,
            KeyEventKind::Up => DispatchKeyEventType::KeyUp,
        };
        let mut command = input::DispatchKeyEvent::new(kind);
        command.modifiers = (event.modifiers != 0).then_some(i64::from(event.modifiers));
        command.text = event.text;
        command.unmodified_text = event.unmodified_text;
        command.code = Some(event.code);
        command.key = Some(event.key);
        command.windows_virtual_key_code = Some(vk);
        command.native_virtual_key_code = Some(vk);
        command.is_keypad = (event.location == 3).then_some(true);
        command.mac_commands = (!event.commands.is_empty()).then_some(event.commands);
        self.webkit.call_proxy(command).await.map_err(map_failure)?;
        Ok(())
    }

    pub(crate) async fn insert_text(&self, text: &str) -> Result<(), Failure> {
        self.until_set_up().await?;
        self.webkit
            .call(page::InsertText {
                text: text.to_owned(),
            })
            .await
            .map_err(map_failure)?;
        Ok(())
    }

    pub(crate) async fn upload(
        &self,
        frame: &FrameKey,
        click: Evaluation,
        file: PathBuf,
    ) -> Result<Chosen, EvaluateFailure> {
        self.until_set_up().await?;
        let _serial = self.uploading.lock().await;
        let (waiting, chosen) = oneshot::channel();
        let _awaiting = Awaiting {
            slot: &self.chooser,
        };
        *lock(&self.chooser) = Some(waiting);
        let reply = self.run(frame, click, true).await?;
        if reply.get("value").is_none() {
            return Ok(Chosen {
                reply,
                answered: false,
            });
        }
        let Ok(Ok((target_id, object_id))) = tokio::time::timeout(FILE_CHOOSER_WAIT, chosen).await
        else {
            return Ok(Chosen {
                reply,
                answered: false,
            });
        };
        let path_str = file.to_string_lossy().into_owned();
        let granted = self
            .browser
            .call(playwright::GrantFileReadAccess {
                page_proxy_id: self.webkit.proxy_id().clone(),
                paths: vec![path_str.clone()],
            })
            .await;
        let set_result = match granted {
            Ok(_) => {
                self.webkit
                    .call_on_target(
                        &target_id,
                        dom::SetInputFiles {
                            object_id: object_id.clone(),
                            paths: vec![path_str],
                        },
                    )
                    .await
            }
            Err(error) => Err(error),
        };
        drop(
            self.webkit
                .call_on_target(&target_id, runtime::ReleaseObject { object_id })
                .await,
        );
        set_result.map_err(map_failure)?;
        Ok(Chosen {
            reply,
            answered: true,
        })
    }

    pub(crate) async fn await_download(
        &self,
        since: Duration,
        wait: Duration,
    ) -> Result<DownloadWait, Failure> {
        let floor = tokio::time::Instant::now().checked_sub(since);
        let deadline = tokio::time::Instant::now() + wait;
        let grace = (tokio::time::Instant::now() + DOWNLOAD_START_GRACE).min(deadline);
        self.sync_events().await;
        let mut changed = self.open()?.loads.watch();
        loop {
            let waited = self.open()?.loads.waited(floor);
            let until = match waited {
                Waited::Started => {
                    return Ok(DownloadWait {
                        started: true,
                        loading: None,
                    });
                }
                Waited::Idle if tokio::time::Instant::now() >= grace => break,
                Waited::Idle => grace,
                Waited::Pending => deadline,
            };
            match tokio::time::timeout_at(until, changed.changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => break,
                Err(_) if until == deadline => break,
                Err(_) => {}
            }
        }
        Ok(DownloadWait {
            started: false,
            loading: self.open()?.loads.loading(floor),
        })
    }
}

struct ScaleRestore {
    webkit: Arc<WebKitPageHandle>,
    viewport: WindowSize,
    serial: Option<OwnedMutexGuard<()>>,
    armed: bool,
}

impl ScaleRestore {
    fn new(
        webkit: Arc<WebKitPageHandle>,
        viewport: WindowSize,
        serial: OwnedMutexGuard<()>,
    ) -> Self {
        Self {
            webkit,
            viewport,
            serial: Some(serial),
            armed: false,
        }
    }

    fn arm(&mut self) {
        self.armed = true;
    }

    async fn restore_now(&mut self) {
        self.armed = false;
        let mut metrics =
            SetDeviceMetricsOverride::new(self.viewport.width, self.viewport.height, false);
        metrics.device_scale_factor = Some(1.0);
        drop(tokio::time::timeout(SCALE_RESTORE_WAIT, self.webkit.call_proxy(metrics)).await);
    }
}

impl Drop for ScaleRestore {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let webkit = Arc::clone(&self.webkit);
        let viewport = self.viewport.clone();
        let serial = self.serial.take();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _serial = serial;
                let mut metrics =
                    SetDeviceMetricsOverride::new(viewport.width, viewport.height, false);
                metrics.device_scale_factor = Some(1.0);
                drop(tokio::time::timeout(SCALE_RESTORE_WAIT, webkit.call_proxy(metrics)).await);
            });
        }
    }
}

async fn setup_target_domains(
    webkit: &WebKitPageHandle,
    target_id: &TargetId,
    viewport: &WindowSize,
) -> Result<(), WebKitError> {
    tokio::try_join!(
        webkit.call_on_target(target_id, page::Enable {}),
        webkit.call_on_target(target_id, runtime::Enable {}),
        webkit.call_on_target(target_id, network::Enable {}),
        webkit.call_on_target(
            target_id,
            page::SetInterceptFileChooserDialog { enabled: true },
        ),
        webkit.call_on_target(
            target_id,
            page::SetScreenSizeOverride {
                width: Some(viewport.width),
                height: Some(viewport.height),
            },
        ),
        webkit.call_on_target(
            target_id,
            page::CreateUserWorld {
                name: ISOLATED_WORLD_NAME.to_owned(),
            },
        ),
    )?;
    Ok(())
}

fn round_coord(value: f64) -> i64 {
    if value.is_finite() {
        value.round_ties_even() as i64
    } else {
        0
    }
}

fn webkit_mouse_button(button: MouseButton) -> DispatchMouseEventButton {
    match button {
        MouseButton::None => DispatchMouseEventButton::None,
        MouseButton::Left => DispatchMouseEventButton::Left,
        MouseButton::Middle => DispatchMouseEventButton::Middle,
        MouseButton::Right => DispatchMouseEventButton::Right,
    }
}

fn webkit_mouse_event(event: MouseEvent) -> input::DispatchMouseEvent {
    match event {
        MouseEvent::Move {
            x,
            y,
            buttons,
            modifiers,
        } => {
            let mut command = input::DispatchMouseEvent::new(
                DispatchMouseEventType::Move,
                round_coord(x),
                round_coord(y),
            );
            command.button = Some(DispatchMouseEventButton::None);
            command.buttons = Some(i64::from(buttons));
            command.modifiers = (modifiers != 0).then_some(i64::from(modifiers));
            command.click_count = Some(0);
            command
        }
        MouseEvent::Press {
            x,
            y,
            button,
            buttons,
            click_count,
            modifiers,
        } => {
            let mut command = input::DispatchMouseEvent::new(
                DispatchMouseEventType::Down,
                round_coord(x),
                round_coord(y),
            );
            command.button = Some(webkit_mouse_button(button));
            command.buttons = Some(i64::from(buttons));
            command.modifiers = (modifiers != 0).then_some(i64::from(modifiers));
            command.click_count = Some(click_count.max(1));
            command
        }
        MouseEvent::Release {
            x,
            y,
            button,
            buttons,
            click_count,
            modifiers,
        } => {
            let mut command = input::DispatchMouseEvent::new(
                DispatchMouseEventType::Up,
                round_coord(x),
                round_coord(y),
            );
            command.button = Some(webkit_mouse_button(button));
            command.buttons = Some(i64::from(buttons));
            command.modifiers = (modifiers != 0).then_some(i64::from(modifiers));
            command.click_count = Some(click_count.max(1));
            command
        }
        MouseEvent::Wheel {
            x,
            y,
            delta_x,
            delta_y,
            modifiers,
        } => {
            let mut command = input::DispatchMouseEvent::new(
                DispatchMouseEventType::Wheel,
                round_coord(x),
                round_coord(y),
            );
            command.modifiers = (modifiers != 0).then_some(i64::from(modifiers));
            command.delta_x = Some(round_coord(delta_x));
            command.delta_y = Some(round_coord(delta_y));
            command
        }
    }
}

fn webkit_vk(code: &str, key_code: u16) -> u16 {
    match code {
        "MetaLeft" => 91,
        "MetaRight" => 92,
        "Minus" => 189,
        "Equal" => 187,
        "Semicolon" => 186,
        _ => key_code,
    }
}

fn decode_data_url(data_url: &str) -> Option<Vec<u8>> {
    let (_, encoded) = data_url.split_once(',')?;
    base64::engine::general_purpose::STANDARD
        .decode(encoded.as_bytes())
        .ok()
}

fn decode_body(body: String, base64_encoded: bool) -> Option<Vec<u8>> {
    if base64_encoded {
        base64::engine::general_purpose::STANDARD
            .decode(body.as_bytes())
            .ok()
    } else {
        Some(body.into_bytes())
    }
}

fn map_navigate_error(error: WebKitError) -> NavigateFailure {
    match error {
        WebKitError::Refused { message, .. } if !is_target_gone_message(&message) => {
            NavigateFailure::Refused(navigation_reason(&message))
        }
        other @ (WebKitError::Executable { .. }
        | WebKitError::Launch(_)
        | WebKitError::Refused { .. }
        | WebKitError::UnexpectedReply { .. }
        | WebKitError::Unencodable { .. }
        | WebKitError::Detached
        | WebKitError::NoTarget
        | WebKitError::TargetDestroyed { .. }
        | WebKitError::Disconnected(_)) => map_failure(other).into(),
    }
}

fn is_target_gone_message(message: &str) -> bool {
    message.contains("Target closed")
        || message.contains("Target destroyed")
        || message.contains("Page closed")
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

async fn page_event_loop(
    webkit: Arc<WebKitPageHandle>,
    mut stream: PageEventStream,
    mut controls: mpsc::UnboundedReceiver<PageControl>,
    owner: Owner,
) {
    loop {
        tokio::select! {
            biased;
            control = controls.recv() => {
                match control {
                    Some(PageControl::Barrier(done)) => {
                        loop {
                            match stream.try_next() {
                                Ok(Some(event)) => handle_page_event(&webkit, event, &owner).await,
                                Ok(None) => break,
                                Err(error) => {
                                    finish_page_loop(&owner.state, error);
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
                    Ok(event) => handle_page_event(&webkit, event, &owner).await,
                    Err(error) => {
                        finish_page_loop(&owner.state, error);
                        return;
                    }
                }
            }
        }
    }
}

fn finish_page_loop(state: &Mutex<PageState>, error: WebKitError) {
    lock(state).close(map_failure(error));
}

async fn handle_page_event(webkit: &Arc<WebKitPageHandle>, event: PageEvent, owner: &Owner) {
    match event {
        PageEvent::Proxy(proxy_event) => handle_proxy_event(webkit, proxy_event, owner).await,
        PageEvent::Target { target_id, event } => {
            handle_target_event(webkit, &target_id, event, owner);
        }
    }
}

async fn handle_proxy_event(webkit: &Arc<WebKitPageHandle>, event: WebKitEvent, owner: &Owner) {
    match event {
        WebKitEvent::Target(target_event) => {
            handle_target_lifecycle(webkit, target_event, owner).await;
        }
        WebKitEvent::Dialog(dialog::Event::JavascriptDialogOpening(opening)) => {
            let kind = match opening.r#type.as_str() {
                "alert" => DialogKind::Alert,
                "confirm" => DialogKind::Confirm,
                "prompt" => DialogKind::Prompt,
                "beforeunload" => {
                    drop(
                        webkit
                            .call_proxy(dialog::HandleJavaScriptDialog::new(true))
                            .await,
                    );
                    return;
                }
                _ => DialogKind::Alert,
            };
            let key = {
                let mut state = lock(&owner.state);
                state.dialog_keys += 1;
                let key = DialogKey(state.dialog_keys);
                let target = state.active_target.clone();
                state.dialogs.push((key, target));
                key
            };
            owner.events.send(BackendEvent::DialogOpened {
                page: owner.page_key,
                key,
                dialog: Dialog {
                    kind,
                    message: opening.message,
                    default_value: opening.default_prompt.unwrap_or_default(),
                },
            });
        }
        WebKitEvent::Animation(_)
        | WebKitEvent::Browser(_)
        | WebKitEvent::Canvas(_)
        | WebKitEvent::Console(_)
        | WebKitEvent::CpuProfiler(_)
        | WebKitEvent::Css(_)
        | WebKitEvent::Debugger(_)
        | WebKitEvent::Dom(_)
        | WebKitEvent::DomStorage(_)
        | WebKitEvent::Heap(_)
        | WebKitEvent::Inspector(_)
        | WebKitEvent::LayerTree(_)
        | WebKitEvent::Memory(_)
        | WebKitEvent::Network(_)
        | WebKitEvent::Page(_)
        | WebKitEvent::Playwright(_)
        | WebKitEvent::Runtime(_)
        | WebKitEvent::Screencast(_)
        | WebKitEvent::ScriptProfiler(_)
        | WebKitEvent::Timeline(_)
        | WebKitEvent::Worker(_)
        | WebKitEvent::Unrecognized(_) => {}
    }
}

async fn handle_target_lifecycle(webkit: &WebKitPageHandle, event: target::Event, owner: &Owner) {
    match event {
        target::Event::TargetCreated(created) => {
            if created.target_info.r#type != target::TargetInfoType::Page {
                return;
            }
            let target_id = TargetId::new(created.target_info.target_id.clone());
            let is_provisional = created.target_info.is_provisional == Some(true);
            let is_paused = created.target_info.is_paused == Some(true);
            let (needs_setup, viewport) = {
                let mut state = lock(&owner.state);
                if is_provisional {
                    state.provisional_target = Some(target_id.clone());
                    state.provisional_main_frame_id = None;
                } else {
                    state.active_target = Some(target_id.clone());
                }
                let first_time = state.initialized_targets.insert(target_id.clone());
                (is_provisional && first_time, state.viewport.clone())
            };
            if needs_setup {
                if is_paused {
                    drop(tokio::try_join!(
                        setup_target_domains(webkit, &target_id, &viewport),
                        webkit.call_proxy(target::Resume {
                            target_id: target_id.as_str().to_owned(),
                        }),
                    ));
                } else {
                    drop(setup_target_domains(webkit, &target_id, &viewport).await);
                }
            }
        }
        target::Event::DidCommitProvisionalTarget(committed) => {
            let old_id = TargetId::new(committed.old_target_id);
            let new_id = TargetId::new(committed.new_target_id);
            let (dropped, closed_dialogs) = {
                let mut state = lock(&owner.state);
                state.isolated_worlds.target_cleared(&old_id);
                state.initialized_targets.remove(&old_id);
                if state.provisional_target.as_ref() == Some(&new_id) {
                    state.provisional_target = None;
                    if let Some(frame_id) = state.provisional_main_frame_id.take() {
                        state.main_frame_id = Some(frame_id);
                    }
                }
                state.active_target = Some(new_id);
                let closed_dialogs = state.take_dialogs_for(&old_id);
                let dropped = state.drop_target_requests(&old_id);
                (dropped, closed_dialogs)
            };
            owner.notify_worlds();
            for key in closed_dialogs {
                owner.events.send(BackendEvent::DialogClosed {
                    page: owner.page_key,
                    key,
                });
            }
            for request in dropped {
                owner.events.send(BackendEvent::RequestEnded {
                    page: owner.page_key,
                    request: request.as_str().to_owned(),
                });
            }
        }
        target::Event::TargetDestroyed(destroyed) => {
            let target_id = TargetId::new(destroyed.target_id);
            let (dropped, closed_dialogs) = {
                let mut state = lock(&owner.state);
                state.isolated_worlds.target_cleared(&target_id);
                state.initialized_targets.remove(&target_id);
                if state.provisional_target.as_ref() == Some(&target_id) {
                    state.provisional_target = None;
                    state.provisional_main_frame_id = None;
                }
                if state.active_target.as_ref() == Some(&target_id) {
                    state.active_target = None;
                    if destroyed.crashed {
                        state.fail_waiter(Failure::Gone);
                    }
                }
                let closed_dialogs = state.take_dialogs_for(&target_id);
                let dropped = state.drop_target_requests(&target_id);
                (dropped, closed_dialogs)
            };
            owner.notify_worlds();
            for key in closed_dialogs {
                owner.events.send(BackendEvent::DialogClosed {
                    page: owner.page_key,
                    key,
                });
            }
            for request in dropped {
                owner.events.send(BackendEvent::RequestEnded {
                    page: owner.page_key,
                    request: request.as_str().to_owned(),
                });
            }
        }
        target::Event::DispatchMessageFromTarget(_) => {}
    }
}

fn spawn_refresh_title(webkit: &Arc<WebKitPageHandle>, target_id: &TargetId, owner: &Owner) {
    if !lock(&owner.state).dialogs.is_empty() {
        return;
    }
    let webkit = Arc::clone(webkit);
    let target_id = target_id.clone();
    let owner = owner.clone();
    tokio::spawn(async move {
        let mut eval = runtime::Evaluate::new("document.title".to_owned());
        eval.return_by_value = Some(true);
        eval.do_not_pause_on_exceptions_and_mute_console = Some(true);
        if let Ok(Ok(result)) =
            tokio::time::timeout(TITLE_WAIT, webkit.call_on_target(&target_id, eval)).await
            && result.was_thrown != Some(true)
            && let Some(title) = result
                .result
                .value
                .and_then(|value| value.as_str().map(str::to_owned))
        {
            let emit = {
                let mut guard = lock(&owner.state);
                if guard.title == title {
                    false
                } else {
                    guard.title.clone_from(&title);
                    guard.ready_to_emit
                }
            };
            if emit {
                owner.events.send(BackendEvent::Titled {
                    page: owner.page_key,
                    title,
                });
            }
        }
    });
}

fn emit_load(
    webkit: &Arc<WebKitPageHandle>,
    target_id: &TargetId,
    owner: &Owner,
    loaded: Option<(String, Option<i64>)>,
) {
    if let Some((url, status)) = loaded {
        spawn_refresh_title(webkit, target_id, owner);
        owner.events.send(BackendEvent::Loaded {
            page: owner.page_key,
            url,
            status,
        });
    }
}

fn handle_target_event(
    webkit: &Arc<WebKitPageHandle>,
    target_id: &TargetId,
    event: WebKitEvent,
    owner: &Owner,
) {
    match event {
        WebKitEvent::Runtime(runtime::Event::ExecutionContextCreated(created)) => {
            if created.context.r#type == ExecutionContextType::User
                && created.context.name == ISOLATED_WORLD_NAME
            {
                lock(&owner.state).isolated_worlds.insert(
                    target_id.clone(),
                    created.context.frame_id,
                    created.context.id,
                );
                owner.notify_worlds();
            }
        }
        WebKitEvent::Page(page_event) => {
            handle_page_domain(webkit, target_id, page_event, owner);
        }
        WebKitEvent::Network(network_event) => {
            handle_network_domain(target_id, network_event, owner);
        }
        WebKitEvent::Animation(_)
        | WebKitEvent::Browser(_)
        | WebKitEvent::Canvas(_)
        | WebKitEvent::Console(_)
        | WebKitEvent::CpuProfiler(_)
        | WebKitEvent::Css(_)
        | WebKitEvent::Debugger(_)
        | WebKitEvent::Dialog(_)
        | WebKitEvent::Dom(_)
        | WebKitEvent::DomStorage(_)
        | WebKitEvent::Heap(_)
        | WebKitEvent::Inspector(_)
        | WebKitEvent::LayerTree(_)
        | WebKitEvent::Memory(_)
        | WebKitEvent::Playwright(_)
        | WebKitEvent::Runtime(runtime::Event::BindingCalled(_))
        | WebKitEvent::Screencast(_)
        | WebKitEvent::ScriptProfiler(_)
        | WebKitEvent::Target(_)
        | WebKitEvent::Timeline(_)
        | WebKitEvent::Worker(_)
        | WebKitEvent::Unrecognized(_) => {}
    }
}

fn handle_page_domain(
    webkit: &Arc<WebKitPageHandle>,
    target_id: &TargetId,
    event: page::Event,
    owner: &Owner,
) {
    match event {
        page::Event::FrameNavigated(navigated) => {
            let frame_id = FrameId(navigated.frame.id);
            let url = navigated.frame.url;
            let is_main = navigated.frame.parent_id.is_none();
            let (emit, check_bfcache) = {
                let mut guard = lock(&owner.state);
                if !guard.accepts_target(target_id) {
                    return;
                }
                guard
                    .loads
                    .committed(frame_id.clone(), &navigated.frame.loader_id, is_main);
                if is_main {
                    guard.main_frame_navigated(frame_id, navigated.frame.loader_id, &url);
                    let history_wait = guard
                        .waiter
                        .as_ref()
                        .is_some_and(|waiter| matches!(waiter.awaited, Awaited::HistoryLoad(_)));
                    (guard.ready_to_emit, history_wait)
                } else {
                    (false, false)
                }
            };
            if emit {
                owner.events.send(BackendEvent::Navigated {
                    page: owner.page_key,
                    url,
                });
            }
            if check_bfcache {
                let webkit = Arc::clone(webkit);
                let target_id = target_id.clone();
                let owner = owner.clone();
                tokio::spawn(async move {
                    if !lock(&owner.state).dialogs.is_empty() {
                        return;
                    }
                    let mut eval = runtime::Evaluate::new("document.readyState".to_owned());
                    eval.return_by_value = Some(true);
                    eval.do_not_pause_on_exceptions_and_mute_console = Some(true);
                    if let Ok(Ok(result)) =
                        tokio::time::timeout(TITLE_WAIT, webkit.call_on_target(&target_id, eval))
                            .await
                        && result.was_thrown != Some(true)
                        && matches!(
                            result.result.value.as_ref().and_then(Value::as_str),
                            Some("interactive" | "complete")
                        )
                    {
                        lock(&owner.state).complete_history_commit();
                    }
                });
            }
        }
        page::Event::NavigatedWithinDocument(navigated) => {
            let emit = {
                let mut guard = lock(&owner.state);
                if !guard.accepts_target(target_id) {
                    return;
                }
                if guard.is_main_frame(&navigated.frame_id) {
                    guard.url.clone_from(&navigated.url);
                    guard.complete_next_load(Ok(()));
                    guard.ready_to_emit
                } else {
                    false
                }
            };
            if emit {
                owner.events.send(BackendEvent::Navigated {
                    page: owner.page_key,
                    url: navigated.url,
                });
            }
        }
        page::Event::DomContentEventFired(fired) => {
            let mut guard = lock(&owner.state);
            if !guard.accepts_target(target_id) || !guard.is_main_frame(&fired.frame_id) {
                return;
            }
            if let Some(loader_id) = guard.loader_id.clone() {
                guard.content_loaded(&loader_id);
            }
        }
        page::Event::LoadEventFired(fired) => {
            let loaded = {
                let mut guard = lock(&owner.state);
                if !guard.accepts_target(target_id) || !guard.is_main_frame(&fired.frame_id) {
                    return;
                }
                if let Some(loader_id) = guard.loader_id.clone() {
                    guard.content_loaded(&loader_id);
                    guard.take_load(&loader_id)
                } else {
                    None
                }
            };
            emit_load(webkit, target_id, owner, loaded);
        }
        page::Event::FrameDetached(detached) => {
            lock(&owner.state)
                .isolated_worlds
                .detached(target_id, &detached.frame_id);
        }
        page::Event::FileChooserOpened(opened) => {
            let waiting = lock(&owner.chooser).take();
            if let (Some(waiting), Some(object_id)) = (waiting, opened.element.object_id) {
                drop(waiting.send((target_id.clone(), object_id)));
            }
        }
        page::Event::FrameAttached(_)
        | page::Event::DefaultUserPreferencesDidChange(_)
        | page::Event::WillCheckNavigationPolicy(_)
        | page::Event::DidCheckNavigationPolicy(_) => {}
    }
}

fn builds_page(kind: ResourceType) -> bool {
    matches!(
        kind,
        ResourceType::Document
            | ResourceType::StyleSheet
            | ResourceType::Script
            | ResourceType::Fetch
            | ResourceType::Xhr
    )
}

fn handle_network_domain(target_id: &TargetId, event: network::Event, owner: &Owner) {
    let page = owner.page_key;
    match event {
        network::Event::RequestWillBeSent(sent) => {
            let emit = {
                let mut guard = lock(&owner.state);
                if !guard.accepts_target(target_id) {
                    return;
                }
                if sent.r#type == Some(ResourceType::Document) {
                    let top = guard.is_main_document(target_id, &sent.frame_id);
                    if top {
                        guard.document_requested(&sent.request_id, &sent.loader_id);
                    }
                    guard.loads.requested(
                        sent.request_id.clone(),
                        sent.loader_id.clone(),
                        sent.request.url,
                        top,
                        Some(sent.frame_id),
                    );
                }
                let builds = sent.r#type.is_none_or(builds_page);
                let inserted = !guard.in_flight.contains_key(&sent.request_id);
                guard
                    .in_flight
                    .insert(sent.request_id.clone(), target_id.clone());
                (guard.ready_to_emit && inserted).then_some(builds)
            };
            if let Some(builds_page) = emit {
                owner.events.send(BackendEvent::RequestStarted {
                    page,
                    request: sent.request_id.as_str().to_owned(),
                    builds_page,
                });
            }
        }
        network::Event::ResponseReceived(received) => {
            if received.r#type == ResourceType::Document {
                let mut guard = lock(&owner.state);
                if !guard.accepts_target(target_id) {
                    return;
                }
                guard.loads.answered(
                    received.response.url.clone(),
                    received.response.mime_type.clone(),
                );
                if guard.is_main_document(target_id, &received.frame_id) {
                    guard.document_answered(
                        &received.request_id,
                        &received.loader_id,
                        &received.response,
                    );
                }
            }
        }
        network::Event::LoadingFinished(finished) => {
            let emit = {
                let mut guard = lock(&owner.state);
                guard.document_body(&finished.request_id, Body::Finished);
                guard.loads.finished(&finished.request_id);
                guard.pending_documents.remove(&finished.request_id);
                guard.in_flight.remove(&finished.request_id).is_some()
            };
            if emit {
                owner.events.send(BackendEvent::RequestEnded {
                    page,
                    request: finished.request_id.as_str().to_owned(),
                });
            }
        }
        network::Event::LoadingFailed(failed) => {
            let emit = {
                let mut guard = lock(&owner.state);
                guard
                    .loads
                    .failed(&failed.request_id, failed.canceled == Some(true));
                guard.document_failed(&failed.request_id, &failed.error_text);
                guard.in_flight.remove(&failed.request_id).is_some()
            };
            if emit {
                owner.events.send(BackendEvent::RequestEnded {
                    page,
                    request: failed.request_id.as_str().to_owned(),
                });
            }
        }
        network::Event::DataReceived(_)
        | network::Event::RequestServedFromMemoryCache(_)
        | network::Event::RequestIntercepted(_)
        | network::Event::ResponseIntercepted(_)
        | network::Event::WebSocketWillSendHandshakeRequest(_)
        | network::Event::WebSocketHandshakeResponseReceived(_)
        | network::Event::WebSocketCreated(_)
        | network::Event::WebSocketClosed(_)
        | network::Event::WebSocketFrameReceived(_)
        | network::Event::WebSocketFrameError(_)
        | network::Event::WebSocketFrameSent(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use betake_adapter_protocol::types::NavigationFailureReason;
    use betake_lab_adapter::NavigateFailure;
    use betake_webkit::protocol::network::{FrameId, LoaderId, RequestId};

    use super::{LOADER_RECORDS, PageState};

    #[test]
    fn provisional_load_failure_before_wait_arms_is_recorded_and_surfaced() {
        let mut state = PageState::new("about:blank".to_owned(), String::new(), true);
        let loader = LoaderId("L1".to_owned());
        state.provisional_failed(
            &loader,
            "Could not connect to 127.0.0.1: Connection refused",
        );
        assert!(matches!(
            state.arrival(&loader),
            super::Arrived::Failed(NavigationFailureReason::ConnectionRefused)
        ));
    }

    #[test]
    fn repeated_navigations_bound_loader_records() {
        let mut state = PageState::new("about:blank".to_owned(), String::new(), true);
        for index in 0..5 * LOADER_RECORDS {
            let loader = LoaderId(format!("L{index}"));
            let request = RequestId(format!("R{index}"));
            state.document_requested(&request, &loader);
            state.main_frame_navigated(FrameId("main".to_owned()), loader.clone(), "http://lab/");
            state.content_loaded(&loader);
            state.take_load(&loader);
            state.pending_documents.remove(&request);
        }
        assert_eq!(state.loaders.records.len(), LOADER_RECORDS);
        assert!(state.pending_documents.is_empty());
    }

    #[test]
    fn a_load_waiter_is_woken_when_provisional_load_fails() {
        let mut state = PageState::new("about:blank".to_owned(), String::new(), true);
        let loader = LoaderId("L2".to_owned());
        let (_, mut rx) = state.arm(super::Awaited::Loader(loader.clone())).unwrap();
        state.provisional_failed(
            &loader,
            "Error resolving \"a.invalid\": Name or service not known",
        );
        assert_eq!(
            rx.try_recv(),
            Ok(Err(NavigateFailure::Refused(
                NavigationFailureReason::NameNotResolved
            )))
        );
    }

    #[test]
    fn provisional_target_main_frame_documents_are_tracked_across_distinct_frame_ids() {
        let mut state = PageState::new("about:blank".to_owned(), String::new(), true);
        let old_target = betake_webkit::TargetId::new("T1");
        let new_target = betake_webkit::TargetId::new("T2");
        state.active_target = Some(old_target);
        state.main_frame_id = Some(FrameId("F1".to_owned()));
        state.provisional_target = Some(new_target.clone());

        assert!(state.is_main_document(&new_target, &FrameId("F2".to_owned())));
        assert!(!state.is_main_document(&new_target, &FrameId("F2-child".to_owned())));
        assert!(state.is_main_document(&new_target, &FrameId("F2".to_owned())));
    }

    #[test]
    fn dialogs_belonging_to_a_target_are_taken_when_that_target_ends() {
        let mut state = PageState::new("about:blank".to_owned(), String::new(), true);
        let old_target = betake_webkit::TargetId::new("T1");
        let other_target = betake_webkit::TargetId::new("T2");
        state
            .dialogs
            .push((betake_lab_adapter::DialogKey(1), Some(old_target.clone())));
        state
            .dialogs
            .push((betake_lab_adapter::DialogKey(2), Some(other_target)));

        assert_eq!(
            state.take_dialogs_for(&old_target),
            vec![betake_lab_adapter::DialogKey(1)]
        );
        assert_eq!(state.dialogs.len(), 1);
    }
}
