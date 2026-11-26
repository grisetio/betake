use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;

use betake_adapter_protocol::types::{
    Dialog as ProtocolDialog, DialogKind as ProtocolDialogKind, HistoryDirection,
    PageLoad as ProtocolPageLoad, PageOpened, Tab,
};
use betake_adapter_protocol::{Event, Operation, TabId, ops};
use betake_firefox::state::Effect;
use betake_firefox::state::responses::Redacted;
use betake_firefox::state::standin::{
    Dialog as StateDialog, DialogHandle as StateDialogHandle, DialogKind as StateDialogKind,
    DownloadHandle as StateDownloadHandle, Event as StateEvent, Finished, NetworkRequest,
    PageEvent, Response as StateResponse, TabId as StateTabId,
};
use betake_firefox::wire::error::ExtensionError;
use betake_firefox::wire::event::{
    DialogKind as WireDialogKind, DownloadOutcome, Event as FirefoxEvent,
};
use betake_firefox::wire::ids::TabHandle;
use betake_firefox::wire::json::{Json as WireJson, Object as WireObject};
use betake_page_data::redaction::{redacted_json, safe_url};
use betake_protocol::Object;
use tokio::sync::watch;

use crate::adapter::{Adapter, admitted, budgeted};
use crate::channel::{ExtensionChannel, Pending};
use crate::dialogs::wire_command;
use crate::extension_wire::{failure, string};
use crate::failure::Failure;
use crate::input::Input;
use crate::request::Request;

type Closed = Result<(), Failure>;

const MAX_EXTERNAL_APP_SCHEMES_PER_TAB: usize = 8;
const MAX_PENDING_DIALOGS_PER_TAB: usize = 8;

#[derive(Debug, Default)]
struct HeldActivity {
    dismissed_dialogs: VecDeque<StateDialog>,
    file_chooser_opened: bool,
    external_app_schemes: Vec<String>,
    print_requested: bool,
}

impl HeldActivity {
    fn record_dismissed(&mut self, dialog: StateDialog) {
        if self.dismissed_dialogs.len() == MAX_PENDING_DIALOGS_PER_TAB {
            self.dismissed_dialogs.pop_front();
        }
        self.dismissed_dialogs.push_back(dialog);
    }

    fn record_external_app(&mut self, scheme: String) {
        if self.external_app_schemes.len() < MAX_EXTERNAL_APP_SCHEMES_PER_TAB
            && !self.external_app_schemes.contains(&scheme)
        {
            self.external_app_schemes.push(scheme);
        }
    }
}

#[derive(Debug)]
struct Closing {
    channel: Rc<ExtensionChannel>,
    closed: watch::Receiver<Option<Closed>>,
}

#[derive(Debug, Default)]
pub struct Tabs {
    handles: BTreeMap<TabId, String>,
    ids: BTreeMap<String, TabId>,
    reserved: BTreeSet<TabId>,
    creating: BTreeMap<TabId, HeldActivity>,
    closing: BTreeMap<String, Closing>,
    last_number: u64,
}

impl Tabs {
    fn taken(&self, id: &TabId) -> bool {
        self.handles.contains_key(id) || self.reserved.contains(id)
    }

    fn next_id(&mut self) -> TabId {
        loop {
            self.last_number += 1;
            let id = TabId::new(format!("tab-{}", self.last_number));
            if !self.taken(&id) {
                return id;
            }
        }
    }

    pub(crate) fn bind(&mut self, id: TabId, handle: String) {
        self.ids.insert(handle.clone(), id.clone());
        self.handles.insert(id, handle);
    }

    fn mark_creating(&mut self, id: TabId) {
        self.creating.insert(id, HeldActivity::default());
    }

    fn finish_creating(&mut self, id: &TabId, handle: &str) -> Option<HeldActivity> {
        if self.handles.get(id).is_some_and(|bound| bound == handle) {
            self.creating.remove(id)
        } else {
            None
        }
    }

    fn held_activity_mut(&mut self, id: &TabId) -> Option<&mut HeldActivity> {
        self.creating.get_mut(id)
    }

    fn forget(&mut self, id: &TabId) -> bool {
        if let Some(handle) = self.handles.remove(id) {
            self.ids.remove(&handle);
        }
        self.creating.remove(id).is_some()
    }

    fn forget_bound(&mut self, id: &TabId, handle: &str) -> Option<bool> {
        if self.handles.get(id).is_some_and(|bound| bound == handle) {
            Some(self.forget(id))
        } else {
            None
        }
    }

    fn closing(&self, handle: &str, channel: &Rc<ExtensionChannel>) -> Option<&Closing> {
        self.closing
            .get(handle)
            .filter(|closing| Rc::ptr_eq(&closing.channel, channel))
    }

    pub(crate) fn handle(&self, id: &TabId) -> Result<String, Failure> {
        self.handles.get(id).cloned().ok_or(Failure::TabNotFound)
    }

    fn id(&self, handle: &str) -> Option<TabId> {
        self.ids.get(handle).cloned()
    }

    pub fn clear(&mut self) {
        self.handles.clear();
        self.ids.clear();
        self.creating.clear();
        self.closing.clear();
    }
}

struct Reservation<'a> {
    tabs: &'a RefCell<Tabs>,
    id: Option<TabId>,
}

impl<'a> Reservation<'a> {
    fn claim(tabs: &'a RefCell<Tabs>, id: Option<TabId>) -> Result<Self, Failure> {
        if let Some(id) = &id {
            let mut held = tabs.borrow_mut();
            if held.taken(id) {
                return Err(Failure::TabIdInUse);
            }
            held.reserved.insert(id.clone());
        }
        Ok(Self { tabs, id })
    }

    fn bind(mut self, handle: String) -> TabId {
        let mut tabs = self.tabs.borrow_mut();
        let id = match self.id.take() {
            Some(id) => {
                tabs.reserved.remove(&id);
                id
            }
            None => tabs.next_id(),
        };
        tabs.bind(id.clone(), handle);
        id
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            self.tabs.borrow_mut().reserved.remove(&id);
        }
    }
}

fn protocol_dialog(dialog: StateDialog) -> ProtocolDialog {
    ProtocolDialog {
        kind: match dialog.kind {
            StateDialogKind::Alert => ProtocolDialogKind::Alert,
            StateDialogKind::Confirm => ProtocolDialogKind::Confirm,
            StateDialogKind::Prompt => ProtocolDialogKind::Prompt,
        },
        message: dialog.message,
        default_value: dialog.default_value,
    }
}

