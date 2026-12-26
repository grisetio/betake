use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use betake_adapter_protocol::types::{
    AdapterError, BrowserMode as ProtocolBrowserMode, Capabilities, EngineInfo,
    LaunchConfiguration as ProtocolLaunchConfiguration, MachineReport, StreamEndReason,
};
use betake_adapter_protocol::{
    AdapterSession, Call, Event, FromBroker, Incoming, MINORS, Outcome, RequestId, Responder,
    StreamId,
};
use betake_core::supervision::SupervisionPolicy;
use betake_firefox::addon_files::read_addons;
use betake_firefox::launch::{
    Browser as LaunchBrowser, BrowserMode as FirefoxBrowserMode, Build,
    LaunchConfiguration as FirefoxLaunchConfiguration, PatchedBuild, Platform as LaunchPlatform,
    Release, launch_configuration, read_release,
};
use betake_firefox::state::Bookkeeping;
use betake_firefox::wire::command::{Command as FirefoxCommand, FrameSource};
use betake_firefox::wire::json::Json as WireJson;
use betake_protocol::{Integer, Object, Value};
use tokio::sync::{Mutex, Notify, Semaphore};

use crate::channel::{ExtensionChannel, Pending};
use crate::clock::Stopwatch;
use crate::config::Config;
use crate::extension_wire::failure;
use crate::failure::Failure;
use crate::handoff::HandoffState;
use crate::input::{InputGate, InputState};
use crate::lifecycle::{Browser, find_app_checked, system_machine};
use crate::outbox::{Outbox, StreamPush};
use crate::private::{BrowserKind, PrivateBrowser, PrivateJars, PrivateState};
use crate::request::Request;
use crate::tabs::Tabs;

const MAX_CONCURRENT_REDACTIONS: usize = 8;
const UNASKED_TIMEOUT_MS: u64 = 30_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Continue,
    Stop,
}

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
    pub(crate) private: RefCell<PrivateBrowser>,
    pub(crate) private_state: RefCell<PrivateState>,
    pub(crate) private_jars: RefCell<PrivateJars>,
    pub(crate) private_lock: Arc<Mutex<()>>,
    pub(crate) private_jar_lock: Arc<Mutex<()>>,
    pub(crate) tabs: RefCell<Tabs>,
    pub(crate) bookkeeping: RefCell<Bookkeeping>,
    pub(crate) private_bookkeeping: RefCell<Bookkeeping>,
    pub(crate) input: RefCell<InputState>,
    pub(crate) input_gate: InputGate,
    pub(crate) responses_changed: Notify,
    pub(crate) redactions: Arc<Semaphore>,
    pub(crate) activity: Notify,
    pub(crate) handoff: RefCell<HandoffState>,
    clock: Stopwatch,
    last_configuration: RefCell<Option<Option<ProtocolLaunchConfiguration>>>,
    stopped_configuration: RefCell<Option<ProtocolLaunchConfiguration>>,
    running_configuration: RefCell<Option<ProtocolLaunchConfiguration>>,
    pinned_release: RefCell<Option<Release>>,
}

impl Adapter {
    pub fn new(config: Config, outbox: Outbox) -> Rc<Self> {
        let machine = system_machine(&config);
        let browser = Browser::new_with_machine(&config, machine.clone());
        let private = PrivateBrowser::new(&config, machine);
        Self::with_browsers(
            config,
            outbox,
            browser,
            private,
            SupervisionPolicy::default(),
        )
    }

    #[cfg(test)]
    pub(crate) fn with_browser(config: Config, outbox: Outbox, browser: Browser) -> Rc<Self> {
        let private = PrivateBrowser::new(&config, None);
        Self::with_browsers(
            config,
            outbox,
            browser,
            private,
            SupervisionPolicy::default(),
        )
    }

