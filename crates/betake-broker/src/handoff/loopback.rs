use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use betake_adapter_protocol::types::Frame;
use betake_core::Span;
use betake_core::handoff::message::{MAX_PASTE_CHARS, ViewerInput, ViewerMessage};
use betake_core::handoff_machine::{Arrival, ViewAccess, ViewEntry, ViewerId, ViewerIdentity};
use betake_protocol::Object;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, Notify, mpsc, watch};

use crate::clock::Clock;
use crate::engine::StreamItem;
use crate::handoff::driver::{
    BoxFuture, FieldReporter, HandoffDriver, INPUT_DRAIN_SPAN, PENDING_INPUTS, VIEWER_GRACE_SPAN,
    WindowFit, finish_forwarding, forward_viewer_input,
};
use crate::handoff::{ActiveHandoff, HandoffView, ViewError};
use crate::json::{compact, text};
use crate::race::{First, first};
use crate::tasks::Tasks;

const LOOPBACK_HOST: &str = "127.0.0.1";
const REQUEST_HEAD_BYTES: usize = 8_192;
const REQUEST_HEAD_SPAN: Span = Span::from_secs(10);
pub(super) const MESSAGE_BYTES: usize = 4 * MAX_PASTE_CHARS + 16_384;
const VIEWER_CLOSE_SPAN: Span = Span::from_secs(2);
const WEBSOCKET_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const CLOSE_NORMAL: u16 = 1000;
const CLOSE_PROTOCOL: u16 = 1002;
const CLOSE_UNSUPPORTED: u16 = 1003;
const CLOSE_TOO_BIG: u16 = 1009;
const CLOSE_REPLACED: u16 = 4002;

const VIEWER_HTML: &[u8] = include_bytes!("../../../../src/betake/handoff_viewer.html");
const VIEWER_JS: &[u8] = include_bytes!("../../../../src/betake/handoff_viewer.js");
const INPUT_JS: &[u8] = include_bytes!("../../../../src/betake/handoff_input.js");
const VIEWER_CSS: &[u8] = include_bytes!("../../../../src/betake/handoff_viewer.css");

struct RequestHead {
    method: String,
    target: String,
    headers: HashMap<String, String>,
}

struct PathMatch<'a> {
    name: &'a str,
    resource: &'a str,
    query: Option<&'a str>,
}

struct ViewerHandle {
    replaced: watch::Sender<bool>,
    abort: watch::Sender<bool>,
    done: Rc<Notify>,
    finished: Rc<Cell<bool>>,
}

struct ListenerHandle {
    port: u16,
    stop: watch::Sender<bool>,
    accept: Tasks,
}

struct LoopbackState {
    listener: Option<ListenerHandle>,
    handoffs: Vec<Rc<ActiveHandoff>>,
    fits: HashMap<String, Rc<WindowFit>>,
    viewers: HashMap<String, (ViewerId, Rc<ViewerHandle>)>,
    next_viewer: u64,
}

pub struct LoopbackView {
    driver: Rc<dyn HandoffDriver>,
    clock: Clock,
    grace: Span,
    state: Rc<RefCell<LoopbackState>>,
}

impl LoopbackView {
    pub fn new(driver: Rc<dyn HandoffDriver>, clock: Clock) -> Self {
        Self::with_grace(driver, clock, VIEWER_GRACE_SPAN)
    }

    pub fn with_grace(driver: Rc<dyn HandoffDriver>, clock: Clock, grace: Span) -> Self {
        Self {
            driver,
            clock,
            grace,
            state: Rc::new(RefCell::new(LoopbackState {
                listener: None,
                handoffs: Vec::new(),
                fits: HashMap::new(),
                viewers: HashMap::new(),
                next_viewer: 0,
            })),
        }
    }

    #[cfg(test)]
    pub fn serving(&self) -> bool {
        self.state.borrow().listener.is_some()
    }

    fn authority(&self) -> String {
        let port = self
            .state
            .borrow()
            .listener
            .as_ref()
            .map_or(0, |listener| listener.port);
        format!("{LOOPBACK_HOST}:{port}")
    }

    fn link(&self, token: &str) -> String {
        format!("http://{}/h/{token}/", self.authority())
    }
}

impl HandoffView for LoopbackView {
    fn start(&self) {}

