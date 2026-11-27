use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use betake_adapter_protocol::types::{
    CropChange, EncodedCodec, EncodedProfile, FilledLogin, FocusedField as WireFocusedField,
    ForwardedInput as WireForwardedInput, HistoryDirection as WireHistoryDirection, KeyPress,
    KeyStroke, LoadState, LoginRole as WireLoginRole, PanGesture, PanPhase as WirePanPhase,
    PastedText, PathPoint as WirePathPoint, Point as WirePoint, PointerAim,
    PointerButton as WirePointerButton, PointerMove, PointerPath, PointerPress, PointerTap,
    TextEntry, WheelTurn, WindowRoom as WireWindowRoom, WindowSize as WireWindowSize,
};
use betake_adapter_protocol::{FiniteF64, TabId as EngineTabId, ops};
use betake_core::handoff::adapter::{
    FocusedField, ForwardedInput, HistoryDirection, LoginRole, PanPhase, Point, PointerButton,
    Rect, WindowRoom, WindowSize,
};
use betake_core::handoff::merge::{Pressed, Step, answers_press, moves_focus, next_step};
use betake_core::handoff::message::{PasteMiss, ViewerInput, field_message, paste_miss_message};
use betake_core::handoff::window::{ViewerArea, window_size};
use betake_core::{Span, TabId};
use betake_protocol::{JsonString, Object, Value};
use tokio::sync::{Notify, mpsc};

use crate::adapter_client::EngineError;
use crate::clock::Clock;
use crate::engine::{Engine, StreamGuard, StreamItem};
use crate::handoff::ActiveHandoff;
use crate::race::first;
use crate::tasks::Tasks;

pub const PENDING_INPUTS: usize = 256;
pub const INPUT_DRAIN_SPAN: Span = Span::from_secs(3);
pub const VIEWER_GRACE_SPAN: Span = Span::from_secs(60);

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;
pub type InputSender = mpsc::Sender<Option<ViewerInput>>;
pub type InputReceiver = mpsc::Receiver<Option<ViewerInput>>;
pub type FieldReporter = Rc<dyn Fn(Object) -> BoxFuture<'static, ()>>;

pub trait StreamHandle {
    fn recv(&mut self) -> BoxFuture<'_, Option<StreamItem>>;
    fn close(self: Box<Self>) -> BoxFuture<'static, ()>;
}

impl StreamHandle for StreamGuard {
    fn recv(&mut self) -> BoxFuture<'_, Option<StreamItem>> {
        Box::pin(Self::recv(self))
    }

    fn close(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(Self::close(*self))
    }
}

pub trait HandoffDriver {
    fn open_frame_stream(
        &self,
        tab_id: TabId,
    ) -> BoxFuture<'_, Result<Box<dyn StreamHandle>, EngineError>>;

    fn open_encoded_stream(
        &self,
        tab_id: TabId,
        codec: EncodedCodec,
        stills: bool,
        profile: EncodedProfile,
        bitrate: Option<i64>,
    ) -> BoxFuture<'_, Result<Box<dyn StreamHandle>, EngineError>>;

    fn stream_control(
        &self,
        tab_id: TabId,
        bitrate: Option<i64>,
        max_fps: Option<i64>,
        keyframe: bool,
    ) -> BoxFuture<'_, Result<(), EngineError>>;

    fn forward_input(
        &self,
        tab_id: TabId,
        input: ForwardedInput,
    ) -> BoxFuture<'_, Result<bool, EngineError>>;

    fn focused_field(&self, tab_id: TabId) -> BoxFuture<'_, Result<FocusedField, EngineError>>;

    fn traverse_history(
        &self,
        tab_id: TabId,
        direction: HistoryDirection,
    ) -> BoxFuture<'_, Result<(), EngineError>>;

    fn window_room(&self, tab_id: TabId) -> BoxFuture<'_, Result<Option<WindowRoom>, EngineError>>;

