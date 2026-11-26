use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use betake_adapter_protocol::types::{PageOpened, Tab};
use betake_adapter_protocol::{Event, Operation, TabId, ops};
use betake_firefox::wire::error::ExtensionError;
use betake_protocol::{Object, Value};
use tokio::sync::watch;

use crate::adapter::{Adapter, admitted, budgeted};
use crate::channel::{ExtensionChannel, Pending};
use crate::extension_wire::{ExtensionEvent, failure, string, text};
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

    fn forget(&mut self, id: &TabId) {
        if let Some(handle) = self.handles.remove(id) {
            self.ids.remove(&handle);
        }
    }

    fn forget_bound(&mut self, id: &TabId, handle: &str) {
        if self.handles.get(id).is_some_and(|bound| bound == handle) {
            self.forget(id);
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

async fn tab_call(
    adapter: &Adapter,
    request: &Request,
    tab_id: &TabId,
    method: &str,
    params: Object,
) -> Result<Tab, Failure> {
    let described = adapter.call(request, method, params).await;
    if described == Err(Failure::TabNotFound) {
        adapter.tabs.borrow_mut().forget(tab_id);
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
    if same_browser {
        adapter.tabs.borrow_mut().forget_bound(tab_id, handle);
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
    adapter.tabs.borrow_mut().forget(tab_id);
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
    let navigated = navigate_tab(&adapter, &request, &tab_id, &url).await;
    if navigated.is_err() {
        discard(&adapter, &request, &tab_id).await;
    }
    navigated
}

pub async fn navigate(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Navigate,
) -> Result<Tab, Failure> {
    navigate_tab(&adapter, &request, &call.tab_id, &call.url).await
}

pub async fn close_tab(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::CloseTab,
) -> Result<(), Failure> {
    close(&adapter, &request, &call.tab_id).await
}

impl Adapter {
    pub(crate) fn extension_event(&self, event: &ExtensionEvent) {
        match event.name.as_str() {
            "tab_opened" => {
                let opened = {
                    let mut tabs = self.tabs.borrow_mut();
                    if tabs.id(&event.tab).is_some() {
                        return;
                    }
                    let tab_id = tabs.next_id();
                    tabs.bind(tab_id.clone(), event.tab.clone());
                    PageOpened {
                        tab: described_tab(tab_id, &event.fields),
                        opener_tab_id: event
                            .fields
                            .get("opener")
                            .and_then(text)
                            .and_then(|opener| tabs.id(&opener)),
                        private: false,
                    }
                };
                self.emit(Event::PageOpened { opened });
            }
            "tab_navigated" => {
                let tab_id = self.tabs.borrow().id(&event.tab);
                if let (Some(tab_id), Some(url)) = (tab_id, event.fields.get("url").and_then(text))
                {
                    self.emit(Event::TabNavigated { tab_id, url });
                }
            }
            "tab_closed" => {
                let tab_id = self.tabs.borrow().id(&event.tab);
                if let Some(tab_id) = tab_id {
                    self.tabs.borrow_mut().forget(&tab_id);
                    self.emit(Event::PageClosed { tab_id });
                }
            }
            _ => {}
        }
    }
}