    fn refusal(&self) -> Option<&'static str> {
        None
    }

    fn admit(
        &self,
        handoff: Rc<ActiveHandoff>,
    ) -> BoxFuture<'_, Result<Option<String>, ViewError>> {
        Box::pin(async move {
            let need_listener = self.state.borrow().listener.is_none();
            if need_listener {
                let listener = TcpListener::bind((LOOPBACK_HOST, 0))
                    .await
                    .map_err(|error| ViewError::Io(error.to_string()))?;
                let port = listener
                    .local_addr()
                    .map_err(|error| ViewError::Io(error.to_string()))?
                    .port();
                let (stop_tx, mut stop_rx) = watch::channel(false);
                let accept = Tasks::default();
                let state = Rc::clone(&self.state);
                let driver = Rc::clone(&self.driver);
                let clock = self.clock.clone();
                let connection_tasks = Rc::new(Tasks::default());
                let accepted_connections = Rc::clone(&connection_tasks);
                accept.spawn(async move {
                    loop {
                        let accepted =
                            match first(listener.accept(), stop_rx.wait_for(|stopped| *stopped))
                                .await
                            {
                                First::Left(Ok((stream, _))) => Some(stream),
                                First::Left(Err(_)) => None,
                                First::Right(_) => break,
                            };
                        if let Some(stream) = accepted {
                            let state = Rc::clone(&state);
                            let driver = Rc::clone(&driver);
                            let clock = clock.clone();
                            let stop_conn = stop_rx.clone();
                            accepted_connections.spawn(async move {
                                serve_connection(stream, port, state, driver, clock, stop_conn)
                                    .await;
                            });
                        }
                    }
                    drop(listener);
                    connection_tasks.drain().await;
                });
                let previous = self.state.borrow_mut().listener.replace(ListenerHandle {
                    port,
                    stop: stop_tx,
                    accept,
                });
                if let Some(previous) = previous {
                    previous.stop.send_replace(true);
                    previous.accept.drain().await;
                }
            }
            let token = handoff.token().to_owned();
            let fit = Rc::new(WindowFit::new(
                Rc::clone(&self.driver),
                self.clock.clone(),
                handoff.tab_id(),
                self.grace,
            ));
            {
                let mut state = self.state.borrow_mut();
                state.handoffs.push(handoff);
                state.fits.insert(token.clone(), fit);
            }
            Ok(Some(self.link(&token)))
        })
    }

    fn entry(&self, handoff: &ActiveHandoff) -> ViewEntry {
        let present = self
            .state
            .borrow()
            .handoffs
            .iter()
            .any(|active| active.token() == handoff.token());
        if !present {
            return ViewEntry {
                access: ViewAccess::Unavailable(None),
                warning: None,
            };
        }
        ViewEntry {
            access: ViewAccess::Link(self.link(handoff.token())),
            warning: None,
        }
    }

    fn status(&self) -> Object {
        let mut status = Object::new();
        status.insert("mode", text("local"));
        status
    }

    fn revoke(&self, handoff: &ActiveHandoff) -> BoxFuture<'_, ()> {
        let token = handoff.token().to_owned();
        Box::pin(async move {
            let viewer = {
                let mut state = self.state.borrow_mut();
                state.handoffs.retain(|active| active.token() != token);
                state
                    .viewers
                    .get(&token)
                    .map(|(_, handle)| Rc::clone(handle))
            };
            if let Some(viewer) = viewer
                && !viewer.finished.get()
            {
                let wait = INPUT_DRAIN_SPAN.saturating_add(VIEWER_CLOSE_SPAN);
                let deadline = self.clock.monotonic().saturating_add(wait);
                let waited = first(
                    async {
                        while !viewer.finished.get() {
                            viewer.done.notified().await;
                        }
                    },
                    self.clock.sleep_until(deadline),
                )
                .await;
                if matches!(waited, First::Right(())) {
                    viewer.abort.send_replace(true);
                    while !viewer.finished.get() {
                        viewer.done.notified().await;
                    }
                }
            }
            let fit = self.state.borrow_mut().fits.remove(&token);
            if let Some(fit) = fit {
                fit.restore().await;
            }
            let idle_listener = {
                let mut state = self.state.borrow_mut();
                if state.handoffs.is_empty() {
                    state.listener.take()
                } else {
                    None
                }
            };
            if let Some(listener) = idle_listener {
                listener.stop.send_replace(true);
                listener.accept.drain().await;
            }
        })
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let (handoffs, listener, fits, viewers) = {
                let mut state = self.state.borrow_mut();
                let handoffs = std::mem::take(&mut state.handoffs);
                let listener = state.listener.take();
                let fits: Vec<Rc<WindowFit>> = state.fits.drain().map(|(_, fit)| fit).collect();
                let viewers: Vec<Rc<ViewerHandle>> = state
                    .viewers
                    .values()
                    .map(|(_, handle)| Rc::clone(handle))
                    .collect();
                (handoffs, listener, fits, viewers)
            };
            for handoff in handoffs {
                handoff.finish_closed();
            }
            for viewer in viewers {
                viewer.abort.send_replace(true);
            }
            if let Some(listener) = listener {
                listener.stop.send_replace(true);
                listener.accept.drain().await;
            }
            for fit in fits {
                fit.restore().await;
            }
        })
    }
}