    fn size_window(
        &self,
        tab_id: TabId,
        size: Option<WindowSize>,
    ) -> BoxFuture<'_, Result<(), EngineError>>;
}

pub struct EngineHandoffDriver {
    engine: Rc<Engine>,
}

impl EngineHandoffDriver {
    pub fn new(engine: Rc<Engine>) -> Self {
        Self { engine }
    }
}

fn engine_tab(tab_id: TabId) -> EngineTabId {
    EngineTabId::new(tab_id.to_string())
}

fn wire_finite(value: f64) -> Option<FiniteF64> {
    FiniteF64::new(value)
}

fn wire_point(point: Point) -> Option<WirePoint> {
    Some(WirePoint {
        x: wire_finite(point.x)?,
        y: wire_finite(point.y)?,
    })
}

fn wire_button(button: PointerButton) -> WirePointerButton {
    match button {
        PointerButton::Left => WirePointerButton::Left,
        PointerButton::Middle => WirePointerButton::Middle,
        PointerButton::Right => WirePointerButton::Right,
    }
}

fn wire_phase(phase: PanPhase) -> WirePanPhase {
    match phase {
        PanPhase::Begin => WirePanPhase::Begin,
        PanPhase::Update => WirePanPhase::Update,
        PanPhase::End => WirePanPhase::End,
    }
}

fn json_text(text: &JsonString) -> String {
    text.to_utf8()
        .unwrap_or_else(|| String::from_utf16_lossy(text.units()))
}

fn wire_input(input: ForwardedInput) -> Option<WireForwardedInput> {
    Some(match input {
        ForwardedInput::PointerMove { point } => WireForwardedInput::PointerMove(PointerMove {
            point: wire_point(point)?,
        }),
        ForwardedInput::PointerPath { points } => WireForwardedInput::PointerPath(PointerPath {
            points: points
                .into_iter()
                .map(|sample| {
                    Some(WirePathPoint {
                        point: wire_point(sample.point)?,
                        at_ms: wire_finite(sample.at_ms)?,
                    })
                })
                .collect::<Option<Vec<_>>>()?,
        }),
        ForwardedInput::PointerPress {
            point,
            button,
            pressed,
            clicks,
        } => WireForwardedInput::PointerPress(PointerPress {
            point: wire_point(point)?,
            button: wire_button(button),
            pressed,
            clicks,
        }),
        ForwardedInput::PointerAim { point } => WireForwardedInput::PointerAim(PointerAim {
            point: wire_point(point)?,
        }),
        ForwardedInput::PointerTap {
            point,
            button,
            clicks,
        } => WireForwardedInput::PointerTap(PointerTap {
            point: wire_point(point)?,
            button: wire_button(button),
            clicks,
        }),
        ForwardedInput::WheelTurn { point, delta } => WireForwardedInput::WheelTurn(WheelTurn {
            point: wire_point(point)?,
            delta: wire_point(delta)?,
        }),
        ForwardedInput::PanGesture {
            point,
            phase,
            delta,
        } => WireForwardedInput::PanGesture(PanGesture {
            point: wire_point(point)?,
            phase: wire_phase(phase),
            delta: wire_point(delta)?,
        }),
        ForwardedInput::KeyPress { key, pressed } => {
            WireForwardedInput::KeyPress(KeyPress { key, pressed })
        }
        ForwardedInput::KeyStroke { key, count } => {
            WireForwardedInput::KeyStroke(KeyStroke { key, count })
        }
        ForwardedInput::TextEntry { text } => WireForwardedInput::TextEntry(TextEntry {
            text: json_text(&text),
        }),
        ForwardedInput::PastedText { text, chord } => {
            WireForwardedInput::PastedText(PastedText { text, chord })
        }
        ForwardedInput::FilledLogin {
            username,
            password,
            code,
        } => WireForwardedInput::FilledLogin(FilledLogin {
            username: username.as_ref().map(json_text),
            password: password.as_ref().map(json_text),
            code: code.as_ref().map(json_text),
        }),
    })
}

