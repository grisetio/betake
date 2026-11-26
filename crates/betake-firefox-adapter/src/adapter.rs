use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use betake_adapter_protocol::types::{AdapterError, Capabilities, EngineInfo};
use betake_adapter_protocol::{
    AdapterSession, Call, DeadlineMs, Event, FromBroker, Incoming, MINORS, Outcome, RequestId,
    Responder,
};
use betake_protocol::{Integer, Object, Value};
use tokio::sync::{Mutex, Notify};

use crate::channel::{ExtensionChannel, Pending};
use crate::config::Config;
use crate::extension_wire::failure;
use crate::failure::Failure;
use crate::lifecycle::Browser;
use crate::outbox::Outbox;
use crate::request::Request;
use crate::tabs::Tabs;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Continue,
    Stop,
}

#[derive(Debug)]
pub struct Adapter {
    pub(crate) config: Config,
    session: RefCell<AdapterSession>,
    outbox: Outbox,
    requests: RefCell<BTreeMap<RequestId, Rc<Request>>>,
    settled: Notify,
    closing: Cell<bool>,
    closed: Notify,
    pub(crate) lifecycle: Arc<Mutex<()>>,
    pub(crate) browser: RefCell<Browser>,
    pub(crate) tabs: RefCell<Tabs>,
}

impl Adapter {
    pub fn new(config: Config, outbox: Outbox) -> Rc<Self> {
        let engine = EngineInfo {
            name: config.engine.clone(),
            version: String::new(),
        };
        Rc::new(Self {
            config,
            session: RefCell::new(AdapterSession::new(
                engine,
                Capabilities::all(),
                MINORS.to_vec(),
            )),
            outbox,
            requests: RefCell::new(BTreeMap::new()),
            settled: Notify::new(),
            closing: Cell::new(false),
            closed: Notify::new(),
            lifecycle: Arc::new(Mutex::new(())),
            browser: RefCell::new(Browser::default()),
            tabs: RefCell::new(Tabs::default()),
        })
    }

    pub fn feed(self: &Rc<Self>, data: &[u8]) -> Flow {
        self.session.borrow_mut().extend(data);
        loop {
            let message = self.session.borrow_mut().poll_message();
            self.flush();
            match message {
                Ok(Some(FromBroker::Welcomed(_))) => self.emit(Event::LaunchConfiguration {
                    configuration: None,
                }),
                Ok(Some(FromBroker::Call(received))) => self.dispatch(received),
                Ok(Some(FromBroker::Cancel(id))) => self.cancel(id),
                Ok(Some(FromBroker::Refused(_))) => return Flow::Stop,
                Ok(Some(FromBroker::Violation(notice))) => {
                    eprintln!(
                        "betake-firefox-adapter: the broker reported a violation: {}: {}",
                        notice.reason, notice.detail
                    );
                    return Flow::Stop;
                }
                Ok(None) => return Flow::Continue,
                Err(violation) => {
                    eprintln!(
                        "betake-firefox-adapter: the broker violated the protocol: {violation}"
                    );
                    return Flow::Stop;
                }
            }
        }
    }

    fn flush(&self) {
        let mut session = self.session.borrow_mut();
        while let Some(encoded) = session.poll_transmit() {
            self.outbox.push(encoded);
        }
    }

    pub(crate) fn emit(&self, event: Event) {
        if self.closing.get() {
            return;
        }
        let name = event.name();
        let sent = self.session.borrow_mut().event(event);
        if let Err(error) = sent {
            eprintln!("betake-firefox-adapter: event {name} was not sent: {error}");
        }
        self.flush();
    }

    fn cancel(&self, id: RequestId) {
        if let Some(request) = self.requests.borrow().get(&id) {
            request.cancel.raise();
        }
    }

    fn finish<C: Call>(&self, responder: Responder<C>, outcome: Outcome<C::Output>) {
        let id = responder.id();
        self.requests.borrow_mut().remove(&id);
        self.settled.notify_waiters();
        if self.closing.get() {
            return;
        }
        let answered = self.session.borrow_mut().answer(responder, outcome);
        if let Err(error) = answered {
            eprintln!("betake-firefox-adapter: the result of request {id} was replaced: {error}");
        }
        self.flush();
    }

    pub(crate) fn refuse<C: Call>(&self, incoming: Incoming<C>) {
        self.finish(
            incoming.responder,
            Err(AdapterError::from(Failure::Unsupported(C::OPERATION))),
        );
    }