async fn serve_connection(
    mut stream: TcpStream,
    port: u16,
    state: Rc<RefCell<LoopbackState>>,
    driver: Rc<dyn HandoffDriver>,
    clock: Clock,
    mut stop: watch::Receiver<bool>,
) {
    let authority = format!("{LOOPBACK_HOST}:{port}");
    let origin = format!("http://{authority}");
    let head = {
        let deadline = clock.monotonic().saturating_add(REQUEST_HEAD_SPAN);
        let read_fut = read_request_head(&mut stream);
        match first(
            first(read_fut, clock.sleep_until(deadline)),
            stop.wait_for(|stopped| *stopped),
        )
        .await
        {
            First::Left(First::Left(Ok(head))) => head,
            First::Left(First::Left(Err(HeadError::BadRequest))) => {
                let _ = write_reply(
                    &mut stream,
                    &authority,
                    400,
                    None,
                    "text/plain; charset=utf-8",
                )
                .await;
                let _ = stream.shutdown().await;
                return;
            }
            First::Left(First::Left(Err(HeadError::Closed)))
            | First::Left(First::Right(()))
            | First::Right(_) => {
                let _ = stream.shutdown().await;
                return;
            }
        }
    };
    let Ok(request) = parse_head(&head) else {
        let _ = write_reply(
            &mut stream,
            &authority,
            400,
            None,
            "text/plain; charset=utf-8",
        )
        .await;
        let _ = stream.shutdown().await;
        return;
    };
    if request.headers.get("host").map(String::as_str) != Some(authority.as_str()) {
        let _ = write_reply(
            &mut stream,
            &authority,
            421,
            None,
            "text/plain; charset=utf-8",
        )
        .await;
        let _ = stream.shutdown().await;
        return;
    }
    if request.method != "GET" {
        let _ = write_reply(
            &mut stream,
            &authority,
            405,
            None,
            "text/plain; charset=utf-8",
        )
        .await;
        let _ = stream.shutdown().await;
        return;
    }
    let Some(matched) = match_handoff_path(&request.target) else {
        let _ = write_reply(
            &mut stream,
            &authority,
            404,
            None,
            "text/plain; charset=utf-8",
        )
        .await;
        let _ = stream.shutdown().await;
        return;
    };
    let handoff = find_handoff(&state.borrow().handoffs, matched.name);
    let Some(handoff) = handoff else {
        let _ = write_reply(
            &mut stream,
            &authority,
            404,
            None,
            "text/plain; charset=utf-8",
        )
        .await;
        let _ = stream.shutdown().await;
        return;
    };
    if matched.resource != "ws" {
        let (body, content_type) = viewer_asset(matched.resource);
        let _ = write_reply(&mut stream, &authority, 200, Some(body), content_type).await;
        let _ = stream.shutdown().await;
        return;
    }
    upgrade_websocket(
        stream,
        &authority,
        &origin,
        handoff,
        &request,
        matched.query,
        state,
        driver,
        clock,
        stop,
    )
    .await;
}