fn core_field(field: WireFocusedField) -> FocusedField {
    let rect = |bounds: betake_adapter_protocol::types::Bounds| Rect {
        x: bounds.x.get(),
        y: bounds.y.get(),
        width: bounds.width.get(),
        height: bounds.height.get(),
    };
    let login = match field.login {
        WireLoginRole::None => LoginRole::None,
        WireLoginRole::Username => LoginRole::Username,
        WireLoginRole::CurrentPassword => LoginRole::CurrentPassword,
        WireLoginRole::NewPassword => LoginRole::NewPassword,
        WireLoginRole::OneTimeCode => LoginRole::OneTimeCode,
    };
    FocusedField {
        editable: field.editable,
        password: field.password,
        rect: field.r#box.map(rect),
        caret: field.caret.map(rect),
        login,
        paired: field.paired,
    }
}

fn core_room(room: WireWindowRoom) -> WindowRoom {
    WindowRoom {
        normal: WindowSize {
            width: room.normal.width,
            height: room.normal.height,
        },
        chrome: WindowSize {
            width: room.chrome.width,
            height: room.chrome.height,
        },
        available_height: room.available_height,
    }
}

impl HandoffDriver for EngineHandoffDriver {
    fn open_frame_stream(
        &self,
        tab_id: TabId,
    ) -> BoxFuture<'_, Result<Box<dyn StreamHandle>, EngineError>> {
        Box::pin(async move {
            let guard = self.engine.open_frame_stream(&engine_tab(tab_id)).await?;
            Ok(Box::new(guard) as Box<dyn StreamHandle>)
        })
    }

    fn open_encoded_stream(
        &self,
        tab_id: TabId,
        codec: EncodedCodec,
        stills: bool,
        profile: EncodedProfile,
        bitrate: Option<i64>,
    ) -> BoxFuture<'_, Result<Box<dyn StreamHandle>, EngineError>> {
        Box::pin(async move {
            let guard = self
                .engine
                .open_encoded_stream(ops::StreamEncodedOpen {
                    tab_id: engine_tab(tab_id),
                    codec,
                    stills,
                    profile,
                    bitrate,
                    max_fps: None,
                    width: None,
                    height: None,
                })
                .await?;
            Ok(Box::new(guard) as Box<dyn StreamHandle>)
        })
    }

    fn stream_control(
        &self,
        tab_id: TabId,
        bitrate: Option<i64>,
        max_fps: Option<i64>,
        keyframe: bool,
    ) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            let link = self.engine.alive().ok_or(EngineError::Lost)?;
            link.request(
                ops::StreamControl {
                    tab_id: engine_tab(tab_id),
                    bitrate,
                    max_fps,
                    width: None,
                    height: None,
                    crop: CropChange::Keep,
                    keyframe,
                },
                None,
            )?
            .await?;
            Ok(())
        })
    }

    fn forward_input(
        &self,
        tab_id: TabId,
        input: ForwardedInput,
    ) -> BoxFuture<'_, Result<bool, EngineError>> {
        Box::pin(async move {
            let Some(event) = wire_input(input) else {
                return Ok(false);
            };
            let link = self.engine.alive().ok_or(EngineError::Lost)?;
            link.request(
                ops::ForwardInput {
                    tab_id: engine_tab(tab_id),
                    event,
                },
                None,
            )?
            .await?;
            Ok(true)
        })
    }

    fn focused_field(&self, tab_id: TabId) -> BoxFuture<'_, Result<FocusedField, EngineError>> {
        Box::pin(async move {
            let link = self.engine.alive().ok_or(EngineError::Lost)?;
            let field = link
                .request(
                    ops::FocusedField {
                        tab_id: engine_tab(tab_id),
                    },
                    None,
                )?
                .await?;
            Ok(core_field(field))
        })
    }

    fn traverse_history(
        &self,
        tab_id: TabId,
        direction: HistoryDirection,
    ) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            let link = self.engine.alive().ok_or(EngineError::Lost)?;
            let direction = match direction {
                HistoryDirection::Back => WireHistoryDirection::Back,
                HistoryDirection::Forward => WireHistoryDirection::Forward,
            };
            link.request(
                ops::TraverseHistory {
                    tab_id: engine_tab(tab_id),
                    direction,
                    wait_until: LoadState::Domcontentloaded,
                },
                None,
            )?
            .await?;
            Ok(())
        })
    }

    fn window_room(&self, tab_id: TabId) -> BoxFuture<'_, Result<Option<WindowRoom>, EngineError>> {
        Box::pin(async move {
            let link = self.engine.alive().ok_or(EngineError::Lost)?;
            let room = link
                .request(
                    ops::WindowRoom {
                        tab_id: engine_tab(tab_id),
                    },
                    None,
                )?
                .await?;
            Ok(room.map(core_room))
        })
    }

    fn size_window(
        &self,
        tab_id: TabId,
        size: Option<WindowSize>,
    ) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            let link = self.engine.alive().ok_or(EngineError::Lost)?;
            let size = size.map(|size| WireWindowSize {
                width: size.width,
                height: size.height,
            });
            link.request(
                ops::SizeWindow {
                    tab_id: engine_tab(tab_id),
                    size,
                },
                None,
            )?
            .await
        })
    }
}

