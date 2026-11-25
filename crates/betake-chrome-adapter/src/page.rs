use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use betake_adapter_protocol::types::{HistoryDirection, NavigationFailureReason};
use betake_cdp::protocol::network::{self, LoaderId, RequestId, ResourceType};
use betake_cdp::protocol::page::{self, FrameId, FrameTree, NavigationType};
use betake_cdp::protocol::runtime::{self, CallArgument, ExecutionContextId};
use betake_cdp::protocol::target::BrowserContextId;
use betake_cdp::{Error as CdpError, Event as CdpEvent, EventStream, Page as CdpPage};
use betake_lab_adapter::{
    BackendEvent, EvaluateFailure, Evaluation, EventSink, Failure, FrameInfo, FrameKey,
    NavigateFailure, PageKey,
};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::error::{is_context_gone, map_failure, navigation_reason};

const ISOLATED_WORLD_NAME: &str = "betake";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

enum PageControl {
    Barrier(oneshot::Sender<()>),
}

enum NavigationWaiter {
    ForLoader {
        loader_id: LoaderId,
        reply: oneshot::Sender<Result<(), NavigateFailure>>,
    },
    NextLoad {
        previous_loader: Option<LoaderId>,
        reply: oneshot::Sender<Result<(), NavigateFailure>>,
    },
}

impl NavigationWaiter {
    fn complete(self, result: Result<(), NavigateFailure>) {
        match self {
            Self::ForLoader { reply, .. } | Self::NextLoad { reply, .. } => {
                drop(reply.send(result));
            }
        }
    }
}

struct PageState {
    main_frame_id: Option<FrameId>,
    url: String,
    title: String,
    loader_id: Option<LoaderId>,
    document_statuses: HashMap<LoaderId, i64>,
    dom_content_loaded: HashSet<LoaderId>,
    failed_loaders: HashMap<LoaderId, NavigationFailureReason>,
    emitted_loads: HashSet<LoaderId>,
    in_flight: HashSet<RequestId>,
    pending_documents: HashMap<RequestId, LoaderId>,
    isolated_worlds: HashMap<FrameId, ExecutionContextId>,
    waiter: Option<NavigationWaiter>,
    ready_to_emit: bool,
    closed: bool,
}

impl PageState {
    fn new(url: String, title: String, ready_to_emit: bool) -> Self {
        Self {
            main_frame_id: None,
            url,
            title,
            loader_id: None,
            document_statuses: HashMap::new(),
            dom_content_loaded: HashSet::new(),
            failed_loaders: HashMap::new(),
            emitted_loads: HashSet::new(),
            in_flight: HashSet::new(),
            pending_documents: HashMap::new(),
            isolated_worlds: HashMap::new(),
            waiter: None,
            ready_to_emit,
            closed: false,
        }
    }

    fn is_main_frame(&self, frame_id: &FrameId) -> bool {
        self.main_frame_id
            .as_ref()
            .is_some_and(|main| main == frame_id)
    }

    fn replace_waiter(&mut self, waiter: NavigationWaiter) {
        if let Some(previous) = self.waiter.replace(waiter) {
            previous.complete(Err(NavigateFailure::Refused(
                NavigationFailureReason::Aborted,
            )));
        }
    }

    fn complete_for_loader(&mut self, loader_id: &LoaderId, result: Result<(), NavigateFailure>) {
        let matches = match self.waiter.as_ref() {
            Some(NavigationWaiter::ForLoader {
                loader_id: wanted, ..
            }) => wanted == loader_id,
            Some(NavigationWaiter::NextLoad {
                previous_loader, ..
            }) => previous_loader.as_ref() != Some(loader_id),
            None => false,
        };
        if matches && let Some(waiter) = self.waiter.take() {
            waiter.complete(result);
        }
    }

