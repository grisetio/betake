use std::collections::{BTreeSet, HashMap};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use betake_adapter_protocol::types::{self, AdapterError};
use betake_adapter_protocol::{
    AnyCall, AnyOutcome, BrokerSession, Call, Completion, DeadlineMs, Event, EventName,
    FromAdapter, MINORS, RequestId, StreamId, TabId, Ticket, Welcome, ops,
};
use serde_json::Value;

use crate::clock;
use crate::engine::{BROKER_BIN_ENV, process_environ};
use crate::process_table::{ProcessRecord, descendants, process_snapshot, profile_follows};
use crate::run::{exit_code, wait_until};

pub const ADAPTER_BIN_ENV: &str = "BETAKE_FIREFOX_ADAPTER_BIN";
pub const ADAPTER_NAME: &str = "betake-firefox-adapter";
pub const READ_BYTES: usize = 1024 * 1024;
pub const EXIT: Duration = Duration::from_secs(60);
pub const HELLO: Duration = Duration::from_secs(30);
pub const EVENT: Duration = Duration::from_secs(30);
pub const CALL_GUARD: Duration = Duration::from_secs(600);

#[derive(Debug, thiserror::Error)]
pub enum LiveAdapterError {
    #[error("{0}")]
    Gone(String),
    #[error("{operation} failed: {error:?}")]
    Failed {
        operation: &'static str,
        error: AdapterError,
    },
    #[error("{0} did not arrive in time")]
    Timeout(String),
    #[error("{path}: {source}")]
    File { path: PathBuf, source: io::Error },
    #[error("the adapter request could not be sent: {0}")]
    Send(String),
}

impl LiveAdapterError {
    fn file(path: &Path, source: io::Error) -> Self {
        Self::File {
            path: path.to_path_buf(),
            source,
        }
    }
}

pub fn adapter_program(environ: &crate::engine::Environ) -> Result<PathBuf, LiveAdapterError> {
    if let Some(named) = environ
        .get(ADAPTER_BIN_ENV)
        .filter(|named| !named.is_empty())
    {
        let executable = std::path::absolute(named).unwrap_or_else(|_| PathBuf::from(named));
        if !executable.is_file() {
            return Err(LiveAdapterError::Gone(format!(
                "{ADAPTER_BIN_ENV} names no file: {}",
                executable.display()
            )));
        }
        return Ok(executable);
    }
    if let Some(broker) = environ
        .get(BROKER_BIN_ENV)
        .filter(|broker| !broker.is_empty())
    {
        let broker = std::path::absolute(broker).unwrap_or_else(|_| PathBuf::from(broker));
        return Ok(broker.with_file_name(ADAPTER_NAME));
    }
    Err(LiveAdapterError::Gone(format!(
        "{ADAPTER_BIN_ENV} is unset; run devenv shell -- ci/tier1 unit or devenv shell -- ci/live, which build {ADAPTER_NAME} with cargo, or set {ADAPTER_BIN_ENV} to a {ADAPTER_NAME} binary"
    )))
}

enum Arrival {
    Chunk(Vec<u8>),
    Ended,
}

fn read_into(mut source: impl Read + Send + 'static) -> (Receiver<Arrival>, JoinHandle<()>) {
    let (sender, receiver) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut buffer = vec![0_u8; READ_BYTES];
        loop {
            match source.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    let chunk = buffer.get(..read).unwrap_or_default().to_vec();
                    if sender.send(Arrival::Chunk(chunk)).is_err() {
                        return;
                    }
                }
            }
        }
        let _ = sender.send(Arrival::Ended);
    });
    (receiver, reader)
}

type Deliver = Box<dyn FnMut(&Event)>;

struct Link {
    session: BrokerSession,
    input: Option<Box<dyn Write>>,
    arrivals: Receiver<Arrival>,
    reader: Option<JoinHandle<()>>,
    ended: bool,
}

pub struct LiveAdapter {
    pub config: Value,
    pub config_path: PathBuf,
    pub program: PathBuf,
    pub log_path: PathBuf,
    pub welcome: Option<Welcome>,
    pub events: Vec<Event>,
    pub tab_ids: Vec<TabId>,
    process: Option<Child>,
    link: Option<Link>,
    completions: HashMap<RequestId, Completion>,
    closing: HashMap<RequestId, TabId>,
    streams: HashMap<StreamId, Deliver>,
    handlers: HashMap<EventName, Deliver>,
    page_loads: HashMap<TabId, Vec<types::PageLoad>>,
    file_choosers: BTreeSet<TabId>,
    dialogs: HashMap<TabId, Vec<types::Dialog>>,
    open_dialogs: HashMap<TabId, types::Dialog>,
    held_pointers: HashMap<TabId, Option<types::Point>>,
    launch_configuration: Option<types::LaunchConfiguration>,
    lost: Option<String>,
}