async fn report_field(
    driver: &dyn HandoffDriver,
    tab_id: TabId,
    report: &FieldReporter,
    last: &mut Option<Object>,
    pressed: bool,
) {
    if let Ok(field) = driver.focused_field(tab_id).await {
        let message = field_message(&field);
        if pressed || last.as_ref() != Some(&message) {
            let mut sent = message.clone();
            *last = Some(message);
            sent.insert("pressed", Value::Bool(pressed));
            report(sent).await;
        }
    }
}

async fn report_miss(report: Option<&FieldReporter>, miss: PasteMiss) {
    if let Some(report) = report {
        report(paste_miss_message(miss)).await;
    }
}

pub async fn forward_viewer_input(
    driver: Rc<dyn HandoffDriver>,
    handoff: Rc<ActiveHandoff>,
    clock: Clock,
    mut pending: InputReceiver,
    report: Option<FieldReporter>,
) {
    let mut queued: VecDeque<ViewerInput> = VecDeque::new();
    let mut closing = false;
    let mut reported: Option<Object> = None;
    let mut pressed = Pressed::default();
    let traversals = Tasks::default();
    let mut unreported = false;
    let mut unanswered = false;
    let tab_id = handoff.tab_id();

    loop {
        if unreported
            && queued.is_empty()
            && !closing
            && let Some(report) = &report
        {
            while let Ok(item) = pending.try_recv() {
                match item {
                    Some(input) => queued.push_back(input),
                    None => {
                        closing = true;
                        break;
                    }
                }
            }
            if queued.is_empty() && !closing {
                unreported = false;
                let was_unanswered = unanswered;
                unanswered = false;
                report_field(
                    driver.as_ref(),
                    tab_id,
                    report,
                    &mut reported,
                    was_unanswered,
                )
                .await;
            }
        }

        if queued.is_empty() {
            if closing {
                break;
            }
            match pending.recv().await {
                Some(Some(input)) => queued.push_back(input),
                Some(None) | None => break,
            }
        }

        if !closing {
            while let Ok(item) = pending.try_recv() {
                match item {
                    Some(input) => queued.push_back(input),
                    None => {
                        closing = true;
                        break;
                    }
                }
            }
        }

        let Some(step) = next_step(&mut queued) else {
            continue;
        };

        match step {
            Step::ReportMiss(miss) => {
                report_miss(report.as_ref(), miss).await;
            }
            Step::Traverse(direction) => {
                handoff.note_input(clock.monotonic());
                let driver = Rc::clone(&driver);
                traversals.spawn(async move {
                    let _ = driver.traverse_history(tab_id, direction).await;
                });
            }
            Step::Forward(event) => {
                struct ForwardingGuard<'a> {
                    handoff: &'a ActiveHandoff,
                    clock: &'a Clock,
                }
                impl Drop for ForwardingGuard<'_> {
                    fn drop(&mut self) {
                        self.handoff.forwarding_ended(self.clock.monotonic());
                    }
                }

                let is_paste = matches!(event, ForwardedInput::PastedText { .. });
                let focus_moved = moves_focus(&event);
                let press_answered = answers_press(&event);
                let note = event.clone();
                let forwarded = {
                    handoff.forwarding_began(clock.monotonic());
                    let _guard = ForwardingGuard {
                        handoff: &handoff,
                        clock: &clock,
                    };
                    driver.forward_input(tab_id, event).await
                };
                match forwarded {
                    Ok(true) => {
                        pressed.note(&note);
                    }
                    Ok(false) => {}
                    Err(_) => {
                        if is_paste {
                            report_miss(report.as_ref(), PasteMiss::NotTaken).await;
                        }
                    }
                }
                unreported = unreported || focus_moved;
                unanswered = unanswered || press_answered;
            }
        }
    }

    for release in pressed.releases() {
        let _ = driver.forward_input(tab_id, release).await;
    }
    drop(traversals);
}

