use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::sync::{Arc, MutexGuard};
use std::task::Poll;
use std::time::Duration;

use betake_adapter_protocol::types::{AdapterError, Capabilities, Capability, EngineInfo};
use betake_adapter_protocol::{
    AdapterSession, Call, Encoded, Event, FromBroker, HoldId, Incoming, MINORS, Operation,
    Received, RequestId, StreamId, TabId, Violation, ops,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::Instant;

use crate::backend::{Backend, EventSink, PageKey};
use crate::mirror::{Answer, Mirror, QUEUED_ITEMS, Timeline};
use crate::refusal::Refusal;
use crate::tabs::Tabs;
use crate::{lifecycle, observe, reads};

pub const SERVED: &[Capability] = &[
    Capability::Core,
    Capability::Observe,
    Capability::PageScript,
    Capability::PageActivity,
    Capability::Dialogs,
    Capability::FrameStream,
    Capability::Window,
];

const READ_BYTES: usize = 64 * 1024;
const INPUT_WHILE_WRITING: usize = 16 * READ_BYTES;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flushed {
    Written,
    WrittenAfterReading,
    InputClosed,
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
    requests: JoinSet<()>,
}

enum Out {
    Event(Event),
    Answer {
        id: RequestId,
        opens_stream: bool,
        answer: Answer,
    },
}

impl Out {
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
            | Self::Answer { .. } => None,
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
        let deadline = responder.deadline().map(|deadline| {
            Instant::now() + Duration::from_millis(u64::try_from(deadline.get()).unwrap_or(0))
        });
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
            Received::PageData(incoming) => self.unserved(incoming),
            Received::FindMedia(incoming) => self.unserved(incoming),
            Received::ReceivedMedia(incoming) => self.unserved(incoming),
            Received::RequestMedia(incoming) => self.unserved(incoming),
            Received::ReadPageSignals(incoming) => self.unserved(incoming),
            Received::ReadCurrentPageSignals(incoming) => self.unserved(incoming),
            Received::ClickChallengeCheckbox(incoming) => self.unserved(incoming),
            Received::CaptureView(incoming) => self.unserved(incoming),
            Received::CapturePixels(incoming) => self.unserved(incoming),
            Received::Click(incoming) => self.unserved(incoming),
            Received::ClickAt(incoming) => self.unserved(incoming),
            Received::DragAt(incoming) => self.unserved(incoming),
            Received::Drag(incoming) => self.unserved(incoming),
            Received::DragHeld(incoming) => self.unserved(incoming),
            Received::ReleaseDrag(incoming) => self.unserved(incoming),
            Received::Hover(incoming) => self.unserved(incoming),
            Received::Check(incoming) => self.unserved(incoming),
            Received::Uncheck(incoming) => self.unserved(incoming),
            Received::Fill(incoming) => self.unserved(incoming),
            Received::TypeText(incoming) => self.unserved(incoming),
            Received::Press(incoming) => self.unserved(incoming),
            Received::Select(incoming) => self.unserved(incoming),
            Received::Scroll(incoming) => self.unserved(incoming),
            Received::Upload(incoming) => self.unserved(incoming),
            Received::TakeDownloads(incoming) => self.unserved(incoming),
            Received::AwaitDownload(incoming) => self.unserved(incoming),
            Received::StreamEncodedOpen(incoming) => self.unserved(incoming),
            Received::StreamControl(incoming) => self.unserved(incoming),
            Received::ForwardInput(incoming) => self.unserved(incoming),
            Received::FocusedField(incoming) => self.unserved(incoming),
        }
    }

    fn timeline(&mut self, item: Timeline) -> Result<(), ServeError> {
        match item {
            Timeline::Emit(event) => self.queue(Out::Event(event)),
            Timeline::Overflowed => return Err(ServeError::Overwhelmed(QUEUED_ITEMS)),
            Timeline::Dismiss(page) => {
                self.core.mirror.delivered(None);
                let core = Arc::clone(&self.core);
                self.requests.spawn(async move {
                    drop(core.backend.answer_dialog(page, false, None).await);
                });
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
        }
        while self.requests.try_join_next().is_some() {}
        Ok(())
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
        self.core.mirror.delivered(match out {
            Out::Event(event) => Some(event),
            Out::Answer { .. } => None,
        });
    }

    fn send(&mut self, out: Out) {
        self.unqueue(&out);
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

    async fn flush(
        &mut self,
        input: &mut (impl AsyncRead + Unpin),
        output: &mut (impl AsyncWrite + Unpin),
    ) -> std::io::Result<Flushed> {
        let outgoing: Vec<Encoded> = std::iter::from_fn(|| self.session.poll_transmit()).collect();
        if outgoing.is_empty() {
            return Ok(Flushed::Written);
        }
        let written = async {
            for encoded in &outgoing {
                for chunk in encoded.chunks() {
                    output.write_all(chunk).await?;
                }
            }
            output.flush().await
        };
        tokio::pin!(written);
        let mut flushed = Flushed::Written;
        loop {
            let buffer = self.session.buffer_mut();
            let room = buffer.len() < INPUT_WHILE_WRITING;
            buffer.reserve(READ_BYTES);
            tokio::select! {
                biased;
                done = &mut written => {
                    done?;
                    return Ok(flushed);
                }
                read = input.read_buf(buffer), if room => {
                    if read? == 0 {
                        return Ok(Flushed::InputClosed);
                    }
                    flushed = Flushed::WrittenAfterReading;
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
            loop {
                match self.session.poll_message() {
                    Ok(Some(message)) => self.message(message)?,
                    Ok(None) => break,
                    Err(violation) => {
                        self.flush(input, output).await?;
                        return Err(violation.into());
                    }
                }
            }
            match self.flush(input, output).await? {
                Flushed::InputClosed => return Ok(()),
                Flushed::WrittenAfterReading => continue,
                Flushed::Written => {}
            }
            self.session.buffer_mut().reserve(READ_BYTES);
            tokio::select! {
                read = input.read_buf(self.session.buffer_mut()) => {
                    if read? == 0 {
                        return Ok(());
                    }
                }
                item = items.recv() => {
                    if let Some(item) = item {
                        self.timeline(item)?;
                    }
                    while let Ok(item) = items.try_recv() {
                        self.timeline(item)?;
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
    });
    let mut server = Server {
        core: Arc::clone(&core),
        session: AdapterSession::new(engine, capabilities, MINORS.to_vec()),
        cancels: HashMap::new(),
        opening: HashSet::new(),
        held: VecDeque::new(),
        requests: JoinSet::new(),
    };
    let served = server.serve(items, &mut input, &mut output).await;
    let flushed = if matches!(served, Err(ServeError::Overwhelmed(_))) {
        Ok(Flushed::Written)
    } else {
        server.flush(&mut input, &mut output).await
    };
    drop(server);
    core.backend.stop().await;
    served.and(flushed.map(drop).map_err(ServeError::from))
}