#[expect(
    clippy::too_many_arguments,
    reason = "websocket upgrade needs request context and broker handles"
)]
async fn upgrade_websocket(
    mut stream: TcpStream,
    authority: &str,
    origin: &str,
    handoff: Rc<ActiveHandoff>,
    request: &RequestHead,
    query: Option<&str>,
    state: Rc<RefCell<LoopbackState>>,
    driver: Rc<dyn HandoffDriver>,
    clock: Clock,
    mut stop: watch::Receiver<bool>,
) {
    if request.headers.get("origin").map(String::as_str) != Some(origin) {
        let _ = write_reply(
            &mut stream,
            authority,
            403,
            None,
            "text/plain; charset=utf-8",
        )
        .await;
        let _ = stream.shutdown().await;
        return;
    }
    let identity = match query {
        None => None,
        Some(query) => {
            let Some(hex) = query.strip_prefix("viewer=") else {
                let _ = write_reply(
                    &mut stream,
                    authority,
                    400,
                    None,
                    "text/plain; charset=utf-8",
                )
                .await;
                let _ = stream.shutdown().await;
                return;
            };
            let Some(identity) = ViewerIdentity::parse(hex) else {
                let _ = write_reply(
                    &mut stream,
                    authority,
                    400,
                    None,
                    "text/plain; charset=utf-8",
                )
                .await;
                let _ = stream.shutdown().await;
                return;
            };
            Some(identity)
        }
    };
    let accept = request
        .headers
        .get("sec-websocket-key")
        .and_then(|key| accept_key(key));
    let upgrade_ok = request
        .headers
        .get("upgrade")
        .is_some_and(|value| value.eq_ignore_ascii_case("websocket"));
    let connection_ok = header_has_token(
        request.headers.get("connection").map(String::as_str),
        "upgrade",
    );
    let version_ok = request
        .headers
        .get("sec-websocket-version")
        .map(String::as_str)
        == Some("13");
    let Some(accept) = accept.filter(|_| upgrade_ok && connection_ok && version_ok) else {
        let _ = write_reply(
            &mut stream,
            authority,
            400,
            None,
            "text/plain; charset=utf-8",
        )
        .await;
        let _ = stream.shutdown().await;
        return;
    };

    let viewer_id = {
        let mut guard = state.borrow_mut();
        guard.next_viewer = guard.next_viewer.wrapping_add(1);
        ViewerId::new(guard.next_viewer)
    };
    match handoff.viewer_arrives(viewer_id, identity) {
        Arrival::Ending => {
            let _ = write_reply(
                &mut stream,
                authority,
                409,
                None,
                "text/plain; charset=utf-8",
            )
            .await;
            let _ = stream.shutdown().await;
        }
        Arrival::Superseded => {
            if write_switch(&mut stream, &accept).await.is_ok() {
                let (reader, writer) = stream.into_split();
                let socket = ViewerSocket::new(reader, writer);
                let mut replaced = Object::new();
                replaced.insert("type", text("replaced"));
                let _ = socket.send_text(&replaced).await;
                socket.close(CLOSE_REPLACED).await;
                socket.shutdown(&clock).await;
            }
        }
        Arrival::Admitted { replaces } => {
            let token = handoff.token().to_owned();
            let (replaced_tx, _) = watch::channel(false);
            let (abort_tx, mut abort_rx) = watch::channel(false);
            let handle = Rc::new(ViewerHandle {
                replaced: replaced_tx,
                abort: abort_tx,
                done: Rc::new(Notify::new()),
                finished: Rc::new(Cell::new(false)),
            });
            let earlier = state
                .borrow_mut()
                .viewers
                .insert(token.clone(), (viewer_id, Rc::clone(&handle)));

            struct Cleanup {
                state: Rc<RefCell<LoopbackState>>,
                handoff: Rc<ActiveHandoff>,
                token: String,
                viewer_id: ViewerId,
                handle: Rc<ViewerHandle>,
            }
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    self.handoff.viewer_closed(self.viewer_id);
                    let mut guard = self.state.borrow_mut();
                    if guard
                        .viewers
                        .get(&self.token)
                        .is_some_and(|(id, _)| *id == self.viewer_id)
                    {
                        guard.viewers.remove(&self.token);
                    }
                    self.handle.finished.set(true);
                    self.handle.done.notify_waiters();
                }
            }
            let _cleanup = Cleanup {
                state: Rc::clone(&state),
                handoff: Rc::clone(&handoff),
                token: token.clone(),
                viewer_id,
                handle: Rc::clone(&handle),
            };

            if replaces.is_some()
                && let Some((_, earlier_handle)) = earlier
            {
                earlier_handle.replaced.send_replace(true);
                let deadline = clock.monotonic().saturating_add(VIEWER_CLOSE_SPAN);
                let waited = first(
                    async {
                        while !earlier_handle.finished.get() {
                            earlier_handle.done.notified().await;
                        }
                    },
                    clock.sleep_until(deadline),
                )
                .await;
                if matches!(waited, First::Right(())) {
                    earlier_handle.abort.send_replace(true);
                    while !earlier_handle.finished.get() {
                        earlier_handle.done.notified().await;
                    }
                }
            }

            if write_switch(&mut stream, &accept).await.is_err() {
                return;
            }
            let fit = state.borrow().fits.get(&token).cloned();
            let (reader, writer) = stream.into_split();
            let socket = Rc::new(ViewerSocket::new(reader, writer));
            let _ = first(
                view_loop(
                    Rc::clone(&handoff),
                    viewer_id,
                    Rc::clone(&socket),
                    Rc::clone(&handle),
                    fit,
                    driver,
                    clock.clone(),
                ),
                first(
                    abort_rx.wait_for(|aborted| *aborted),
                    stop.wait_for(|stopped| *stopped),
                ),
            )
            .await;
            socket.shutdown(&clock).await;
        }
    }
}

