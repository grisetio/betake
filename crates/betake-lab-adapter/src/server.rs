use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::sync::{Arc, MutexGuard, PoisonError};
use std::task::Poll;

use betake_adapter_protocol::types::{AdapterError, Capabilities, Capability, EngineInfo};
use betake_adapter_protocol::{
    AdapterSession, Call, Encoded, Event, FromBroker, HoldId, Incoming, MINORS, Operation,
    Received, RequestId, StreamId, TabId, Violation, ops,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::runtime::Handle;
use tokio::sync::{Mutex, mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;

use crate::backend::{Backend, EventSink, PageKey};
use crate::input::VisibleInput;
use crate::mirror::{Answer, Charge, Mirror, QUEUED_ITEMS, Timeline};
use crate::refusal::Refusal;
use crate::tabs::Tabs;
use crate::{credentials, files, input, lifecycle, media, observe, reads, view};

pub const SERVED: &[Capability] = &[
    Capability::Core,
    Capability::Observe,
    Capability::PageScript,
    Capability::PageData,
    Capability::PageActivity,
    Capability::View,
    Capability::Input,
    Capability::Uploads,
    Capability::Dialogs,
    Capability::Downloads,
    Capability::FrameStream,
    Capability::Window,
    Capability::Credentials,
    Capability::Passkeys,
    Capability::Cookies,
];

const READ_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flushed {
    Written,
    InputClosed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reading {
    Dispatch,
    Discard,
}

#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error("the backend declares {0}, which the adapter core does not serve")]
    Unserved(Capability),
    #[error("the backend does not declare core")]
    CoreUndeclared,
    #[error("the broker's protocol was refused: {0}")]
    Refused(String),
    #[error("the broker broke the protocol: {0}")]
    Violation(#[from] Violation),
    #[error("the broker reported a violation: {reason}: {detail}")]
    Reported { reason: String, detail: String },
    #[error("the broker fell {0} events and results behind")]
    Overwhelmed(usize),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub(crate) struct Shared<B> {
    pub(crate) backend: B,
    pub(crate) mirror: Arc<Mirror>,
    pub(crate) streaming: Mutex<()>,
    pub(crate) input: Arc<Mutex<()>>,
    pub(crate) lifecycle: Arc<Mutex<()>>,
    cleanups: std::sync::Mutex<JoinSet<()>>,
}

impl<B: Backend> Shared<B> {
    pub(crate) fn tabs(&self) -> MutexGuard<'_, Tabs> {
        self.mirror.tabs()
    }

    pub(crate) fn page(&self, tab: &TabId) -> Result<PageKey, Refusal> {
        Ok(self.tabs().get(tab)?.page)
    }

    pub(crate) fn sink(&self) -> EventSink {
        EventSink::new(Arc::clone(&self.mirror))
    }

    pub(crate) fn clean_up(&self, work: impl Future<Output = ()> + Send + 'static) {
        let Ok(runtime) = Handle::try_current() else {
            return;
        };
        let mut cleanups = self.cleanups.lock().unwrap_or_else(PoisonError::into_inner);
        while cleanups.try_join_next().is_some() {}
        cleanups.spawn_on(work, &runtime);
    }

    pub(crate) async fn run_to_end<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
    ) -> Option<T> {
        let (done, finished) = oneshot::channel();
        self.clean_up(async move { drop(done.send(work.await)) });
        finished.await.ok()
    }

    fn take_cleanups(&self) -> JoinSet<()> {
        std::mem::take(&mut *self.cleanups.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub(crate) async fn release(&self, stream: StreamId) {
        let _serial = self.streaming.lock().await;
        let idle = self.tabs().end_stream(stream);
        if let Some(page) = idle {
            drop(self.backend.stop_frames(page).await);
        }
    }
}

pub fn declared<B: Backend>() -> Result<Capabilities, ServeError> {
    if let Some(unserved) = B::CAPABILITIES
        .iter()
        .find(|capability| !SERVED.contains(capability))
    {
        return Err(ServeError::Unserved(*unserved));
    }
    Capabilities::new(B::CAPABILITIES.iter().copied()).ok_or(ServeError::CoreUndeclared)
}

struct Server<B> {
    core: Arc<Shared<B>>,
    session: AdapterSession,
    cancels: HashMap<RequestId, oneshot::Sender<()>>,
    opening: HashSet<StreamId>,
    held: VecDeque<Out>,
    staged: VecDeque<Staged>,
    overflowed: watch::Receiver<bool>,
    requests: JoinSet<()>,
}

struct Staged {
    encoded: Encoded,
    chunk: usize,
    offset: usize,
    charge: Option<Charge>,
}

impl Staged {
    fn new(encoded: Encoded) -> Self {
        let mut staged = Self {
            encoded,
            chunk: 0,
            offset: 0,
            charge: None,
        };
        staged.advance(0);
        staged
    }

    fn rest(&self) -> Option<&[u8]> {
        self.encoded
            .chunks()
            .nth(self.chunk)
            .and_then(|chunk| chunk.get(self.offset..))
    }

    fn advance(&mut self, written: usize) {
        self.offset += written;
        while let Some(chunk) = self.encoded.chunks().nth(self.chunk)
            && self.offset >= chunk.len()
        {
            self.chunk += 1;
            self.offset = 0;
        }
    }
}

async fn overflow(overflowed: &mut watch::Receiver<bool>) -> bool {
    overflowed.wait_for(|overflowed| *overflowed).await.is_ok()
}

async fn write_or_flush(
    output: &mut (impl AsyncWrite + Unpin),
    rest: Option<&[u8]>,
) -> std::io::Result<Option<usize>> {
    match rest {
        Some(rest) => match output.write(rest).await? {
            0 => Err(std::io::ErrorKind::WriteZero.into()),
            written => Ok(Some(written)),
        },
        None => output.flush().await.map(|()| None),
    }
}

enum Out {
    Event(Event),
    Answer {
        id: RequestId,
        opens_stream: bool,
        answer: Answer,
    },
    Write(Encoded),
}

impl Out {
    fn charge(&self) -> Charge {
        Charge::of(match self {
            Self::Event(event) => Some(event),
            Self::Answer { .. } | Self::Write(_) => None,
        })
    }

    fn stream(&self) -> Option<StreamId> {
        match self {
            Self::Event(
                Event::StreamFrame { stream, .. }
                | Event::StreamEncoded { stream, .. }
                | Event::StreamEnded { stream, .. },
            ) => Some(*stream),
            Self::Event(
                Event::LaunchConfiguration { .. }
                | Event::MachineReport { .. }
                | Event::PageOpened { .. }
                | Event::TabNavigated { .. }
                | Event::DocumentChanged { .. }
                | Event::PageClosed { .. }
                | Event::PageLoaded { .. }
                | Event::NetworkRequestStarted { .. }
                | Event::NetworkRequestEnded { .. }
                | Event::InputVisible { .. }
                | Event::PointerHeld { .. }
                | Event::DialogOpened { .. }
                | Event::DialogClosed { .. }
                | Event::DownloadStarted { .. }
                | Event::FileChooserOpened { .. }
                | Event::ExternalAppRequested { .. }
                | Event::PrintRequested { .. },
            )
            | Self::Answer { .. }
            | Self::Write(_) => None,
        }
    }
}

async fn within<T>(
    deadline: Option<Instant>,
    work: impl Future<Output = Result<T, Refusal>>,
) -> Result<T, AdapterError> {
    let Some(deadline) = deadline else {
        return work.await.map_err(AdapterError::from);
    };
    let expiry = tokio::time::sleep_until(deadline);
    tokio::pin!(work, expiry);
    std::future::poll_fn(|context| {
        if expiry.as_mut().poll(context).is_ready() || Instant::now() >= deadline {
            return Poll::Ready(Err(AdapterError::DeadlineExpired));
        }
        work.as_mut().poll(context).map_err(AdapterError::from)
    })
    .await
}

async fn until_cancelled(cancelled: oneshot::Receiver<()>) {
    if cancelled.await.is_err() {
        std::future::pending::<()>().await;
    }
}

impl<B: Backend> Server<B> {
    fn run<C, F>(&mut self, incoming: Incoming<C>, work: impl FnOnce(Arc<Shared<B>>, C) -> F)
    where
        C: Call + Send + 'static,
        C::Output: Send + 'static,
        F: Future<Output = Result<C::Output, Refusal>> + Send + 'static,
    {
        let Incoming { call, responder } = incoming;
        let id = responder.id();
        let (cancel, cancelled) = oneshot::channel();
        self.cancels.insert(id, cancel);
        let opens_stream = C::OPERATION == Operation::StreamFramesOpen;
        let deadline = responder
            .deadline()
            .and_then(|deadline| lifecycle::deadline_in(deadline.get()));
        let mirror = Arc::clone(&self.core.mirror);
        let work = work(Arc::clone(&self.core), call);
        self.requests.spawn(async move {
            let outcome = tokio::select! {
                biased;
                () = until_cancelled(cancelled) => Err(AdapterError::Cancelled),
                finished = within(deadline, work) => finished,
            };
            mirror.answer(
                id,
                opens_stream,
                Box::new(move |session| session.answer(responder, outcome)),
            );
        });
    }

    fn run_input<C, F>(
        &mut self,
        incoming: Incoming<C>,
        work: impl FnOnce(Arc<Shared<B>>, C, VisibleInput) -> F,
    ) where
        C: Call + Send + 'static,
        C::Output: Send + 'static,
        F: Future<Output = Result<C::Output, Refusal>> + Send + 'static,
    {
        let visible = VisibleInput::new(Arc::clone(&self.core.mirror), incoming.responder.id());
        self.run(incoming, move |core, call| work(core, call, visible));
    }

    fn settled<C>(&mut self, incoming: Incoming<C>, outcome: Result<C::Output, Refusal>)
    where
        C: Call + Send + 'static,
        C::Output: Send + 'static,
    {
        let responder = incoming.responder;
        self.core.mirror.answer(
            responder.id(),
            false,
            Box::new(move |session| session.answer(responder, outcome.map_err(AdapterError::from))),
        );
    }

    fn unserved<C>(&mut self, incoming: Incoming<C>)
    where
        C: Call + Send + 'static,
        C::Output: Send + 'static,
    {
        self.settled(incoming, Err(Refusal::Unserved(C::OPERATION)));
    }

    fn hold(&mut self, incoming: Incoming<ops::HoldDialogs>) {
        let hold = HoldId::from(incoming.responder.id());
        let held = self
            .core
            .tabs()
            .get_mut(&incoming.call.tab_id)
            .map(|state| {
                state.holds.insert(hold);
            });
        self.settled(incoming, held);
    }

    fn release(&mut self, incoming: Incoming<ops::ReleaseDialogs>) {
        self.core.tabs().release(incoming.call.hold);
        self.settled(incoming, Ok(()));
    }

    fn dispatch(&mut self, received: Received) {
        if !self.core.mirror.reserve() {
            return;
        }
        match received {
            Received::Start(incoming) => self.run(incoming, lifecycle::start),
            Received::Stop(incoming) => self.run(incoming, lifecycle::stop),
            Received::Recover(incoming) => self.run(incoming, lifecycle::recover),
            Received::CheckHealth(incoming) => self.run(incoming, lifecycle::check_health),
            Received::Sync(incoming) => self.run(incoming, lifecycle::sync),
            Received::CreateTab(incoming) => self.run(incoming, lifecycle::create_tab),
            Received::Navigate(incoming) => self.run(incoming, lifecycle::navigate),
            Received::TraverseHistory(incoming) => self.run(incoming, lifecycle::traverse_history),
            Received::Reload(incoming) => self.run(incoming, lifecycle::reload),
            Received::GetUrl(incoming) => self.run(incoming, lifecycle::get_url),
            Received::GetTitle(incoming) => self.run(incoming, lifecycle::get_title),
            Received::CloseTab(incoming) => self.run(incoming, lifecycle::close_tab),
            Received::Settle(incoming) => self.run(incoming, lifecycle::settle),
            Received::Capture(incoming) => self.run(incoming, observe::capture),
            Received::Find(incoming) => self.run(incoming, observe::find),
            Received::ResolveUrl(incoming) => self.run(incoming, observe::resolve_url),
            Received::WaitForElement(incoming) => self.run(incoming, reads::wait_for_element),
            Received::WaitForUrl(incoming) => self.run(incoming, reads::wait_for_url),
            Received::WaitForText(incoming) => self.run(incoming, reads::wait_for_text),
            Received::ReadRenderedText(incoming) => self.run(incoming, reads::read_rendered_text),
            Received::InspectElement(incoming) => self.run(incoming, reads::inspect_element),
            Received::Inertness(incoming) => self.run(incoming, reads::inertness),
            Received::ConsentHandlerBusy(incoming) => {
                self.run(incoming, reads::consent_handler_busy);
            }
            Received::BehindDialog(incoming) => self.run(incoming, reads::behind_dialog),
            Received::SameElements(incoming) => self.run(incoming, reads::same_elements),
            Received::RowTexts(incoming) => self.run(incoming, reads::row_texts),
            Received::Geometry(incoming) => self.run(incoming, reads::geometry),
            Received::FinishAnimations(incoming) => self.run(incoming, reads::finish_animations),
            Received::ShownDocument(incoming) => self.run(incoming, reads::shown_document),
            Received::ShownFile(incoming) => self.run(incoming, reads::shown_file),
            Received::RunPageScript(incoming) => self.run(incoming, reads::run_page_script),
            Received::HoldDialogs(incoming) => self.hold(incoming),
            Received::ReleaseDialogs(incoming) => self.release(incoming),
            Received::AnswerDialog(incoming) => self.run(incoming, lifecycle::answer_dialog),
            Received::StreamFramesOpen(incoming) => {
                let stream = StreamId::from(incoming.responder.id());
                self.opening.insert(stream);
                self.run(incoming, move |core, call| {
                    lifecycle::stream_frames_open(core, call, stream)
                });
            }
            Received::StreamClose(incoming) => self.run(incoming, lifecycle::stream_close),
            Received::WindowRoom(incoming) => self.run(incoming, lifecycle::window_room),
            Received::SizeWindow(incoming) => self.run(incoming, lifecycle::size_window),
            Received::PageData(incoming) => self.run(incoming, media::page_data),
            Received::FindMedia(incoming) => self.run(incoming, media::find_media),
            Received::ReceivedMedia(incoming) => self.run(incoming, media::received_media),
            Received::RequestMedia(incoming) => self.run(incoming, media::request_media),
            Received::ReadPageSignals(incoming) => self.unserved(incoming),
            Received::ReadCurrentPageSignals(incoming) => self.unserved(incoming),
            Received::ClickChallengeCheckbox(incoming) => self.unserved(incoming),
            Received::CaptureView(incoming) => self.run(incoming, view::capture_view),
            Received::CapturePixels(incoming) => self.run(incoming, view::capture_pixels),
            Received::Click(incoming) => self.run_input(incoming, input::click),
            Received::ClickAt(incoming) => self.run_input(incoming, input::click_at),
            Received::DragAt(incoming) => self.run_input(incoming, input::drag_at),
            Received::Drag(incoming) => self.run_input(incoming, input::drag),
            Received::DragHeld(incoming) => self.run_input(incoming, input::drag_held),
            Received::ReleaseDrag(incoming) => self.run_input(incoming, input::release_drag),
            Received::Hover(incoming) => self.run_input(incoming, input::hover),
            Received::Check(incoming) => self.run_input(incoming, input::check),
            Received::Uncheck(incoming) => self.run_input(incoming, input::uncheck),
            Received::Fill(incoming) => self.run_input(incoming, input::fill),
            Received::TypeText(incoming) => self.run_input(incoming, input::type_text),
            Received::Press(incoming) => self.run_input(incoming, input::press),
            Received::Select(incoming) => self.run_input(incoming, input::select),
            Received::Scroll(incoming) => self.run_input(incoming, input::scroll),
            Received::Upload(incoming) => self.run_input(incoming, files::upload),
            Received::TakeDownloads(incoming) => self.run(incoming, files::take_downloads),
            Received::AwaitDownload(incoming) => self.run(incoming, files::await_download),
            Received::StreamEncodedOpen(incoming) => self.unserved(incoming),
            Received::StreamControl(incoming) => self.unserved(incoming),
            Received::ForwardInput(incoming) => self.unserved(incoming),
            Received::FocusedField(incoming) => self.unserved(incoming),
            Received::FieldContext(incoming) => self.run(incoming, credentials::field_context),
            Received::FillSecret(incoming) => self.run_input(incoming, credentials::fill_secret),
            Received::SignInForm(incoming) => self.run(incoming, credentials::sign_in_form),
            Received::PresentPasskey(incoming) => {
                if B::CAPABILITIES.contains(&Capability::Passkeys) {
                    self.run_input(incoming, credentials::present_passkey);
                } else {
                    self.unserved(incoming);
                }
            }
            Received::ReadCookies(incoming) => {
                if B::CAPABILITIES.contains(&Capability::Cookies) {
                    self.run(incoming, credentials::read_cookies);
                } else {
                    self.unserved(incoming);
                }
            }
        }
    }

    fn timeline(&mut self, item: Timeline) {
        match item {
            Timeline::Emit(event) => self.queue(Out::Event(event)),
            Timeline::Dismiss(page, key) => {
                self.core.mirror.delivered(Charge::default());
                let core = Arc::clone(&self.core);
                self.requests.spawn(async move {
                    drop(core.backend.answer_dialog(page, key, false, None).await);
                });
            }
            Timeline::Discard(download) => {
                self.core.mirror.delivered(Charge::default());
                let core = Arc::clone(&self.core);
                self.core
                    .clean_up(async move { core.backend.discard_download(&download).await });
            }
            Timeline::Answer {
                id,
                opens_stream,
                answer,
            } => {
                self.cancels.remove(&id);
                let out = Out::Answer {
                    id,
                    opens_stream,
                    answer,
                };
                let stream = StreamId::from(id);
                if opens_stream
                    && self.opening.remove(&stream)
                    && let Some(first) = self
                        .held
                        .iter()
                        .position(|held| held.stream() == Some(stream))
                {
                    self.held.insert(first, out);
                    self.release_held();
                } else {
                    self.queue(out);
                }
            }
            Timeline::Write(encoded) => self.queue(Out::Write(encoded)),
        }
        while self.requests.try_join_next().is_some() {}
    }

    fn blocks(&self, out: &Out) -> bool {
        out.stream()
            .is_some_and(|stream| self.opening.contains(&stream))
    }

    fn queue(&mut self, out: Out) {
        if self.held.is_empty() && !self.blocks(&out) {
            self.send(out);
        } else {
            self.held.push_back(out);
        }
    }

    fn release_held(&mut self) {
        while let Some(front) = self.held.front() {
            if self.blocks(front) {
                return;
            }
            if let Some(out) = self.held.pop_front() {
                self.send(out);
            }
        }
    }

    fn unqueue(&self, out: &Out) {
        self.core.mirror.delivered(out.charge());
    }

    fn send(&mut self, out: Out) {
        let charge = out.charge();
        self.stage();
        let before = self.staged.len();
        match out {
            Out::Event(event) => drop(self.session.event(event)),
            Out::Answer {
                id,
                opens_stream,
                answer,
            } => {
                drop(answer(&mut self.session));
                let stream = StreamId::from(id);
                if opens_stream && !self.session.is_stream_open(stream) {
                    let held = std::mem::take(&mut self.held);
                    for out in held {
                        if out.stream() == Some(stream) {
                            self.unqueue(&out);
                        } else {
                            self.held.push_back(out);
                        }
                    }
                    let core = Arc::clone(&self.core);
                    self.requests
                        .spawn(async move { core.release(stream).await });
                }
            }
            Out::Write(encoded) => self.staged.push_back(Staged::new(encoded)),
        }
        self.stage();
        let produced = self.staged.len() > before;
        match self.staged.back_mut() {
            Some(last) if produced => last.charge = Some(charge),
            Some(_) | None => self.core.mirror.delivered(charge),
        }
    }

    fn message(&mut self, message: FromBroker) -> Result<(), ServeError> {
        match message {
            FromBroker::Welcomed(_) => {
                drop(self.session.event(Event::LaunchConfiguration {
                    configuration: None,
                }));
                Ok(())
            }
            FromBroker::Refused(refused) => Err(ServeError::Refused(refused.error.detail)),
            FromBroker::Call(received) => {
                self.dispatch(received);
                Ok(())
            }
            FromBroker::Cancel(id) => {
                if let Some(cancel) = self.cancels.remove(&id) {
                    cancel.send(()).ok();
                }
                Ok(())
            }
            FromBroker::Violation(notice) => Err(ServeError::Reported {
                reason: notice.reason,
                detail: notice.detail,
            }),
        }
    }

    fn stage(&mut self) {
        self.staged
            .extend(std::iter::from_fn(|| self.session.poll_transmit()).map(Staged::new));
    }

    fn wrote(&mut self, written: usize) {
        if let Some(front) = self.staged.front_mut() {
            front.advance(written);
        }
        while self
            .staged
            .front()
            .is_some_and(|front| front.rest().is_none())
        {
            if let Some(charge) = self.staged.pop_front().and_then(|done| done.charge) {
                self.core.mirror.delivered(charge);
            }
        }
    }

    fn receive(&mut self) -> Result<(), ServeError> {
        loop {
            self.stage();
            let message = self.session.poll_message()?;
            if matches!(
                message,
                None | Some(FromBroker::Call(_) | FromBroker::Cancel(_))
            ) {
                while let Some(encoded) = self.session.poll_transmit() {
                    self.core.mirror.write(encoded);
                }
            }
            let Some(message) = message else {
                return Ok(());
            };
            self.message(message)?;
        }
    }

    async fn flush(
        &mut self,
        input: &mut (impl AsyncRead + Unpin),
        output: &mut (impl AsyncWrite + Unpin),
        reading: Reading,
    ) -> Result<Flushed, ServeError> {
        self.stage();
        self.wrote(0);
        if self.staged.is_empty() {
            return Ok(Flushed::Written);
        }
        loop {
            let rest = self.staged.front().and_then(Staged::rest);
            let buffer = self.session.buffer_mut();
            buffer.reserve(READ_BYTES);
            tokio::select! {
                biased;
                true = overflow(&mut self.overflowed) => {
                    return Err(ServeError::Overwhelmed(QUEUED_ITEMS));
                }
                written = write_or_flush(output, rest) => match written? {
                    Some(written) => self.wrote(written),
                    None => return Ok(Flushed::Written),
                },
                read = input.read_buf(buffer) => {
                    if read? == 0 {
                        return Ok(Flushed::InputClosed);
                    }
                    match reading {
                        Reading::Dispatch => self.receive()?,
                        Reading::Discard => self.session.buffer_mut().clear(),
                    }
                    self.stage();
                    self.wrote(0);
                }
            }
        }
    }

    async fn serve(
        &mut self,
        mut items: mpsc::UnboundedReceiver<Timeline>,
        input: &mut (impl AsyncRead + Unpin),
        output: &mut (impl AsyncWrite + Unpin),
    ) -> Result<(), ServeError> {
        loop {
            self.receive()?;
            if self.flush(input, output, Reading::Dispatch).await? == Flushed::InputClosed {
                return Ok(());
            }
            self.session.buffer_mut().reserve(READ_BYTES);
            tokio::select! {
                true = overflow(&mut self.overflowed) => {
                    return Err(ServeError::Overwhelmed(QUEUED_ITEMS));
                }
                read = input.read_buf(self.session.buffer_mut()) => {
                    if read? == 0 {
                        return Ok(());
                    }
                }
                item = items.recv() => {
                    if let Some(item) = item {
                        self.timeline(item);
                    }
                    while let Ok(item) = items.try_recv() {
                        self.timeline(item);
                    }
                }
            }
        }
    }
}

pub async fn serve<B: Backend>(
    backend: B,
    mut input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
) -> Result<(), ServeError> {
    let capabilities = declared::<B>()?;
    let engine = EngineInfo {
        name: B::ENGINE.to_owned(),
        version: backend.version(),
    };
    let (timeline, items) = mpsc::unbounded_channel();
    let core = Arc::new(Shared {
        backend,
        mirror: Arc::new(Mirror::new(timeline)),
        streaming: Mutex::new(()),
        input: Arc::new(Mutex::new(())),
        lifecycle: Arc::new(Mutex::new(())),
        cleanups: std::sync::Mutex::new(JoinSet::new()),
    });
    let mut server = Server {
        core: Arc::clone(&core),
        session: AdapterSession::new(engine, capabilities, MINORS.to_vec()),
        cancels: HashMap::new(),
        opening: HashSet::new(),
        held: VecDeque::new(),
        staged: VecDeque::new(),
        overflowed: core.mirror.overflowed(),
        requests: JoinSet::new(),
    };
    let served = server.serve(items, &mut input, &mut output).await;
    let flushed = if matches!(
        served,
        Err(ServeError::Violation(_) | ServeError::Refused(_))
    ) {
        server
            .flush(&mut input, &mut output, Reading::Discard)
            .await
    } else {
        Ok(Flushed::Written)
    };
    server.requests.shutdown().await;
    core.take_cleanups().shutdown().await;
    drop(server);
    core.backend.stop().await;
    served.and(flushed.map(drop))
}
