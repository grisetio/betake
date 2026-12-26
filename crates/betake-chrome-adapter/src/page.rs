use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use betake_adapter_protocol::Bytes;
use betake_adapter_protocol::types::{
    Dialog, DialogKind, DownloadWait, Frame, HistoryDirection, MediaBody, NavigationFailureReason,
    ShownDocument, ShownDocumentState, ShownFile,
};
use betake_cdp::protocol::browser;
use betake_cdp::protocol::dom::{self, BackendNodeId, Node, SetFileInputFiles};
use betake_cdp::protocol::input::{self, KeyEventType, MouseEventType};
use betake_cdp::protocol::network::{self, LoaderId, RequestId, ResourceType, Response};
use betake_cdp::protocol::page::{
    self, DialogType, FrameId, ImageFormat, NavigationType, Viewport,
};
use betake_cdp::protocol::runtime::{self, CallArgument, ExecutionContextId, ObjectGroup};
use betake_cdp::protocol::target::{
    self, AttachedToTarget, SessionId, SetAutoAttach, SetSessionAutoAttach, TargetFilterEntry,
};
use betake_cdp::{Error as CdpError, Event as CdpEvent, EventStream, Page as CdpPage};
use betake_core::downloads::DOWNLOAD_MAX_BYTES;
use betake_lab_adapter::{
    BackendEvent, CapturedJson, Chosen, DialogKey, EvaluateFailure, Evaluation, EventSink, Failure,
    FrameInfo, FrameKey, JsonWait, KeyEvent, KeyEventKind, MediaArrival, MediaExpectation,
    MouseButton, MouseEvent, NavigateFailure, PageKey, ScreenshotClip,
};
use betake_page_data::page_data::DATA_BODY_MAX_BYTES;
use betake_page_data::response_bodies::BodyEnd;
use serde_json::Value;
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};

use crate::capture::{BodyFetch, Capture};
use crate::document::{self, Body, MainResponse, Shown};
use crate::error::{is_body_evicted, is_context_gone, is_refusal, map_failure, navigation_reason};
use crate::frames::{Listing, OwnerGroup, Sessions, World, Worlds, owner_objects};
use crate::loads::{Loads, Waited};
use crate::media::{Found, MediaResponse};

const ISOLATED_WORLD_NAME: &str = "betake";
const OWNER_GROUP: &str = "betake-owners";
const LOADER_RECORDS: usize = 32;
const SHOWN_BODY_WAIT: Duration = Duration::from_secs(2);
const SHOWN_BODY_POLL: Duration = Duration::from_millis(50);
const FRAME_QUALITY: u8 = 70;
const FILE_CHOOSER_WAIT: Duration = Duration::from_secs(3);
const DOWNLOAD_START_GRACE: Duration = Duration::from_millis(50);
const MEDIA_ARRIVAL_GRACE: Duration = Duration::from_millis(100);
const DATA_LOADING_POLL: Duration = Duration::from_millis(50);