async fn view_loop(
    handoff: Rc<ActiveHandoff>,
    viewer_id: ViewerId,
    socket: Rc<ViewerSocket>,
    handle: Rc<ViewerHandle>,
    fit: Option<Rc<WindowFit>>,
    driver: Rc<dyn HandoffDriver>,
    clock: Clock,
) {
    let mut replaced_rx = handle.replaced.subscribe();
    let Some(greeting) = handoff.greeting() else {
        return;
    };
    if socket.send_text(&greeting).await.is_err() {
        return;
    }
    if let Some(fit) = &fit {
        fit.viewer_present();
    }

    let opened = tokio::select! {
        biased;
        () = handoff.wait_ending() => None,
        _ = replaced_rx.wait_for(|replaced| *replaced) => None,
        stream = driver.open_frame_stream(handoff.tab_id()) => stream.ok(),
    };
    if let Some(mut frame_stream) = opened {
        let latest: Rc<RefCell<Option<Frame>>> = Rc::new(RefCell::new(None));
        let frame_ready = Rc::new(Notify::new());
        let (pending_tx, pending_rx) = mpsc::channel::<Option<ViewerInput>>(PENDING_INPUTS);
        let forwarder_done = Rc::new(Notify::new());
        let forwarder_finished = Rc::new(Cell::new(false));
        let reporter_socket = Rc::clone(&socket);
        let reporter: FieldReporter = Rc::new(move |message: Object| {
            let socket = Rc::clone(&reporter_socket);
            Box::pin(async move {
                let _ = socket.send_text(&message).await;
            })
        });

        let tasks = Tasks::default();

        let forward_driver = Rc::clone(&driver);
        let forward_handoff = Rc::clone(&handoff);
        let forward_clock = clock.clone();
        let forward_done = Rc::clone(&forwarder_done);
        let forward_flag = Rc::clone(&forwarder_finished);
        tasks.spawn(async move {
            forward_viewer_input(
                forward_driver,
                forward_handoff,
                forward_clock,
                pending_rx,
                Some(reporter),
            )
            .await;
            forward_flag.set(true);
            forward_done.notify_waiters();
        });

        let latest_for_recv = Rc::clone(&latest);
        let ready_for_recv = Rc::clone(&frame_ready);
        let stream_pull = async {
            while let Some(item) = frame_stream.recv().await {
                if let StreamItem::Frame(frame) = item {
                    *latest_for_recv.borrow_mut() = Some(frame);
                    ready_for_recv.notify_one();
                }
            }
            std::future::pending::<()>().await;
        };

        let latest_for_send = Rc::clone(&latest);
        let ready_for_send = Rc::clone(&frame_ready);
        let send_socket = Rc::clone(&socket);
        let send_frames = async {
            loop {
                ready_for_send.notified().await;
                let frame = latest_for_send.borrow_mut().take();
                if let Some(frame) = frame
                    && send_socket.send_frame(&frame).await.is_err()
                {
                    return;
                }
            }
        };

        let read_socket = Rc::clone(&socket);
        let read_tx = pending_tx.clone();
        let read_fit = fit.clone();
        let read_input = async {
            while let Some(payload) = read_socket.receive().await {
                match ViewerMessage::parse(&payload) {
                    Ok(ViewerMessage::Ping) => {
                        let mut pong = Object::new();
                        pong.insert("type", text("pong"));
                        if read_socket.send_text(&pong).await.is_err() {
                            break;
                        }
                    }
                    Ok(ViewerMessage::Area(area)) => {
                        if let Some(fit) = &read_fit {
                            fit.report(area);
                        }
                    }
                    Ok(ViewerMessage::Input(input)) => {
                        if read_tx.send(Some(input)).await.is_err() {
                            break;
                        }
                    }
                    Err(_) => {}
                }
            }
            let _ = read_tx.send(None).await;
            std::future::pending::<()>().await;
        };

        let wait_forwarder = async {
            while !forwarder_finished.get() {
                forwarder_done.notified().await;
            }
        };

        let wait_ending = handoff.wait_ending();

        tokio::select! {
            biased;
            () = wait_ending => {}
            _ = replaced_rx.wait_for(|replaced| *replaced) => {}
            () = send_frames => {}
            () = wait_forwarder => {}
            () = read_input => {}
            () = stream_pull => {}
        }

        finish_forwarding(&pending_tx, &forwarder_done, &forwarder_finished, &clock).await;
        drop(tasks);
        frame_stream.close().await;
    }

    if let Some(fit) = &fit {
        fit.viewer_gone();
    }

    let farewell = handoff.farewell(viewer_id);
    if let Some(message) = farewell.message() {
        let _ = socket.send_text(&message).await;
    }
    socket.close(farewell.close_code()).await;
}