    pub(crate) fn with_browsers(
        config: Config,
        outbox: Outbox,
        browser: Browser,
        private: PrivateBrowser,
        supervision: SupervisionPolicy,
    ) -> Rc<Self> {
        let (version, pinned_release, stopped_configuration) = initial_installation(&config);
        let engine = EngineInfo {
            name: config.engine.clone(),
            version,
        };
        let idle_stop = config.private_idle_stop;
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
            browser: RefCell::new(browser),
            private: RefCell::new(private),
            private_state: RefCell::new(PrivateState::new(idle_stop, supervision)),
            private_jars: RefCell::new(PrivateJars::default()),
            private_lock: Arc::new(Mutex::new(())),
            private_jar_lock: Arc::new(Mutex::new(())),
            tabs: RefCell::new(Tabs::default()),
            bookkeeping: RefCell::new(Bookkeeping::default()),
            private_bookkeeping: RefCell::new(Bookkeeping::default()),
            input: RefCell::new(InputState::default()),
            input_gate: InputGate::default(),
            responses_changed: Notify::new(),
            redactions: Arc::new(Semaphore::new(MAX_CONCURRENT_REDACTIONS)),
            activity: Notify::new(),
            handoff: RefCell::new(HandoffState::default()),
            clock: Stopwatch::start(),
            last_configuration: RefCell::new(None),
            stopped_configuration: RefCell::new(stopped_configuration),
            running_configuration: RefCell::new(None),
            pinned_release: RefCell::new(pinned_release),
        })
    }

    pub(crate) fn bookkeeping_for(&self, browser: BrowserKind) -> &RefCell<Bookkeeping> {
        match browser {
            BrowserKind::Main => &self.bookkeeping,
            BrowserKind::Private => &self.private_bookkeeping,
        }
    }

    pub(crate) fn pinned_release(&self) -> Option<Release> {
        self.pinned_release.borrow().clone()
    }

    pub(crate) fn pin_release_if_unset(&self, release: &Release) {
        let mut pinned = self.pinned_release.borrow_mut();
        if pinned.is_none() {
            *pinned = Some(release.clone());
        }
    }

    pub(crate) fn set_launch_configurations(
        &self,
        stopped: Option<ProtocolLaunchConfiguration>,
        running: Option<ProtocolLaunchConfiguration>,
    ) {
        *self.stopped_configuration.borrow_mut() = stopped;
        *self.running_configuration.borrow_mut() = running;
        self.sync_launch_configuration();
    }

    pub(crate) fn clear_running_configuration(&self) {
        *self.running_configuration.borrow_mut() = None;
        self.sync_launch_configuration();
    }

    pub(crate) fn is_active_channel_for(
        &self,
        browser: BrowserKind,
        channel: &Rc<ExtensionChannel>,
    ) -> bool {
        let active = match browser {
            BrowserKind::Main => self.browser.borrow().channel(),
            BrowserKind::Private => self.private.borrow().channel(),
        };
        active.is_some_and(|active| Rc::ptr_eq(&active, channel))
    }

    pub(crate) fn stream_source_for(&self, browser: BrowserKind) -> FrameSource {
        match browser {
            BrowserKind::Main => self.browser.borrow().stream_source(),
            BrowserKind::Private => self.private.borrow().stream_source(),
        }
    }

    pub(crate) fn is_closing(&self) -> bool {
        self.closing.get()
    }

    pub(crate) fn is_request_cancelled(&self, id: RequestId) -> bool {
        self.session.borrow().is_cancelled(id)
    }

    pub(crate) fn emit_stream(&self, stream: StreamId, event: Event, limit: usize) -> StreamPush {
        self.emit_stream_tagged(stream, event, limit, 0, false)
    }

    pub(crate) fn emit_stream_tagged(
        &self,
        stream: StreamId,
        event: Event,
        limit: usize,
        tag: u8,
        replace_same_tag_only: bool,
    ) -> StreamPush {
        if self.closing.get() {
            return StreamPush::Closed;
        }
        self.flush();
        let name = event.name();
        let encoded = {
            let mut session = self.session.borrow_mut();
            if let Err(error) = session.event(event) {
                eprintln!("betake-firefox-adapter: event {name} was not sent: {error}");
                return StreamPush::Closed;
            }
            session.poll_transmit()
        };
        match encoded {
            Some(encoded) => {
                self.outbox
                    .push_stream_tagged(stream, encoded, limit, tag, replace_same_tag_only)
            }
            None => StreamPush::Closed,
        }
    }

    pub(crate) fn purge_stream(&self, stream: StreamId) -> usize {
        self.outbox.purge(stream)
    }

    pub(crate) fn stream_queued(&self, stream: StreamId) -> usize {
        self.outbox.stream_queued(stream)
    }

    pub(crate) fn sync_launch_configuration(&self) {
        if self.closing.get() {
            return;
        }
        let current = self
            .running_configuration
            .borrow()
            .clone()
            .or_else(|| self.stopped_configuration.borrow().clone());
        let changed = self.last_configuration.borrow().as_ref() != Some(&current);
        if changed {
            *self.last_configuration.borrow_mut() = Some(current.clone());
            self.emit(Event::LaunchConfiguration {
                configuration: current,
            });
        }
    }

    pub(crate) fn emit_machine_reports(&self, reports: Vec<MachineReport>) {
        for report in reports {
            self.emit(Event::MachineReport { report });
        }
    }

    pub fn feed(self: &Rc<Self>, data: &[u8]) -> Flow {
        self.session.borrow_mut().extend(data);
        loop {
            let message = self.session.borrow_mut().poll_message();
            self.flush();
            match message {
                Ok(Some(FromBroker::Welcomed(_))) => self.sync_launch_configuration(),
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
        let succeeded = outcome.is_ok();
        self.requests.borrow_mut().remove(&id);
        self.settled.notify_waiters();
        if self.closing.get() {
            self.handoff.borrow_mut().discard_pending_open_frames(id);
            return;
        }
        let answered = self.session.borrow_mut().answer(responder, outcome);
        if let Err(error) = answered {
            eprintln!("betake-firefox-adapter: the result of request {id} was replaced: {error}");
        }
        self.flush();
        if succeeded {
            self.flush_opening_frames(id);
        } else {
            self.handoff.borrow_mut().discard_pending_open_frames(id);
        }
    }

    pub(crate) fn run_now<C: Call>(
        &self,
        incoming: Incoming<C>,
        operation: impl FnOnce(&Self, C, RequestId) -> Result<C::Output, Failure>,
    ) {
        let Incoming { call, responder } = incoming;
        let id = responder.id();
        let outcome = operation(self, call, id);
        self.finish(responder, outcome.map_err(AdapterError::from));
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
        let request = Rc::new(Request::received(responder.id(), responder.deadline()));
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

    pub async fn shut_down(self: &Rc<Self>) {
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
        self.end_all_streams(StreamEndReason::EngineStopped).await;
        let (main, _) = tokio::join!(self.close_browser(), self.stop_private());
        if let Err(failure) = main {
            eprintln!("betake-firefox-adapter: {failure}");
        }
    }

    pub(crate) async fn closed(&self) {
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
            () = request.deadline().elapsed() => Err(Failure::DeadlineExpired),
        }
    }

    pub(crate) async fn cancellable<T>(
        &self,
        request: &Request,
        work: impl Future<Output = T>,
    ) -> Result<T, Failure> {
        tokio::select! {
            biased;
            done = work => Ok(done),
            () = request.cancel.observed() => Err(Failure::Cancelled),
            () = self.closed() => Err(Failure::Cancelled),
        }
    }

    pub(crate) fn channel(&self) -> Result<Rc<ExtensionChannel>, Failure> {
        self.channel_for(BrowserKind::Main)
    }

    pub(crate) fn channel_for(
        &self,
        browser: BrowserKind,
    ) -> Result<Rc<ExtensionChannel>, Failure> {
        match browser {
            BrowserKind::Main => self
                .browser
                .borrow()
                .channel()
                .filter(|channel| channel.is_open())
                .ok_or(Failure::NotRunning),
            BrowserKind::Private => {
                let private = self.private.borrow();
                if !private.is_running() {
                    return Err(Failure::NotRunning);
                }
                private.channel().ok_or(Failure::NotRunning)
            }
        }
    }

    pub(crate) fn send_unasked_on(&self, browser: BrowserKind, command: &FirefoxCommand) {
        if let Ok(channel) = self.channel_for(browser) {
            let _ = channel.request_command_with_timeout(command, Some(UNASKED_TIMEOUT_MS));
        }
    }

    pub(crate) fn post_on(
        &self,
        browser: BrowserKind,
        method: &str,
        params: Object,
    ) -> Result<Pending, Failure> {
        Ok(self.channel_for(browser)?.request(method, params)?)
    }

    pub(crate) fn send_on(
        &self,
        browser: BrowserKind,
        request: &Request,
        method: &str,
        params: Object,
    ) -> Result<Pending, Failure> {
        admitted(request)?;
        self.post_on(browser, method, params)
    }

    pub(crate) async fn awaited(
        &self,
        request: &Request,
        pending: &mut Pending,
    ) -> Result<Result<WireJson, Failure>, Failure> {
        self.bounded(request, async {
            let reply = if request.deadline().is_bounded() {
                pending.reply().await
            } else {
                match crate::clock::within(
                    Duration::from_millis(betake_core::navigation::UNBOUND_ENGINE_TIMEOUT_MS),
                    pending.reply(),
                )
                .await
                {
                    Some(reply) => reply,
                    None => return Err(Failure::DeadlineExpired),
                }
            };
            Ok(match reply {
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
    ) -> Result<WireJson, Failure> {
        self.awaited(request, pending).await?
    }

    pub(crate) async fn exchange_on(
        &self,
        browser: BrowserKind,
        request: &Request,
        method: &str,
        params: Object,
    ) -> Result<WireJson, Failure> {
        let mut pending = self.send_on(browser, request, method, params)?;
        let answered = self.answer(request, &mut pending).await;
        if answered.is_err() {
            pending.abandon();
        }
        answered
    }

    pub(crate) async fn exchange(
        &self,
        request: &Request,
        method: &str,
        params: Object,
    ) -> Result<WireJson, Failure> {
        self.exchange_on(BrowserKind::Main, request, method, params)
            .await
    }

    pub(crate) async fn changed_until(&self, mut reached: impl FnMut(&Self) -> bool) {
        loop {
            let changed = self.activity.notified();
            if reached(self) {
                return;
            }
            changed.await;
        }
    }

    pub(crate) fn now(&self) -> Duration {
        self.clock.elapsed()
    }

    pub(crate) fn clock(&self) -> Stopwatch {
        self.clock
    }

    pub(crate) async fn sleep_until(&self, elapsed: Duration) {
        self.clock.sleep_until(elapsed).await;
    }

    pub(crate) fn reset_browser_tabs(&self, browser: BrowserKind) {
        let _ = self.detach_browser_streams(browser, StreamEndReason::EngineStopped);
        let removed = self.tabs.borrow_mut().clear_browser(browser);
        {
            let mut input = self.input.borrow_mut();
            let mut handoff = self.handoff.borrow_mut();
            for tab_id in removed {
                input.forget(&tab_id);
                handoff.forget_tab(&tab_id);
            }
        }
        self.bookkeeping_for(browser).borrow_mut().reset();
        self.responses_changed.notify_waiters();
        self.activity.notify_waiters();
    }

    pub(crate) async fn call_command_on(
        &self,
        browser: BrowserKind,
        request: &Request,
        command: &FirefoxCommand,
    ) -> Result<WireJson, Failure> {
        let channel = self.channel_for(browser)?;
        self.call_command_on_channel(&channel, request, command)
            .await
    }

    pub(crate) async fn call_command_on_channel(
        &self,
        channel: &Rc<ExtensionChannel>,
        request: &Request,
        command: &FirefoxCommand,
    ) -> Result<WireJson, Failure> {
        admitted(request)?;
        if !channel.is_open() {
            return Err(Failure::NotRunning);
        }
        let budget = request.deadline().remaining_ms();
        let mut pending = channel.request_command_with_timeout(command, Some(budget))?;
        let answered = self.answer(request, &mut pending).await;
        if answered.is_err() {
            pending.abandon();
        }
        answered
    }
}

pub(crate) fn to_protocol_configuration(
    configuration: &FirefoxLaunchConfiguration,
) -> ProtocolLaunchConfiguration {
    ProtocolLaunchConfiguration {
        browser_mode: match configuration.browser_mode {
            FirefoxBrowserMode::Headed => ProtocolBrowserMode::Headed,
            FirefoxBrowserMode::Headless => ProtocolBrowserMode::Headless,
        },
        browser_build: configuration.browser_build.clone(),
        addons: configuration.addons.clone(),
        identity_digest: configuration.identity_digest.clone(),
    }
}

fn initial_installation(
    config: &Config,
) -> (String, Option<Release>, Option<ProtocolLaunchConfiguration>) {
    if config.scripted_browser.is_some() {
        return (String::new(), None, None);
    }
    let platform = LaunchPlatform::current();
    let Ok(app) = find_app_checked(&config.browser_dir, platform) else {
        return (String::new(), None, None);
    };
    let Ok(release) = read_release(&app, platform) else {
        return (String::new(), None, None);
    };
    let version = release.version.clone();
    let configuration = read_addons(&config.addon_paths, config.disable_addons)
        .ok()
        .map(|addons| {
            let build = if config.is_patched() {
                Build::Patched(Box::new(PatchedBuild {
                    app,
                    gates: config.patch_gates.clone(),
                    identity: config.machine_identity.clone(),
                }))
            } else {
                Build::Signed
            };
            to_protocol_configuration(&launch_configuration(
                &build,
                &release,
                addons.ids(),
                LaunchBrowser::Stopped,
            ))
        });
    (version, Some(release), configuration)
}

pub(crate) fn budgeted(request: &Request, mut params: Object) -> Object {
    let budget = request.deadline().remaining_ms();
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
    if request.deadline().expired() {
        return Err(Failure::DeadlineExpired);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::path::PathBuf;
    use std::sync::Mutex as StdMutex;

    use betake_adapter_protocol::{BrokerSession, DeadlineMs, FromAdapter, ops};
    use betake_firefox::launch::{PatchGates, Prefs};
    use betake_profile_guard::ShutdownPolicy;
    use tokio::task::LocalSet;

    use super::*;

    struct SharedBuffer(Arc<StdMutex<Vec<u8>>>);

    impl io::Write for SharedBuffer {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn test_config() -> Config {
        Config {
            data_dir: PathBuf::new(),
            runtime_dir: PathBuf::new(),
            browser_dir: PathBuf::new(),
            addon_paths: Vec::new(),
            disable_addons: true,
            phishing_list: None,
            engine: "firefox-patched".to_owned(),
            release_line: "rapid".to_owned(),
            expected_release: None,
            firefox_prefs: Prefs::new(),
            refuse_nonlocal_connections: false,
            machine_identity: None,
            browser_output: None,
            private_idle_stop: Duration::from_secs(60),
            firefox_app_copy_dir: None,
            isolated_test_root: None,
            profile_dir: None,
            profile_authority_path: None,
            channel_parent: None,
            patch_gates: PatchGates::default(),
            launch_timeout: Duration::from_secs(90),
            handshake_timeout: Duration::from_secs(10),
            shutdown_policy: ShutdownPolicy::default(),
            scripted_browser: Some(PathBuf::from("/no/scripted")),
        }
    }

    fn drain(broker: &mut BrokerSession) -> Vec<u8> {
        let mut bytes = Vec::new();
        while let Some(encoded) = broker.poll_transmit() {
            for chunk in encoded.chunks() {
                bytes.extend_from_slice(chunk);
            }
        }
        broker.transmitted();
        bytes
    }

    fn read_outcomes(
        broker: &mut BrokerSession,
        buffer: &Arc<StdMutex<Vec<u8>>>,
    ) -> Vec<FromAdapter> {
        let bytes = std::mem::take(&mut *buffer.lock().unwrap());
        broker.extend(&bytes);
        let mut events = Vec::new();
        while let Some(message) = broker.poll_message().unwrap() {
            events.push(message);
        }
        events
    }

    #[tokio::test(start_paused = true)]
    async fn an_undated_request_survives_past_ten_seconds_while_a_dated_one_expires() {
        LocalSet::new()
            .run_until(async {
                let output = Arc::new(StdMutex::new(Vec::new()));
                let outbox = Outbox::start(SharedBuffer(Arc::clone(&output))).unwrap();
                let adapter = Adapter::new(test_config(), outbox.clone());
                let mut broker = BrokerSession::new(MINORS.to_vec()).unwrap();
                assert_eq!(adapter.feed(&drain(&mut broker)), Flow::Continue);
                outbox.wait_idle();
                let _ = read_outcomes(&mut broker, &output);

                let held = Arc::clone(&adapter.lifecycle).lock_owned().await;
                let undated = broker.send(ops::Stop {}, None).unwrap();
                let dated = broker
                    .send(ops::Stop {}, Some(DeadlineMs::new(500).unwrap()))
                    .unwrap();
                assert_eq!(adapter.feed(&drain(&mut broker)), Flow::Continue);

                tokio::time::sleep(Duration::from_secs(15)).await;
                drop(held);
                for _ in 0..10 {
                    tokio::task::yield_now().await;
                }
                adapter.shut_down().await;
                outbox.wait_idle();

                let messages = read_outcomes(&mut broker, &output);
                let mut undated_result = None;
                let mut dated_result = None;
                let mut undated = Some(undated);
                let mut dated = Some(dated);
                for message in messages {
                    if let FromAdapter::Completed(mut completion) = message {
                        if let Some(ticket) = undated.take() {
                            match ticket.claim(completion) {
                                Ok(outcome) => {
                                    undated_result = Some(outcome);
                                    continue;
                                }
                                Err(returned) => {
                                    undated = Some(ticket);
                                    completion = returned;
                                }
                            }
                        }
                        if let Some(ticket) = dated.take() {
                            match ticket.claim(completion) {
                                Ok(outcome) => dated_result = Some(outcome),
                                Err(_) => dated = Some(ticket),
                            }
                        }
                    }
                }

                assert_eq!(undated_result, Some(Ok(())));
                assert_eq!(dated_result, Some(Err(AdapterError::DeadlineExpired)));
            })
            .await;
    }
}
