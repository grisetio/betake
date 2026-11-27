use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use betake_pipe::{
    Backlog, CallId, EventReceiver, EventSender, Handler, PipeTransport, ReplyError, Teardown, lock,
};
use serde_json::Value;
use tokio::net::unix::pipe;
use tokio::sync::{oneshot, watch};

pub(crate) use betake_pipe::EVENT_BACKLOG_BYTES;

use crate::command::{BrowserScope, Command, PageProxyScope, TargetScope};
use crate::error::{Disconnect, Error};
use crate::event::{Event, PageEvent};
use crate::frame::{self, Incoming, InnerIncoming, TargetId};
use crate::protocol::playwright::{self, PageProxyId};
use crate::protocol::target;

pub(crate) type BrowserEvents = EventReceiver<Event>;
pub(crate) type PageEvents = EventReceiver<PageEvent>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TargetSnapshot {
    pub(crate) active: Option<TargetId>,
    pub(crate) active_paused: bool,
    pub(crate) provisional: Option<TargetId>,
}

#[derive(Debug)]
enum TargetReply {
    Value(Result<Value, ReplyError>),
    Destroyed { target_id: TargetId, crashed: bool },
}

#[derive(Debug)]
struct PageState {
    events: EventSender<PageEvent>,
    targets: TargetSnapshot,
    targets_watch: watch::Sender<TargetSnapshot>,
    pending_proxy: HashMap<CallId, oneshot::Sender<Result<Value, ReplyError>>>,
    pending_targets: HashMap<TargetId, HashMap<CallId, oneshot::Sender<TargetReply>>>,
}

#[derive(Debug)]
struct State {
    next_id: CallId,
    pending_browser: HashMap<CallId, oneshot::Sender<Result<Value, ReplyError>>>,
    backlog: Backlog,
    pages: HashMap<PageProxyId, PageState>,
    unclaimed_pages: HashMap<PageProxyId, (PageEvents, watch::Receiver<TargetSnapshot>)>,
    browser_events: Option<EventSender<Event>>,
    ended: Option<Disconnect>,
}

impl State {
    fn next_call_id(&mut self) -> CallId {
        let id = self.next_id;
        self.next_id = id.following();
        id
    }

    fn end(&mut self, reason: Disconnect) {
        self.ended.get_or_insert(reason);
        self.pending_browser.clear();
        self.pages.clear();
        self.unclaimed_pages.clear();
        self.browser_events = None;
    }