type Chooser = oneshot::Sender<(SessionId, BackendNodeId)>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionRole {
    Page,
    Frame,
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

#[derive(Default)]
struct FrameSessions {
    next: u64,
    controls: Vec<(u64, mpsc::UnboundedSender<PageControl>)>,
}

impl FrameSessions {
    fn add(&mut self, control: mpsc::UnboundedSender<PageControl>) {
        self.controls.retain(|(_, known)| !known.is_closed());
        self.controls.push((self.next, control));
        self.next = self.next.saturating_add(1);
    }

    fn after(&self, synced: Option<u64>) -> Vec<(u64, mpsc::UnboundedSender<PageControl>)> {
        self.controls
            .iter()
            .filter(|(id, _)| synced.is_none_or(|synced| *id > synced))
            .cloned()
            .collect()
    }
}

enum Awaited {
    Loader(LoaderId),
    LoadAfter(u64),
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

struct PageState {
    main_frame_id: Option<FrameId>,
    url: String,
    title: String,
    loader_id: Option<LoaderId>,
    loaders: Loaders,
    in_flight: HashSet<RequestId>,
    pending_documents: HashMap<RequestId, LoaderId>,
    isolated_worlds: Worlds,
    hosts: HashMap<FrameId, SessionId>,
    waiter: Option<NavigationWaiter>,
    next_waiter: u64,
    ready_to_emit: bool,
    unsettled: bool,
    closed: bool,
    dialogs: Vec<(DialogKey, SessionId)>,
    dialog_keys: u64,
    screencasting: bool,
    loads: Loads,
    capture: Capture,
}

enum Arrived {
    Pending,
    Loaded,
    Failed(NavigationFailureReason),
}

impl PageState {
    fn new(url: String, title: String, ready_to_emit: bool) -> Self {
        Self {
            main_frame_id: None,
            url,
            title,
            loader_id: None,
            loaders: Loaders::default(),
            in_flight: HashSet::new(),
            pending_documents: HashMap::new(),
            isolated_worlds: Worlds::default(),
            hosts: HashMap::new(),
            waiter: None,
            next_waiter: 0,
            ready_to_emit,
            unsettled: false,
            closed: false,
            dialogs: Vec::new(),
            dialog_keys: 0,
            screencasting: false,
            loads: Loads::default(),
            capture: Capture::default(),
        }
    }

    fn is_main_frame(&self, frame_id: &FrameId) -> bool {
        self.main_frame_id
            .as_ref()
            .is_some_and(|main| main == frame_id)
    }

    fn is_main_document(&self, frame_id: Option<&FrameId>) -> bool {
        frame_id.is_none_or(|frame| self.main_frame_id.is_none() || self.is_main_frame(frame))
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
    ) -> Result<(u64, oneshot::Receiver<Result<(), NavigateFailure>>), Failure> {
        let mark = self.loaders.mark();
        self.arm(Awaited::LoadAfter(mark))
    }

    fn disarm(&mut self, id: u64) {
        if self.waiter.as_ref().is_some_and(|waiter| waiter.id == id) {
            self.waiter = None;
        }
    }

    fn complete_for_loader(&mut self, loader_id: &LoaderId, result: Result<(), NavigateFailure>) {
        let matches = match self.waiter.as_ref().map(|waiter| &waiter.awaited) {
            Some(Awaited::Loader(wanted)) => wanted == loader_id,
            Some(Awaited::LoadAfter(mark)) => self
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
        if self
            .waiter
            .as_ref()
            .is_some_and(|waiter| matches!(waiter.awaited, Awaited::LoadAfter(_)))
            && let Some(waiter) = self.waiter.take()
        {
            waiter.complete(result);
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
        self.capture.media.wake();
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
        loader_id: Option<LoaderId>,
        response: &Response,
    ) {
        if let Some(loader_id) =
            loader_id.or_else(|| self.pending_documents.get(request_id).cloned())
        {
            let document = MainResponse::new(request_id.clone(), response);
            let record = self.loaders.record(&loader_id);
            record.status = Some(i64::from(response.status));
            record.document = Some(document);
        }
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

struct Issued<'a> {
    state: &'a Mutex<PageState>,
    settled: bool,
}

impl Drop for Issued<'_> {
    fn drop(&mut self) {
        if !self.settled {
            lock(self.state).unsettled = true;
        }
    }
}

#[derive(Clone)]
struct Owner {
    page_key: PageKey,
    cdp: Arc<CdpPage>,
    state: Arc<Mutex<PageState>>,
    events: EventSink,
    children: Arc<Mutex<JoinSet<()>>>,
    frames: Arc<Mutex<FrameSessions>>,
    sessions: Arc<Mutex<Sessions>>,
    chooser: Arc<Mutex<Option<Chooser>>>,
}

impl Owner {
    fn host(&self, session: &SessionId) -> Option<Arc<CdpPage>> {
        if session == self.cdp.session() {
            Some(Arc::clone(&self.cdp))
        } else {
            lock(&self.sessions).get(session)
        }
    }

    fn fetch_body(&self, fetch: BodyFetch) {
        let host = self.host(&fetch.session);
        let state = Arc::clone(&self.state);
        let mut children = lock(&self.children);
        while children.try_join_next().is_some() {}
        children.spawn(async move {
            let fetched = match host {
                Some(host) => host
                    .call(network::GetResponseBody {
                        request_id: fetch.request,
                    })
                    .await
                    .map(network::ResponseBody::bytes),
                None => Ok(None),
            };
            let end = match &fetched {
                Ok(Some(body)) => BodyEnd::Read(body),
                Err(error) if is_body_evicted(error) => {
                    if fetch
                        .encoded_bytes
                        .is_some_and(|bytes| bytes > DATA_BODY_MAX_BYTES as u64)
                    {
                        BodyEnd::TooLarge
                    } else {
                        BodyEnd::Evicted
                    }
                }
                Ok(None) | Err(_) => BodyEnd::Lost,
            };
            lock(&state).capture.fetched(fetch.read, end);
        });
    }
}

enum Called {
    Done(Value),
    ContextGone,
}

pub(crate) struct ChromePage {
    page_key: PageKey,
    cdp: Arc<CdpPage>,
    events: EventSink,
    state: Arc<Mutex<PageState>>,
    children: Arc<Mutex<JoinSet<()>>>,
    frames: Arc<Mutex<FrameSessions>>,
    sessions: Arc<Mutex<Sessions>>,
    chooser: Arc<Mutex<Option<Chooser>>>,
    uploading: AsyncMutex<()>,
    worlds: AsyncMutex<()>,
    groups: AtomicU64,
    navigation: AsyncMutex<()>,
    set_up: watch::Sender<bool>,
    control: mpsc::UnboundedSender<PageControl>,
    task: Mutex<Option<JoinHandle<()>>>,
    pub(crate) normal: Mutex<Option<browser::Bounds>>,
}

impl ChromePage {
    pub(crate) fn spawn(
        page_key: PageKey,
        mut cdp: CdpPage,
        events: EventSink,
        url: String,
        title: String,
        ready_to_emit: bool,
    ) -> Result<Arc<Self>, Failure> {
        let stream = cdp.take_events().ok_or(Failure::Gone)?;
        let cdp = Arc::new(cdp);
        let state = Arc::new(Mutex::new(PageState::new(url, title, ready_to_emit)));
        let (control, controls) = mpsc::unbounded_channel();
        let children = Arc::new(Mutex::new(JoinSet::new()));
        let frames = Arc::new(Mutex::new(FrameSessions::default()));
        let sessions = Arc::new(Mutex::new(Sessions::default()));
        let chooser = Arc::new(Mutex::new(None));
        let owner = Owner {
            page_key,
            cdp: Arc::clone(&cdp),
            state: Arc::clone(&state),
            events: events.clone(),
            children: Arc::clone(&children),
            frames: Arc::clone(&frames),
            sessions: Arc::clone(&sessions),
            chooser: Arc::clone(&chooser),
        };
        let handle = tokio::spawn(page_event_loop(Arc::clone(&cdp), stream, controls, owner));
        Ok(Arc::new(Self {
            page_key,
            cdp,
            events,
            state,
            children,
            frames,
            sessions,
            chooser,
            uploading: AsyncMutex::new(()),
            worlds: AsyncMutex::new(()),
            groups: AtomicU64::new(0),
            navigation: AsyncMutex::new(()),
            set_up: watch::Sender::new(false),
            control,
            task: Mutex::new(Some(handle)),
            normal: Mutex::new(None),
        }))
    }

    pub(crate) fn target_id(&self) -> &betake_cdp::protocol::target::TargetId {
        self.cdp.target()
    }

    pub(crate) async fn enable(&self, waiting_for_debugger: bool) -> Result<(), Failure> {
        let _set_up = SetUp(&self.set_up);
        tokio::try_join!(
            self.cdp.call(page::Enable {}),
            self.cdp
                .call(page::SetLifecycleEventsEnabled { enabled: true }),
            self.cdp.call(network::Enable {}),
            self.cdp.call(runtime::Enable {}),
            self.cdp.call(attach_to_frames()),
            self.cdp
                .call(page::SetInterceptFileChooserDialog { enabled: true }),
        )
        .map_err(map_failure)?;
        let tree = self
            .cdp
            .call(page::GetFrameTree {})
            .await
            .map_err(map_failure)?;
        {
            let mut state = lock(&self.state);
            state.main_frame_id = Some(tree.frame_tree.frame.id);
            state.loader_id = Some(tree.frame_tree.frame.loader_id);
        }
        if waiting_for_debugger {
            self.cdp
                .call(runtime::RunIfWaitingForDebugger {})
                .await
                .map_err(map_failure)?;
        }
        Ok(())
    }

    pub(crate) async fn mark_ready(&self) {
        self.sync_events().await;
        lock(&self.state).ready_to_emit = true;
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

    pub(crate) fn fail_pending(&self, failure: Failure) {
        lock(&self.state).fail_waiter(failure);
    }

    pub(crate) fn shutdown(&self, failure: Failure) {
        lock(&self.state).close(failure);
        self.set_up.send_replace(true);
        if let Some(handle) = lock(&self.task).take() {
            handle.abort();
        }
        lock(&self.children).abort_all();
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
        let mut synced = None;
        loop {
            let pending = lock(&self.frames).after(synced);
            let Some((last, _)) = pending.last() else {
                return;
            };
            synced = Some(*last);
            for (_, control) in &pending {
                barrier(control).await;
            }
        }
    }

    pub(crate) async fn round_trip(&self) -> Result<(), Failure> {
        self.until_set_up().await?;
        let history = self
            .cdp
            .call(page::GetNavigationHistory {})
            .await
            .map_err(map_failure)?;
        self.sync_events().await;
        if let Some(current) = history.current_entry() {
            self.update_title(current.title.clone());
        }
        Ok(())
    }

    async fn issue(
        &self,
        navigation: impl Future<Output = Result<(), NavigateFailure>>,
    ) -> Result<(), NavigateFailure> {
        let mut issued = Issued {
            state: &self.state,
            settled: false,
        };
        let result = navigation.await;
        issued.settled = true;
        result
    }

    async fn stop_unsettled_navigation(&self) -> Result<(), NavigateFailure> {
        if !lock(&self.state).unsettled {
            return Ok(());
        }
        self.cdp
            .call(page::StopLoading {})
            .await
            .map_err(map_failure)?;
        lock(&self.state).unsettled = false;
        Ok(())
    }

    pub(crate) async fn navigate(&self, url: &str) -> Result<(), NavigateFailure> {
        self.until_set_up().await?;
        let _serial = self.navigation.lock().await;
        self.issue(async {
            let navigated = self
                .cdp
                .call(page::Navigate {
                    url: url.to_owned(),
                })
                .await
                .map_err(map_failure)?;
            if let Some(error_text) = navigated.error_text {
                return Err(NavigateFailure::Refused(navigation_reason(&error_text)));
            }
            let Some(loader_id) = navigated.loader_id else {
                return Ok(());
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
            Ok(())
        })
        .await?;
        self.finish_navigation().await
    }

    async fn load_next(
        &self,
        issue: impl Future<Output = Result<(), CdpError>>,
    ) -> Result<(), NavigateFailure> {
        self.sync_events().await;
        self.issue(async {
            let (id, rx) = lock(&self.state).arm_next_load()?;
            let _armed = Armed {
                state: &self.state,
                id,
            };
            issue.await.map_err(map_failure)?;
            rx.await.map_err(|_| Failure::Gone)??;
            Ok(())
        })
        .await?;
        self.finish_navigation().await
    }

    pub(crate) async fn reload(&self) -> Result<(), NavigateFailure> {
        self.until_set_up().await?;
        let _serial = self.navigation.lock().await;
        self.stop_unsettled_navigation().await?;
        self.load_next(async {
            self.cdp.call(page::Reload::default()).await?;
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
        self.stop_unsettled_navigation().await?;
        let history = self
            .cdp
            .call(page::GetNavigationHistory {})
            .await
            .map_err(map_failure)?;
        let offset = match direction {
            HistoryDirection::Back => -1,
            HistoryDirection::Forward => 1,
        };
        let Some(entry) = history
            .current_entry()
            .and_then(|_| history.entry_at(offset))
        else {
            return Ok(());
        };
        let entry_id = entry.id;
        self.load_next(async {
            self.cdp
                .call(page::NavigateToHistoryEntry { entry_id })
                .await?;
            Ok(())
        })
        .await
    }

    async fn finish_navigation(&self) -> Result<(), NavigateFailure> {
        self.sync_events().await;
        if let Ok(history) = self.cdp.call(page::GetNavigationHistory {}).await
            && let Some(current) = history.current_entry()
        {
            self.update_title(current.title.clone());
        }
        if let Ok(result) = self
            .cdp
            .call(runtime::Evaluate {
                expression: "document.title".to_owned(),
                context_id: None,
                return_by_value: Some(true),
                await_promise: Some(false),
            })
            .await
            && result.exception_details.is_none()
            && let Some(title) = result
                .result
                .value
                .and_then(|v| v.as_str().map(str::to_owned))
        {
            self.update_title(title);
        }
        Ok(())
    }

    pub(crate) async fn frames(&self) -> Result<Vec<FrameInfo>, Failure> {
        self.until_set_up().await?;
        self.sync_events().await;
        let tree = self
            .cdp
            .call(page::GetFrameTree {})
            .await
            .map_err(map_failure)?;
        let mut listing = Listing::default();
        listing.add_page(&tree.frame_tree, self.cdp.session());
        let sessions = lock(&self.sessions).all();
        for session in sessions {
            if let Ok(tree) = session.call(page::GetFrameTree {}).await {
                listing.add_session(&tree.frame_tree, session.session());
            }
        }
        lock(&self.state).hosts = listing.hosts;
        Ok(listing.frames)
    }

    pub(crate) async fn owner_sandboxed(
        &self,
        frame: &FrameKey,
        parent: &FrameKey,
    ) -> Result<bool, Failure> {
        let host = self.host(&FrameId::new(parent.as_str()))?;
        let owner = match host
            .call(dom::GetFrameOwner {
                frame_id: FrameId::new(frame.as_str()),
            })
            .await
        {
            Ok(owner) => owner,
            Err(error) if is_refusal(&error) || is_context_gone(&error) => return Ok(true),
            Err(error) => return Err(map_failure(error)),
        };
        match host
            .call(dom::DescribeNode {
                object_id: None,
                backend_node_id: Some(owner.backend_node_id),
                depth: Some(0),
                pierce: None,
            })
            .await
        {
            Ok(described) => Ok(sandboxing(&described.node)),
            Err(error) if is_refusal(&error) || is_context_gone(&error) => Ok(true),
            Err(error) => Err(map_failure(error)),
        }
    }

    fn host(&self, frame_id: &FrameId) -> Result<Arc<CdpPage>, Failure> {
        let host = lock(&self.state).hosts.get(frame_id).cloned();
        match host {
            Some(host) if host != *self.cdp.session() => {
                lock(&self.sessions).get(&host).ok_or(Failure::Gone)
            }
            Some(_) | None => Ok(Arc::clone(&self.cdp)),
        }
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
        let frame_id = FrameId::new(frame.as_str());
        let session = self.host(&frame_id)?;
        let mut retried = false;
        loop {
            let context = self.isolated_world(&session, &frame_id).await?;
            match self
                .call_in(&session, context, &evaluation, gesture)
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
        session: &Arc<CdpPage>,
        context: ExecutionContextId,
        evaluation: &Evaluation,
        gesture: bool,
    ) -> Result<Called, EvaluateFailure> {
        let mut arguments = vec![CallArgument::value(evaluation.argument.clone())];
        let mut held = None;
        if !evaluation.owners.is_empty() {
            let group = OwnerGroup::new(
                Arc::clone(session),
                ObjectGroup::new(format!(
                    "{OWNER_GROUP}-{}",
                    self.groups.fetch_add(1, Ordering::Relaxed)
                )),
            );
            let owners = owner_objects(session, &evaluation.owners, context, group.group()).await;
            if owners.iter().any(Option::is_some) {
                held = Some(group);
            } else {
                group.disarm();
            }
            arguments.extend(owners.into_iter().map(|owner| {
                owner.map_or_else(|| CallArgument::value(Value::Null), CallArgument::object)
            }));
        }
        let outcome = session
            .call(runtime::CallFunctionOn {
                function_declaration: evaluation.function.clone(),
                execution_context_id: Some(context),
                arguments: Some(arguments),
                return_by_value: Some(true),
                await_promise: Some(true),
                silent: Some(false),
                object_group: None,
                user_gesture: gesture.then_some(true),
            })
            .await;
        if let Some(group) = held {
            group.release().await;
        }
        let reply = match outcome {
            Ok(reply) => reply,
            Err(error) if is_context_gone(&error) => {
                lock(&self.state)
                    .isolated_worlds
                    .destroyed(session.session(), context);
                return Ok(Called::ContextGone);
            }
            Err(error) => return Err(EvaluateFailure::Failure(map_failure(error))),
        };
        if let Some(details) = reply.exception_details {
            let message = details
                .exception
                .and_then(|exception| exception.description)
                .unwrap_or(details.text);
            return Err(EvaluateFailure::Thrown(message));
        }
        Ok(Called::Done(reply.result.value.unwrap_or(Value::Null)))
    }

    async fn isolated_world(
        &self,
        session: &Arc<CdpPage>,
        frame_id: &FrameId,
    ) -> Result<ExecutionContextId, Failure> {
        let _creating = self.worlds.lock().await;
        if let Some(existing) = lock(&self.state)
            .isolated_worlds
            .get(frame_id, session.session())
        {
            return Ok(existing);
        }
        let created = session
            .call(page::CreateIsolatedWorld {
                frame_id: frame_id.clone(),
                world_name: Some(ISOLATED_WORLD_NAME.to_owned()),
            })
            .await
            .map_err(|error| {
                if is_context_gone(&error) {
                    Failure::Gone
                } else {
                    map_failure(error)
                }
            })?;
        lock(&self.state).isolated_worlds.insert(
            frame_id.clone(),
            World {
                session: session.session().clone(),
                context: created.execution_context_id,
            },
        );
        Ok(created.execution_context_id)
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
            .cdp
            .call(network::GetResponseBody {
                request_id: response.request.clone(),
            })
            .await
        {
            Ok(body) => body.bytes(),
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

    fn session(&self, session: Option<&SessionId>) -> Result<Arc<CdpPage>, Failure> {
        match session {
            Some(session) if session != self.cdp.session() => {
                lock(&self.sessions).get(session).ok_or(Failure::Gone)
            }
            Some(_) | None => Ok(Arc::clone(&self.cdp)),
        }
    }

    pub(crate) async fn answer_dialog(
        &self,
        key: DialogKey,
        accept: bool,
        text: Option<String>,
    ) -> Result<(), Failure> {
        self.until_set_up().await?;
        let session = lock(&self.state)
            .dialogs
            .iter()
            .find(|(open, _)| *open == key)
            .map(|(_, session)| session.clone());
        let Some(session) = session else {
            return Ok(());
        };
        let Ok(host) = self.session(Some(&session)) else {
            return self.open().map(drop);
        };
        match host
            .call(page::HandleJavaScriptDialog {
                accept,
                prompt_text: text,
            })
            .await
        {
            Ok(_) => Ok(()),
            Err(error) if is_refusal(&error) => Ok(()),
            Err(error) => {
                let failure = map_failure(error);
                if matches!(failure, Failure::Gone) && session != *self.cdp.session() {
                    self.open().map(drop)
                } else {
                    Err(failure)
                }
            }
        }
    }

    pub(crate) async fn start_frames(&self) -> Result<(), Failure> {
        self.until_set_up().await?;
        lock(&self.state).screencasting = true;
        let started = self
            .cdp
            .call(page::StartScreencast {
                format: ImageFormat::Jpeg,
                quality: FRAME_QUALITY,
                every_nth_frame: 1,
            })
            .await;
        if let Err(error) = started {
            lock(&self.state).screencasting = false;
            return Err(map_failure(error));
        }
        Ok(())
    }

    pub(crate) async fn stop_frames(&self) -> Result<(), Failure> {
        lock(&self.state).screencasting = false;
        self.until_set_up().await?;
        self.cdp
            .call(page::StopScreencast {})
            .await
            .map(drop)
            .map_err(map_failure)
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
        let Ok(Ok((session, node))) = tokio::time::timeout(FILE_CHOOSER_WAIT, chosen).await else {
            return Ok(Chosen {
                reply,
                answered: false,
            });
        };
        self.session(Some(&session))?
            .call(SetFileInputFiles {
                files: vec![file],
                backend_node_id: node,
            })
            .await
            .map_err(map_failure)?;
        Ok(Chosen {
            reply,
            answered: true,
        })
    }

    pub(crate) fn owns_frame(&self, frame: &FrameId) -> bool {
        let state = lock(&self.state);
        state.is_main_frame(frame) || state.hosts.contains_key(frame) || state.loads.owns(frame)
    }

    pub(crate) fn download_began(&self, url: &str) -> Option<String> {
        lock(&self.state).loads.download_began(url)
    }

    fn open(&self) -> Result<MutexGuard<'_, PageState>, Failure> {
        let state = lock(&self.state);
        if state.closed {
            Err(Failure::Gone)
        } else {
            Ok(state)
        }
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

    pub(crate) async fn json_responses(&self, wait: &JsonWait) -> Result<CapturedJson, Failure> {
        let deadline = tokio::time::Instant::now() + wait.timeout;
        self.sync_events().await;
        loop {
            let now = tokio::time::Instant::now();
            if self.open()?.capture.settled(wait) || now >= deadline {
                break;
            }
            tokio::time::sleep(DATA_LOADING_POLL.min(deadline - now)).await;
        }
        Ok(self.open()?.capture.captured())
    }

    async fn media_body(&self, response: &MediaResponse) -> Option<MediaBody> {
        let host = self.session(Some(&response.session)).ok()?;
        let content = host
            .call(network::GetResponseBody {
                request_id: response.request.clone(),
            })
            .await
            .ok()?
            .bytes()?;
        (content.len() <= DOWNLOAD_MAX_BYTES).then(|| MediaBody {
            content: Bytes::from(content),
            declared_type: response.declared.clone(),
        })
    }

    async fn media_found(
        &self,
        url: &str,
        floor: u64,
        wait: Duration,
    ) -> Result<Option<MediaResponse>, Failure> {
        let deadline = tokio::time::Instant::now() + wait;
        let grace = (tokio::time::Instant::now() + MEDIA_ARRIVAL_GRACE).min(deadline);
        self.sync_events().await;
        let mut changed = self.open()?.capture.media.watch();
        loop {
            let found = self.open()?.capture.media.find(url, floor);
            let until = match found {
                Found::Ended(response) => return Ok(Some(response)),
                Found::Absent if tokio::time::Instant::now() >= grace => return Ok(None),
                Found::Absent => grace,
                Found::Pending => deadline,
            };
            match tokio::time::timeout_at(until, changed.changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => return Ok(None),
                Err(_) if until == deadline => return Ok(None),
                Err(_) => {}
            }
        }
    }

    pub(crate) async fn received_media(
        &self,
        url: &str,
        wait: Duration,
    ) -> Result<Option<MediaBody>, Failure> {
        let readable = self.open()?.capture.media.readable(url);
        let found = match readable {
            Some(response) => Some(response),
            None => self
                .media_found(url, 0, wait)
                .await?
                .filter(MediaResponse::readable),
        };
        let Some(found) = found else {
            return Ok(None);
        };
        Ok(self.media_body(&found).await)
    }

    pub(crate) fn expect_media(&self, url: &str) -> MediaExpectation {
        MediaExpectation(lock(&self.state).capture.media.expect(url.to_owned()))
    }

    pub(crate) async fn media_arrival(
        &self,
        expected: MediaExpectation,
        drawn: bool,
        wait: Duration,
    ) -> Result<MediaArrival, Failure> {
        let Some((url, floor)) = self.open()?.capture.media.unexpect(expected.0) else {
            return Ok(MediaArrival::Unloaded);
        };
        let arrived = self.media_found(&url, floor, wait).await?;
        Ok(match arrived {
            Some(response) if response.revalidated() => MediaArrival::Revalidated,
            Some(response) if !response.readable() => MediaArrival::Unloaded,
            Some(response) => match self.media_body(&response).await {
                Some(body) => MediaArrival::Body(body),
                None if response.cached => MediaArrival::MemoryCached,
                None => MediaArrival::Unloaded,
            },
            None if drawn => {
                let cached = lock(&self.state).capture.media.readable(&url);
                let body = match cached {
                    Some(response) => self.media_body(&response).await,
                    None => None,
                };
                body.map_or(MediaArrival::MemoryCached, MediaArrival::Body)
            }
            None => MediaArrival::Unloaded,
        })
    }

    pub(crate) async fn viewport(&self) -> Result<Value, Failure> {
        self.until_set_up().await?;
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
        let metrics = self
            .cdp
            .call(page::GetLayoutMetrics {})
            .await
            .map_err(map_failure)?;
        let page_x = metrics.css_layout_viewport.page_x as f64;
        let page_y = metrics.css_layout_viewport.page_y as f64;
        let device_scale = metrics
            .layout_viewport
            .filter(|viewport| {
                viewport.client_width > 0 && metrics.css_layout_viewport.client_width > 0
            })
            .map_or(1.0, |viewport| {
                f64::from(viewport.client_width)
                    / f64::from(metrics.css_layout_viewport.client_width)
            });
        let scale = if device_scale.is_finite() && device_scale > 0.0 {
            clip.scale / device_scale
        } else {
            clip.scale
        };
        let screenshot = self
            .cdp
            .call(page::CaptureScreenshot {
                format: ImageFormat::Png,
                clip: Some(Viewport {
                    x: page_x + clip.x,
                    y: page_y + clip.y,
                    width: clip.width,
                    height: clip.height,
                    scale,
                }),
            })
            .await
            .map_err(map_failure)?;
        Ok(Bytes::from(screenshot.data))
    }

    pub(crate) async fn dispatch_mouse(&self, events: Vec<MouseEvent>) -> Result<(), Failure> {
        self.until_set_up().await?;
        let mut pending_moves = Vec::new();
        for event in events {
            let command = cdp_mouse_event(event);
            if matches!(event, MouseEvent::Move { .. }) {
                pending_moves.push(self.cdp.send(&command).map_err(map_failure)?);
            } else {
                for pending in pending_moves.drain(..) {
                    pending.wait().await.map_err(map_failure)?;
                }
                self.cdp.call(command).await.map_err(map_failure)?;
            }
        }
        for pending in pending_moves {
            pending.wait().await.map_err(map_failure)?;
        }
        Ok(())
    }

    pub(crate) async fn dispatch_key(&self, event: KeyEvent) -> Result<(), Failure> {
        self.until_set_up().await?;
        let vk = u32::from(chromium_vk(&event.code, event.key_code));
        let kind = match event.kind {
            KeyEventKind::Down => KeyEventType::Down,
            KeyEventKind::RawDown => KeyEventType::RawDown,
            KeyEventKind::Up => KeyEventType::Up,
        };
        self.cdp
            .call(input::DispatchKeyEvent {
                kind,
                modifiers: (event.modifiers != 0).then_some(event.modifiers),
                text: event.text,
                unmodified_text: event.unmodified_text,
                key: event.key,
                code: Some(event.code),
                windows_virtual_key_code: Some(vk),
                native_virtual_key_code: None,
                location: (event.location != 0).then_some(u32::from(event.location)),
                commands: (!event.commands.is_empty()).then_some(event.commands),
            })
            .await
            .map_err(map_failure)?;
        Ok(())
    }

    pub(crate) async fn insert_text(&self, text: &str) -> Result<(), Failure> {
        self.until_set_up().await?;
        self.cdp
            .call(input::InsertText {
                text: text.to_owned(),
            })
            .await
            .map_err(map_failure)?;
        Ok(())
    }

    pub(crate) async fn laid_out_segments(
        &self,
        frame: &FrameKey,
        document: &str,
        handle: &str,
    ) -> Result<Option<Vec<String>>, Failure> {
        self.until_set_up().await?;
        let frame_id = FrameId::new(frame.as_str());
        let session = self.host(&frame_id)?;
        let context = self.isolated_world(&session, &frame_id).await?;
        let group = OwnerGroup::new(
            Arc::clone(&session),
            ObjectGroup::new(format!(
                "{OWNER_GROUP}-{}",
                self.groups.fetch_add(1, Ordering::Relaxed)
            )),
        );
        let outcome = session
            .call(runtime::CallFunctionOn {
                function_declaration: r#"(marker) => {
  if (typeof betakePage !== "object") {
    return null;
  }
  let found = null;
  betakePage.run(el => { found = el; }, marker, null);
  return found;
}"#
                .to_owned(),
                execution_context_id: Some(context),
                arguments: Some(vec![CallArgument::value(serde_json::json!({
                    "$element": handle,
                    "$document": document,
                }))]),
                return_by_value: Some(false),
                await_promise: Some(false),
                silent: Some(true),
                object_group: Some(group.group().clone()),
                user_gesture: None,
            })
            .await;
        let fields = match outcome {
            Ok(reply) if reply.exception_details.is_none() => match reply.result.object_id {
                Some(object_id) => match session
                    .call(dom::DescribeNode {
                        object_id: Some(object_id),
                        backend_node_id: None,
                        depth: Some(-1),
                        pierce: Some(true),
                    })
                    .await
                {
                    Ok(described) => {
                        let mut found = Vec::new();
                        collect_segment_fields(&described.node, &mut found);
                        Ok((!found.is_empty()).then_some(found))
                    }
                    Err(error) if is_refusal(&error) || is_context_gone(&error) => Ok(None),
                    Err(error) => Err(map_failure(error)),
                },
                None => Ok(None),
            },
            Ok(_) => Ok(None),
            Err(error) if is_context_gone(&error) || is_refusal(&error) => Ok(None),
            Err(error) => Err(map_failure(error)),
        };
        group.release().await;
        fields
    }
}

fn segment_field_name(pseudo: &str) -> Option<&'static str> {
    match pseudo {
        "-webkit-datetime-edit-year-field" => Some("year"),
        "-webkit-datetime-edit-month-field" => Some("month"),
        "-webkit-datetime-edit-day-field" => Some("day"),
        "-webkit-datetime-edit-hour-field" => Some("hour"),
        "-webkit-datetime-edit-minute-field" => Some("minute"),
        "-webkit-datetime-edit-second-field" => Some("second"),
        "-webkit-datetime-edit-millisecond-field" => Some("millisecond"),
        "-webkit-datetime-edit-ampm-field" => Some("dayPeriod"),
        _ => None,
    }
}

fn sandboxing(node: &Node) -> bool {
    node.attributes.chunks(2).any(|pair| {
        pair.first()
            .is_some_and(|name| name.eq_ignore_ascii_case("sandbox"))
    })
}

fn collect_segment_fields(node: &Node, found: &mut Vec<String>) {
    for pair in node.attributes.chunks_exact(2) {
        if let [name, value] = pair
            && name == "pseudo"
            && let Some(segment) = segment_field_name(value)
        {
            found.push(segment.to_owned());
        }
    }
    for shadow in &node.shadow_roots {
        collect_segment_fields(shadow, found);
    }
    for child in &node.children {
        collect_segment_fields(child, found);
    }
}

fn cdp_mouse_button(button: MouseButton) -> input::MouseButton {
    match button {
        MouseButton::None => input::MouseButton::None,
        MouseButton::Left => input::MouseButton::Left,
        MouseButton::Middle => input::MouseButton::Middle,
        MouseButton::Right => input::MouseButton::Right,
    }
}

fn cdp_mouse_event(event: MouseEvent) -> input::DispatchMouseEvent {
    match event {
        MouseEvent::Move {
            x,
            y,
            buttons,
            modifiers,
        } => input::DispatchMouseEvent {
            kind: MouseEventType::Moved,
            at: input::Point { x, y },
            button: input::MouseButton::None,
            buttons: Some(buttons),
            modifiers: (modifiers != 0).then_some(modifiers),
            force: (buttons != 0).then_some(0.5),
            click_count: 0,
            delta_x: None,
            delta_y: None,
        },
        MouseEvent::Press {
            x,
            y,
            button,
            buttons,
            click_count,
            modifiers,
        } => input::DispatchMouseEvent {
            kind: MouseEventType::Pressed,
            at: input::Point { x, y },
            button: cdp_mouse_button(button),
            buttons: Some(buttons),
            modifiers: (modifiers != 0).then_some(modifiers),
            force: (buttons != 0).then_some(0.5),
            click_count: u32::try_from(click_count).unwrap_or(1),
            delta_x: None,
            delta_y: None,
        },
        MouseEvent::Release {
            x,
            y,
            button,
            buttons,
            click_count,
            modifiers,
        } => input::DispatchMouseEvent {
            kind: MouseEventType::Released,
            at: input::Point { x, y },
            button: cdp_mouse_button(button),
            buttons: Some(buttons),
            modifiers: (modifiers != 0).then_some(modifiers),
            force: None,
            click_count: u32::try_from(click_count).unwrap_or(1),
            delta_x: None,
            delta_y: None,
        },
        MouseEvent::Wheel {
            x,
            y,
            delta_x,
            delta_y,
            modifiers,
        } => input::DispatchMouseEvent {
            kind: MouseEventType::Wheel,
            at: input::Point { x, y },
            button: input::MouseButton::None,
            buttons: None,
            modifiers: (modifiers != 0).then_some(modifiers),
            force: None,
            click_count: 0,
            delta_x: Some(delta_x),
            delta_y: Some(delta_y),
        },
    }
}

fn chromium_vk(code: &str, key_code: u16) -> u16 {
    match code {
        "MetaLeft" => 91,
        "MetaRight" => 92,
        "Minus" => 189,
        "Equal" => 187,
        "Semicolon" => 186,
        _ => key_code,
    }
}

const VIEWPORT_FUNCTION: &str =
    "() => [innerWidth, innerHeight, (screen.availTop ?? 0) + screen.availHeight]";

fn attach_to_frames() -> SetSessionAutoAttach {
    SetSessionAutoAttach(SetAutoAttach {
        auto_attach: true,
        wait_for_debugger_on_start: true,
        flatten: true,
        filter: Some(vec![
            TargetFilterEntry::include("iframe"),
            TargetFilterEntry::exclude_all(),
        ]),
    })
}

fn adopt_child(parent: &CdpPage, attached: AttachedToTarget, owner: &Owner) {
    let Ok(mut child) = parent.attach_claimed(attached.target_info.target_id, attached.session_id)
    else {
        return;
    };
    let Some(stream) = child.take_events() else {
        return;
    };
    let child = Arc::new(child);
    lock(&owner.sessions).add(Arc::clone(&child));
    let (control, controls) = mpsc::unbounded_channel();
    lock(&owner.frames).add(control);
    let mut children = lock(&owner.children);
    while children.try_join_next().is_some() {}
    children.spawn(child_session_loop(
        child,
        stream,
        attached.waiting_for_debugger,
        owner.clone(),
        controls,
    ));
}

async fn handle_child_event(
    child: &CdpPage,
    event: CdpEvent,
    owner: &Owner,
    requests: &mut HashSet<RequestId>,
) {
    match event {
        CdpEvent::Network(network_event) => {
            match &network_event {
                network::Event::RequestWillBeSent(sent) => {
                    requests.insert(sent.request_id.clone());
                }
                network::Event::LoadingFinished(finished) => {
                    requests.remove(&finished.request_id);
                }
                network::Event::LoadingFailed(failed) => {
                    requests.remove(&failed.request_id);
                }
                network::Event::ResponseReceived(received) => {
                    requests.insert(received.request_id.clone());
                }
                network::Event::RequestServedFromCache(_)
                | network::Event::WebSocketCreated(_)
                | network::Event::WebSocketFrameReceived(_) => {}
            }
            handle_network_domain(owner, SessionRole::Frame, child.session(), network_event);
        }
        CdpEvent::Target(target::Event::AttachedToTarget(attached)) => {
            adopt_child(child, attached, owner);
        }
        CdpEvent::Runtime(runtime_event) => {
            handle_runtime_domain(runtime_event, &owner.state, child.session());
        }
        CdpEvent::Page(page_event) => handle_activity(child, page_event, owner).await,
        CdpEvent::Browser(_) | CdpEvent::Target(_) | CdpEvent::Unrecognized(_) => {}
    }
}

async fn handle_activity(session: &CdpPage, event: page::Event, owner: &Owner) {
    let page = owner.page_key;
    match event {
        page::Event::JavascriptDialogOpening(opening) => {
            let kind = match opening.kind {
                DialogType::Alert => DialogKind::Alert,
                DialogType::Confirm => DialogKind::Confirm,
                DialogType::Prompt => DialogKind::Prompt,
                DialogType::Beforeunload => {
                    drop(
                        session
                            .call(page::HandleJavaScriptDialog {
                                accept: true,
                                prompt_text: None,
                            })
                            .await,
                    );
                    return;
                }
            };
            let key = {
                let mut state = lock(&owner.state);
                state.dialog_keys += 1;
                let key = DialogKey(state.dialog_keys);
                state.dialogs.retain(|(_, open)| open != session.session());
                state.dialogs.push((key, session.session().clone()));
                key
            };
            owner.events.send(BackendEvent::DialogOpened {
                page,
                key,
                dialog: Dialog {
                    kind,
                    message: opening.message,
                    default_value: opening.default_prompt.unwrap_or_default(),
                },
            });
        }
        page::Event::JavascriptDialogClosed(_) => {
            for key in close_dialogs(&owner.state, session.session()) {
                owner.events.send(BackendEvent::DialogClosed { page, key });
            }
        }
        page::Event::FileChooserOpened(opened) => {
            let waiting = lock(&owner.chooser).take();
            match (waiting, opened.backend_node_id) {
                (Some(waiting), Some(node)) => {
                    drop(waiting.send((session.session().clone(), node)));
                }
                (waiting, _) => {
                    drop(waiting);
                    owner.events.send(BackendEvent::FileChooserOpened { page });
                }
            }
        }
        page::Event::FrameNavigated(navigated) => {
            lock(&owner.state).loads.committed(
                navigated.frame.id,
                &navigated.frame.loader_id,
                false,
            );
        }
        page::Event::FrameRequestedNavigation(requested) => {
            lock(&owner.state)
                .loads
                .navigation_requested(requested.frame_id, requested.url, false);
        }
        page::Event::NavigatedWithinDocument(settled) => {
            lock(&owner.state).loads.settled(&settled.frame_id);
        }
        page::Event::FrameStoppedLoading(settled) => {
            lock(&owner.state).loads.settled(&settled.frame_id);
        }
        page::Event::LifecycleEvent(_)
        | page::Event::DomContentEventFired(_)
        | page::Event::LoadEventFired(_)
        | page::Event::ScreencastFrame(_) => {}
    }
}

async fn child_session_loop(
    child: Arc<CdpPage>,
    mut stream: EventStream,
    waiting_for_debugger: bool,
    owner: Owner,
    mut controls: mpsc::UnboundedReceiver<PageControl>,
) {
    let enabled = tokio::try_join!(
        child.call(page::Enable {}),
        child.call(network::Enable {}),
        child.call(runtime::Enable {}),
        child.call(attach_to_frames()),
        child.call(page::SetInterceptFileChooserDialog { enabled: true }),
    );
    if waiting_for_debugger && enabled.is_ok() {
        drop(child.call(runtime::RunIfWaitingForDebugger {}).await);
    }
    let mut requests = HashSet::new();
    loop {
        tokio::select! {
            biased;
            control = controls.recv() => {
                let Some(PageControl::Barrier(done)) = control else {
                    break;
                };
                loop {
                    match stream.try_next() {
                        Ok(Some(event)) => {
                            handle_child_event(&child, event, &owner, &mut requests).await;
                        }
                        Ok(None) => break,
                        Err(_) => {
                            end_child_session(&child, &owner, requests);
                            done.send(()).ok();
                            return;
                        }
                    }
                }
                done.send(()).ok();
            }
            next = stream.next() => {
                let Ok(event) = next else {
                    break;
                };
                handle_child_event(&child, event, &owner, &mut requests).await;
            }
        }
    }
    end_child_session(&child, &owner, requests);
}

fn close_dialogs(state: &Mutex<PageState>, session: &SessionId) -> Vec<DialogKey> {
    let mut state = lock(state);
    let closed = state
        .dialogs
        .iter()
        .filter(|(_, open)| open == session)
        .map(|(key, _)| *key)
        .collect();
    state.dialogs.retain(|(_, open)| open != session);
    closed
}

fn end_child_session(child: &Arc<CdpPage>, owner: &Owner, requests: HashSet<RequestId>) {
    lock(&owner.sessions).remove(child.session());
    for key in close_dialogs(&owner.state, child.session()) {
        owner.events.send(BackendEvent::DialogClosed {
            page: owner.page_key,
            key,
        });
    }
    let ended: Vec<RequestId> = {
        let mut state = lock(&owner.state);
        state.isolated_worlds.cleared(child.session());
        state.hosts.retain(|_, host| host != child.session());
        for request in &requests {
            state.capture.failed(request);
            state.loads.forget(request);
        }
        requests
            .into_iter()
            .filter(|request| state.in_flight.remove(request))
            .collect()
    };
    for request in ended {
        owner.events.send(BackendEvent::RequestEnded {
            page: owner.page_key,
            request: request.as_str().to_owned(),
        });
    }
}

async fn page_event_loop(
    cdp: Arc<CdpPage>,
    mut stream: EventStream,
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
                                Ok(Some(event)) => handle_page_event(&cdp, event, &owner).await,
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
                    Ok(event) => handle_page_event(&cdp, event, &owner).await,
                    Err(error) => {
                        finish_page_loop(&owner.state, error);
                        return;
                    }
                }
            }
        }
    }
}

fn finish_page_loop(state: &Mutex<PageState>, error: CdpError) {
    lock(state).close(map_failure(error));
}

async fn refresh_title_from_history(cdp: &CdpPage, owner: &Owner) {
    if let Ok(history) = cdp.call(page::GetNavigationHistory {}).await
        && let Some(current) = history.current_entry()
    {
        let title = current.title.clone();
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
}

async fn handle_page_event(cdp: &CdpPage, event: CdpEvent, owner: &Owner) {
    match event {
        CdpEvent::Page(page_event) => handle_page_domain(cdp, page_event, owner).await,
        CdpEvent::Network(network_event) => {
            handle_network_domain(owner, SessionRole::Page, cdp.session(), network_event);
        }
        CdpEvent::Runtime(runtime_event) => {
            handle_runtime_domain(runtime_event, &owner.state, cdp.session());
        }
        CdpEvent::Target(target::Event::AttachedToTarget(attached)) => {
            adopt_child(cdp, attached, owner);
        }
        CdpEvent::Browser(_) | CdpEvent::Target(_) | CdpEvent::Unrecognized(_) => {}
    }
}

async fn emit_load(cdp: &CdpPage, owner: &Owner, loaded: Option<(String, Option<i64>)>) {
    if let Some((url, status)) = loaded {
        refresh_title_from_history(cdp, owner).await;
        owner.events.send(BackendEvent::Loaded {
            page: owner.page_key,
            url,
            status,
        });
    }
}

async fn handle_page_domain(cdp: &CdpPage, event: page::Event, owner: &Owner) {
    match event {
        page::Event::FrameNavigated(navigated) => {
            let url = navigated.frame.full_url();
            let frame_id = navigated.frame.id;
            let is_main = navigated.frame.parent_id.is_none();
            let emit = {
                let mut guard = lock(&owner.state);
                guard.isolated_worlds.navigated(&frame_id);
                guard
                    .loads
                    .committed(frame_id.clone(), &navigated.frame.loader_id, is_main);
                if is_main {
                    guard.capture.committed();
                    guard.main_frame_navigated(frame_id, navigated.frame.loader_id, &url);
                    if navigated.kind == Some(NavigationType::BackForwardCacheRestore) {
                        guard.complete_next_load(Ok(()));
                    }
                    guard.ready_to_emit
                } else {
                    false
                }
            };
            if emit {
                owner.events.send(BackendEvent::Navigated {
                    page: owner.page_key,
                    url,
                });
            }
        }
        page::Event::FrameRequestedNavigation(requested) => {
            let mut guard = lock(&owner.state);
            let top = guard.is_main_frame(&requested.frame_id);
            guard
                .loads
                .navigation_requested(requested.frame_id, requested.url, top);
        }
        page::Event::NavigatedWithinDocument(navigated) => {
            let emit = {
                let mut guard = lock(&owner.state);
                guard.loads.settled(&navigated.frame_id);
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
        page::Event::LifecycleEvent(lifecycle) => {
            let loaded = {
                let mut guard = lock(&owner.state);
                if !guard.is_main_frame(&lifecycle.frame_id) {
                    None
                } else if lifecycle.name == "DOMContentLoaded" {
                    guard.content_loaded(&lifecycle.loader_id);
                    None
                } else if lifecycle.name == "load" {
                    guard.content_loaded(&lifecycle.loader_id);
                    guard.take_load(&lifecycle.loader_id)
                } else {
                    None
                }
            };
            emit_load(cdp, owner, loaded).await;
        }
        page::Event::LoadEventFired(_) => {
            let loaded = {
                let mut guard = lock(&owner.state);
                guard
                    .loader_id
                    .clone()
                    .and_then(|loader_id| guard.take_load(&loader_id))
            };
            emit_load(cdp, owner, loaded).await;
        }
        page::Event::ScreencastFrame(frame) => {
            let acknowledged = cdp.call(page::ScreencastFrameAck {
                session_id: frame.session_id,
            });
            let streaming = lock(&owner.state).screencasting;
            if streaming {
                owner.events.send(BackendEvent::Frame {
                    page: owner.page_key,
                    frame: Frame {
                        jpeg: Bytes::from(frame.data),
                        width: pixels(frame.metadata.device_width),
                        height: pixels(frame.metadata.device_height),
                    },
                });
            }
            drop(acknowledged.await);
        }
        event @ (page::Event::JavascriptDialogOpening(_)
        | page::Event::JavascriptDialogClosed(_)
        | page::Event::FileChooserOpened(_)) => handle_activity(cdp, event, owner).await,
        page::Event::FrameStoppedLoading(stopped) => {
            lock(&owner.state).loads.settled(&stopped.frame_id);
        }
        page::Event::DomContentEventFired(_) => {}
    }
}

fn pixels(side: f64) -> i64 {
    if side.is_finite() {
        side.round_ties_even() as i64
    } else {
        0
    }
}

fn handle_network_domain(
    owner: &Owner,
    role: SessionRole,
    session: &SessionId,
    event: network::Event,
) {
    let page = owner.page_key;
    let tracks_documents = role == SessionRole::Page;
    match event {
        network::Event::RequestWillBeSent(sent) => {
            let emit = {
                let mut guard = lock(&owner.state);
                if sent.kind == Some(ResourceType::Document) {
                    let top = tracks_documents && guard.is_main_document(sent.frame_id.as_ref());
                    if top {
                        guard.document_requested(&sent.request_id, &sent.loader_id);
                    }
                    guard.loads.requested(
                        sent.request_id.clone(),
                        sent.loader_id.clone(),
                        sent.request.url.clone(),
                        top,
                        sent.frame_id.clone(),
                    );
                }
                guard.capture.requested(&sent, session);
                guard.ready_to_emit && guard.in_flight.insert(sent.request_id.clone())
            };
            if emit {
                owner.events.send(BackendEvent::RequestStarted {
                    page,
                    request: sent.request_id.as_str().to_owned(),
                    builds_page: sent.kind.is_none_or(builds_page),
                });
            }
        }
        network::Event::ResponseReceived(received) => {
            {
                let mut guard = lock(&owner.state);
                let main = tracks_documents
                    && received.kind == ResourceType::Document
                    && guard.is_main_document(received.frame_id.as_ref());
                guard.capture.responded(&received, session, main);
            }
            if received.kind == ResourceType::Document {
                lock(&owner.state).loads.answered(
                    received.response.url.clone(),
                    received.response.mime_type.clone(),
                );
            }
            if tracks_documents && received.kind == ResourceType::Document {
                let mut guard = lock(&owner.state);
                if guard.is_main_document(received.frame_id.as_ref()) {
                    guard.document_answered(
                        &received.request_id,
                        received.loader_id,
                        &received.response,
                    );
                }
            }
        }
        network::Event::LoadingFinished(finished) => {
            let (emit, fetch) = {
                let mut guard = lock(&owner.state);
                if tracks_documents {
                    guard.document_body(&finished.request_id, Body::Finished);
                }
                guard.loads.finished(&finished.request_id);
                let fetch = guard
                    .capture
                    .finished(&finished.request_id, finished.encoded_data_length);
                guard.pending_documents.remove(&finished.request_id);
                (guard.in_flight.remove(&finished.request_id), fetch)
            };
            if let Some(fetch) = fetch {
                owner.fetch_body(fetch);
            }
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
                if failed.kind == ResourceType::Document {
                    guard.loads.failed(&failed.request_id, &failed.error_text);
                }
                guard.capture.failed(&failed.request_id);
                if tracks_documents && failed.kind == ResourceType::Document {
                    guard.document_failed(&failed.request_id, &failed.error_text);
                } else {
                    guard.pending_documents.remove(&failed.request_id);
                }
                guard.in_flight.remove(&failed.request_id)
            };
            if emit {
                owner.events.send(BackendEvent::RequestEnded {
                    page,
                    request: failed.request_id.as_str().to_owned(),
                });
            }
        }
        network::Event::RequestServedFromCache(served) => {
            lock(&owner.state)
                .capture
                .served_from_cache(&served.request_id);
        }
        network::Event::WebSocketCreated(created) => {
            lock(&owner.state).capture.socket_created(&created);
        }
        network::Event::WebSocketFrameReceived(received) => {
            lock(&owner.state).capture.socket_received(&received);
        }
    }
}

fn builds_page(kind: ResourceType) -> bool {
    matches!(
        kind,
        ResourceType::Document
            | ResourceType::Stylesheet
            | ResourceType::Script
            | ResourceType::Fetch
            | ResourceType::Xhr
    )
}

fn handle_runtime_domain(event: runtime::Event, state: &Mutex<PageState>, session: &SessionId) {
    match event {
        runtime::Event::ExecutionContextDestroyed(destroyed) => {
            lock(state)
                .isolated_worlds
                .destroyed(session, destroyed.execution_context_id);
        }
        runtime::Event::ExecutionContextsCleared(_) => {
            lock(state).isolated_worlds.cleared(session);
        }
        runtime::Event::ConsoleApiCalled(_) | runtime::Event::ExceptionThrown(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use betake_adapter_protocol::types::ShownDocumentState;
    use betake_cdp::protocol::network::{LoaderId, RequestId, Response};
    use betake_cdp::protocol::page::FrameId;

    use super::{Body, LOADER_RECORDS, PageState, sandboxing};
    use crate::document::{self, Shown};

    #[test]
    fn an_owner_with_a_sandbox_attribute_of_any_value_or_case_is_sandboxing() {
        let owner = |attributes: serde_json::Value| {
            sandboxing(
                &serde_json::from_value(serde_json::json!({ "attributes": attributes })).unwrap(),
            )
        };
        assert!(owner(serde_json::json!([
            "src",
            "/mid",
            "sandbox",
            "allow-same-origin"
        ])));
        assert!(owner(serde_json::json!(["SANDBOX", ""])));
        assert!(!owner(serde_json::json!([
            "src", "sandbox", "title", "box"
        ])));
        assert!(!owner(serde_json::json!([])));
    }

    fn loader(index: usize) -> LoaderId {
        serde_json::from_value(serde_json::json!(format!("L{index}"))).unwrap()
    }

    fn request(index: usize) -> RequestId {
        serde_json::from_value(serde_json::json!(format!("R{index}"))).unwrap()
    }

    fn response(mime_type: &str) -> Response {
        serde_json::from_value(serde_json::json!({
            "url": "http://lab/",
            "status": 200,
            "mimeType": mime_type,
        }))
        .unwrap()
    }

    fn answered(state: &mut PageState, index: usize, mime_type: &str) {
        state.document_requested(&request(index), &loader(index));
        state.document_answered(&request(index), Some(loader(index)), &response(mime_type));
    }

    fn navigated(state: &mut PageState, index: usize) {
        answered(state, index, "text/html");
        state.main_frame_navigated(FrameId::new("main"), loader(index), "http://lab/");
        state.content_loaded(&loader(index));
        state.take_load(&loader(index));
        state.pending_documents.remove(&request(index));
    }

    #[test]
    fn repeated_navigations_keep_a_bounded_number_of_loader_records() {
        let mut state = PageState::new("about:blank".to_owned(), String::new(), true);
        for index in 0..10 * LOADER_RECORDS {
            navigated(&mut state, index);
        }
        assert_eq!(LOADER_RECORDS, state.loaders.records.len());
        assert_eq!(LOADER_RECORDS, state.loaders.order.len());
        let newest = loader(10 * LOADER_RECORDS - 1);
        assert_eq!(Some(200), state.loaders.get(&newest).and_then(|r| r.status));
        assert!(state.loaders.get(&loader(0)).is_none());
        assert!(state.pending_documents.is_empty());
    }

    #[test]
    fn a_load_waiter_ignores_documents_seen_before_it_was_armed() {
        let mut state = PageState::new("about:blank".to_owned(), String::new(), true);
        state.document_requested(&request(1), &loader(1));
        let (_, mut rx) = state.arm_next_load().unwrap();

        state.content_loaded(&loader(1));
        assert!(rx.try_recv().is_err());

        state.document_requested(&request(2), &loader(2));
        state.content_loaded(&loader(2));
        assert_eq!(Ok(Ok(())), rx.try_recv());
    }

    #[test]
    fn disarming_a_finished_call_leaves_the_next_calls_waiter_in_place() {
        let mut state = PageState::new("about:blank".to_owned(), String::new(), true);
        let (first, _) = state.arm_next_load().unwrap();
        state.disarm(first);
        let (_, mut second) = state.arm_next_load().unwrap();

        state.disarm(first);
        state.document_requested(&request(1), &loader(1));
        state.content_loaded(&loader(1));
        assert_eq!(Ok(Ok(())), second.try_recv());
    }

    #[test]
    fn a_response_that_never_commits_leaves_the_shown_document_in_place() {
        let mut state = PageState::new("about:blank".to_owned(), String::new(), true);
        answered(&mut state, 1, "application/pdf");
        state.main_frame_navigated(FrameId::new("main"), loader(1), "http://lab/a.pdf");
        state.document_body(&request(1), Body::Finished);

        answered(&mut state, 2, "application/zip");
        state.document_body(&request(2), Body::Failed);

        let shown = state.shown().unwrap();
        assert_eq!(request(1), shown.request);
        assert_eq!("application/pdf", shown.media_type);
        assert_eq!(Shown::Read(shown), document::shown(Some(shown)));
    }

    #[test]
    fn a_main_document_whose_body_fails_is_shown_unkept() {
        let mut state = PageState::new("about:blank".to_owned(), String::new(), true);
        answered(&mut state, 1, "application/json");
        state.main_frame_navigated(FrameId::new("main"), loader(1), "http://lab/data.json");
        assert_eq!(
            Shown::Answered(ShownDocumentState::Loading),
            document::shown(state.shown())
        );

        state.document_failed(&request(1), "net::ERR_CONNECTION_RESET");

        assert_eq!(
            Shown::Answered(ShownDocumentState::Unkept),
            document::shown(state.shown())
        );
    }

    #[test]
    fn collect_segment_fields_walks_blink_shadow_tree_in_visual_order() {
        use super::{Node, collect_segment_fields};

        let leaf = |pseudo: &str| Node {
            attributes: vec![
                "role".to_owned(),
                "spinbutton".to_owned(),
                "pseudo".to_owned(),
                pseudo.to_owned(),
            ],
            children: Vec::new(),
            shadow_roots: Vec::new(),
        };
        let tree = Node {
            attributes: vec!["type".to_owned(), "date".to_owned()],
            children: Vec::new(),
            shadow_roots: vec![Node {
                attributes: Vec::new(),
                children: vec![Node {
                    attributes: vec![
                        "pseudo".to_owned(),
                        "-webkit-datetime-edit-fields-wrapper".to_owned(),
                    ],
                    children: vec![
                        leaf("-webkit-datetime-edit-day-field"),
                        leaf("-webkit-datetime-edit-text"),
                        leaf("-webkit-datetime-edit-month-field"),
                        leaf("-webkit-datetime-edit-year-field"),
                    ],
                    shadow_roots: Vec::new(),
                }],
                shadow_roots: Vec::new(),
            }],
        };
        let mut found = Vec::new();
        collect_segment_fields(&tree, &mut found);
        assert_eq!(found, vec!["day", "month", "year"]);
    }
}