struct ViewerSocket {
    reader: Mutex<OwnedReadHalf>,
    writer: Mutex<OwnedWriteHalf>,
    closed: Cell<bool>,
}

impl ViewerSocket {
    fn new(reader: OwnedReadHalf, writer: OwnedWriteHalf) -> Self {
        Self {
            reader: Mutex::new(reader),
            writer: Mutex::new(writer),
            closed: Cell::new(false),
        }
    }

    async fn send_raw(&self, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
        let mut header = Vec::with_capacity(10);
        header.push(0x80 | opcode);
        let length = payload.len();
        if length < 126 {
            header.push(u8::try_from(length).unwrap_or(0));
        } else if length < (1 << 16) {
            header.push(126);
            header.extend_from_slice(&u16::try_from(length).unwrap_or(0).to_be_bytes());
        } else {
            header.push(127);
            header.extend_from_slice(&(length as u64).to_be_bytes());
        }
        let mut writer = self.writer.lock().await;
        if self.closed.get() && opcode != 0x8 {
            return Ok(());
        }
        writer.write_all(&header).await?;
        writer.write_all(payload).await?;
        writer.flush().await
    }

    async fn send_text(&self, message: &Object) -> std::io::Result<()> {
        let Some(bytes) = compact(message) else {
            return Ok(());
        };
        self.send_raw(0x1, &bytes).await
    }

    async fn send_frame(&self, frame: &Frame) -> std::io::Result<()> {
        let width = u32::try_from(frame.width).unwrap_or(0);
        let height = u32::try_from(frame.height).unwrap_or(0);
        let mut payload = Vec::with_capacity(8 + frame.jpeg.len());
        payload.extend_from_slice(&width.to_be_bytes());
        payload.extend_from_slice(&height.to_be_bytes());
        payload.extend_from_slice(&frame.jpeg);
        self.send_raw(0x2, &payload).await
    }

    async fn close(&self, code: u16) {
        if self.closed.replace(true) {
            return;
        }
        let _ = self.send_raw(0x8, &code.to_be_bytes()).await;
    }

    async fn shutdown(&self, clock: &Clock) {
        let deadline = clock.monotonic().saturating_add(VIEWER_CLOSE_SPAN);
        let mut writer = self.writer.lock().await;
        let _ = first(writer.shutdown(), clock.sleep_until(deadline)).await;
    }