    fn dispatch(&mut self, incoming: Incoming, bytes: usize) -> Result<(), Disconnect> {
        match incoming {
            Incoming::Reply {
                page_proxy_id: None,
                id,
                outcome,
            } => {
                if let Some(reply) = self.pending_browser.remove(&id) {
                    drop(reply.send(outcome));
                }
                Ok(())
            }
            Incoming::Reply {
                page_proxy_id: Some(proxy_id),
                id,
                outcome,
            } => {
                if let Some(page) = self.pages.get_mut(&proxy_id)
                    && let Some(reply) = page.pending_proxy.remove(&id)
                {
                    drop(reply.send(outcome));
                }
                Ok(())
            }
            Incoming::Event {
                page_proxy_id: None,
                event,
            } => {
                if let Event::Playwright(playwright::Event::PageProxyCreated(created)) = &event {
                    let (sender, receiver) = self.backlog.channel();
                    let (targets_watch, targets_rx) = watch::channel(TargetSnapshot::default());
                    self.pages.insert(
                        created.page_proxy_id.clone(),
                        PageState {
                            events: sender,
                            targets: TargetSnapshot::default(),
                            targets_watch,
                            pending_proxy: HashMap::new(),
                            pending_targets: HashMap::new(),
                        },
                    );
                    self.unclaimed_pages
                        .insert(created.page_proxy_id.clone(), (receiver, targets_rx));
                } else if let Event::Playwright(playwright::Event::PageProxyDestroyed(destroyed)) =
                    &event
                {
                    self.pages.remove(&destroyed.page_proxy_id);
                    self.unclaimed_pages.remove(&destroyed.page_proxy_id);
                }
                self.browser_events
                    .as_ref()
                    .map_or(Ok(()), |events| events.send(event, bytes))
            }
            Incoming::Event {
                page_proxy_id: Some(proxy_id),
                event,
            } => {
                let Some(page) = self.pages.get_mut(&proxy_id) else {
                    return Ok(());
                };
                let Event::Target(target_event) = event else {
                    return page.events.send(PageEvent::Proxy(event), bytes);
                };
                match target_event {
                    target::Event::DispatchMessageFromTarget(dispatched) => {
                        let target_id = TargetId::new(dispatched.target_id);
                        let inner = InnerIncoming::parse(dispatched.message.as_bytes())
                            .map_err(Disconnect::Malformed)?;
                        match inner {
                            InnerIncoming::Reply { id, outcome } => {
                                if let Some(pending) = page.pending_targets.get_mut(&target_id)
                                    && let Some(reply) = pending.remove(&id)
                                {
                                    drop(reply.send(TargetReply::Value(outcome)));
                                }
                                Ok(())
                            }
                            InnerIncoming::Event { event } => page
                                .events
                                .send(PageEvent::Target { target_id, event }, bytes),
                        }
                    }
                    target::Event::TargetCreated(created) => {
                        if created.target_info.r#type == target::TargetInfoType::Page {
                            let target_id = TargetId::new(created.target_info.target_id.clone());
                            if created.target_info.is_provisional == Some(true) {
                                page.targets.provisional = Some(target_id);
                            } else {
                                page.targets.active = Some(target_id);
                                page.targets.active_paused =
                                    created.target_info.is_paused == Some(true);
                            }
                            page.targets_watch.send_replace(page.targets.clone());
                        }
                        page.events.send(
                            PageEvent::Proxy(Event::Target(target::Event::TargetCreated(created))),
                            bytes,
                        )
                    }
                    target::Event::DidCommitProvisionalTarget(committed) => {
                        let old_id = TargetId::new(committed.old_target_id.clone());
                        if let Some(pending) = page.pending_targets.remove(&old_id) {
                            for (_, waiter) in pending {
                                drop(waiter.send(TargetReply::Destroyed {
                                    target_id: old_id.clone(),
                                    crashed: false,
                                }));
                            }
                        }
                        let new_id = TargetId::new(committed.new_target_id.clone());
                        if page.targets.provisional.as_ref() == Some(&new_id) {
                            page.targets.provisional = None;
                        }
                        page.targets.active = Some(new_id);
                        page.targets.active_paused = false;
                        page.targets_watch.send_replace(page.targets.clone());
                        page.events.send(
                            PageEvent::Proxy(Event::Target(
                                target::Event::DidCommitProvisionalTarget(committed),
                            )),
                            bytes,
                        )
                    }
                    target::Event::TargetDestroyed(destroyed) => {
                        let target_id = TargetId::new(destroyed.target_id.clone());
                        let crashed = destroyed.crashed;
                        if let Some(pending) = page.pending_targets.remove(&target_id) {
                            for (_, waiter) in pending {
                                drop(waiter.send(TargetReply::Destroyed {
                                    target_id: target_id.clone(),
                                    crashed,
                                }));
                            }
                        }
                        let mut changed = false;
                        if page.targets.provisional.as_ref() == Some(&target_id) {
                            page.targets.provisional = None;
                            changed = true;
                        }
                        if page.targets.active.as_ref() == Some(&target_id) {
                            page.targets.active = None;
                            page.targets.active_paused = false;
                            changed = true;
                        }
                        if changed {
                            page.targets_watch.send_replace(page.targets.clone());
                        }
                        page.events.send(
                            PageEvent::Proxy(Event::Target(target::Event::TargetDestroyed(
                                destroyed,
                            ))),
                            bytes,
                        )
                    }
                }
            }
        }
    }
}

struct Dispatch(Arc<Mutex<State>>);

impl Handler for Dispatch {
    fn on_message(&self, message: &[u8]) -> Result<(), Disconnect> {
        let incoming = Incoming::parse(message).map_err(Disconnect::Malformed)?;
        lock(&self.0).dispatch(incoming, message.len())
    }

    fn on_disconnect(&self, reason: Disconnect) {
        lock(&self.0).end(reason);
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Connection {
    state: Arc<Mutex<State>>,
    transport: PipeTransport,
}

struct ForgetBrowser<'a> {
    state: &'a Mutex<State>,
    id: CallId,
}

impl Drop for ForgetBrowser<'_> {
    fn drop(&mut self) {
        lock(self.state).pending_browser.remove(&self.id);
    }
}

struct ForgetProxy<'a> {
    state: &'a Mutex<State>,
    proxy_id: &'a PageProxyId,
    id: CallId,
}

impl Drop for ForgetProxy<'_> {
    fn drop(&mut self) {
        if let Some(page) = lock(self.state).pages.get_mut(self.proxy_id) {
            page.pending_proxy.remove(&self.id);
        }
    }
}

struct ForgetTarget<'a> {
    state: &'a Mutex<State>,
    proxy_id: &'a PageProxyId,
    target_id: TargetId,
    outer_id: CallId,
    inner_id: CallId,
}