pub(crate) fn from_state_event(event: StateEvent) -> Event {
    match event {
        StateEvent::DialogOpened {
            tab_id,
            dialog,
            held,
        } => Event::DialogOpened {
            tab_id: TabId::new(tab_id.as_str()),
            dialog: protocol_dialog(dialog),
            held,
        },
        StateEvent::DialogClosed { tab_id } => Event::DialogClosed {
            tab_id: TabId::new(tab_id.as_str()),
        },
        StateEvent::DownloadStarted { tab_id } => Event::DownloadStarted {
            tab_id: TabId::new(tab_id.as_str()),
        },
        StateEvent::FileChooserOpened { tab_id } => Event::FileChooserOpened {
            tab_id: TabId::new(tab_id.as_str()),
        },
        StateEvent::ExternalAppRequested { tab_id, scheme } => Event::ExternalAppRequested {
            tab_id: TabId::new(tab_id.as_str()),
            scheme,
        },
        StateEvent::PrintRequested { tab_id } => Event::PrintRequested {
            tab_id: TabId::new(tab_id.as_str()),
        },
        StateEvent::PageLoaded { tab_id, load } => Event::PageLoaded {
            tab_id: TabId::new(tab_id.as_str()),
            load: ProtocolPageLoad {
                url: load.url,
                status: load.status,
            },
        },
        StateEvent::NetworkRequestStarted { tab_id, request } => Event::NetworkRequestStarted {
            tab_id: TabId::new(tab_id.as_str()),
            request: request.as_str().to_owned(),
        },
        StateEvent::NetworkRequestEnded { tab_id, request } => Event::NetworkRequestEnded {
            tab_id: TabId::new(tab_id.as_str()),
            request: request.as_str().to_owned(),
        },
    }
}

fn finished(outcome: DownloadOutcome) -> Finished {
    let failed = |failure: &str| Finished {
        path: None,
        failure: Some(failure.to_owned()),
    };
    match outcome {
        DownloadOutcome::Saved { path } => Finished {
            path: Some(path),
            failure: None,
        },
        DownloadOutcome::NoPath => Finished {
            path: None,
            failure: None,
        },
        DownloadOutcome::TooLarge => failed("too_large"),
        DownloadOutcome::Failed => failed("failed"),
    }
}

fn field(described: &WireObject, name: &str) -> String {
    described.text(name).unwrap_or_default().to_owned()
}

fn described_tab(tab_id: TabId, described: &WireObject) -> Tab {
    Tab {
        tab_id,
        url: field(described, "url"),
        title: field(described, "title"),
    }
}

fn object(value: &WireJson) -> Option<&WireObject> {
    value.as_object()
}

fn of_tab(handle: &str) -> Object {
    let mut params = Object::new();
    params.insert("tab", string(handle));
    params
}

fn history_direction(direction: HistoryDirection) -> &'static str {
    match direction {
        HistoryDirection::Back => "back",
        HistoryDirection::Forward => "forward",
    }
}

async fn tab_call_on(
    adapter: &Adapter,
    request: &Request,
    channel: &Rc<ExtensionChannel>,
    tab_id: &TabId,
    handle: &str,
    method: &str,
    params: Object,
) -> Result<Tab, Failure> {
    admitted(request)?;
    let mut pending = channel.request(method, budgeted(request, params))?;
    let described = adapter.answer(request, &mut pending).await;
    if described.is_err() {
        pending.abandon();
    }
    if described == Err(Failure::TabNotFound) {
        forget_closed(adapter, &pending, tab_id, handle);
    }
    object(&described?)
        .map(|described| described_tab(tab_id.clone(), described))
        .ok_or(Failure::TabNotDescribed)
}

async fn tab_call(
    adapter: &Adapter,
    request: &Request,
    tab_id: &TabId,
    handle: &str,
    method: &str,
    params: Object,
) -> Result<Tab, Failure> {
    let channel = adapter.channel()?;
    tab_call_on(adapter, request, &channel, tab_id, handle, method, params).await
}

async fn navigate_tab(
    adapter: &Adapter,
    request: &Request,
    tab_id: &TabId,
    url: &str,
) -> Result<Tab, Failure> {
    let handle = adapter.tabs.borrow().handle(tab_id)?;
    let mut params = of_tab(&handle);
    params.insert("url", string(url));
    tab_call(adapter, request, tab_id, &handle, "navigate", params).await
}

fn forget_closed(adapter: &Adapter, pending: &Pending, tab_id: &TabId, handle: &str) {
    if adapter.is_active_channel(pending.channel()) {
        adapter.forget_bound_tab(tab_id, handle);
    }
}

async fn close_binding(
    adapter: Rc<Adapter>,
    tab_id: TabId,
    handle: String,
    mut pending: Pending,
    resolve: watch::Sender<Option<Closed>>,
) {
    let reply = pending.reply().await;
    if matches!(reply, Ok(Ok(_) | Err(ExtensionError::NoTab))) {
        forget_closed(&adapter, &pending, &tab_id, &handle);
    }
    {
        let mut tabs = adapter.tabs.borrow_mut();
        if tabs.closing(&handle, pending.channel()).is_some() {
            tabs.closing.remove(&handle);
        }
    }
    resolve.send_replace(Some(match reply {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(error)) => Err(failure(&error)),
        Err(_) => Err(Failure::ChannelLost),
    }));
}

fn closing(
    adapter: &Rc<Adapter>,
    request: &Request,
    tab_id: &TabId,
) -> Result<(bool, watch::Receiver<Option<Closed>>), Failure> {
    let handle = adapter.tabs.borrow().handle(tab_id)?;
    admitted(request)?;
    let channel = adapter.channel()?;
    if let Some(closing) = adapter.tabs.borrow().closing(&handle, &channel) {
        return Ok((true, closing.closed.clone()));
    }
    let pending = adapter.post("close_tab", budgeted(request, of_tab(&handle)))?;
    let (resolve, closed) = watch::channel(None);
    adapter.tabs.borrow_mut().closing.insert(
        handle.clone(),
        Closing {
            channel: Rc::clone(pending.channel()),
            closed: closed.clone(),
        },
    );
    tokio::task::spawn_local(close_binding(
        Rc::clone(adapter),
        tab_id.clone(),
        handle,
        pending,
        resolve,
    ));
    Ok((false, closed))
}

async fn close(adapter: &Rc<Adapter>, request: &Request, tab_id: &TabId) -> Closed {
    loop {
        let (joined, mut closed) = closing(adapter, request, tab_id)?;
        let waiting = async {
            match closed.wait_for(Option::is_some).await.as_deref() {
                Ok(Some(closed)) => closed.clone(),
                Ok(None) | Err(_) => Err(Failure::ChannelLost),
            }
        };
        match adapter.bounded(request, waiting).await {
            Err(Failure::DeadlineExpired) if joined && !request.deadline().expired() => {}
            outcome => return outcome,
        }
    }
}

