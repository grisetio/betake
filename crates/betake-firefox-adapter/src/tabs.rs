use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Duration;

use betake_adapter_protocol::types::{
    AdapterError, Dialog as ProtocolDialog, DialogKind as ProtocolDialogKind, HistoryDirection,
    PageLoad as ProtocolPageLoad, PageOpened, Tab,
};
use betake_adapter_protocol::{Event, Operation, TabId, ops};
use betake_firefox::page::{Host as PageHost, Page, Target as PageTarget};
use betake_firefox::state::Effect;
use betake_firefox::state::standin::{
    DialogKind as StateDialogKind, Event as StateEvent, NetworkRequest, PageEvent,
    Response as StateResponse, TabId as StateTabId,
};
use betake_firefox::wire::command::Command as FirefoxCommand;
use betake_firefox::wire::error::ExtensionError;
use betake_firefox::wire::event::Event as FirefoxEvent;
use betake_firefox::wire::ids::TabHandle;
use betake_firefox::wire::json::Json as WireJson;
use betake_protocol::{Object, Value};
use tokio::sync::watch;

use crate::adapter::{Adapter, admitted, budgeted};
use crate::channel::{ExtensionChannel, Pending};
use crate::extension_wire::{failure, string, text};
use crate::failure::Failure;
use crate::request::Request;