pub async fn finish_forwarding(
    sender: &InputSender,
    done: &Notify,
    finished: &std::cell::Cell<bool>,
    clock: &Clock,
) {
    if finished.get() {
        return;
    }
    let deadline = clock.monotonic().saturating_add(INPUT_DRAIN_SPAN);
    let drain = async {
        let _ = sender.send(None).await;
        while !finished.get() {
            done.notified().await;
        }
    };
    let _ = first(drain, clock.sleep_until(deadline)).await;
}

struct FitState {
    room: Option<WindowRoom>,
    roomless: bool,
    area: Option<ViewerArea>,
    applied: Option<WindowSize>,
    resized: bool,
    ended: bool,
    grace_token: u64,
    grace_armed: bool,
    worker_running: bool,
}

pub struct WindowFit {
    driver: Rc<dyn HandoffDriver>,
    clock: Clock,
    tab_id: TabId,
    grace: Span,
    state: Rc<RefCell<FitState>>,
    worker_done: Rc<Notify>,
    tasks: Tasks,
}

impl WindowFit {
    pub fn new(driver: Rc<dyn HandoffDriver>, clock: Clock, tab_id: TabId, grace: Span) -> Self {
        Self {
            driver,
            clock,
            tab_id,
            grace,
            state: Rc::new(RefCell::new(FitState {
                room: None,
                roomless: false,
                area: None,
                applied: None,
                resized: false,
                ended: false,
                grace_token: 0,
                grace_armed: false,
                worker_running: false,
            })),
            worker_done: Rc::new(Notify::new()),
            tasks: Tasks::default(),
        }
    }

    #[cfg(test)]
    pub fn applied(&self) -> Option<WindowSize> {
        self.state.borrow().applied
    }

    pub fn viewer_present(&self) {
        self.keep();
    }