impl LiveAdapter {
    pub fn new(
        config: Value,
        config_path: PathBuf,
        program: Option<PathBuf>,
        log_path: Option<PathBuf>,
    ) -> Result<Self, LiveAdapterError> {
        let program = match program {
            Some(program) => program,
            None => adapter_program(&process_environ())?,
        };
        let log_path = log_path.unwrap_or_else(|| config_path.with_extension("log"));
        Ok(Self::built(config, config_path, program, log_path))
    }

    pub fn dormant() -> Self {
        Self::built(Value::Null, PathBuf::new(), PathBuf::new(), PathBuf::new())
    }

    fn built(config: Value, config_path: PathBuf, program: PathBuf, log_path: PathBuf) -> Self {
        Self {
            config,
            config_path,
            program,
            log_path,
            welcome: None,
            events: Vec::new(),
            tab_ids: Vec::new(),
            process: None,
            link: None,
            completions: HashMap::new(),
            closing: HashMap::new(),
            streams: HashMap::new(),
            handlers: HashMap::new(),
            page_loads: HashMap::new(),
            file_choosers: BTreeSet::new(),
            dialogs: HashMap::new(),
            open_dialogs: HashMap::new(),
            held_pointers: HashMap::new(),
            launch_configuration: None,
            lost: None,
        }
    }

    pub fn profile_dir(&self) -> PathBuf {
        self.config
            .get("profile_dir")
            .and_then(Value::as_str)
            .map(PathBuf::from)
            .unwrap_or_default()
    }

    pub fn running(&mut self) -> bool {
        match self.process.as_mut() {
            Some(process) => matches!(process.try_wait(), Ok(None)),
            None => self.link.as_ref().is_some_and(|link| !link.ended),
        }
    }

    pub fn adapter_pid(&self) -> Option<u32> {
        self.process.as_ref().map(Child::id)
    }