    async fn receive(&self) -> Option<String> {
        let mut fragmented: Option<Vec<u8>> = None;
        loop {
            let (fin, opcode, payload) = {
                let mut reader = self.reader.lock().await;
                let mut prefix = [0_u8; 2];
                if reader.read_exact(&mut prefix).await.is_err() {
                    return None;
                }
                let first = prefix[0];
                let second = prefix[1];
                let fin = (first & 0x80) != 0;
                let opcode = first & 0x0F;
                let mut length = u64::from(second & 0x7F);
                if (first & 0x70) != 0 || (second & 0x80) == 0 || (opcode >= 0x8 && !fin) {
                    drop(reader);
                    self.close(CLOSE_PROTOCOL).await;
                    return None;
                }
                if length == 126 {
                    let mut extended = [0_u8; 2];
                    if reader.read_exact(&mut extended).await.is_err() {
                        return None;
                    }
                    length = u64::from(u16::from_be_bytes(extended));
                } else if length == 127 {
                    let mut extended = [0_u8; 8];
                    if reader.read_exact(&mut extended).await.is_err() {
                        return None;
                    }
                    length = u64::from_be_bytes(extended);
                }
                let accumulated = if opcode == 0x0 {
                    fragmented.as_ref().map_or(0_u64, |buf| buf.len() as u64)
                } else {
                    0
                };
                if length > MESSAGE_BYTES as u64
                    || accumulated.saturating_add(length) > MESSAGE_BYTES as u64
                    || (opcode >= 0x8 && length > 125)
                {
                    drop(reader);
                    self.close(CLOSE_TOO_BIG).await;
                    return None;
                }
                let mut mask = [0_u8; 4];
                if reader.read_exact(&mut mask).await.is_err() {
                    return None;
                }
                let Ok(size) = usize::try_from(length) else {
                    drop(reader);
                    self.close(CLOSE_TOO_BIG).await;
                    return None;
                };
                let mut payload = vec![0_u8; size];
                if reader.read_exact(&mut payload).await.is_err() {
                    return None;
                }
                for (index, byte) in payload.iter_mut().enumerate() {
                    *byte ^= mask[index % 4];
                }
                (fin, opcode, payload)
            };

            if opcode == 0x8 {
                self.close(CLOSE_NORMAL).await;
                return None;
            }
            if opcode == 0x9 {
                let _ = self.send_raw(0xA, &payload).await;
                continue;
            }
            if opcode == 0xA {
                continue;
            }
            if opcode >= 0x8 {
                self.close(CLOSE_PROTOCOL).await;
                return None;
            }
            let assembled = match opcode {
                0x1 => {
                    if fragmented.is_some() {
                        self.close(CLOSE_PROTOCOL).await;
                        return None;
                    }
                    if fin {
                        payload
                    } else {
                        fragmented = Some(payload);
                        continue;
                    }
                }
                0x0 => {
                    let Some(buffer) = fragmented.as_mut() else {
                        self.close(CLOSE_PROTOCOL).await;
                        return None;
                    };
                    buffer.extend_from_slice(&payload);
                    if fin {
                        fragmented.take().unwrap_or_default()
                    } else {
                        continue;
                    }
                }
                _ => {
                    self.close(CLOSE_UNSUPPORTED).await;
                    return None;
                }
            };
            match String::from_utf8(assembled) {
                Ok(text) => return Some(text),
                Err(_) => {
                    self.close(CLOSE_PROTOCOL).await;
                    return None;
                }
            }
        }
    }
}

enum HeadError {
    BadRequest,
    Closed,
}

async fn read_request_head(stream: &mut TcpStream) -> Result<Vec<u8>, HeadError> {
    let mut buffer = Vec::with_capacity(512);
    let mut byte = [0_u8; 1];
    loop {
        match stream.read(&mut byte).await {
            Ok(0) => return Err(HeadError::Closed),
            Ok(_) => {
                buffer.push(byte[0]);
                if buffer.ends_with(b"\r\n\r\n") {
                    buffer.truncate(buffer.len().saturating_sub(4));
                    return Ok(buffer);
                }
                if buffer.len() > REQUEST_HEAD_BYTES + 3 {
                    return Err(HeadError::BadRequest);
                }
            }
            Err(_) => return Err(HeadError::Closed),
        }
    }
}

fn parse_head(head: &[u8]) -> Result<RequestHead, ()> {
    if !head.is_ascii() {
        return Err(());
    }
    let text = std::str::from_utf8(head).map_err(|_| ())?;
    let mut lines = text.split("\r\n");
    let first = lines.next().ok_or(())?;
    let parts: Vec<&str> = first.split(' ').collect();
    if parts.len() != 3 || !matches!(parts[2], "HTTP/1.1" | "HTTP/1.0") {
        return Err(());
    }
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (name, value) = line.split_once(':').ok_or(())?;
        let name = name.trim().to_ascii_lowercase();
        if name.is_empty() || headers.contains_key(&name) {
            return Err(());
        }
        headers.insert(name, value.trim().to_owned());
    }
    Ok(RequestHead {
        method: parts[0].to_owned(),
        target: parts[1].to_owned(),
        headers,
    })
}