impl Drop for ForgetTarget<'_> {
    fn drop(&mut self) {
        if let Some(page) = lock(self.state).pages.get_mut(self.proxy_id) {
            page.pending_proxy.remove(&self.outer_id);
            if let Some(pending) = page.pending_targets.get_mut(&self.target_id) {
                pending.remove(&self.inner_id);
                if pending.is_empty() {
                    page.pending_targets.remove(&self.target_id);
                }
            }
        }
    }
}

impl Connection {
    pub(crate) fn start(
        commands: pipe::Sender,
        replies: pipe::Receiver,
        teardown: Teardown,
        backlog_limit: usize,
    ) -> (Self, BrowserEvents) {
        let backlog = Backlog::new(backlog_limit);
        let (browser_sender, browser_events) = backlog.channel();
        let state = Arc::new(Mutex::new(State {
            next_id: CallId::FIRST,
            pending_browser: HashMap::new(),
            backlog,
            pages: HashMap::new(),
            unclaimed_pages: HashMap::new(),
            browser_events: Some(browser_sender),
            ended: None,
        }));
        let handler = Arc::new(Dispatch(Arc::clone(&state)));
        let transport = PipeTransport::start(commands, replies, teardown, handler);
        (Self { state, transport }, browser_events)
    }

    pub(crate) async fn close(&self) {
        self.end(Disconnect::Closed);
        self.transport.finish().await;
    }

    pub(crate) fn ended(&self) -> Option<Disconnect> {
        lock(&self.state).ended.clone()
    }

    pub(crate) fn end(&self, reason: Disconnect) {
        lock(&self.state).end(reason);
        self.transport.stop_writing();
    }

    pub(crate) fn claim_page(
        &self,
        proxy_id: &PageProxyId,
    ) -> Option<(PageEvents, watch::Receiver<TargetSnapshot>)> {
        let (mut events, targets) = lock(&self.state).unclaimed_pages.remove(proxy_id)?;
        let state = Arc::downgrade(&self.state);
        let proxy_id = proxy_id.clone();
        events.set_on_drop(move || {
            if let Some(state) = state.upgrade() {
                lock(&state).pages.remove(&proxy_id);
            }
        });
        Some((events, targets))
    }

    pub(crate) async fn call_browser<C: Command<Scope = BrowserScope>>(
        &self,
        command: &C,
    ) -> Result<C::Returns, Error> {
        let (id, reply) = {
            let mut state = lock(&self.state);
            if let Some(reason) = &state.ended {
                return Err(reason.clone().into());
            }
            let id = state.next_call_id();
            let (sender, reply) = oneshot::channel();
            state.pending_browser.insert(id, sender);
            (id, reply)
        };
        let _forget = ForgetBrowser {
            state: &self.state,
            id,
        };
        let message = frame::encode_command(id, C::METHOD, None, command).map_err(|error| {
            Error::Unencodable {
                method: C::METHOD,
                detail: error.to_string(),
            }
        })?;
        self.transport.send(message);
        let value = match reply.await {
            Ok(Ok(value)) => value,
            Ok(Err(refusal)) => {
                return Err(Error::Refused {
                    method: C::METHOD,
                    code: refusal.code,
                    message: refusal.message,
                });
            }
            Err(_) => return Err(self.ended().unwrap_or(Disconnect::Closed).into()),
        };
        serde_json::from_value(value).map_err(|error| Error::UnexpectedReply {
            method: C::METHOD,
            detail: error.to_string(),
        })
    }

    pub(crate) async fn call_proxy<C: Command<Scope = PageProxyScope>>(
        &self,
        proxy_id: &PageProxyId,
        command: &C,
    ) -> Result<C::Returns, Error> {
        let (id, reply) = {
            let mut state = lock(&self.state);
            if let Some(reason) = &state.ended {
                return Err(reason.clone().into());
            }
            let id = state.next_call_id();
            let Some(page) = state.pages.get_mut(proxy_id) else {
                return Err(Error::Detached);
            };
            let (sender, reply) = oneshot::channel();
            page.pending_proxy.insert(id, sender);
            (id, reply)
        };
        let _forget = ForgetProxy {
            state: &self.state,
            proxy_id,
            id,
        };
        let message =
            frame::encode_command(id, C::METHOD, Some(proxy_id), command).map_err(|error| {
                Error::Unencodable {
                    method: C::METHOD,
                    detail: error.to_string(),
                }
            })?;
        self.transport.send(message);
        let value = match reply.await {
            Ok(Ok(value)) => value,
            Ok(Err(refusal)) => {
                return Err(Error::Refused {
                    method: C::METHOD,
                    code: refusal.code,
                    message: refusal.message,
                });
            }
            Err(_) => return Err(self.ended().map_or(Error::Detached, Error::from)),
        };
        serde_json::from_value(value).map_err(|error| Error::UnexpectedReply {
            method: C::METHOD,
            detail: error.to_string(),
        })
    }