    fn write_config(&self) -> Result<(), LiveAdapterError> {
        if let Some(root) = self
            .config
            .get("isolated_test_root")
            .and_then(Value::as_str)
        {
            let root = Path::new(root);
            crate::broker::private_directory(root)
                .map_err(|error| LiveAdapterError::Gone(error.to_string()))?;
        }
        if let Some(parent) = self.config_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| LiveAdapterError::file(parent, error))?;
        }
        std::fs::write(&self.config_path, self.config.to_string())
            .map_err(|error| LiveAdapterError::file(&self.config_path, error))?;
        std::fs::set_permissions(&self.config_path, std::fs::Permissions::from_mode(0o600))
            .map_err(|error| LiveAdapterError::file(&self.config_path, error))
    }

    pub fn open(&mut self) -> Result<Welcome, LiveAdapterError> {
        if let Some(welcome) = self.welcome.clone()
            && self.running()
        {
            return Ok(welcome);
        }
        self.write_config()?;
        let log: File = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log_path)
            .map_err(|error| LiveAdapterError::file(&self.log_path, error))?;
        let mut process = Command::new(&self.program)
            .arg("--config")
            .arg(&self.config_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(log))
            .spawn()
            .map_err(|error| LiveAdapterError::file(&self.program, error))?;
        let stdout = process.stdout.take();
        let stdin = process.stdin.take();
        self.process = Some(process);
        match (stdout, stdin) {
            (Some(stdout), Some(stdin)) => self.connect(stdout, stdin),
            (None, _) | (_, None) => Err(LiveAdapterError::Gone(
                "the adapter's pipes did not open".into(),
            )),
        }
    }

    pub fn connect(
        &mut self,
        output: impl Read + Send + 'static,
        input: impl Write + 'static,
    ) -> Result<Welcome, LiveAdapterError> {
        let session = BrokerSession::new(MINORS.to_vec())
            .map_err(|error| LiveAdapterError::Send(error.to_string()))?;
        let (arrivals, reader) = read_into(output);
        self.lost = None;
        self.welcome = None;
        self.link = Some(Link {
            session,
            input: Some(Box::new(input)),
            arrivals,
            reader: Some(reader),
            ended: false,
        });
        self.flush()?;
        let deadline = clock::now() + HELLO;
        loop {
            if let Some(welcome) = self.welcome.clone() {
                return Ok(welcome);
            }
            if let Some(lost) = &self.lost {
                return Err(LiveAdapterError::Gone(lost.clone()));
            }
            if clock::now() >= deadline {
                return Err(LiveAdapterError::Timeout("the adapter's welcome".into()));
            }
            self.pump(deadline);
        }
    }

    pub fn start(&mut self) -> Result<(), LiveAdapterError> {
        self.open()?;
        self.call(ops::Start {}, None)
    }

    pub fn stop(&mut self) -> Result<(), LiveAdapterError> {
        if self.running() {
            let _ = self.call(ops::Stop {}, None);
        }
        self.close()
    }

    pub fn stop_within(&mut self, timeout: Duration) -> bool {
        let deadline = clock::now() + timeout;
        if self.running() {
            let stopped = self
                .send(ops::Stop {}, None)
                .and_then(|ticket| self.await_ticket(ticket, timeout));
            if let Err(LiveAdapterError::Timeout(_)) = stopped {
                let _ = self.close_within(Duration::ZERO);
                return false;
            }
        }
        self.close_within(deadline.saturating_duration_since(clock::now()))
            .is_ok()
    }

    pub fn close(&mut self) -> Result<(), LiveAdapterError> {
        self.close_within(EXIT)
    }

    pub fn close_within(&mut self, limit: Duration) -> Result<(), LiveAdapterError> {
        if let Some(link) = self.link.as_mut() {
            link.input = None;
        }
        let mut result = Ok(());
        if let Some(mut process) = self.process.take() {
            drop(process.stdin.take());
            match wait_until(&mut process, clock::now() + limit) {
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => {
                    let _ = process.kill();
                    let _ = process.wait();
                    result = Err(LiveAdapterError::Timeout("the adapter's exit".into()));
                }
            }
        }
        if let Some(reader) = self.link.take().and_then(|mut link| link.reader.take()) {
            let _ = reader.join();
        }
        self.welcome = None;
        result
    }

    pub fn log_text(&self) -> String {
        std::fs::read(&self.log_path)
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default()
    }

    fn flush(&mut self) -> Result<(), LiveAdapterError> {
        let Some(link) = self.link.as_mut() else {
            return Err(LiveAdapterError::Gone(
                "the adapter's input is closed".into(),
            ));
        };
        let Some(input) = link.input.as_mut() else {
            return Err(LiveAdapterError::Gone(
                "the adapter's input is closed".into(),
            ));
        };
        while let Some(encoded) = link.session.poll_transmit() {
            for chunk in encoded.chunks() {
                input.write_all(chunk).map_err(|error| {
                    LiveAdapterError::Gone(format!("the adapter's input closed: {error}"))
                })?;
            }
            link.session.transmitted();
        }
        input
            .flush()
            .map_err(|error| LiveAdapterError::Gone(format!("the adapter's input closed: {error}")))
    }

    fn pump(&mut self, until: Instant) {
        let Some(link) = self.link.as_mut() else {
            return;
        };
        if link.ended {
            self.lose("the adapter ended".into());
            return;
        }
        let wait = until.saturating_duration_since(clock::now());
        let mut arrivals = Vec::new();
        match link.arrivals.recv_timeout(wait) {
            Ok(arrival) => arrivals.push(arrival),
            Err(RecvTimeoutError::Timeout) => return,
            Err(RecvTimeoutError::Disconnected) => arrivals.push(Arrival::Ended),
        }
        arrivals.extend(link.arrivals.try_iter());
        for arrival in arrivals {
            match arrival {
                Arrival::Chunk(chunk) => {
                    if let Some(link) = self.link.as_mut() {
                        link.session.extend(&chunk);
                    }
                    self.drain_messages();
                }
                Arrival::Ended => {
                    if let Some(link) = self.link.as_mut() {
                        link.ended = true;
                    }
                    let code = self
                        .process
                        .as_mut()
                        .and_then(|process| {
                            wait_until(process, clock::now() + Duration::from_secs(1))
                                .ok()
                                .flatten()
                        })
                        .and_then(exit_code);
                    self.lose(format!("the adapter exited with {code:?}"));
                }
            }
        }
    }

    fn drain_messages(&mut self) {
        loop {
            let Some(link) = self.link.as_mut() else {
                return;
            };
            match link.session.poll_message() {
                Ok(None) => return,
                Ok(Some(message)) => self.arrive(message),
                Err(violation) => {
                    let _ = self.flush();
                    self.lose(format!("the adapter broke the protocol: {violation:?}"));
                    return;
                }
            }
        }
    }

    fn arrive(&mut self, message: FromAdapter) {
        match message {
            FromAdapter::Welcomed(welcome) => self.welcome = Some(welcome),
            FromAdapter::Refused(refused) => self.lose(format!("the adapter sent {refused:?}")),
            FromAdapter::Violation(notice) => self.lose(format!("the adapter sent {notice:?}")),
            FromAdapter::Completed(completion) => {
                self.completions.insert(completion.id(), completion);
            }
            FromAdapter::Event(event) => {
                self.observe(&event);
                self.events.push(event);
            }
        }
    }

    fn lose(&mut self, reason: String) {
        if self.lost.is_none() {
            self.lost = Some(reason);
        }
    }

    fn opened(&mut self, tab_id: &TabId) {
        if !self.tab_ids.contains(tab_id) {
            self.tab_ids.push(tab_id.clone());
        }
    }

    fn closed(&mut self, tab_id: &TabId) {
        self.tab_ids.retain(|known| known != tab_id);
    }

    fn observe(&mut self, event: &Event) {
        match event {
            Event::StreamFrame { stream, .. } | Event::StreamEncoded { stream, .. } => {
                if let Some(deliver) = self.streams.get_mut(stream) {
                    deliver(event);
                }
                return;
            }
            Event::PageLoaded { tab_id, load } => {
                self.page_loads
                    .entry(tab_id.clone())
                    .or_default()
                    .push(load.clone());
            }
            Event::PageOpened { opened } => self.opened(&opened.tab.tab_id),
            Event::PageClosed { tab_id } => {
                self.page_loads.remove(tab_id);
                self.closed(tab_id);
            }
            Event::FileChooserOpened { tab_id } => {
                self.file_choosers.insert(tab_id.clone());
            }
            Event::DialogOpened { tab_id, dialog, .. } => {
                self.dialogs
                    .entry(tab_id.clone())
                    .or_default()
                    .push(dialog.clone());
                self.open_dialogs.insert(tab_id.clone(), dialog.clone());
            }
            Event::DialogClosed { tab_id } => {
                self.open_dialogs.remove(tab_id);
            }
            Event::PointerHeld { tab_id, point } => {
                self.held_pointers.insert(tab_id.clone(), point.clone());
            }
            Event::LaunchConfiguration { configuration } => {
                self.launch_configuration.clone_from(configuration);
            }
            Event::MachineReport { .. }
            | Event::TabNavigated { .. }
            | Event::DocumentChanged { .. }
            | Event::NetworkRequestStarted { .. }
            | Event::NetworkRequestEnded { .. }
            | Event::InputVisible { .. }
            | Event::DownloadStarted { .. }
            | Event::ExternalAppRequested { .. }
            | Event::PrintRequested { .. }
            | Event::StreamEnded { .. } => {}
        }
        if let Some(handler) = self.handlers.get_mut(&event.name()) {
            handler(event);
        }
    }

    pub fn call<C: Call>(
        &mut self,
        call: C,
        deadline: Option<DeadlineMs>,
    ) -> Result<C::Output, LiveAdapterError> {
        let ticket = self.send(call, deadline)?;
        self.await_ticket(ticket, CALL_GUARD)
    }

    pub fn send<C: Call>(
        &mut self,
        call: C,
        deadline: Option<DeadlineMs>,
    ) -> Result<Ticket<C>, LiveAdapterError> {
        let closing = if let AnyCall::CloseTab(close) = call.clone().into_any() {
            Some(close.tab_id)
        } else {
            None
        };
        let ticket = {
            let Some(link) = self.link.as_mut() else {
                return Err(LiveAdapterError::Gone(format!(
                    "the adapter is not running, so {} was not sent",
                    C::OPERATION.as_str()
                )));
            };
            link.session
                .send(call, deadline)
                .map_err(|error| LiveAdapterError::Send(format!("{error:?}")))?
        };
        if let Some(tab_id) = closing {
            self.closing.insert(ticket.id(), tab_id);
        }
        self.flush()?;
        Ok(ticket)
    }

    pub fn cancel<C: Call>(&mut self, ticket: &Ticket<C>) -> Result<bool, LiveAdapterError> {
        let cancelled = {
            let Some(link) = self.link.as_mut() else {
                return Err(LiveAdapterError::Gone(format!(
                    "the adapter is not running, so the {} cancel was not sent",
                    C::OPERATION.as_str()
                )));
            };
            link.session
                .cancel(ticket)
                .map_err(|error| LiveAdapterError::Send(format!("{error:?}")))?
        };
        self.flush()?;
        Ok(cancelled)
    }

    pub fn await_ticket<C: Call>(
        &mut self,
        ticket: Ticket<C>,
        timeout: Duration,
    ) -> Result<C::Output, LiveAdapterError> {
        let guard = clock::now() + timeout;
        let completion = loop {
            if let Some(completion) = self.completions.remove(&ticket.id()) {
                break completion;
            }
            if let Some(lost) = &self.lost {
                return Err(LiveAdapterError::Gone(lost.clone()));
            }
            if clock::now() >= guard {
                return Err(LiveAdapterError::Timeout(format!(
                    "the {} result",
                    C::OPERATION.as_str()
                )));
            }
            self.pump(guard);
        };
        let closing = self.closing.remove(&ticket.id());
        if let AnyOutcome::CreateTab(Ok(tab)) = completion.clone().into_outcome() {
            self.opened(&tab.tab_id);
        }
        let outcome = ticket.claim(completion).map_err(|completion| {
            LiveAdapterError::Gone(format!(
                "a result for {:?} answered another request",
                completion.operation()
            ))
        })?;
        match outcome {
            Ok(output) => {
                if let Some(tab_id) = closing {
                    self.closed(&tab_id);
                }
                Ok(output)
            }
            Err(error) => Err(LiveAdapterError::Failed {
                operation: C::OPERATION.as_str(),
                error,
            }),
        }
    }

    pub fn pump_once(&mut self, timeout: Duration) -> Result<(), LiveAdapterError> {
        if self.link.is_none() {
            return Err(LiveAdapterError::Gone("the adapter is not running".into()));
        }
        self.pump(clock::now() + timeout);
        match &self.lost {
            Some(lost) => Err(LiveAdapterError::Gone(lost.clone())),
            None => Ok(()),
        }
    }

    pub fn pump_until(
        &mut self,
        timeout: Duration,
        mut predicate: impl FnMut(&Self) -> bool,
    ) -> Result<(), LiveAdapterError> {
        let deadline = clock::now() + timeout;
        loop {
            if predicate(self) {
                return Ok(());
            }
            if let Some(lost) = &self.lost {
                return Err(LiveAdapterError::Gone(lost.clone()));
            }
            if self.link.is_none() {
                return Err(LiveAdapterError::Gone("the adapter is not running".into()));
            }
            if clock::now() >= deadline {
                return Err(LiveAdapterError::Timeout(
                    "the awaited adapter state".into(),
                ));
            }
            self.pump(deadline);
        }
    }

    pub fn stream_tab(
        &mut self,
        tab_id: TabId,
        mut on_frame: impl FnMut(&types::Frame) + 'static,
    ) -> Result<StreamId, LiveAdapterError> {
        self.open_stream(ops::StreamFramesOpen { tab_id }, move |event| {
            if let Event::StreamFrame { frame, .. } = event {
                on_frame(frame);
            }
        })
    }

    pub fn stream_encoded(
        &mut self,
        open: ops::StreamEncodedOpen,
        mut on_message: impl FnMut(&types::EncodedMessage) + 'static,
    ) -> Result<StreamId, LiveAdapterError> {
        self.open_stream(open, move |event| {
            if let Event::StreamEncoded { message, .. } = event {
                on_message(message);
            }
        })
    }

    fn open_stream<C: Call<Output = ()>>(
        &mut self,
        open: C,
        deliver: impl FnMut(&Event) + 'static,
    ) -> Result<StreamId, LiveAdapterError> {
        let ticket = self.send(open, None)?;
        let stream = StreamId::from(ticket.id());
        self.streams.insert(stream, Box::new(deliver));
        match self.await_ticket(ticket, CALL_GUARD) {
            Ok(()) => Ok(stream),
            Err(error) => {
                self.streams.remove(&stream);
                Err(error)
            }
        }
    }

    pub fn close_stream(&mut self, stream: StreamId) -> Result<(), LiveAdapterError> {
        self.streams.remove(&stream);
        if !self.running() {
            return Ok(());
        }
        match self.call(ops::StreamClose { stream }, None) {
            Ok(()) | Err(LiveAdapterError::Failed { .. } | LiveAdapterError::Gone(_)) => Ok(()),
            Err(error) => Err(error),
        }
    }

    pub fn set_handler(&mut self, event: EventName, handler: impl FnMut(&Event) + 'static) {
        self.handlers.insert(event, Box::new(handler));
    }

    pub fn take_page_loads(&mut self, tab_id: &TabId) -> Vec<types::PageLoad> {
        self.page_loads.remove(tab_id).unwrap_or_default()
    }

    pub fn take_unanswered_file_chooser(&mut self, tab_id: &TabId) -> bool {
        self.file_choosers.remove(tab_id)
    }

    pub fn take_dialogs(&mut self, tab_id: &TabId) -> Vec<types::Dialog> {
        self.dialogs.remove(tab_id).unwrap_or_default()
    }

    pub fn open_dialog(&self, tab_id: &TabId) -> Option<&types::Dialog> {
        self.open_dialogs.get(tab_id)
    }

    pub fn held_pointer(&self, tab_id: &TabId) -> Option<&Option<types::Point>> {
        self.held_pointers.get(tab_id)
    }

    pub fn launch_configuration(&self) -> Option<&types::LaunchConfiguration> {
        self.launch_configuration.as_ref()
    }

    pub fn events_named(&self, name: EventName) -> Vec<&Event> {
        self.events
            .iter()
            .filter(|event| event.name() == name)
            .collect()
    }

    pub fn event(
        &mut self,
        name: EventName,
        matches: impl Fn(&Event) -> bool,
        after: usize,
        timeout: Duration,
    ) -> Result<Event, LiveAdapterError> {
        let deadline = clock::now() + timeout;
        loop {
            if let Some(found) = self
                .events
                .iter()
                .skip(after)
                .find(|event| event.name() == name && matches(event))
            {
                return Ok(found.clone());
            }
            if self.lost.is_some() || self.link.is_none() {
                return Err(LiveAdapterError::Gone(format!(
                    "the adapter ended before a {} event",
                    name.as_str()
                )));
            }
            if clock::now() >= deadline {
                return Err(LiveAdapterError::Timeout(format!(
                    "a {} event",
                    name.as_str()
                )));
            }
            self.pump(deadline);
        }
    }

    pub fn browsers(&self) -> Vec<ProcessRecord> {
        let Some(pid) = self.adapter_pid().and_then(|pid| i32::try_from(pid).ok()) else {
            return Vec::new();
        };
        let Ok(snapshot) = process_snapshot() else {
            return Vec::new();
        };
        let snapshot: Vec<ProcessRecord> = snapshot
            .into_iter()
            .filter(|record| !record.defunct)
            .collect();
        let below = descendants(&snapshot, pid);
        let browsing: Vec<&ProcessRecord> = snapshot
            .iter()
            .filter(|record| {
                below.contains(&record.pid)
                    && record
                        .command
                        .split_whitespace()
                        .any(|token| token == "-profile")
            })
            .collect();
        let launched: BTreeSet<i32> = browsing.iter().map(|record| record.pid).collect();
        browsing
            .into_iter()
            .filter(|record| !launched.contains(&record.parent_pid))
            .cloned()
            .collect()
    }

    pub fn browser_pid_for(&self, profile_dir: &Path) -> Option<i32> {
        let mut wanted = vec![profile_dir.display().to_string()];
        if let Ok(real) = std::fs::canonicalize(profile_dir) {
            wanted.push(real.display().to_string());
        }
        self.browsers()
            .into_iter()
            .find(|record| {
                profile_follows(&record.command, |following| {
                    wanted.iter().any(|path| path == following)
                })
            })
            .map(|record| record.pid)
    }

    pub fn browser_pid(&self) -> Option<i32> {
        self.browser_pid_for(&self.profile_dir())
    }
}