    pub fn viewer_gone(&self) {
        let token = {
            let mut state = self.state.borrow_mut();
            if state.ended || state.grace_armed {
                return;
            }
            state.grace_token = state.grace_token.wrapping_add(1);
            state.grace_armed = true;
            state.grace_token
        };
        let state = Rc::clone(&self.state);
        let driver = Rc::clone(&self.driver);
        let clock = self.clock.clone();
        let worker_done = Rc::clone(&self.worker_done);
        let tab_id = self.tab_id;
        let until = self.clock.monotonic().saturating_add(self.grace);
        self.tasks.spawn(async move {
            clock.sleep_until(until).await;
            let should_run = {
                let mut guard = state.borrow_mut();
                if guard.ended || !guard.grace_armed || guard.grace_token != token {
                    false
                } else {
                    guard.grace_armed = false;
                    guard.area = None;
                    if guard.worker_running {
                        false
                    } else {
                        guard.worker_running = true;
                        true
                    }
                }
            };
            if should_run {
                follow_window(&driver, tab_id, &state, &worker_done).await;
            }
        });
    }

    pub fn report(&self, area: ViewerArea) {
        let should_run = {
            let mut state = self.state.borrow_mut();
            if state.ended || state.roomless {
                return;
            }
            state.grace_token = state.grace_token.wrapping_add(1);
            state.grace_armed = false;
            state.area = Some(area);
            if state.worker_running {
                false
            } else {
                state.worker_running = true;
                true
            }
        };
        if should_run {
            let driver = Rc::clone(&self.driver);
            let state = Rc::clone(&self.state);
            let worker_done = Rc::clone(&self.worker_done);
            let tab_id = self.tab_id;
            self.tasks.spawn(async move {
                follow_window(&driver, tab_id, &state, &worker_done).await;
            });
        }
    }

    pub async fn restore(&self) {
        {
            let mut state = self.state.borrow_mut();
            state.ended = true;
            state.grace_token = state.grace_token.wrapping_add(1);
            state.grace_armed = false;
            state.area = None;
        }
        while self.state.borrow().worker_running {
            self.worker_done.notified().await;
        }
        let should_restore = self.state.borrow().resized;
        if should_restore {
            let _ = apply_window(self.driver.as_ref(), self.tab_id, &self.state, None).await;
        }
    }

    fn keep(&self) {
        let mut state = self.state.borrow_mut();
        if state.grace_armed {
            state.grace_token = state.grace_token.wrapping_add(1);
            state.grace_armed = false;
        }
    }
}

async fn follow_window(
    driver: &Rc<dyn HandoffDriver>,
    tab_id: TabId,
    state: &Rc<RefCell<FitState>>,
    worker_done: &Rc<Notify>,
) {
    loop {
        if state.borrow().ended {
            break;
        }
        let wanted = wanted_size(driver.as_ref(), tab_id, state).await;
        if state.borrow().ended || wanted == state.borrow().applied {
            break;
        }
        if !apply_window(driver.as_ref(), tab_id, state, wanted).await {
            break;
        }
    }
    state.borrow_mut().worker_running = false;
    worker_done.notify_waiters();
}

async fn wanted_size(
    driver: &dyn HandoffDriver,
    tab_id: TabId,
    state: &RefCell<FitState>,
) -> Option<WindowSize> {
    let need_room = {
        let guard = state.borrow();
        guard.area.is_some() && guard.room.is_none() && !guard.roomless
    };
    if need_room {
        if let Ok(room) = driver.window_room(tab_id).await {
            let mut guard = state.borrow_mut();
            guard.room = room;
            guard.roomless = room.is_none();
        }
        let guard = state.borrow();
        if guard.room.is_none() && !guard.roomless {
            return guard.applied;
        }
    }
    let guard = state.borrow();
    let (Some(area), Some(room)) = (guard.area, guard.room) else {
        return None;
    };
    window_size(area, room)
}

async fn apply_window(
    driver: &dyn HandoffDriver,
    tab_id: TabId,
    state: &RefCell<FitState>,
    wanted: Option<WindowSize>,
) -> bool {
    {
        let mut guard = state.borrow_mut();
        guard.resized = guard.resized || wanted.is_some();
    }
    if driver.size_window(tab_id, wanted).await.is_ok() {
        let mut guard = state.borrow_mut();
        guard.applied = wanted;
        guard.resized = wanted.is_some();
        return true;
    }
    false
}