    fn complete_next_load(&mut self, result: Result<(), NavigateFailure>) {
        if matches!(self.waiter, Some(NavigationWaiter::NextLoad { .. }))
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
}

pub(crate) struct ChromePage {
    page_key: PageKey,
    cdp: Arc<CdpPage>,
    context_id: Option<BrowserContextId>,
    events: EventSink,
    state: Arc<Mutex<PageState>>,
    control: mpsc::UnboundedSender<PageControl>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl ChromePage {
    pub(crate) fn spawn(
        page_key: PageKey,
        mut cdp: CdpPage,
        context_id: Option<BrowserContextId>,
        events: EventSink,
        url: String,
        title: String,
        ready_to_emit: bool,
    ) -> Result<Arc<Self>, Failure> {
        let stream = cdp.take_events().ok_or(Failure::Gone)?;
        let cdp = Arc::new(cdp);
        let state = Arc::new(Mutex::new(PageState::new(url, title, ready_to_emit)));
        let (control, controls) = mpsc::unbounded_channel();
        let loop_cdp = Arc::clone(&cdp);
        let loop_state = Arc::clone(&state);
        let loop_events = events.clone();
        let handle = tokio::spawn(page_event_loop(
            page_key,
            loop_cdp,
            stream,
            controls,
            loop_state,
            loop_events,
        ));
        Ok(Arc::new(Self {
            page_key,
            cdp,
            context_id,
            events,
            state,
            control,
            task: Mutex::new(Some(handle)),
        }))
    }

    pub(crate) fn context_id(&self) -> Option<&BrowserContextId> {
        self.context_id.as_ref()
    }

    pub(crate) fn target_id(&self) -> &betake_cdp::protocol::target::TargetId {
        self.cdp.target()
    }

    pub(crate) async fn enable(&self, waiting_for_debugger: bool) -> Result<(), Failure> {
        tokio::try_join!(
            self.cdp.call(page::Enable {}),
            self.cdp
                .call(page::SetLifecycleEventsEnabled { enabled: true }),
            self.cdp.call(network::Enable {}),
            self.cdp.call(runtime::Enable {}),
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
        {
            let mut state = lock(&self.state);
            state.closed = true;
            state.fail_waiter(failure);
        }
        if let Some(handle) = lock(&self.task).take() {
            handle.abort();
        }
    }

    pub(crate) async fn sync_events(&self) {
        let (tx, rx) = oneshot::channel();
        if self.control.send(PageControl::Barrier(tx)).is_ok() {
            drop(rx.await);
        }
    }

    pub(crate) async fn round_trip(&self) -> Result<(), Failure> {
        let history = self
            .cdp
            .call(page::GetNavigationHistory {})
            .await
            .map_err(map_failure)?;
        self.sync_events().await;
        if let Some(current) = history.entries.get(history.current_index) {
            self.update_title(current.title.clone());
        }
        Ok(())
    }

    pub(crate) async fn navigate(&self, url: &str) -> Result<(), NavigateFailure> {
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
        if let Some(loader_id) = navigated.loader_id {
            let rx = {
                let mut state = lock(&self.state);
                if state.closed {
                    return Err(Failure::Gone.into());
                }
                if let Some(reason) = state.failed_loaders.get(&loader_id).copied() {
                    return Err(NavigateFailure::Refused(reason));
                }
                if state.dom_content_loaded.contains(&loader_id) {
                    None
                } else {
                    let (reply, rx) = oneshot::channel();
                    state.replace_waiter(NavigationWaiter::ForLoader { loader_id, reply });
                    Some(rx)
                }
            };
            if let Some(rx) = rx {
                rx.await.map_err(|_| Failure::Gone)??;
            }
        }
        self.finish_navigation().await
    }

    pub(crate) async fn reload(&self) -> Result<(), NavigateFailure> {
        let rx = self.arm_next_load()?;
        if let Err(error) = self.cdp.call(page::Reload::default()).await {
            self.clear_waiter();
            return Err(map_failure(error).into());
        }
        rx.await.map_err(|_| Failure::Gone)??;
        self.finish_navigation().await
    }

    pub(crate) async fn traverse_history(
        &self,
        direction: HistoryDirection,
    ) -> Result<(), NavigateFailure> {
        let history = self
            .cdp
            .call(page::GetNavigationHistory {})
            .await
            .map_err(map_failure)?;
        let target_index = match direction {
            HistoryDirection::Back => history.current_index.checked_sub(1),
            HistoryDirection::Forward => {
                let next = history.current_index.saturating_add(1);
                (next < history.entries.len()).then_some(next)
            }
        };
        let Some(entry) = target_index.and_then(|index| history.entries.get(index)) else {
            return Ok(());
        };
        let entry_id = entry.id;
        let rx = self.arm_next_load()?;
        if let Err(error) = self
            .cdp
            .call(page::NavigateToHistoryEntry { entry_id })
            .await
        {
            self.clear_waiter();
            return Err(map_failure(error).into());
        }
        rx.await.map_err(|_| Failure::Gone)??;
        self.finish_navigation().await
    }

    fn arm_next_load(&self) -> Result<oneshot::Receiver<Result<(), NavigateFailure>>, Failure> {
        let mut state = lock(&self.state);
        if state.closed {
            return Err(Failure::Gone);
        }
        let previous_loader = state.loader_id.clone();
        let (reply, rx) = oneshot::channel();
        state.replace_waiter(NavigationWaiter::NextLoad {
            previous_loader,
            reply,
        });
        Ok(rx)
    }

    fn clear_waiter(&self) {
        lock(&self.state).waiter = None;
    }

    async fn finish_navigation(&self) -> Result<(), NavigateFailure> {
        self.sync_events().await;
        if let Ok(history) = self.cdp.call(page::GetNavigationHistory {}).await
            && let Some(current) = history.entries.get(history.current_index)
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
        let result = self
            .cdp
            .call(page::GetFrameTree {})
            .await
            .map_err(map_failure)?;
        let mut frames = Vec::new();
        collect_frames(&result.frame_tree, &mut frames);
        Ok(frames)
    }

    pub(crate) async fn evaluate(
        &self,
        frame: &FrameKey,
        evaluation: Evaluation,
    ) -> Result<Value, EvaluateFailure> {
        let frame_id = FrameId::new(frame.as_str());
        let context_id = self.isolated_world(&frame_id).await?;
        let mut arguments = Vec::with_capacity(1 + evaluation.owners.len());
        arguments.push(CallArgument::value(evaluation.argument));
        for _ in &evaluation.owners {
            arguments.push(CallArgument::value(Value::Null));
        }
        let outcome = self
            .cdp
            .call(runtime::CallFunctionOn {
                function_declaration: evaluation.function,
                execution_context_id: Some(context_id),
                arguments: Some(arguments),
                return_by_value: Some(true),
                await_promise: Some(true),
                silent: Some(false),
            })
            .await;
        let reply = match outcome {
            Ok(reply) => reply,
            Err(error) => {
                if is_context_gone(&error) {
                    lock(&self.state).isolated_worlds.remove(&frame_id);
                    return Err(EvaluateFailure::Failure(Failure::Gone));
                }
                return Err(EvaluateFailure::Failure(map_failure(error)));
            }
        };
        if let Some(details) = reply.exception_details {
            let message = details
                .exception
                .and_then(|exception| exception.description)
                .unwrap_or(details.text);
            return Err(EvaluateFailure::Thrown(message));
        }
        Ok(reply.result.value.unwrap_or(Value::Null))
    }

    async fn isolated_world(&self, frame_id: &FrameId) -> Result<ExecutionContextId, Failure> {
        if let Some(existing) = lock(&self.state).isolated_worlds.get(frame_id).copied() {
            return Ok(existing);
        }
        let created = self
            .cdp
            .call(page::CreateIsolatedWorld {
                frame_id: frame_id.clone(),
                world_name: Some(ISOLATED_WORLD_NAME.to_owned()),
                grant_universal_access: Some(true),
            })
            .await
            .map_err(|error| {
                if is_context_gone(&error) {
                    Failure::Gone
                } else {
                    map_failure(error)
                }
            })?;
        lock(&self.state)
            .isolated_worlds
            .insert(frame_id.clone(), created.execution_context_id);
        Ok(created.execution_context_id)
    }
}

fn collect_frames(tree: &FrameTree, out: &mut Vec<FrameInfo>) {
    out.push(FrameInfo {
        frame: FrameKey::new(tree.frame.id.as_str()),
        parent: tree
            .frame
            .parent_id
            .as_ref()
            .map(|id| FrameKey::new(id.as_str())),
        url: tree.frame.full_url(),
    });
    for child in &tree.child_frames {
        collect_frames(child, out);
    }
}

async fn page_event_loop(
    page_key: PageKey,
    cdp: Arc<CdpPage>,
    mut stream: EventStream,
    mut controls: mpsc::UnboundedReceiver<PageControl>,
    state: Arc<Mutex<PageState>>,
    events: EventSink,
) {
    loop {
        tokio::select! {
            biased;
            control = controls.recv() => {
                match control {
                    Some(PageControl::Barrier(done)) => {
                        loop {
                            match stream.try_next() {
                                Ok(Some(event)) => {
                                    handle_page_event(page_key, &cdp, event, &state, &events).await;
                                }
                                Ok(None) => break,
                                Err(error) => {
                                    finish_page_loop(&state, error);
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
                    Ok(event) => handle_page_event(page_key, &cdp, event, &state, &events).await,
                    Err(error) => {
                        finish_page_loop(&state, error);
                        return;
                    }
                }
            }
        }
    }
}

fn finish_page_loop(state: &Mutex<PageState>, error: CdpError) {
    let mut guard = lock(state);
    guard.closed = true;
    guard.fail_waiter(map_failure(error));
}

async fn refresh_title_from_history(
    page_key: PageKey,
    cdp: &CdpPage,
    state: &Mutex<PageState>,
    events: &EventSink,
) {
    if let Ok(history) = cdp.call(page::GetNavigationHistory {}).await
        && let Some(current) = history.entries.get(history.current_index)
    {
        let title = current.title.clone();
        let emit = {
            let mut guard = lock(state);
            if guard.title == title {
                false
            } else {
                guard.title.clone_from(&title);
                guard.ready_to_emit
            }
        };
        if emit {
            events.send(BackendEvent::Titled {
                page: page_key,
                title,
            });
        }
    }
}

async fn handle_page_event(
    page_key: PageKey,
    cdp: &CdpPage,
    event: CdpEvent,
    state: &Mutex<PageState>,
    events: &EventSink,
) {
    match event {
        CdpEvent::Page(page_event) => {
            handle_page_domain(page_key, cdp, page_event, state, events).await;
        }
        CdpEvent::Network(network_event) => {
            handle_network_domain(page_key, network_event, state, events);
        }
        CdpEvent::Runtime(runtime_event) => handle_runtime_domain(runtime_event, state),
        CdpEvent::Target(_) | CdpEvent::Unrecognized(_) => {}
    }
}

async fn handle_page_domain(
    page_key: PageKey,
    cdp: &CdpPage,
    event: page::Event,
    state: &Mutex<PageState>,
    events: &EventSink,
) {
    match event {
        page::Event::FrameNavigated(navigated) => {
            let url = navigated.frame.full_url();
            let frame_id = navigated.frame.id;
            let loader_id = navigated.frame.loader_id;
            let is_main = navigated.frame.parent_id.is_none();
            let emit = {
                let mut guard = lock(state);
                guard.isolated_worlds.remove(&frame_id);
                if is_main {
                    guard.main_frame_id = Some(frame_id);
                    guard.loader_id = Some(loader_id);
                    guard.url.clone_from(&url);
                    if navigated.kind == Some(NavigationType::BackForwardCacheRestore) {
                        guard.complete_next_load(Ok(()));
                    }
                    guard.ready_to_emit
                } else {
                    false
                }
            };
            if emit {
                events.send(BackendEvent::Navigated {
                    page: page_key,
                    url,
                });
            }
        }
        page::Event::NavigatedWithinDocument(navigated) => {
            let emit = {
                let mut guard = lock(state);
                if guard.is_main_frame(&navigated.frame_id) {
                    guard.url.clone_from(&navigated.url);
                    guard.complete_next_load(Ok(()));
                    guard.ready_to_emit
                } else {
                    false
                }
            };
            if emit {
                events.send(BackendEvent::Navigated {
                    page: page_key,
                    url: navigated.url,
                });
            }
        }
        page::Event::LifecycleEvent(lifecycle) => {
            let loaded = {
                let mut guard = lock(state);
                if !guard.is_main_frame(&lifecycle.frame_id) {
                    None
                } else if lifecycle.name == "DOMContentLoaded" {
                    guard.dom_content_loaded.insert(lifecycle.loader_id.clone());
                    guard.complete_for_loader(&lifecycle.loader_id, Ok(()));
                    None
                } else if lifecycle.name == "load" {
                    guard.dom_content_loaded.insert(lifecycle.loader_id.clone());
                    guard.complete_for_loader(&lifecycle.loader_id, Ok(()));
                    if guard.ready_to_emit
                        && guard.emitted_loads.insert(lifecycle.loader_id.clone())
                    {
                        let status = guard.document_statuses.get(&lifecycle.loader_id).copied();
                        Some((guard.url.clone(), status))
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some((url, status)) = loaded {
                refresh_title_from_history(page_key, cdp, state, events).await;
                events.send(BackendEvent::Loaded {
                    page: page_key,
                    url,
                    status,
                });
            }
        }
        page::Event::LoadEventFired(_) => {
            let loaded = {
                let mut guard = lock(state);
                if let Some(loader_id) = guard.loader_id.clone()
                    && guard.ready_to_emit
                    && guard.emitted_loads.insert(loader_id.clone())
                {
                    let status = guard.document_statuses.get(&loader_id).copied();
                    Some((guard.url.clone(), status))
                } else {
                    None
                }
            };
            if let Some((url, status)) = loaded {
                refresh_title_from_history(page_key, cdp, state, events).await;
                events.send(BackendEvent::Loaded {
                    page: page_key,
                    url,
                    status,
                });
            }
        }
        page::Event::DomContentEventFired(_) | page::Event::FrameStoppedLoading(_) => {}
    }
}

fn handle_network_domain(
    page_key: PageKey,
    event: network::Event,
    state: &Mutex<PageState>,
    events: &EventSink,
) {
    match event {
        network::Event::RequestWillBeSent(sent) => {
            let emit = {
                let mut guard = lock(state);
                if sent.kind == Some(ResourceType::Document)
                    && sent.frame_id.as_ref().is_none_or(|frame| {
                        guard.main_frame_id.is_none() || guard.is_main_frame(frame)
                    })
                {
                    guard
                        .pending_documents
                        .insert(sent.request_id.clone(), sent.loader_id);
                }
                guard.ready_to_emit && guard.in_flight.insert(sent.request_id.clone())
            };
            if emit {
                events.send(BackendEvent::RequestStarted {
                    page: page_key,
                    request: sent.request_id.as_str().to_owned(),
                });
            }
        }
        network::Event::ResponseReceived(received) => {
            if received.kind == ResourceType::Document {
                let mut guard = lock(state);
                let main = received.frame_id.as_ref().is_none_or(|frame| {
                    guard.main_frame_id.is_none() || guard.is_main_frame(frame)
                });
                if main
                    && let Some(loader_id) = received
                        .loader_id
                        .or_else(|| guard.pending_documents.get(&received.request_id).cloned())
                {
                    guard
                        .document_statuses
                        .insert(loader_id, i64::from(received.response.status));
                }
            }
        }
        network::Event::LoadingFinished(finished) => {
            let emit = {
                let mut guard = lock(state);
                guard.pending_documents.remove(&finished.request_id);
                guard.in_flight.remove(&finished.request_id)
            };
            if emit {
                events.send(BackendEvent::RequestEnded {
                    page: page_key,
                    request: finished.request_id.as_str().to_owned(),
                });
            }
        }
        network::Event::LoadingFailed(failed) => {
            let emit = {
                let mut guard = lock(state);
                if let Some(loader_id) = guard.pending_documents.remove(&failed.request_id)
                    && failed.kind == ResourceType::Document
                {
                    let reason = navigation_reason(&failed.error_text);
                    guard.failed_loaders.insert(loader_id.clone(), reason);
                    guard.complete_for_loader(&loader_id, Err(NavigateFailure::Refused(reason)));
                }
                guard.in_flight.remove(&failed.request_id)
            };
            if emit {
                events.send(BackendEvent::RequestEnded {
                    page: page_key,
                    request: failed.request_id.as_str().to_owned(),
                });
            }
        }
    }
}

fn handle_runtime_domain(event: runtime::Event, state: &Mutex<PageState>) {
    match event {
        runtime::Event::ExecutionContextDestroyed(destroyed) => {
            lock(state)
                .isolated_worlds
                .retain(|_, context_id| *context_id != destroyed.execution_context_id);
        }
        runtime::Event::ExecutionContextsCleared(_) => {
            lock(state).isolated_worlds.clear();
        }
        runtime::Event::ConsoleApiCalled(_) | runtime::Event::ExceptionThrown(_) => {}
    }
}