    pub(crate) async fn call_active_target<C: Command<Scope = TargetScope>>(
        &self,
        proxy_id: &PageProxyId,
        command: &C,
    ) -> Result<C::Returns, Error> {
        self.call_target_inner(proxy_id, None, command).await
    }

    pub(crate) async fn call_on_target<C: Command<Scope = TargetScope>>(
        &self,
        proxy_id: &PageProxyId,
        target_id: &TargetId,
        command: &C,
    ) -> Result<C::Returns, Error> {
        self.call_target_inner(proxy_id, Some(target_id), command)
            .await
    }

    async fn call_target_inner<C: Command<Scope = TargetScope>>(
        &self,
        proxy_id: &PageProxyId,
        explicit_target: Option<&TargetId>,
        command: &C,
    ) -> Result<C::Returns, Error> {
        let (target_id, outer_id, inner_id, outer_reply, mut inner_reply) = {
            let mut state = lock(&self.state);
            if let Some(reason) = &state.ended {
                return Err(reason.clone().into());
            }
            let target_id = match explicit_target {
                Some(explicit) => {
                    if !state.pages.contains_key(proxy_id) {
                        return Err(Error::Detached);
                    }
                    explicit.clone()
                }
                None => {
                    let Some(page) = state.pages.get(proxy_id) else {
                        return Err(Error::Detached);
                    };
                    let Some(active) = page.targets.active.clone() else {
                        return Err(Error::NoTarget);
                    };
                    active
                }
            };
            let inner_id = state.next_call_id();
            let outer_id = state.next_call_id();
            let Some(page) = state.pages.get_mut(proxy_id) else {
                return Err(Error::Detached);
            };
            let (outer_tx, outer_rx) = oneshot::channel();
            let (inner_tx, inner_rx) = oneshot::channel();
            page.pending_proxy.insert(outer_id, outer_tx);
            page.pending_targets
                .entry(target_id.clone())
                .or_default()
                .insert(inner_id, inner_tx);
            (target_id, outer_id, inner_id, outer_rx, inner_rx)
        };
        let _forget = ForgetTarget {
            state: &self.state,
            proxy_id,
            target_id: target_id.clone(),
            outer_id,
            inner_id,
        };
        let inner_json =
            frame::encode_inner_command(inner_id, C::METHOD, command).map_err(|error| {
                Error::Unencodable {
                    method: C::METHOD,
                    detail: error.to_string(),
                }
            })?;
        let wrapped = target::SendMessageToTarget {
            target_id: target_id.as_str().to_owned(),
            message: inner_json,
        };
        let outer_message = frame::encode_command(
            outer_id,
            target::SendMessageToTarget::METHOD,
            Some(proxy_id),
            &wrapped,
        )
        .map_err(|error| Error::Unencodable {
            method: target::SendMessageToTarget::METHOD,
            detail: error.to_string(),
        })?;
        self.transport.send(outer_message);

        let reply = tokio::select! {
            inner = &mut inner_reply => inner,
            outer = outer_reply => match outer {
                Ok(Ok(_)) => inner_reply.await,
                Ok(Err(refusal)) => {
                    return Err(Error::Refused {
                        method: C::METHOD,
                        code: refusal.code,
                        message: refusal.message,
                    });
                }
                Err(_) => return Err(self.ended().map_or(Error::Detached, Error::from)),
            },
        };
        let value = match reply {
            Ok(TargetReply::Value(Ok(value))) => value,
            Ok(TargetReply::Value(Err(refusal))) => {
                return Err(Error::Refused {
                    method: C::METHOD,
                    code: refusal.code,
                    message: refusal.message,
                });
            }
            Ok(TargetReply::Destroyed { target_id, crashed }) => {
                return Err(Error::TargetDestroyed { target_id, crashed });
            }
            Err(_) => return Err(self.ended().map_or(Error::Detached, Error::from)),
        };
        serde_json::from_value(value).map_err(|error| Error::UnexpectedReply {
            method: C::METHOD,
            detail: error.to_string(),
        })
    }