    pub(crate) fn run<C, Operation, Running>(
        self: &Rc<Self>,
        incoming: Incoming<C>,
        operation: Operation,
    ) where
        C: Call + 'static,
        Operation: FnOnce(Rc<Self>, Rc<Request>, C) -> Running + 'static,
        Running: Future<Output = Result<C::Output, Failure>> + 'static,
    {
        let Incoming { call, responder } = incoming;
        let request = Rc::new(Request::received(
            responder.id(),
            responder.deadline().unwrap_or(DeadlineMs::UNDATED_CLEANUP),
        ));
        self.requests
            .borrow_mut()
            .insert(request.id, Rc::clone(&request));
        let adapter = Rc::clone(self);
        tokio::task::spawn_local(async move {
            let outcome = match admitted(&request) {
                Ok(()) => operation(Rc::clone(&adapter), request, call).await,
                Err(failure) => Err(failure),
            };
            adapter.finish(responder, outcome.map_err(AdapterError::from));
        });
    }

    pub async fn shut_down(&self) {
        self.closing.set(true);
        self.closed.notify_waiters();
        for request in self.requests.borrow().values() {
            request.cancel.raise();
        }
        loop {
            let settled = self.settled.notified();
            if self.requests.borrow().is_empty() {
                break;
            }
            settled.await;
        }
        let _turn = self.lifecycle.lock().await;
        if let Err(failure) = self.close_browser().await {
            eprintln!("betake-firefox-adapter: {failure}");
        }
    }

    async fn closed(&self) {
        loop {
            let closed = self.closed.notified();
            if self.closing.get() {
                return;
            }
            closed.await;
        }
    }

    pub(crate) async fn bounded<T>(
        &self,
        request: &Request,
        work: impl Future<Output = Result<T, Failure>>,
    ) -> Result<T, Failure> {
        tokio::select! {
            biased;
            done = work => done,
            () = request.cancel.observed() => Err(Failure::Cancelled),
            () = self.closed() => Err(Failure::Cancelled),
            () = request.deadline.elapsed() => Err(Failure::DeadlineExpired),
        }
    }

    pub(crate) fn channel(&self) -> Result<Rc<ExtensionChannel>, Failure> {
        self.browser
            .borrow()
            .channel
            .as_ref()
            .filter(|channel| channel.is_open())
            .cloned()
            .ok_or(Failure::NotRunning)
    }

    pub(crate) fn post(&self, method: &str, params: Object) -> Result<Pending, Failure> {
        Ok(self.channel()?.request(method, params)?)
    }

    pub(crate) fn send(
        &self,
        request: &Request,
        method: &str,
        params: Object,
    ) -> Result<Pending, Failure> {
        admitted(request)?;
        self.post(method, params)
    }

    pub(crate) async fn awaited(
        &self,
        request: &Request,
        pending: &mut Pending,
    ) -> Result<Result<Value, Failure>, Failure> {
        self.bounded(request, async {
            Ok(match pending.reply().await {
                Ok(Ok(value)) => Ok(value),
                Ok(Err(error)) => Err(failure(&error)),
                Err(_) => Err(Failure::ChannelLost),
            })
        })
        .await
    }

    pub(crate) async fn answer(
        &self,
        request: &Request,
        pending: &mut Pending,
    ) -> Result<Value, Failure> {
        self.awaited(request, pending).await?
    }

    pub(crate) async fn exchange(
        &self,
        request: &Request,
        method: &str,
        params: Object,
    ) -> Result<Value, Failure> {
        let mut pending = self.send(request, method, params)?;
        let answered = self.answer(request, &mut pending).await;
        if answered.is_err() {
            pending.abandon();
        }
        answered
    }

    pub(crate) async fn call(
        &self,
        request: &Request,
        method: &str,
        params: Object,
    ) -> Result<Value, Failure> {
        self.exchange(request, method, budgeted(request, params))
            .await
    }
}

pub(crate) fn budgeted(request: &Request, mut params: Object) -> Object {
    let budget = request.deadline.remaining_ms();
    params.insert(
        "timeoutMs",
        Value::Integer(Integer::from(i64::try_from(budget).unwrap_or(i64::MAX))),
    );
    params
}

pub(crate) fn admitted(request: &Request) -> Result<(), Failure> {
    if request.cancel.observe() {
        return Err(Failure::Cancelled);
    }
    if request.deadline.expired() {
        return Err(Failure::DeadlineExpired);
    }
    Ok(())
}