fn opened_handle(opened: &WireJson) -> Option<String> {
    object(opened)?.text("tab").map(str::to_owned)
}

async fn close_when_opened(mut pending: Pending) {
    let Ok(Ok(opened)) = pending.reply().await else {
        return;
    };
    let Some(handle) = opened_handle(&opened) else {
        return;
    };
    if let Ok(closing) = pending.channel().request("close_tab", of_tab(&handle)) {
        closing.abandon();
    }
}

async fn discard(
    adapter: &Adapter,
    request: &Request,
    channel: &Rc<ExtensionChannel>,
    tab_id: &TabId,
    handle: &str,
) {
    if adapter.is_active_channel(channel) {
        adapter.forget_bound_tab(tab_id, handle);
    }
    if let Ok(mut pending) = channel.request("close_tab", budgeted(request, of_tab(handle))) {
        let _ = adapter.answer(request, &mut pending).await;
        pending.abandon();
    }
}

async fn open(
    adapter: &Adapter,
    request: &Request,
) -> Result<(WireJson, Rc<ExtensionChannel>), Failure> {
    let mut pending = adapter.send(request, "open_tab", budgeted(request, Object::new()))?;
    let channel = Rc::clone(pending.channel());
    let opened = adapter.awaited(request, &mut pending).await;
    if opened.is_err() {
        tokio::task::spawn_local(close_when_opened(pending));
    }
    Ok((opened??, channel))
}

pub async fn create_tab(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::CreateTab,
) -> Result<Tab, Failure> {
    if call.jar.is_some() {
        return Err(Failure::Unsupported(Operation::CreateTab));
    }
    let reservation = Reservation::claim(&adapter.tabs, call.tab_id)?;
    let (opened, channel) = open(&adapter, &request).await?;
    let described = object(&opened).ok_or(Failure::TabNotCreated)?;
    let handle = opened_handle(&opened).ok_or(Failure::TabNotCreated)?;
    let tab_id = reservation.bind(handle.clone());
    let Some(url) = call.url else {
        return Ok(described_tab(tab_id, described));
    };
    adapter.tabs.borrow_mut().mark_creating(tab_id.clone());
    let mut params = of_tab(&handle);
    params.insert("url", string(&url));
    let navigated = tab_call_on(
        &adapter, &request, &channel, &tab_id, &handle, "navigate", params,
    )
    .await;
    if navigated.is_err() {
        discard(&adapter, &request, &channel, &tab_id, &handle).await;
        return navigated;
    }
    adapter.finish_creating_tab(&tab_id, &handle);
    navigated
}

pub async fn navigate(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Navigate,
) -> Result<Tab, Failure> {
    navigate_tab(&adapter, &request, &call.tab_id, &call.url).await
}

pub async fn traverse_history(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::TraverseHistory,
) -> Result<Tab, Failure> {
    let handle = adapter.tabs.borrow().handle(&call.tab_id)?;
    let mut params = of_tab(&handle);
    params.insert("direction", string(history_direction(call.direction)));
    tab_call(
        &adapter,
        &request,
        &call.tab_id,
        &handle,
        "traverse",
        params,
    )
    .await
}

pub async fn reload(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Reload,
) -> Result<Tab, Failure> {
    let handle = adapter.tabs.borrow().handle(&call.tab_id)?;
    tab_call(
        &adapter,
        &request,
        &call.tab_id,
        &handle,
        "reload",
        of_tab(&handle),
    )
    .await
}

pub async fn get_url(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::GetUrl,
) -> Result<String, Failure> {
    let handle = adapter.tabs.borrow().handle(&call.tab_id)?;
    let tab = tab_call(
        &adapter,
        &request,
        &call.tab_id,
        &handle,
        "describe_tab",
        of_tab(&handle),
    )
    .await?;
    Ok(tab.url)
}

pub async fn get_title(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::GetTitle,
) -> Result<String, Failure> {
    let handle = adapter.tabs.borrow().handle(&call.tab_id)?;
    let tab = tab_call(
        &adapter,
        &request,
        &call.tab_id,
        &handle,
        "describe_tab",
        of_tab(&handle),
    )
    .await?;
    Ok(tab.title)
}

pub async fn close_tab(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::CloseTab,
) -> Result<(), Failure> {
    let input = Input::open(&adapter, &request, &call.tab_id)?;
    input.let_go().await?;
    close(&adapter, &request, &call.tab_id).await
}

impl Adapter {
    pub(crate) fn forget_bound_tab(&self, tab_id: &TabId, handle: &str) {
        let forgotten = self.tabs.borrow_mut().forget_bound(tab_id, handle);
        if let Some(was_creating) = forgotten {
            self.finish_forgetting_tab(tab_id, was_creating);
        }
    }

    fn finish_forgetting_tab(&self, tab_id: &TabId, was_creating: bool) {
        let state_id = state_tab_id(tab_id);
        let had_open_dialog =
            !was_creating && self.bookkeeping.borrow().dialogs.open(&state_id).is_some();
        if had_open_dialog {
            self.bookkeeping.borrow_mut().dialogs.forget(&state_id);
            self.emit(Event::DialogClosed {
                tab_id: tab_id.clone(),
            });
        }
        if self.input.borrow_mut().forget(tab_id) {
            self.emit(Event::PointerHeld {
                tab_id: tab_id.clone(),
                point: None,
            });
        }
        let ended: Vec<String> = {
            let mut bookkeeping = self.bookkeeping.borrow_mut();
            let ended = if was_creating {
                Vec::new()
            } else {
                bookkeeping
                    .responses
                    .requests(&state_id)
                    .map(|request| request.as_str().to_owned())
                    .collect()
            };
            bookkeeping.forget(&state_id);
            ended
        };
        for request in ended {
            self.emit(Event::NetworkRequestEnded {
                tab_id: tab_id.clone(),
                request,
            });
        }
        self.responses_changed.notify_waiters();
    }

    fn finish_creating_tab(&self, tab_id: &TabId, handle: &str) {
        let Some(held) = self.tabs.borrow_mut().finish_creating(tab_id, handle) else {
            return;
        };
        for dialog in held.dismissed_dialogs {
            self.emit(Event::DialogOpened {
                tab_id: tab_id.clone(),
                dialog: protocol_dialog(dialog),
                held: false,
            });
        }
        if held.file_chooser_opened {
            self.emit(Event::FileChooserOpened {
                tab_id: tab_id.clone(),
            });
        }
        for scheme in held.external_app_schemes {
            self.emit(Event::ExternalAppRequested {
                tab_id: tab_id.clone(),
                scheme,
            });
        }
        if held.print_requested {
            self.emit(Event::PrintRequested {
                tab_id: tab_id.clone(),
            });
        }
        let state_id = state_tab_id(tab_id);
        let open = self.bookkeeping.borrow().dialogs.open(&state_id).cloned();
        if let Some(dialog) = open {
            self.emit(Event::DialogOpened {
                tab_id: tab_id.clone(),
                dialog: protocol_dialog(dialog),
                held: true,
            });
        }
        let active: Vec<String> = self
            .bookkeeping
            .borrow()
            .responses
            .requests(&state_id)
            .map(|request| request.as_str().to_owned())
            .collect();
        for request in active {
            self.emit(Event::NetworkRequestStarted {
                tab_id: tab_id.clone(),
                request,
            });
        }
    }