    #[cfg(test)]
    pub(crate) fn queued_backlog_bytes(&self) -> usize {
        lock(&self.state).backlog.queued_bytes()
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::os::fd::OwnedFd;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use betake_pipe::{Exit, Peer, Teardown, lock};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::unix::pipe;

    use super::{BrowserEvents, Connection};
    use crate::error::{Disconnect, Error};
    use crate::event::{Event, PageEvent};
    use crate::frame::TargetId;
    use crate::protocol::playwright::{self, PageProxyId};
    use crate::protocol::{page, runtime, target};

    const LIMIT: usize = 2048;
    const PROMPT: Duration = Duration::from_secs(5);

    #[derive(Debug, Default)]
    struct Fake {
        stops: usize,
        released: bool,
    }

    impl Peer for Fake {
        fn exited(&mut self) -> Option<Exit> {
            None
        }

        fn stop(&mut self) -> Exit {
            self.stops += 1;
            Err(io::ErrorKind::Unsupported)
        }

        fn lingering(&self) -> bool {
            false
        }

        fn clean(&mut self) {
            self.released = true;
        }
    }

    struct Wired {
        connection: Connection,
        events: BrowserEvents,
        browser: pipe::Sender,
        peer: Arc<Mutex<Fake>>,
        commands: pipe::Receiver,
    }

    fn wire(limit: usize) -> Wired {
        let (commands_read, commands_write) = io::pipe().unwrap();
        let (replies_read, replies_write) = io::pipe().unwrap();
        let peer = Arc::new(Mutex::new(Fake::default()));
        let (connection, events) = Connection::start(
            pipe::Sender::from_owned_fd(OwnedFd::from(commands_write)).unwrap(),
            pipe::Receiver::from_owned_fd(OwnedFd::from(replies_read)).unwrap(),
            Teardown::new(Arc::clone(&peer)),
            limit,
        );
        Wired {
            connection,
            events,
            browser: pipe::Sender::from_owned_fd(OwnedFd::from(replies_write)).unwrap(),
            peer,
            commands: pipe::Receiver::from_owned_fd(OwnedFd::from(commands_read)).unwrap(),
        }
    }

    async fn read_frame(commands: &mut pipe::Receiver) -> serde_json::Value {
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            let count = commands.read(&mut byte).await.unwrap();
            assert_eq!(1, count);
            if byte[0] == 0 {
                return serde_json::from_slice(&buf).unwrap();
            }
            buf.push(byte[0]);
        }
    }