type Closed = Result<(), Failure>;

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
    creating: BTreeSet<TabId>,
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

    fn bind(&mut self, id: TabId, handle: String) {
        self.ids.insert(handle.clone(), id.clone());
        self.handles.insert(id, handle);
    }

    fn mark_creating(&mut self, id: TabId) {
        self.creating.insert(id);
    }

    fn finish_creating(&mut self, id: &TabId) -> bool {
        self.creating.remove(id)
    }

    fn is_creating(&self, id: &TabId) -> bool {
        self.creating.contains(id)
    }

    fn forget(&mut self, id: &TabId) -> bool {
        if let Some(handle) = self.handles.remove(id) {
            self.ids.remove(&handle);
        }
        self.creating.remove(id)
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

    fn handle(&self, id: &TabId) -> Result<String, Failure> {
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

fn state_tab_id(tab_id: &TabId) -> StateTabId {
    StateTabId::new(tab_id.as_str())
}

fn from_state_event(event: StateEvent) -> Event {
    match event {
        StateEvent::DialogOpened {
            tab_id,
            dialog,
            held,
        } => Event::DialogOpened {
            tab_id: TabId::new(tab_id.as_str()),
            dialog: ProtocolDialog {
                kind: match dialog.kind {
                    StateDialogKind::Alert => ProtocolDialogKind::Alert,
                    StateDialogKind::Confirm => ProtocolDialogKind::Confirm,
                    StateDialogKind::Prompt => ProtocolDialogKind::Prompt,
                },
                message: dialog.message,
                default_value: dialog.default_value,
            },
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

fn field(described: &Object, name: &str) -> String {
    described.get(name).and_then(text).unwrap_or_default()
}

fn described_tab(tab_id: TabId, described: &Object) -> Tab {
    Tab {
        tab_id,
        url: field(described, "url"),
        title: field(described, "title"),
    }
}

fn object(value: &Value) -> Option<&Object> {
    match value {
        Value::Object(object) => Some(object),
        Value::Null
        | Value::Bool(_)
        | Value::Integer(_)
        | Value::Float(_)
        | Value::String(_)
        | Value::Array(_) => None,
    }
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

async fn tab_call(
    adapter: &Adapter,
    request: &Request,
    tab_id: &TabId,
    method: &str,
    params: Object,
) -> Result<Tab, Failure> {
    let described = adapter.call(request, method, params).await;
    if described == Err(Failure::TabNotFound) {
        adapter.forget_tab(tab_id);
    }
    object(&described?)
        .map(|described| described_tab(tab_id.clone(), described))
        .ok_or(Failure::TabNotDescribed)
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
    tab_call(adapter, request, tab_id, "navigate", params).await
}

fn forget_closed(adapter: &Adapter, pending: &Pending, tab_id: &TabId, handle: &str) {
    let same_browser = adapter
        .channel()
        .is_ok_and(|channel| Rc::ptr_eq(&channel, pending.channel()));
    if same_browser
        && let Some(was_creating) = adapter.tabs.borrow_mut().forget_bound(tab_id, handle)
    {
        adapter.finish_forgetting_tab(tab_id, was_creating);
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
            Err(Failure::DeadlineExpired) if joined && !request.deadline.expired() => {}
            outcome => return outcome,
        }
    }
}

fn opened_handle(opened: &Value) -> Option<String> {
    object(opened)?.get("tab").and_then(text)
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

async fn discard(adapter: &Adapter, request: &Request, tab_id: &TabId) {
    let handle = adapter.tabs.borrow().handle(tab_id);
    adapter.forget_tab(tab_id);
    let Ok(handle) = handle else {
        return;
    };
    if let Ok(mut pending) = adapter.post("close_tab", budgeted(request, of_tab(&handle))) {
        let _ = adapter.answer(request, &mut pending).await;
        pending.abandon();
    }
}

async fn open(adapter: &Adapter, request: &Request) -> Result<Value, Failure> {
    let mut pending = adapter.send(request, "open_tab", budgeted(request, Object::new()))?;
    let opened = adapter.awaited(request, &mut pending).await;
    if opened.is_err() {
        tokio::task::spawn_local(close_when_opened(pending));
    }
    opened?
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
    let opened = open(&adapter, &request).await?;
    let described = object(&opened).ok_or(Failure::TabNotCreated)?;
    let handle = opened_handle(&opened).ok_or(Failure::TabNotCreated)?;
    let tab_id = reservation.bind(handle);
    let Some(url) = call.url else {
        return Ok(described_tab(tab_id, described));
    };
    adapter.tabs.borrow_mut().mark_creating(tab_id.clone());
    let navigated = navigate_tab(&adapter, &request, &tab_id, &url).await;
    if navigated.is_err() {
        discard(&adapter, &request, &tab_id).await;
        return navigated;
    }
    adapter.finish_creating_tab(&tab_id);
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
    tab_call(&adapter, &request, &call.tab_id, "traverse", params).await
}

pub async fn reload(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Reload,
) -> Result<Tab, Failure> {
    let handle = adapter.tabs.borrow().handle(&call.tab_id)?;
    tab_call(&adapter, &request, &call.tab_id, "reload", of_tab(&handle)).await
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
    close(&adapter, &request, &call.tab_id).await
}

struct AdapterPageHost {
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    tab_id: TabId,
}

impl PageHost for AdapterPageHost {
    async fn call(&mut self, command: FirefoxCommand) -> Result<WireJson, AdapterError> {
        self.adapter
            .call_command(&self.request, &command)
            .await
            .map_err(AdapterError::from)
    }

    async fn reveal(&mut self, _target: &PageTarget) -> Result<(), AdapterError> {
        Err(AdapterError::from(Failure::Unsupported(Operation::Settle)))
    }

    async fn pause(&mut self, ms: u64) {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.adapter.now().as_millis()).unwrap_or(u64::MAX)
    }

    fn engine_timeout_ms(&self) -> u64 {
        self.request.deadline.remaining_ms()
    }

    fn requests_holding(&self) -> usize {
        self.adapter
            .bookkeeping
            .borrow()
            .responses
            .holding(&state_tab_id(&self.tab_id), self.adapter.now())
    }
}

pub async fn settle(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Settle,
) -> Result<(), Failure> {
    let handle = adapter.tabs.borrow().handle(&call.tab_id)?;
    let mut host = AdapterPageHost {
        adapter: Rc::clone(&adapter),
        request: Rc::clone(&request),
        tab_id: call.tab_id,
    };
    adapter
        .bounded(&request, async {
            Page::new(&mut host, TabHandle::new(handle))
                .settle(call.quiet_ms, call.timeout_ms)
                .await
                .map_err(Failure::Page)
        })
        .await
}

impl Adapter {
    pub(crate) fn forget_tab(&self, tab_id: &TabId) {
        let was_creating = self.tabs.borrow_mut().forget(tab_id);
        self.finish_forgetting_tab(tab_id, was_creating);
    }

    fn finish_forgetting_tab(&self, tab_id: &TabId, was_creating: bool) {
        let state_id = state_tab_id(tab_id);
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
    }

    fn finish_creating_tab(&self, tab_id: &TabId) {
        if !self.tabs.borrow_mut().finish_creating(tab_id) {
            return;
        }
        let state_id = state_tab_id(tab_id);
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

    fn route_page_event(&self, tab: &TabHandle, event: PageEvent) {
        let Some(tab_id) = self.tabs.borrow().id(tab.as_str()) else {
            return;
        };
        let creating = self.tabs.borrow().is_creating(&tab_id);
        let effects =
            self.bookkeeping
                .borrow_mut()
                .event(&state_tab_id(&tab_id), event, self.now());
        for effect in effects {
            if let Effect::Emit(state_event) = effect {
                if creating
                    && matches!(
                        state_event,
                        StateEvent::NetworkRequestStarted { .. }
                            | StateEvent::NetworkRequestEnded { .. }
                            | StateEvent::FileChooserOpened { .. }
                            | StateEvent::ExternalAppRequested { .. }
                            | StateEvent::PrintRequested { .. }
                    )
                {
                    continue;
                }
                self.emit(from_state_event(state_event));
            }
        }
    }

    pub(crate) fn extension_event(&self, event: &FirefoxEvent) {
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
                        tab: Tab {
                            tab_id,
                            url: url.clone(),
                            title: title.clone(),
                        },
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
                if let Some(url) = url {
                    self.emit(Event::TabNavigated {
                        tab_id: tab_id.clone(),
                        url: url.clone(),
                    });
                    self.emit(Event::DocumentChanged { tab_id });
                }
            }
            FirefoxEvent::TabClosed { tab } => {
                let Some(tab_id) = self.tabs.borrow().id(tab.as_str()) else {
                    return;
                };
                self.forget_tab(&tab_id);
                self.emit(Event::PageClosed { tab_id });
            }
            FirefoxEvent::PageLoad { tab, url, status } => {
                self.route_page_event(
                    tab,
                    PageEvent::PageLoad {
                        url: url.clone(),
                        status: *status,
                    },
                );
            }
            FirefoxEvent::DataRequest { tab, request } => {
                self.route_page_event(
                    tab,
                    PageEvent::DataRequest {
                        request: NetworkRequest::new(request.as_str()),
                    },
                );
            }
            FirefoxEvent::DataRequestEnded { tab, request } => {
                self.route_page_event(
                    tab,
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
                    tab,
                    PageEvent::DataResponse {
                        request: NetworkRequest::new(request.as_str()),
                        response: StateResponse {
                            url: url.clone(),
                            declared: declared.clone(),
                            length: *length,
                            body: *body,
                            navigation: *navigation,
                        },
                    },
                );
            }
            FirefoxEvent::DataBody { tab, request, body } => {
                self.route_page_event(
                    tab,
                    PageEvent::DataBody {
                        request: NetworkRequest::new(request.as_str()),
                        body: body.clone(),
                    },
                );
            }
            FirefoxEvent::FileChooserOpened { tab } => {
                self.route_page_event(tab, PageEvent::FileChooserOpened);
            }
            FirefoxEvent::ExternalAppRequested { tab, scheme } => {
                self.route_page_event(
                    tab,
                    PageEvent::ExternalAppRequested {
                        scheme: scheme.clone(),
                    },
                );
            }
            FirefoxEvent::PrintRequested { tab } => {
                self.route_page_event(tab, PageEvent::PrintRequested);
            }
            FirefoxEvent::DialogOpened { .. }
            | FirefoxEvent::DialogClosed { .. }
            | FirefoxEvent::DownloadStarted { .. }
            | FirefoxEvent::DownloadFinished { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Write};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use betake_adapter_protocol::types::{ErrorCode, PlainFailure};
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

    const POPUP_URL: &str = "http://127.0.0.1/sign-in";
    const SIGNED_IN_URL: &str = "http://127.0.0.1/signed-in";

    #[derive(Clone, Default)]
    struct Sink(Arc<Mutex<Vec<u8>>>);

    impl Write for Sink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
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
        _peer: UnixStream,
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
            let reader_adapter = Rc::clone(&adapter);
            tokio::task::spawn_local(async move {
                reader
                    .run(&channel, |event| reader_adapter.extension_event(&event))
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
                _peer: peer,
            };
            let _ = harness.drain_events(1).await;
            harness
        }

        fn send_event(&self, raw: &str) {
            match decode_message(raw.as_bytes()).unwrap() {
                crate::extension_wire::FromExtension::Event(event) => {
                    self.adapter.extension_event(&event);
                }
                crate::extension_wire::FromExtension::Ignored => {}
                crate::extension_wire::FromExtension::Response { .. } => {
                    panic!("expected an event");
                }
            }
        }

        async fn drain_events(&mut self, expected: usize) -> Vec<Event> {
            let mut events = Vec::new();
            for _ in 0..100 {
                let chunk = {
                    let bytes = self.written.0.lock().unwrap();
                    if bytes.len() > self.cursor {
                        let slice = bytes[self.cursor..].to_vec();
                        self.cursor = bytes.len();
                        Some(slice)
                    } else {
                        None
                    }
                };
                if let Some(chunk) = chunk {
                    self.broker.extend(&chunk);
                    while let Some(message) = self.broker.poll_message().unwrap() {
                        if let FromAdapter::Event(event) = message {
                            events.push(event);
                        }
                    }
                }
                if events.len() >= expected {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            events
        }

        async fn finish(mut self) -> Vec<Event> {
            self.outbox.close();
            self.outbox.drained().await;
            let chunk = {
                let bytes = self.written.0.lock().unwrap();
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
            events
        }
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
                        .holding(&StateTabId::new("tab-2"), harness.adapter.now()),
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

    #[tokio::test]
    async fn settle_waits_for_holding_request_and_releases_after_hold_window() {
        LocalSet::new()
            .run_until(async {
                let mut harness = Harness::new().await;
                harness.adapter.extension_event(&FirefoxEvent::DataRequest {
                    tab: TabHandle::new("1"),
                    request: DataRequest::new("req-1"),
                });
                let request = Rc::new(Request::received(
                    RequestId::new(1).unwrap(),
                    DeadlineMs::new(30_000).unwrap(),
                ));
                let mut peer = std::mem::replace(&mut harness._peer, UnixStream::pair().unwrap().0);
                let responder = tokio::task::spawn_local(async move {
                    let mut decoder = FrameDecoder::default();
                    let body = loop {
                        if let Some(crate::extension_wire::Frame::Message(body)) =
                            decoder.next_frame().unwrap()
                        {
                            break body;
                        }
                        let read = peer.read_buf(decoder.buffer_mut()).await.unwrap();
                        assert!(read > 0);
                    };
                    let request: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    assert_eq!(request["method"], "page_run");
                    let reply = serde_json::json!({
                        "type": "response",
                        "id": request["id"],
                        "result": {"value": null},
                    });
                    peer.write_all(&encode_message(&serde_json::to_vec(&reply).unwrap()).unwrap())
                        .await
                        .unwrap();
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
                let mut peer = std::mem::replace(&mut harness._peer, UnixStream::pair().unwrap().0);
                let responder = tokio::task::spawn_local(async move {
                    let mut decoder = FrameDecoder::default();
                    for result in [
                        serde_json::json!({"viewer": true}),
                        serde_json::json!({"unavailable": true}),
                    ] {
                        let body = loop {
                            if let Some(crate::extension_wire::Frame::Message(body)) =
                                decoder.next_frame().unwrap()
                            {
                                break body;
                            }
                            let read = peer.read_buf(decoder.buffer_mut()).await.unwrap();
                            assert!(read > 0);
                        };
                        let request: serde_json::Value = serde_json::from_slice(&body).unwrap();
                        let reply = serde_json::json!({
                            "type": "response",
                            "id": request["id"],
                            "result": result,
                        });
                        peer.write_all(
                            &encode_message(&serde_json::to_vec(&reply).unwrap()).unwrap(),
                        )
                        .await
                        .unwrap();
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
}