fn match_handoff_path(target: &str) -> Option<PathMatch<'_>> {
    let rest = target.strip_prefix("/h/")?;
    let (name, rest) = rest.split_once('/')?;
    if name.is_empty()
        || name.len() > 128
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return None;
    }
    let (resource, query) = match rest.split_once('?') {
        Some((resource, query)) => {
            if query.contains('#') {
                return None;
            }
            (resource, Some(query))
        }
        None => (rest, None),
    };
    if !matches!(
        resource,
        "" | "viewer.js" | "input.js" | "viewer.css" | "ws"
    ) {
        return None;
    }
    Some(PathMatch {
        name,
        resource,
        query,
    })
}

fn viewer_asset(resource: &str) -> (&'static [u8], &'static str) {
    match resource {
        "" => (VIEWER_HTML, "text/html; charset=utf-8"),
        "viewer.js" => (VIEWER_JS, "text/javascript; charset=utf-8"),
        "input.js" => (INPUT_JS, "text/javascript; charset=utf-8"),
        "viewer.css" => (VIEWER_CSS, "text/css; charset=utf-8"),
        _ => (b"", "text/plain; charset=utf-8"),
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (&a, &b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

fn find_handoff(handoffs: &[Rc<ActiveHandoff>], name: &str) -> Option<Rc<ActiveHandoff>> {
    let presented = name.as_bytes();
    let mut found = None;
    for handoff in handoffs {
        if constant_time_eq(handoff.token().as_bytes(), presented) {
            found = Some(Rc::clone(handoff));
        }
    }
    found
}

fn header_has_token(value: Option<&str>, expected: &str) -> bool {
    value.is_some_and(|value| {
        value
            .split(',')
            .any(|part| part.trim().eq_ignore_ascii_case(expected))
    })
}

pub(crate) fn accept_key(key: &str) -> Option<String> {
    let decoded = BASE64_STANDARD.decode(key).ok()?;
    if decoded.len() != 16 {
        return None;
    }
    let mut input = Vec::with_capacity(key.len() + WEBSOCKET_GUID.len());
    input.extend_from_slice(key.as_bytes());
    input.extend_from_slice(WEBSOCKET_GUID.as_bytes());
    let digest = sha1(&input);
    Some(BASE64_STANDARD.encode(digest))
}

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_length = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_length.to_be_bytes());

    let mut w = [0_u32; 80];
    for chunk in padded.chunks_exact(64) {
        for (index, word) in chunk.chunks_exact(4).enumerate() {
            w[index] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for index in 16..80 {
            w[index] = (w[index - 3] ^ w[index - 8] ^ w[index - 14] ^ w[index - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (index, &word) in w.iter().enumerate() {
            let (f, k) = match index {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0_u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        101 => "Switching Protocols",
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        421 => "Misdirected Request",
        _ => "Error",
    }
}

async fn write_switch(stream: &mut TcpStream, accept: &str) -> std::io::Result<()> {
    let response = format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await
}

async fn write_reply(
    stream: &mut TcpStream,
    authority: &str,
    status: u16,
    body: Option<&[u8]>,
    content_type: &str,
) -> std::io::Result<()> {
    let reason = reason_phrase(status);
    let payload = body.unwrap_or(reason.as_bytes());
    let csp = format!(
        "default-src 'none'; script-src 'self'; style-src 'self'; \
         connect-src 'self' ws://{authority}; base-uri 'none'; \
         form-action 'none'; frame-ancestors 'none'"
    );
    let headers = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\n\
         Content-Security-Policy: {csp}\r\n\
         X-Content-Type-Options: nosniff\r\n\
         X-Frame-Options: DENY\r\n\
         Cross-Origin-Opener-Policy: same-origin\r\n\
         Cross-Origin-Resource-Policy: same-origin\r\n\
         Connection: close\r\n\r\n",
        payload.len()
    );
    stream.write_all(headers.as_bytes()).await?;
    stream.write_all(payload).await?;
    stream.flush().await
}