    async fn send_frame(browser: &mut pipe::Sender, value: &serde_json::Value) {
        let mut bytes = serde_json::to_vec(value).unwrap();
        bytes.push(0);
        browser.write_all(&bytes).await.unwrap();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn browser_domain_page_ids_inner_target_wrapping_and_target_swap_work_end_to_end() {
        let mut wired = wire(LIMIT);
        let proxy_a = PageProxyId("proxy-a".to_owned());
        let proxy_b = PageProxyId("proxy-b".to_owned());

        send_frame(
            &mut wired.browser,
            &serde_json::json!({
                "method": "Playwright.pageProxyCreated",
                "params": {"browserContextId": "ctx-1", "pageProxyId": "proxy-a"}
            }),
        )
        .await;
        send_frame(
            &mut wired.browser,
            &serde_json::json!({
                "method": "Target.targetCreated",
                "pageProxyId": "proxy-a",
                "params": {
                    "targetInfo": {
                        "targetId": "target-1",
                        "type": "page",
                        "isProvisional": false,
                        "isPaused": true
                    }
                }
            }),
        )
        .await;
        send_frame(
            &mut wired.browser,
            &serde_json::json!({
                "method": "Playwright.pageProxyCreated",
                "params": {"browserContextId": "ctx-1", "pageProxyId": "proxy-b"}
            }),
        )
        .await;

        assert!(matches!(
            wired.events.recv().await,
            Some(Event::Playwright(playwright::Event::PageProxyCreated(_)))
        ));
        assert!(matches!(
            wired.events.recv().await,
            Some(Event::Playwright(playwright::Event::PageProxyCreated(_)))
        ));

        let (mut events_a, targets_a) = wired.connection.claim_page(&proxy_a).unwrap();
        let (mut events_b, _targets_b) = wired.connection.claim_page(&proxy_b).unwrap();
        assert_eq!(Some(TargetId::new("target-1")), targets_a.borrow().active);
        assert!(targets_a.borrow().active_paused);
        assert!(matches!(
            events_a.recv().await,
            Some(PageEvent::Proxy(Event::Target(
                target::Event::TargetCreated(_)
            )))
        ));

        let eval = runtime::Evaluate {
            expression: "document.title".to_owned(),
            object_group: None,
            include_command_line_api: None,
            do_not_pause_on_exceptions_and_mute_console: None,
            context_id: None,
            return_by_value: Some(true),
            generate_preview: None,
            save_result: None,
            emulate_user_gesture: None,
        };
        let call_a = wired.connection.call_active_target(&proxy_a, &eval);
        let (result, ()) = tokio::join!(call_a, async {
            let sent = read_frame(&mut wired.commands).await;
            assert_eq!("Target.sendMessageToTarget", sent["method"]);
            assert_eq!("proxy-a", sent["pageProxyId"]);
            assert_eq!("target-1", sent["params"]["targetId"]);
            let inner: serde_json::Value =
                serde_json::from_str(sent["params"]["message"].as_str().unwrap()).unwrap();
            assert_eq!("Runtime.evaluate", inner["method"]);
            let outer_id = sent["id"].as_u64().unwrap();
            let inner_id = inner["id"].as_u64().unwrap();
            send_frame(
                &mut wired.browser,
                &serde_json::json!({"id": outer_id, "pageProxyId": "proxy-a", "result": {}}),
            )
            .await;
            send_frame(
                &mut wired.browser,
                &serde_json::json!({
                    "method": "Target.dispatchMessageFromTarget",
                    "pageProxyId": "proxy-a",
                    "params": {
                        "targetId": "target-1",
                        "message": serde_json::json!({
                            "id": inner_id,
                            "result": {
                                "result": {"type": "string", "value": "First page"}
                            }
                        }).to_string()
                    }
                }),
            )
            .await;
        });
        assert_eq!(
            Some(serde_json::json!("First page")),
            result.unwrap().result.value
        );

        send_frame(
            &mut wired.browser,
            &serde_json::json!({
                "method": "Target.targetCreated",
                "pageProxyId": "proxy-a",
                "params": {
                    "targetInfo": {
                        "targetId": "target-2",
                        "type": "page",
                        "isProvisional": true,
                        "isPaused": true
                    }
                }
            }),
        )
        .await;
        assert!(matches!(
            events_a.recv().await,
            Some(PageEvent::Proxy(Event::Target(
                target::Event::TargetCreated(_)
            )))
        ));
        assert_eq!(Some(TargetId::new("target-1")), targets_a.borrow().active);
        assert_eq!(
            Some(TargetId::new("target-2")),
            targets_a.borrow().provisional
        );

        let target_2 = TargetId::new("target-2");
        let enable_cmd = page::Enable {};
        let provisional_enable = wired
            .connection
            .call_on_target(&proxy_a, &target_2, &enable_cmd);
        let (enabled, ()) = tokio::join!(provisional_enable, async {
            let sent = read_frame(&mut wired.commands).await;
            assert_eq!("target-2", sent["params"]["targetId"]);
            let inner: serde_json::Value =
                serde_json::from_str(sent["params"]["message"].as_str().unwrap()).unwrap();
            let inner_id = inner["id"].as_u64().unwrap();
            send_frame(
                &mut wired.browser,
                &serde_json::json!({
                    "method": "Target.dispatchMessageFromTarget",
                    "pageProxyId": "proxy-a",
                    "params": {
                        "targetId": "target-2",
                        "message": serde_json::json!({"id": inner_id, "result": {}}).to_string()
                    }
                }),
            )
            .await;
            send_frame(
                &mut wired.browser,
                &serde_json::json!({"id": sent["id"], "pageProxyId": "proxy-a", "result": {}}),
            )
            .await;
        });
        enabled.unwrap();

        send_frame(
            &mut wired.browser,
            &serde_json::json!({
                "method": "Target.didCommitProvisionalTarget",
                "pageProxyId": "proxy-a",
                "params": {"oldTargetId": "target-1", "newTargetId": "target-2"}
            }),
        )
        .await;
        send_frame(
            &mut wired.browser,
            &serde_json::json!({
                "method": "Target.targetDestroyed",
                "pageProxyId": "proxy-a",
                "params": {"targetId": "target-1", "crashed": false}
            }),
        )
        .await;
        send_frame(
            &mut wired.browser,
            &serde_json::json!({
                "method": "Target.dispatchMessageFromTarget",
                "pageProxyId": "proxy-a",
                "params": {
                    "targetId": "target-2",
                    "message": serde_json::json!({
                        "method": "Page.loadEventFired",
                        "params": {"timestamp": 42.0, "frameId": "f1"}
                    }).to_string()
                }
            }),
        )
        .await;

        assert!(matches!(
            events_a.recv().await,
            Some(PageEvent::Proxy(Event::Target(
                target::Event::DidCommitProvisionalTarget(_)
            )))
        ));
        assert!(matches!(
            events_a.recv().await,
            Some(PageEvent::Proxy(Event::Target(
                target::Event::TargetDestroyed(_)
            )))
        ));
        match events_a.recv().await {
            Some(PageEvent::Target {
                target_id,
                event: Event::Page(page::Event::LoadEventFired(loaded)),
            }) => {
                assert_eq!(TargetId::new("target-2"), target_id);
                assert_eq!(42.0, loaded.timestamp);
            }
            other => panic!("unexpected event {other:?}"),
        }
        assert_eq!(Some(TargetId::new("target-2")), targets_a.borrow().active);
        assert_eq!(None, targets_a.borrow().provisional);

        let reload = page::Reload::default();
        let after_swap = wired.connection.call_active_target(&proxy_a, &reload);
        let (reloaded, ()) = tokio::join!(after_swap, async {
            let sent = read_frame(&mut wired.commands).await;
            assert_eq!("target-2", sent["params"]["targetId"]);
            let inner: serde_json::Value =
                serde_json::from_str(sent["params"]["message"].as_str().unwrap()).unwrap();
            send_frame(
                &mut wired.browser,
                &serde_json::json!({"id": sent["id"], "pageProxyId": "proxy-a", "result": {}}),
            )
            .await;
            send_frame(
                &mut wired.browser,
                &serde_json::json!({
                    "method": "Target.dispatchMessageFromTarget",
                    "pageProxyId": "proxy-a",
                    "params": {
                        "targetId": "target-2",
                        "message": serde_json::json!({"id": inner["id"], "result": {}}).to_string()
                    }
                }),
            )
            .await;
        });
        reloaded.unwrap();

        send_frame(
            &mut wired.browser,
            &serde_json::json!({
                "method": "Playwright.pageProxyDestroyed",
                "params": {"pageProxyId": "proxy-b"}
            }),
        )
        .await;
        assert_eq!(None, events_b.recv().await);
        assert!(matches!(
            wired.events.recv().await,
            Some(Event::Playwright(playwright::Event::PageProxyDestroyed(_)))
        ));
        assert_eq!(
            Err(Error::Detached),
            wired
                .connection
                .call_proxy(
                    &proxy_b,
                    &target::SetPauseOnStart {
                        pause_on_start: false,
                    }
                )
                .await
        );
        assert_eq!(0, wired.connection.queued_backlog_bytes());

        tokio::time::timeout(PROMPT, wired.connection.close())
            .await
            .unwrap();
        assert!(lock(&wired.peer).released);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn outer_send_error_and_target_destruction_fail_pending_target_calls_promptly() {
        let mut wired = wire(LIMIT);
        let proxy = PageProxyId("proxy-1".to_owned());
        send_frame(
            &mut wired.browser,
            &serde_json::json!({
                "method": "Playwright.pageProxyCreated",
                "params": {"browserContextId": "ctx-1", "pageProxyId": "proxy-1"}
            }),
        )
        .await;
        send_frame(
            &mut wired.browser,
            &serde_json::json!({
                "method": "Target.targetCreated",
                "pageProxyId": "proxy-1",
                "params": {"targetInfo": {"targetId": "t-1", "type": "page"}}
            }),
        )
        .await;
        let _ = wired.events.recv().await;
        let (mut page_events, targets) = wired.connection.claim_page(&proxy).unwrap();
        let _ = page_events.recv().await;

        let outer_fail = wired
            .connection
            .call_active_target(&proxy, &page::Enable {});
        let (outcome, ()) = tokio::join!(outer_fail, async {
            let sent = read_frame(&mut wired.commands).await;
            send_frame(
                &mut wired.browser,
                &serde_json::json!({
                    "id": sent["id"],
                    "pageProxyId": "proxy-1",
                    "error": {"code": -32000, "message": "No target with given id"}
                }),
            )
            .await;
        });
        assert_eq!(
            Err(Error::Refused {
                method: "Page.enable",
                code: -32000,
                message: "No target with given id".to_owned(),
            }),
            outcome
        );

        let destroyed_call = wired
            .connection
            .call_active_target(&proxy, &page::Enable {});
        let (outcome, ()) = tokio::join!(destroyed_call, async {
            let sent = read_frame(&mut wired.commands).await;
            send_frame(
                &mut wired.browser,
                &serde_json::json!({"id": sent["id"], "pageProxyId": "proxy-1", "result": {}}),
            )
            .await;
            send_frame(
                &mut wired.browser,
                &serde_json::json!({
                    "method": "Target.targetDestroyed",
                    "pageProxyId": "proxy-1",
                    "params": {"targetId": "t-1", "crashed": true}
                }),
            )
            .await;
        });
        assert_eq!(
            Err(Error::TargetDestroyed {
                target_id: TargetId::new("t-1"),
                crashed: true,
            }),
            outcome
        );
        assert_eq!(None, targets.borrow().active);
        assert_eq!(
            Err(Error::NoTarget),
            wired
                .connection
                .call_active_target(&proxy, &page::Enable {})
                .await
        );

        wired.connection.close().await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn aborted_provisional_target_keeps_active_target_intact() {
        let mut wired = wire(LIMIT);
        let proxy = PageProxyId("proxy-1".to_owned());
        send_frame(
            &mut wired.browser,
            &serde_json::json!({
                "method": "Playwright.pageProxyCreated",
                "params": {"browserContextId": "ctx-1", "pageProxyId": "proxy-1"}
            }),
        )
        .await;
        send_frame(
            &mut wired.browser,
            &serde_json::json!({
                "method": "Target.targetCreated",
                "pageProxyId": "proxy-1",
                "params": {"targetInfo": {"targetId": "t-1", "type": "page"}}
            }),
        )
        .await;
        let _ = wired.events.recv().await;
        let (mut page_events, targets) = wired.connection.claim_page(&proxy).unwrap();
        let _ = page_events.recv().await;

        send_frame(
            &mut wired.browser,
            &serde_json::json!({
                "method": "Target.targetCreated",
                "pageProxyId": "proxy-1",
                "params": {
                    "targetInfo": {
                        "targetId": "t-provisional",
                        "type": "page",
                        "isProvisional": true
                    }
                }
            }),
        )
        .await;
        let _ = page_events.recv().await;
        assert_eq!(
            Some(TargetId::new("t-provisional")),
            targets.borrow().provisional
        );

        send_frame(
            &mut wired.browser,
            &serde_json::json!({
                "method": "Target.targetDestroyed",
                "pageProxyId": "proxy-1",
                "params": {"targetId": "t-provisional", "crashed": false}
            }),
        )
        .await;
        let _ = page_events.recv().await;
        assert_eq!(None, targets.borrow().provisional);
        assert_eq!(Some(TargetId::new("t-1")), targets.borrow().active);

        wired.connection.close().await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn committing_a_provisional_target_fails_pending_calls_on_the_old_target_immediately() {
        let mut wired = wire(LIMIT);
        let proxy = PageProxyId("proxy-1".to_owned());
        send_frame(
            &mut wired.browser,
            &serde_json::json!({
                "method": "Playwright.pageProxyCreated",
                "params": {"browserContextId": "ctx-1", "pageProxyId": "proxy-1"}
            }),
        )
        .await;
        send_frame(
            &mut wired.browser,
            &serde_json::json!({
                "method": "Target.targetCreated",
                "pageProxyId": "proxy-1",
                "params": {"targetInfo": {"targetId": "t-1", "type": "page"}}
            }),
        )
        .await;
        let _ = wired.events.recv().await;
        let (mut page_events, targets) = wired.connection.claim_page(&proxy).unwrap();
        let _ = page_events.recv().await;

        let pending = wired
            .connection
            .call_active_target(&proxy, &page::Enable {});
        let (outcome, ()) = tokio::join!(tokio::time::timeout(PROMPT, pending), async {
            let sent = read_frame(&mut wired.commands).await;
            send_frame(
                &mut wired.browser,
                &serde_json::json!({"id": sent["id"], "pageProxyId": "proxy-1", "result": {}}),
            )
            .await;
            send_frame(
                &mut wired.browser,
                &serde_json::json!({
                    "method": "Target.didCommitProvisionalTarget",
                    "pageProxyId": "proxy-1",
                    "params": {"oldTargetId": "t-1", "newTargetId": "t-2"}
                }),
            )
            .await;
        });
        assert_eq!(
            Err(Error::TargetDestroyed {
                target_id: TargetId::new("t-1"),
                crashed: false,
            }),
            outcome.unwrap()
        );
        assert_eq!(Some(TargetId::new("t-2")), targets.borrow().active);

        wired.connection.close().await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn unread_events_disconnect_at_the_backlog_limit() {
        let mut wired = wire(128);
        let event = br#"{"method":"Playwright.downloadFinished","params":{"uuid":"u","error":""}}"#;
        let mut flood = Vec::new();
        for _ in 0..4 {
            flood.extend_from_slice(event);
            flood.push(0);
        }
        let (failed, written) = tokio::join!(
            tokio::time::timeout(
                PROMPT,
                wired.connection.call_browser(&playwright::GetInfo {})
            ),
            wired.browser.write_all(&flood)
        );
        written.unwrap();
        assert_eq!(
            Err(Error::Disconnected(Disconnect::Backlog { limit: 128 })),
            failed.unwrap().map(|_| ())
        );
    }
}