impl Drop for LiveAdapter {
    fn drop(&mut self) {
        if let Some(link) = self.link.as_mut() {
            link.input = None;
        }
        if let Some(mut process) = self.process.take() {
            drop(process.stdin.take());
            if !matches!(
                wait_until(&mut process, clock::now() + Duration::from_secs(5)),
                Ok(Some(_))
            ) {
                let _ = process.kill();
                let _ = process.wait();
            }
        }
        if let Some(reader) = self.link.take().and_then(|mut link| link.reader.take()) {
            let _ = reader.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::path::PathBuf;
    use std::thread;

    use std::cell::RefCell;
    use std::process::{Command, Stdio};
    use std::rc::Rc;
    use std::time::Duration;

    use betake_adapter_protocol::types::{AdapterError, Capabilities, EngineInfo, Frame, Tab};
    use betake_adapter_protocol::{
        AdapterSession, BrokerSession, Bytes, Event, EventName, FromBroker, MINORS, Received,
        StreamId, TabId, ops,
    };
    use serde_json::json;

    use super::{Link, LiveAdapter, LiveAdapterError, adapter_program, read_into};
    use crate::clock;
    use crate::engine::Environ;

    fn connected() -> (LiveAdapter, thread::JoinHandle<()>) {
        let (broker_reads, adapter_writes) = std::io::pipe().unwrap();
        let (adapter_reads, broker_writes) = std::io::pipe().unwrap();
        let fake = thread::spawn(move || serve(adapter_reads, adapter_writes));
        let mut adapter = LiveAdapter::new(
            json!({"profile_dir": "/r/profile"}),
            PathBuf::from("/r/profile-adapter.json"),
            Some(PathBuf::from("/nonexistent")),
            None,
        )
        .unwrap();
        adapter.connect(broker_reads, broker_writes).unwrap();
        (adapter, fake)
    }

    fn opened_tab(adapter: &mut LiveAdapter) -> TabId {
        adapter
            .call(
                ops::CreateTab {
                    url: Some("http://127.0.0.1/".into()),
                    tab_id: None,
                    jar: None,
                },
                None,
            )
            .unwrap()
            .tab_id
    }

    fn serve(mut from_broker: impl Read, mut to_broker: impl Write) {
        let mut adapter = AdapterSession::new(
            EngineInfo {
                name: "fake".into(),
                version: "0".into(),
            },
            Capabilities::all(),
            MINORS.to_vec(),
        );
        let mut buffer = vec![0_u8; 65536];
        let mut streams = Vec::new();
        let mut held = None;
        loop {
            let Ok(read) = from_broker.read(&mut buffer) else {
                return;
            };
            if read == 0 {
                return;
            }
            adapter.extend(&buffer[..read]);
            while let Some(message) = adapter.poll_message().unwrap() {
                match message {
                    FromBroker::Call(Received::CreateTab(incoming)) => {
                        let tab = TabId::new("tab-7");
                        adapter
                            .event(Event::PageOpened {
                                opened: betake_adapter_protocol::types::PageOpened {
                                    tab: Tab {
                                        tab_id: tab.clone(),
                                        url: "about:blank".into(),
                                        title: String::new(),
                                    },
                                    opener_tab_id: None,
                                    private: false,
                                },
                            })
                            .unwrap();
                        adapter
                            .answer(
                                incoming.responder,
                                Ok(Tab {
                                    tab_id: tab,
                                    url: incoming.call.url.unwrap_or_default(),
                                    title: "Fixture".into(),
                                }),
                            )
                            .unwrap();
                    }
                    FromBroker::Call(Received::CloseTab(incoming)) => {
                        adapter
                            .event(Event::PageClosed {
                                tab_id: incoming.call.tab_id.clone(),
                            })
                            .unwrap();
                        adapter.answer(incoming.responder, Ok(())).unwrap();
                    }
                    FromBroker::Call(Received::GetTitle(incoming)) => {
                        let error = betake_adapter_protocol::types::AdapterError::Cancelled;
                        adapter.answer(incoming.responder, Err(error)).unwrap();
                    }
                    FromBroker::Call(Received::StreamFramesOpen(incoming)) => {
                        streams.push(StreamId::from(incoming.responder.id()));
                        adapter.answer(incoming.responder, Ok(())).unwrap();
                    }
                    FromBroker::Call(Received::StreamClose(incoming)) => {
                        streams.retain(|open| *open != incoming.call.stream);
                        adapter.answer(incoming.responder, Ok(())).unwrap();
                    }
                    FromBroker::Call(Received::Sync(incoming)) => {
                        for stream in &streams {
                            adapter
                                .event(Event::StreamFrame {
                                    stream: *stream,
                                    frame: Frame {
                                        jpeg: Bytes::from_static(b"frame"),
                                        width: 1,
                                        height: 1,
                                    },
                                })
                                .unwrap();
                        }
                        adapter
                            .event(Event::TabNavigated {
                                tab_id: TabId::new("tab-7"),
                                url: "http://127.0.0.1/next".into(),
                            })
                            .unwrap();
                        adapter.answer(incoming.responder, Ok(())).unwrap();
                    }
                    FromBroker::Call(Received::GetUrl(incoming)) => held = Some(incoming.responder),
                    FromBroker::Call(Received::Stop(_)) => {}
                    FromBroker::Cancel(_) => {
                        if let Some(responder) = held.take() {
                            adapter
                                .answer(responder, Err(AdapterError::Cancelled))
                                .unwrap();
                        }
                    }
                    FromBroker::Call(other) => panic!("unexpected call {:?}", other.operation()),
                    FromBroker::Welcomed(_) | FromBroker::Refused(_) | FromBroker::Violation(_) => {
                    }
                }
            }
            while let Some(encoded) = adapter.poll_transmit() {
                for chunk in encoded.chunks() {
                    to_broker.write_all(chunk).unwrap();
                }
            }
            to_broker.flush().unwrap();
        }
    }

    #[test]
    fn the_adapter_handshakes_calls_and_tracks_tabs_from_events_and_results() {
        let (broker_reads, adapter_writes) = std::io::pipe().unwrap();
        let (adapter_reads, broker_writes) = std::io::pipe().unwrap();
        let fake = thread::spawn(move || serve(adapter_reads, adapter_writes));
        let mut adapter = LiveAdapter::new(
            json!({"profile_dir": "/r/profile"}),
            PathBuf::from("/r/profile-adapter.json"),
            Some(PathBuf::from("/nonexistent")),
            None,
        )
        .unwrap();
        let welcome = adapter.connect(broker_reads, broker_writes).unwrap();
        assert_eq!("fake", welcome.engine.name);
        let tab = adapter
            .call(
                ops::CreateTab {
                    url: Some("http://127.0.0.1/".into()),
                    tab_id: None,
                    jar: None,
                },
                None,
            )
            .unwrap();
        assert_eq!("tab-7", tab.tab_id.as_str());
        assert_eq!(vec![TabId::new("tab-7")], adapter.tab_ids);
        assert_eq!(1, adapter.events_named(EventName::PageOpened).len());
        let failure = adapter
            .call(
                ops::GetTitle {
                    tab_id: tab.tab_id.clone(),
                },
                None,
            )
            .unwrap_err();
        assert!(
            matches!(
                failure,
                LiveAdapterError::Failed {
                    operation: "get_title",
                    ..
                }
            ),
            "{failure}"
        );
        adapter
            .call(
                ops::CloseTab {
                    tab_id: tab.tab_id.clone(),
                },
                None,
            )
            .unwrap();
        assert!(adapter.tab_ids.is_empty());
        let closed = adapter
            .event(
                EventName::PageClosed,
                |_| true,
                0,
                std::time::Duration::from_secs(5),
            )
            .unwrap();
        assert!(matches!(closed, Event::PageClosed { .. }));
        adapter.close().unwrap();
        fake.join().unwrap();
    }

    #[test]
    fn pumping_delivers_stream_frames_and_handled_events_without_another_call() {
        let (mut adapter, fake) = connected();
        let tab = opened_tab(&mut adapter);
        let frames = Rc::new(RefCell::new(Vec::new()));
        let navigations = Rc::new(RefCell::new(Vec::new()));
        let seen = Rc::clone(&frames);
        let stream = adapter
            .stream_tab(tab, move |frame| seen.borrow_mut().push(frame.width))
            .unwrap();
        let seen = Rc::clone(&navigations);
        adapter.set_handler(EventName::TabNavigated, move |event| {
            if let Event::TabNavigated { url, .. } = event {
                seen.borrow_mut().push(url.clone());
            }
        });
        let sync = adapter.send(ops::Sync {}, None).unwrap();
        adapter
            .pump_until(Duration::from_secs(5), |_| {
                !frames.borrow().is_empty() && !navigations.borrow().is_empty()
            })
            .unwrap();
        assert_eq!(vec![1], *frames.borrow());
        assert_eq!(
            vec!["http://127.0.0.1/next".to_owned()],
            *navigations.borrow()
        );
        adapter.await_ticket(sync, Duration::from_secs(5)).unwrap();
        assert!(matches!(
            adapter.pump_until(Duration::from_millis(50), |_| false),
            Err(LiveAdapterError::Timeout(_))
        ));
        adapter.pump_once(Duration::from_millis(10)).unwrap();
        adapter.close_stream(stream).unwrap();
        adapter.close().unwrap();
        fake.join().unwrap();
    }

    #[test]
    fn a_sent_request_answers_after_a_later_one_and_a_cancelled_one_fails_cancelled() {
        let (mut adapter, fake) = connected();
        let tab = opened_tab(&mut adapter);
        let held = adapter
            .send(
                ops::GetUrl {
                    tab_id: tab.clone(),
                },
                None,
            )
            .unwrap();
        let closing = adapter
            .send(
                ops::CloseTab {
                    tab_id: tab.clone(),
                },
                None,
            )
            .unwrap();
        assert_eq!(vec![tab.clone()], adapter.tab_ids);
        adapter
            .await_ticket(closing, Duration::from_secs(5))
            .unwrap();
        assert!(adapter.tab_ids.is_empty());
        assert!(matches!(
            adapter.pump_until(Duration::from_millis(50), |_| false),
            Err(LiveAdapterError::Timeout(_))
        ));
        assert!(adapter.cancel(&held).unwrap());
        let cancelled = adapter
            .await_ticket(held, Duration::from_secs(5))
            .unwrap_err();
        assert!(
            matches!(
                cancelled,
                LiveAdapterError::Failed {
                    operation: "get_url",
                    error: AdapterError::Cancelled,
                }
            ),
            "{cancelled}"
        );
        adapter.close().unwrap();
        fake.join().unwrap();
    }

    #[test]
    fn dropping_a_running_adapter_closes_its_input_instead_of_killing_it() {
        let directory = crate::tempdir::TempDir::new("adapter-drop", None).unwrap();
        let marker = directory.path().join("closed");
        let mut child = Command::new("/bin/sh")
            .arg("-c")
            .arg("cat >/dev/null; echo closed > \"$0\"")
            .arg(&marker)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        let mut adapter = LiveAdapter::new(
            json!({}),
            directory.path().join("adapter.json"),
            Some(PathBuf::from("/bin/sh")),
            None,
        )
        .unwrap();
        let (arrivals, reader) = read_into(output);
        adapter.link = Some(Link {
            session: BrokerSession::new(MINORS.to_vec()).unwrap(),
            input: Some(Box::new(input)),
            arrivals,
            reader: Some(reader),
            ended: false,
        });
        adapter.process = Some(child);
        let started = clock::now();
        drop(adapter);
        assert!(clock::seconds_since(started) < 2.0);
        assert_eq!("closed\n", std::fs::read_to_string(&marker).unwrap());
    }

    #[test]
    fn stop_within_closes_a_timed_out_adapter_immediately() {
        let directory = crate::tempdir::TempDir::new("adapter-stop-timeout", None).unwrap();
        let (broker_reads, adapter_writes) = std::io::pipe().unwrap();
        let (adapter_reads, broker_writes) = std::io::pipe().unwrap();
        let fake = thread::spawn(move || serve(adapter_reads, adapter_writes));
        let child = Command::new("/bin/sh")
            .arg("-c")
            .arg("sleep 30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let mut adapter = LiveAdapter::new(
            json!({}),
            directory.path().join("adapter.json"),
            Some(PathBuf::from("/bin/sh")),
            None,
        )
        .unwrap();
        adapter.connect(broker_reads, broker_writes).unwrap();
        adapter.process = Some(child);
        let started = clock::now();
        assert!(!adapter.stop_within(Duration::from_millis(100)));
        assert!(!adapter.running());
        assert!(adapter.link.is_none());
        assert!(adapter.welcome.is_none());
        drop(adapter);
        fake.join().unwrap();
        assert!(clock::seconds_since(started) < 2.0);
    }

    #[test]
    fn the_adapter_program_comes_from_its_variable_or_sits_beside_the_broker() {
        let environ: Environ = [(
            "BETAKE_BROKER_BIN".to_owned(),
            "/opt/bin/betake-broker".to_owned(),
        )]
        .into_iter()
        .collect();
        assert_eq!(
            PathBuf::from("/opt/bin/betake-firefox-adapter"),
            adapter_program(&environ).unwrap()
        );
        let missing: Environ = [(
            "BETAKE_FIREFOX_ADAPTER_BIN".to_owned(),
            "/nonexistent/adapter".to_owned(),
        )]
        .into_iter()
        .collect();
        assert_eq!(
            "BETAKE_FIREFOX_ADAPTER_BIN names no file: /nonexistent/adapter",
            adapter_program(&missing).unwrap_err().to_string()
        );
        assert!(adapter_program(&Environ::new()).is_err());
    }
}