    fn route_page_event(self: &Rc<Self>, tab: &TabHandle, event: PageEvent) {
        let Some(tab_id) = self.tabs.borrow().id(tab.as_str()) else {
            return;
        };
        let notifies_responses = matches!(
            event,
            PageEvent::DataRequestEnded { .. } | PageEvent::DataBody { .. }
        );
        let effects =
            self.bookkeeping
                .borrow_mut()
                .event(&state_tab_id(&tab_id), event, self.now());
        let mut reading_spawned = false;
        for effect in effects {
            match effect {
                Effect::Emit(state_event) => {
                    let deferred = {
                        let mut tabs = self.tabs.borrow_mut();
                        if let Some(held) = tabs.held_activity_mut(&tab_id) {
                            match state_event {
                                StateEvent::NetworkRequestStarted { .. }
                                | StateEvent::NetworkRequestEnded { .. } => None,
                                StateEvent::FileChooserOpened { .. } => {
                                    held.file_chooser_opened = true;
                                    None
                                }
                                StateEvent::ExternalAppRequested { scheme, .. } => {
                                    held.record_external_app(scheme);
                                    None
                                }
                                StateEvent::PrintRequested { .. } => {
                                    held.print_requested = true;
                                    None
                                }
                                StateEvent::DialogOpened {
                                    dialog,
                                    held: false,
                                    ..
                                } => {
                                    held.record_dismissed(dialog);
                                    None
                                }
                                StateEvent::DialogOpened { held: true, .. }
                                | StateEvent::DialogClosed { .. } => None,
                                other @ (StateEvent::DownloadStarted { .. }
                                | StateEvent::PageLoaded { .. }) => Some(other),
                            }
                        } else {
                            Some(state_event)
                        }
                    };
                    if let Some(state_event) = deferred {
                        self.emit(from_state_event(state_event));
                    }
                }
                Effect::Read(read) => {
                    reading_spawned = true;
                    let adapter = Rc::clone(self);
                    let permits = std::sync::Arc::clone(&self.redactions);
                    tokio::task::spawn_local(async move {
                        let permit = permits.acquire_owned().await.ok();
                        let outcome = tokio::task::spawn_blocking(move || {
                            let _permit = permit;
                            let redacted =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    read.decoded().and_then(|decoded| {
                                        let size = decoded.len();
                                        let content = redacted_json(&decoded).ok()?;
                                        let url = safe_url(read.url());
                                        Some(Redacted { url, size, content })
                                    })
                                }))
                                .ok()
                                .flatten();
                            (read, redacted)
                        })
                        .await;
                        if let Ok((read, redacted)) = outcome {
                            adapter
                                .bookkeeping
                                .borrow_mut()
                                .responses
                                .finish(read, redacted);
                            adapter.responses_changed.notify_waiters();
                        }
                    });
                }
                Effect::Send(command) => self.send_unasked(&wire_command(command)),
            }
        }
        if notifies_responses && !reading_spawned {
            self.responses_changed.notify_waiters();
        }
        self.activity.notify_waiters();
    }

    pub(crate) fn extension_event(self: &Rc<Self>, event: FirefoxEvent) {
        match event {
            FirefoxEvent::TabOpened {
                tab,
                url,
                title,
                opener,
                jar: _,
            } => {
                let opened = {
                    let mut tabs = self.tabs.borrow_mut();
                    if tabs.id(tab.as_str()).is_some() {
                        return;
                    }
                    let tab_id = tabs.next_id();
                    tabs.bind(tab_id.clone(), tab.as_str().to_owned());
                    PageOpened {
                        tab: Tab { tab_id, url, title },
                        opener_tab_id: opener.as_ref().and_then(|opener| tabs.id(opener.as_str())),
                        private: false,
                    }
                };
                self.emit(Event::PageOpened { opened });
            }
            FirefoxEvent::TabNavigated { tab, url } => {
                let Some(tab_id) = self.tabs.borrow().id(tab.as_str()) else {
                    return;
                };
                self.bookkeeping
                    .borrow_mut()
                    .navigated(&state_tab_id(&tab_id), self.now());
                self.responses_changed.notify_waiters();
                if let Some(url) = url {
                    self.emit(Event::TabNavigated {
                        tab_id: tab_id.clone(),
                        url,
                    });
                    self.emit(Event::DocumentChanged { tab_id });
                }
            }
            FirefoxEvent::TabClosed { tab } => {
                let Some(tab_id) = self.tabs.borrow().id(tab.as_str()) else {
                    return;
                };
                self.forget_bound_tab(&tab_id, tab.as_str());
                self.emit(Event::PageClosed { tab_id });
            }
            FirefoxEvent::PageLoad { tab, url, status } => {
                self.route_page_event(&tab, PageEvent::PageLoad { url, status });
            }
            FirefoxEvent::DataRequest { tab, request } => {
                self.route_page_event(
                    &tab,
                    PageEvent::DataRequest {
                        request: NetworkRequest::new(request.as_str()),
                    },
                );
            }
            FirefoxEvent::DataRequestEnded { tab, request } => {
                self.route_page_event(
                    &tab,
                    PageEvent::DataRequestEnded {
                        request: NetworkRequest::new(request.as_str()),
                    },
                );
            }
            FirefoxEvent::DataResponse {
                tab,
                request,
                url,
                declared,
                length,
                body,
                navigation,
            } => {
                self.route_page_event(
                    &tab,
                    PageEvent::DataResponse {
                        request: NetworkRequest::new(request.as_str()),
                        response: StateResponse {
                            url,
                            declared,
                            length,
                            body,
                            navigation,
                        },
                    },
                );
            }
            FirefoxEvent::DataBody { tab, request, body } => {
                self.route_page_event(
                    &tab,
                    PageEvent::DataBody {
                        request: NetworkRequest::new(request.as_str()),
                        body,
                    },
                );
            }
            FirefoxEvent::FileChooserOpened { tab } => {
                self.route_page_event(&tab, PageEvent::FileChooserOpened);
            }
            FirefoxEvent::ExternalAppRequested { tab, scheme } => {
                self.route_page_event(&tab, PageEvent::ExternalAppRequested { scheme });
            }
            FirefoxEvent::PrintRequested { tab } => {
                self.route_page_event(&tab, PageEvent::PrintRequested);
            }
            FirefoxEvent::DialogOpened {
                tab,
                dialog,
                kind,
                message,
                default,
            } => {
                self.route_page_event(
                    &tab,
                    PageEvent::DialogOpened {
                        dialog: StateDialogHandle::new(dialog.as_str()),
                        kind: match kind {
                            WireDialogKind::Alert => StateDialogKind::Alert,
                            WireDialogKind::Confirm => StateDialogKind::Confirm,
                            WireDialogKind::Prompt => StateDialogKind::Prompt,
                        },
                        message,
                        default,
                    },
                );
            }
            FirefoxEvent::DialogClosed { tab, dialog } => {
                self.route_page_event(
                    &tab,
                    PageEvent::DialogClosed {
                        dialog: StateDialogHandle::new(dialog.as_str()),
                    },
                );
            }
            FirefoxEvent::DownloadStarted {
                tab,
                download,
                filename,
                declared,
            } => {
                self.route_page_event(
                    &tab,
                    PageEvent::DownloadStarted {
                        download: StateDownloadHandle::new(download.as_str()),
                        filename,
                        declared,
                    },
                );
            }
            FirefoxEvent::DownloadFinished {
                tab,
                download,
                outcome,
            } => {
                self.route_page_event(
                    &tab,
                    PageEvent::DownloadFinished {
                        download: StateDownloadHandle::new(download.as_str()),
                        outcome: finished(outcome),
                    },
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Write};
    use std::path::PathBuf;
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    use betake_adapter_protocol::types::{AdapterError, ErrorCode, PlainFailure};
    use betake_adapter_protocol::{BrokerSession, DeadlineMs, FromAdapter, MINORS, RequestId};
    use betake_firefox::launch::{PatchGates, Prefs};
    use betake_firefox::wire::ids::DataRequest;
    use betake_profile_guard::ShutdownPolicy;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixStream;
    use tokio::task::LocalSet;

    use super::*;
    use crate::config::Config;
    use crate::extension_wire::{FrameDecoder, decode_message, encode_message};
    use crate::lifecycle::Browser;
    use crate::outbox::Outbox;
    use crate::reading::settle;

    const POPUP_URL: &str = "http://127.0.0.1/sign-in";
    const SIGNED_IN_URL: &str = "http://127.0.0.1/signed-in";

    #[derive(Clone, Default)]
    struct Sink(Arc<(Mutex<Vec<u8>>, Condvar)>);

    impl Write for Sink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.0.lock().unwrap().extend_from_slice(buf);
            self.0.1.notify_all();
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct Harness {
        adapter: Rc<Adapter>,
        outbox: Outbox,
        written: Sink,
        broker: BrokerSession,
        cursor: usize,
        peer: UnixStream,
    }

    impl Harness {
        async fn new() -> Self {
            let config = Config {
                data_dir: PathBuf::new(),
                runtime_dir: PathBuf::new(),
                browser_dir: PathBuf::new(),
                addon_paths: Vec::new(),
                disable_addons: true,
                phishing_list: None,
                engine: "firefox-patched".into(),
                release_line: "rapid".into(),
                expected_release: None,
                firefox_prefs: Prefs::new(),
                refuse_nonlocal_connections: false,
                machine_identity: None,
                browser_output: None,
                firefox_app_copy_dir: None,
                isolated_test_root: None,
                profile_dir: None,
                profile_authority_path: None,
                channel_parent: None,
                patch_gates: PatchGates::default(),
                launch_timeout: Duration::from_secs(5),
                handshake_timeout: Duration::from_secs(5),
                shutdown_policy: ShutdownPolicy::default(),
                scripted_browser: Some(PathBuf::from("/no/scripted")),
            };
            let written = Sink::default();
            let outbox = Outbox::start(written.clone()).unwrap();
            let adapter = Adapter::new(config, outbox.clone());
            let (ours, peer) = UnixStream::pair().unwrap();
            let (channel, reader) = ExtensionChannel::establish(ours, FrameDecoder::default());
            if let Browser::Scripted(browser) = &mut *adapter.browser.borrow_mut() {
                browser.channel = Some(Rc::clone(&channel));
            }
            let reader_channel = Rc::clone(&channel);
            let reader_adapter = Rc::clone(&adapter);
            tokio::task::spawn_local(async move {
                reader
                    .run(&reader_channel, |event| {
                        if reader_adapter.is_active_channel(&reader_channel) {
                            reader_adapter.extension_event(event);
                        }
                    })
                    .await;
            });
            let mut broker = BrokerSession::new(MINORS.to_vec()).unwrap();
            let mut hello = Vec::new();
            while let Some(encoded) = broker.poll_transmit() {
                for chunk in encoded.chunks() {
                    hello.extend_from_slice(chunk);
                }
            }
            let _ = adapter.feed(&hello);
            adapter
                .tabs
                .borrow_mut()
                .bind(TabId::new("tab-1"), "1".to_owned());
            let mut harness = Self {
                adapter,
                outbox,
                written,
                broker,
                cursor: 0,
                peer,
            };
            let startup = harness.drain_events(1).await;
            assert!(
                matches!(startup.as_slice(), [Event::LaunchConfiguration { .. }]),
                "unexpected startup events: {startup:?}"
            );
            harness
        }

        fn send_event(&self, raw: &str) {
            match decode_message(raw.as_bytes()).unwrap() {
                crate::extension_wire::FromExtension::Event(event) => {
                    self.adapter.extension_event(event);
                }
                crate::extension_wire::FromExtension::Ignored => {}
                crate::extension_wire::FromExtension::Response { .. } => {
                    panic!("expected an event");
                }
            }
        }

        async fn drain_events(&mut self, expected: usize) -> Vec<Event> {
            let mut events = Vec::new();
            let deadline = crate::clock::wall_ms() + 10_000;
            while events.len() < expected {
                let remaining_ms = deadline.saturating_sub(crate::clock::wall_ms());
                assert!(
                    remaining_ms > 0,
                    "timed out waiting for {expected} events, got {events:?}"
                );
                let remaining =
                    Duration::from_millis(u64::try_from(remaining_ms).unwrap_or(u64::MAX));
                let sink = Arc::clone(&self.written.0);
                let cursor = self.cursor;
                let chunk = tokio::task::spawn_blocking(move || {
                    let mut bytes = sink.0.lock().unwrap();
                    if bytes.len() <= cursor {
                        let (guard, _) = sink.1.wait_timeout(bytes, remaining).unwrap();
                        bytes = guard;
                    }
                    if bytes.len() > cursor {
                        Some((bytes[cursor..].to_vec(), bytes.len()))
                    } else {
                        None
                    }
                })
                .await
                .unwrap();
                if let Some((chunk, next_cursor)) = chunk {
                    self.cursor = next_cursor;
                    self.broker.extend(&chunk);
                    while let Some(message) = self.broker.poll_message().unwrap() {
                        if let FromAdapter::Event(event) = message {
                            events.push(event);
                        }
                    }
                }
            }
            events
        }

        async fn finish_with_peer(mut self) -> (Vec<Event>, Vec<u8>) {
            if let Ok(channel) = self.adapter.channel() {
                channel.close();
            }
            self.outbox.close();
            self.outbox.drained().await;
            let chunk = {
                let bytes = self.written.0.0.lock().unwrap();
                let slice = bytes[self.cursor..].to_vec();
                self.cursor = bytes.len();
                slice
            };
            self.broker.extend(&chunk);
            let mut events = Vec::new();
            while let Some(message) = self.broker.poll_message().unwrap() {
                if let FromAdapter::Event(event) = message {
                    events.push(event);
                }
            }
            let mut sent = Vec::new();
            self.peer.read_to_end(&mut sent).await.unwrap();
            (events, sent)
        }

        async fn finish(self) -> Vec<Event> {
            self.finish_with_peer().await.0
        }
    }

    async fn read_peer_request(
        peer: &mut UnixStream,
        decoder: &mut FrameDecoder,
    ) -> serde_json::Value {
        let body = loop {
            if let Some(crate::extension_wire::Frame::Message(body)) = decoder.next_frame().unwrap()
            {
                break body;
            }
            let read = peer.read_buf(decoder.buffer_mut()).await.unwrap();
            assert!(read > 0);
        };
        serde_json::from_slice(&body).unwrap()
    }

    async fn write_peer_message(peer: &mut UnixStream, message: &serde_json::Value) {
        peer.write_all(&encode_message(&serde_json::to_vec(message).unwrap()).unwrap())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_page_opened_tab_is_registered_and_reported_once() {
        LocalSet::new()
            .run_until(async {
                let harness = Harness::new().await;
                let open = r#"{"type":"event","name":"tab_opened","tab":"2","opener":"1","url":"about:blank","title":""}"#;
                harness.send_event(open);
                harness.send_event(open);
                assert_eq!(
                    harness.adapter.tabs.borrow().handle(&TabId::new("tab-2")),
                    Ok("2".to_owned())
                );
                let events = harness.finish().await;
                assert_eq!(
                    events,
                    [Event::PageOpened {
                        opened: PageOpened {
                            tab: Tab {
                                tab_id: TabId::new("tab-2"),
                                url: "about:blank".into(),
                                title: String::new(),
                            },
                            opener_tab_id: Some(TabId::new("tab-1")),
                            private: false,
                        },
                    }]
                );
            })
            .await;
    }

    #[tokio::test]
    async fn an_unknown_opener_reports_no_opener() {
        LocalSet::new()
            .run_until(async {
                let harness = Harness::new().await;
                harness.send_event(r#"{"type":"event","name":"tab_opened","tab":"2","opener":"9","url":"about:blank","title":""}"#);
                harness.send_event(r#"{"type":"event","name":"tab_opened","tab":"3","opener":null,"url":"about:blank","title":""}"#);
                let events = harness.finish().await;
                let openers: Vec<Option<TabId>> = events
                    .into_iter()
                    .map(|event| {
                        let Event::PageOpened { opened } = event else {
                            panic!("unexpected event: {event:?}");
                        };
                        opened.opener_tab_id
                    })
                    .collect();
                assert_eq!(openers, [None, None]);
            })
            .await;
    }

    #[tokio::test]
    async fn navigations_after_page_opened_follow_the_opened_event_in_order() {
        LocalSet::new()
            .run_until(async {
                let harness = Harness::new().await;
                harness.send_event(r#"{"type":"event","name":"tab_opened","tab":"2","opener":"1","url":"about:blank","title":""}"#);
                harness.send_event(&format!(
                    r#"{{"type":"event","name":"tab_navigated","tab":"2","url":"{POPUP_URL}"}}"#
                ));
                harness.send_event(&format!(
                    r#"{{"type":"event","name":"tab_navigated","tab":"2","url":"{SIGNED_IN_URL}"}}"#
                ));
                let events = harness.finish().await;
                assert_eq!(
                    events,
                    [
                        Event::PageOpened {
                            opened: PageOpened {
                                tab: Tab {
                                    tab_id: TabId::new("tab-2"),
                                    url: "about:blank".into(),
                                    title: String::new(),
                                },
                                opener_tab_id: Some(TabId::new("tab-1")),
                                private: false,
                            },
                        },
                        Event::TabNavigated {
                            tab_id: TabId::new("tab-2"),
                            url: POPUP_URL.into(),
                        },
                        Event::DocumentChanged {
                            tab_id: TabId::new("tab-2"),
                        },
                        Event::TabNavigated {
                            tab_id: TabId::new("tab-2"),
                            url: SIGNED_IN_URL.into(),
                        },
                        Event::DocumentChanged {
                            tab_id: TabId::new("tab-2"),
                        },
                    ]
                );
            })
            .await;
    }

    #[tokio::test]
    async fn every_navigation_reports_the_document_changed() {
        LocalSet::new()
            .run_until(async {
                let harness = Harness::new().await;
                let navigated = format!(
                    r#"{{"type":"event","name":"tab_navigated","tab":"1","url":"{SIGNED_IN_URL}"}}"#
                );
                harness.send_event(&navigated);
                harness.send_event(&navigated);
                let events = harness.finish().await;
                assert_eq!(
                    events,
                    [
                        Event::TabNavigated {
                            tab_id: TabId::new("tab-1"),
                            url: SIGNED_IN_URL.into(),
                        },
                        Event::DocumentChanged {
                            tab_id: TabId::new("tab-1"),
                        },
                        Event::TabNavigated {
                            tab_id: TabId::new("tab-1"),
                            url: SIGNED_IN_URL.into(),
                        },
                        Event::DocumentChanged {
                            tab_id: TabId::new("tab-1"),
                        },
                    ]
                );
            })
            .await;
    }

    #[tokio::test]
    async fn a_pop_up_closed_immediately_is_opened_closed_and_forgotten() {
        LocalSet::new()
            .run_until(async {
                let harness = Harness::new().await;
                harness.send_event(r#"{"type":"event","name":"tab_opened","tab":"2","opener":"1","url":"about:blank","title":""}"#);
                harness.send_event(r#"{"type":"event","name":"tab_closed","tab":"2"}"#);
                assert_eq!(
                    harness.adapter.tabs.borrow().handle(&TabId::new("tab-2")),
                    Err(Failure::TabNotFound)
                );
                let (events, sent) = harness.finish_with_peer().await;
                assert!(sent.is_empty(), "expected no commands sent to peer");
                assert_eq!(
                    events,
                    [
                        Event::PageOpened {
                            opened: PageOpened {
                                tab: Tab {
                                    tab_id: TabId::new("tab-2"),
                                    url: "about:blank".into(),
                                    title: String::new(),
                                },
                                opener_tab_id: Some(TabId::new("tab-1")),
                                private: false,
                            },
                        },
                        Event::PageClosed {
                            tab_id: TabId::new("tab-2"),
                        },
                    ]
                );
            })
            .await;
    }

    #[tokio::test]
    async fn stopping_clears_registered_tabs_and_bookkeeping() {
        LocalSet::new()
            .run_until(async {
                let harness = Harness::new().await;
                harness.send_event(r#"{"type":"event","name":"tab_opened","tab":"2","opener":"1","url":"about:blank","title":""}"#);
                harness.send_event(r#"{"type":"event","name":"data_request","tab":"2","request":"r1"}"#);
                harness.adapter.reset_tabs();
                assert_eq!(
                    harness.adapter.tabs.borrow().handle(&TabId::new("tab-1")),
                    Err(Failure::TabNotFound)
                );
                assert_eq!(
                    harness.adapter.tabs.borrow().handle(&TabId::new("tab-2")),
                    Err(Failure::TabNotFound)
                );
                assert_eq!(
                    harness
                        .adapter
                        .bookkeeping
                        .borrow()
                        .responses
                        .holding(&state_tab_id(&TabId::new("tab-2")), harness.adapter.now()),
                    0
                );
                let _ = harness.finish().await;
            })
            .await;
    }

    #[tokio::test]
    async fn external_app_print_and_file_chooser_events_follow_tab_lifetime() {
        LocalSet::new()
            .run_until(async {
                let harness = Harness::new().await;
                for event in [
                    r#"{"type":"event","name":"external_app_requested","tab":"1","scheme":"mailto"}"#,
                    r#"{"type":"event","name":"external_app_requested","tab":"1","scheme":"mailto"}"#,
                    r#"{"type":"event","name":"external_app_requested","tab":"1","scheme":"Mailto"}"#,
                    r#"{"type":"event","name":"external_app_requested","tab":"1","scheme":"tel"}"#,
                    r#"{"type":"event","name":"external_app_requested","tab":"1","scheme":7}"#,
                    r#"{"type":"event","name":"print_requested","tab":"1"}"#,
                    r#"{"type":"event","name":"file_chooser_opened","tab":"1"}"#,
                    r#"{"type":"event","name":"file_chooser_opened","tab":"9"}"#,
                    r#"{"type":"event","name":"tab_closed","tab":"1"}"#,
                    r#"{"type":"event","name":"external_app_requested","tab":"1","scheme":"mailto"}"#,
                    r#"{"type":"event","name":"print_requested","tab":"1"}"#,
                    r#"{"type":"event","name":"file_chooser_opened","tab":"1"}"#,
                ] {
                    harness.send_event(event);
                }
                let events = harness.finish().await;
                assert_eq!(
                    events,
                    [
                        Event::ExternalAppRequested {
                            tab_id: TabId::new("tab-1"),
                            scheme: "mailto".into(),
                        },
                        Event::ExternalAppRequested {
                            tab_id: TabId::new("tab-1"),
                            scheme: "mailto".into(),
                        },
                        Event::ExternalAppRequested {
                            tab_id: TabId::new("tab-1"),
                            scheme: "tel".into(),
                        },
                        Event::PrintRequested {
                            tab_id: TabId::new("tab-1"),
                        },
                        Event::FileChooserOpened {
                            tab_id: TabId::new("tab-1"),
                        },
                        Event::PageClosed {
                            tab_id: TabId::new("tab-1"),
                        },
                    ]
                );
            })
            .await;
    }

    #[tokio::test]
    async fn settle_checks_tab_existence_even_with_zero_timeout() {
        LocalSet::new()
            .run_until(async {
                let harness = Harness::new().await;
                let request = Rc::new(Request::received(
                    RequestId::new(1).unwrap(),
                    DeadlineMs::new(5_000).unwrap(),
                ));
                let missing = settle(
                    Rc::clone(&harness.adapter),
                    Rc::clone(&request),
                    ops::Settle {
                        tab_id: TabId::new("tab-99"),
                        quiet_ms: 50,
                        timeout_ms: 0,
                    },
                )
                .await;
                assert_eq!(missing, Err(Failure::TabNotFound));
                let immediate = settle(
                    Rc::clone(&harness.adapter),
                    request,
                    ops::Settle {
                        tab_id: TabId::new("tab-1"),
                        quiet_ms: 50,
                        timeout_ms: 0,
                    },
                )
                .await;
                assert_eq!(immediate, Ok(()));
                let _ = harness.finish().await;
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn settle_waits_for_holding_request_and_releases_after_hold_window() {
        LocalSet::new()
            .run_until(async {
                let mut harness = Harness::new().await;
                harness.adapter.extension_event(FirefoxEvent::DataRequest {
                    tab: TabHandle::new("1"),
                    request: DataRequest::new("req-1"),
                });
                let request = Rc::new(Request::received(
                    RequestId::new(1).unwrap(),
                    DeadlineMs::new(30_000).unwrap(),
                ));
                let mut peer = std::mem::replace(&mut harness.peer, UnixStream::pair().unwrap().0);
                let responder = tokio::task::spawn_local(async move {
                    let mut decoder = FrameDecoder::default();
                    let request = read_peer_request(&mut peer, &mut decoder).await;
                    assert_eq!(request["method"], "page_run");
                    write_peer_message(
                        &mut peer,
                        &serde_json::json!({
                            "type": "response",
                            "id": request["id"],
                            "result": {"value": null},
                        }),
                    )
                    .await;
                });

                let started = harness.adapter.now();
                let settled = settle(
                    Rc::clone(&harness.adapter),
                    request,
                    ops::Settle {
                        tab_id: TabId::new("tab-1"),
                        quiet_ms: 50,
                        timeout_ms: 5_000,
                    },
                )
                .await;
                assert_eq!(settled, Ok(()));
                assert!(
                    harness.adapter.now().saturating_sub(started) >= Duration::from_millis(1500)
                );
                responder.await.unwrap();
                let _ = harness.finish().await;
            })
            .await;
    }

    #[tokio::test]
    async fn settle_surfaces_browser_page_error_and_accepts_viewer() {
        LocalSet::new()
            .run_until(async {
                let mut harness = Harness::new().await;
                let mut peer = std::mem::replace(&mut harness.peer, UnixStream::pair().unwrap().0);
                let responder = tokio::task::spawn_local(async move {
                    let mut decoder = FrameDecoder::default();
                    for result in [
                        serde_json::json!({"viewer": true}),
                        serde_json::json!({"unavailable": true}),
                    ] {
                        let request = read_peer_request(&mut peer, &mut decoder).await;
                        write_peer_message(
                            &mut peer,
                            &serde_json::json!({
                                "type": "response",
                                "id": request["id"],
                                "result": result,
                            }),
                        )
                        .await;
                    }
                });

                let first = Request::received(
                    RequestId::new(1).unwrap(),
                    DeadlineMs::new(5_000).unwrap(),
                );
                assert_eq!(
                    settle(
                        Rc::clone(&harness.adapter),
                        Rc::new(first),
                        ops::Settle {
                            tab_id: TabId::new("tab-1"),
                            quiet_ms: 50,
                            timeout_ms: 500,
                        },
                    )
                    .await,
                    Ok(())
                );

                let second = Request::received(
                    RequestId::new(2).unwrap(),
                    DeadlineMs::new(5_000).unwrap(),
                );
                let outcome = settle(
                    Rc::clone(&harness.adapter),
                    Rc::new(second),
                    ops::Settle {
                        tab_id: TabId::new("tab-1"),
                        quiet_ms: 50,
                        timeout_ms: 500,
                    },
                )
                .await;
                assert_eq!(
                    outcome.map_err(AdapterError::from),
                    Err(AdapterError::Failed(PlainFailure {
                        code: ErrorCode::BrowserPage,
                        detail:
                            "this is a browser page, such as New Tab, that betake cannot read or drive"
                                .into(),
                    }))
                );
                responder.await.unwrap();
                let _ = harness.finish().await;
            })
            .await;
    }

    #[tokio::test]
    async fn discard_and_tab_call_do_not_forget_or_close_a_reused_tab_id() {
        LocalSet::new()
            .run_until(async {
                let mut harness = Harness::new().await;
                let mut peer = std::mem::replace(&mut harness.peer, UnixStream::pair().unwrap().0);
                let first_request = Rc::new(Request::received(
                    RequestId::new(1).unwrap(),
                    DeadlineMs::new(5_000).unwrap(),
                ));
                let first_create = tokio::task::spawn_local(create_tab(
                    Rc::clone(&harness.adapter),
                    first_request,
                    ops::CreateTab {
                        url: Some("https://failing.test/".into()),
                        tab_id: Some(TabId::new("reused")),
                        jar: None,
                    },
                ));

                let mut decoder = FrameDecoder::default();
                let opened = read_peer_request(&mut peer, &mut decoder).await;
                assert_eq!(opened["method"], "open_tab");
                write_peer_message(
                    &mut peer,
                    &serde_json::json!({
                        "type": "response",
                        "id": opened["id"],
                        "result": {"tab": "h1", "url": "about:blank", "title": ""},
                    }),
                )
                .await;

                let first_nav = read_peer_request(&mut peer, &mut decoder).await;
                assert_eq!(first_nav["method"], "navigate");
                assert_eq!(first_nav["params"]["tab"], "h1");

                harness.send_event(r#"{"type":"event","name":"tab_closed","tab":"h1"}"#);

                let replacement_request = Rc::new(Request::received(
                    RequestId::new(2).unwrap(),
                    DeadlineMs::new(5_000).unwrap(),
                ));
                let replacement = tokio::task::spawn_local(create_tab(
                    Rc::clone(&harness.adapter),
                    replacement_request,
                    ops::CreateTab {
                        url: None,
                        tab_id: Some(TabId::new("reused")),
                        jar: None,
                    },
                ));
                let second_open = read_peer_request(&mut peer, &mut decoder).await;
                assert_eq!(second_open["method"], "open_tab");
                write_peer_message(
                    &mut peer,
                    &serde_json::json!({
                        "type": "response",
                        "id": second_open["id"],
                        "result": {"tab": "h2", "url": "about:blank", "title": ""},
                    }),
                )
                .await;
                assert_eq!(
                    replacement.await.unwrap(),
                    Ok(Tab {
                        tab_id: TabId::new("reused"),
                        url: "about:blank".into(),
                        title: String::new(),
                    })
                );

                write_peer_message(
                    &mut peer,
                    &serde_json::json!({
                        "type": "response",
                        "id": first_nav["id"],
                        "error": {"class": "navigation_failed", "status": "NS_ERROR_CONNECTION_REFUSED"},
                    }),
                )
                .await;
                let discarded = read_peer_request(&mut peer, &mut decoder).await;
                assert_eq!(discarded["method"], "close_tab");
                assert_eq!(discarded["params"]["tab"], "h1");
                write_peer_message(
                    &mut peer,
                    &serde_json::json!({
                        "type": "response",
                        "id": discarded["id"],
                        "result": {},
                    }),
                )
                .await;
                assert!(first_create.await.unwrap().is_err());
                assert_eq!(
                    harness.adapter.tabs.borrow().handle(&TabId::new("reused")),
                    Ok("h2".to_owned())
                );

                let stale_request = Rc::new(Request::received(
                    RequestId::new(3).unwrap(),
                    DeadlineMs::new(5_000).unwrap(),
                ));
                let stale_read = tokio::task::spawn_local(get_url(
                    Rc::clone(&harness.adapter),
                    stale_request,
                    ops::GetUrl {
                        tab_id: TabId::new("reused"),
                    },
                ));
                let stale_describe = read_peer_request(&mut peer, &mut decoder).await;
                assert_eq!(stale_describe["method"], "describe_tab");
                assert_eq!(stale_describe["params"]["tab"], "h2");

                harness.send_event(r#"{"type":"event","name":"tab_closed","tab":"h2"}"#);
                harness
                    .adapter
                    .tabs
                    .borrow_mut()
                    .bind(TabId::new("reused"), "h3".to_owned());

                write_peer_message(
                    &mut peer,
                    &serde_json::json!({
                        "type": "response",
                        "id": stale_describe["id"],
                        "error": {"class": "no_tab"},
                    }),
                )
                .await;
                assert_eq!(stale_read.await.unwrap(), Err(Failure::TabNotFound));
                assert_eq!(
                    harness.adapter.tabs.borrow().handle(&TabId::new("reused")),
                    Ok("h3".to_owned())
                );
                let _ = harness.finish().await;
            })
            .await;
    }
}
