use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use betake_adapter_protocol::types::{
    Bounds, FocusedField, ForwardedInput, LoginRole, PanGesture, PanPhase as ProtocolPanPhase,
    PointerButton,
};
use betake_adapter_protocol::{FiniteF64, TabId, ops};
use betake_firefox::keys::Key as NamedKey;
use betake_firefox::plan::{
    self, Button, KEY_GAP, KeyEdge, PacedPlans, PanPhase, PanTurn, PathSample, Plan, Point, Stroke,
    TYPED_BUDGET_SHARE, View, admitted_ms, same_point,
};
use betake_firefox::wire::command::{Command, InputRun};
use betake_firefox::wire::ids::{StopToken, TabHandle};
use betake_firefox::wire::json::Json;
use tokio::sync::{Notify, oneshot};

use crate::adapter::Adapter;
use crate::channel::ExtensionChannel;
use crate::clock::{wall_ms, within};
use crate::failure::Failure;
use crate::input::{Input, InputTurn, client_point, finite, number, step_object, wire_point};
use crate::private::BrowserKind;
use crate::request::Request;
use crate::tabs::TabBinding;

const AIM_STOP_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct AimStop {
    token: String,
    asked: Cell<bool>,
    notify: Notify,
}

impl AimStop {
    fn new(token: String) -> Rc<Self> {
        Rc::new(Self {
            token,
            asked: Cell::new(false),
            notify: Notify::new(),
        })
    }

    pub(super) fn ask(&self) {
        if !self.asked.replace(true) {
            self.notify.notify_waiters();
        }
    }

    fn is_asked(&self) -> bool {
        self.asked.get()
    }

    async fn asked(&self) {
        loop {
            let notified = self.notify.notified();
            if self.asked.get() {
                return;
            }
            notified.await;
        }
    }
}

pub(super) struct ActiveAim {
    browser: BrowserKind,
    channel: Rc<ExtensionChannel>,
    pub(super) stop: Rc<AimStop>,
    done: oneshot::Receiver<()>,
}

fn button_of(button: PointerButton) -> Button {
    match button {
        PointerButton::Left => Button::Left,
        PointerButton::Middle => Button::Middle,
        PointerButton::Right => Button::Right,
    }
}

fn pan_phase(phase: ProtocolPanPhase) -> PanPhase {
    match phase {
        ProtocolPanPhase::Begin => PanPhase::Begin,
        ProtocolPanPhase::Update => PanPhase::Update,
        ProtocolPanPhase::End => PanPhase::End,
    }
}

fn begins_pan(event: &ForwardedInput) -> bool {
    matches!(
        event,
        ForwardedInput::PanGesture(PanGesture {
            phase: ProtocolPanPhase::Begin,
            ..
        })
    )
}

fn planned(keys: &[NamedKey]) -> Vec<plan::Key> {
    keys.iter().copied().map(plan::Key::from).collect()
}

pub(super) fn stopped_at(reply: &Json, planned: Option<Point>) -> Option<Point> {
    let fields = reply.as_object()?;
    if fields.get("stopped") != Some(&Json::Bool(true)) {
        return planned;
    }
    let [x, y] = fields.get("pointer")?.as_array()? else {
        return None;
    };
    Some(Point::new(number(x)?, number(y)?))
}

pub(super) async fn finish_aim(adapter: &Rc<Adapter>, tab_id: &TabId, stop: bool) {
    let aim = adapter.handoff.borrow_mut().aims.remove(tab_id);
    let Some(aim) = aim else {
        return;
    };
    if stop {
        aim.stop.ask();
        if aim.channel.is_open()
            && adapter.is_active_channel_for(aim.browser, &aim.channel)
            && let Ok(mut pending) = aim.channel.request_command_with_timeout(
                &Command::InputStop {
                    token: StopToken::new(aim.stop.token.clone()),
                },
                Some(u64::try_from(AIM_STOP_TIMEOUT.as_millis()).unwrap_or(u64::MAX)),
            )
        {
            let _ = within(AIM_STOP_TIMEOUT, pending.reply()).await;
        }
    }
    let _ = aim.done.await;
}

async fn stream_view(
    adapter: &Rc<Adapter>,
    input: &Input,
    tab_id: &TabId,
) -> Result<View, Failure> {
    if let Some(view) = adapter.handoff.borrow().views.get(tab_id).copied() {
        return Ok(view);
    }
    let view = input.view().await?;
    if input.still_bound() {
        adapter
            .handoff
            .borrow_mut()
            .views
            .insert(tab_id.clone(), view);
    }
    Ok(view)
}

async fn forward_with_turn(
    adapter: &Rc<Adapter>,
    input: &Input,
    tab_id: &TabId,
    _turn: &InputTurn<'_>,
    plan: &Plan,
    stop: Option<&Rc<AimStop>>,
) -> Result<Json, Failure> {
    let budget_ms = input.remaining_ms();
    if admitted_ms(plan) >= budget_ms as f64 {
        return Err(Failure::DeadlineExpired);
    }
    if stop.is_some_and(|stop| stop.is_asked()) {
        return Ok(Json::Null);
    }
    let stop_token = stop.map(|stop| StopToken::new(stop.token.clone()));
    let command = Command::InputRun {
        tab: input.tab().clone(),
        steps: plan.steps().iter().map(step_object).collect(),
        deadline: finite(wall_ms() as f64 + budget_ms as f64)?,
        run: InputRun::Viewer { stop: stop_token },
    };
    match input.call(command).await {
        Ok(ran) => {
            let pointer = match stop {
                None => plan.pointer(),
                Some(_) => stopped_at(&ran, plan.pointer()),
            };
            if let Some(pointer) = pointer.filter(|_| input.still_bound()) {
                adapter
                    .input
                    .borrow_mut()
                    .set_pointer(tab_id.clone(), pointer);
            }
            Ok(ran)
        }
        Err(failure) => {
            input.recover_pointer().await;
            Err(failure)
        }
    }
}

async fn forward_plan(
    adapter: &Rc<Adapter>,
    input: &Input,
    tab_id: &TabId,
    plan: &Plan,
    stop: Option<&Rc<AimStop>>,
) -> Result<Json, Failure> {
    let budget_ms = input.remaining_ms();
    if admitted_ms(plan) >= budget_ms as f64 {
        return Err(Failure::DeadlineExpired);
    }
    let turn = match stop {
        Some(stop) => {
            tokio::select! {
                biased;
                () = stop.asked() => return Ok(Json::Null),
                turn = input.turn() => turn?,
            }
        }
        None => input.turn().await?,
    };
    forward_with_turn(adapter, input, tab_id, &turn, plan, stop).await
}

async fn restore_modifiers(
    adapter: &Rc<Adapter>,
    input: &Input,
    tab_id: &TabId,
    modifiers: &[NamedKey],
) -> Result<(), Failure> {
    if modifiers.is_empty() {
        return Ok(());
    }
    let restored = input.draw(|draws| {
        let mut plan = Plan::new();
        plan.wait(KEY_GAP.sample(draws));
        for modifier in modifiers {
            plan.key(KeyEdge::Down, &plan::Key::from(*modifier));
        }
        plan
    })?;
    forward_plan(adapter, input, tab_id, &restored, None)
        .await
        .map(drop)
}

async fn type_strokes(
    adapter: &Rc<Adapter>,
    input: &Input,
    tab_id: &TabId,
    strokes: impl Iterator<Item = Stroke>,
    modifiers: &[NamedKey],
) -> Result<(), Failure> {
    let mut plan = Plan::new();
    for modifier in modifiers.iter().rev() {
        plan.key(KeyEdge::Up, &plan::Key::from(*modifier));
    }
    let editing = adapter.handoff.borrow().editing();
    let budget_ms = (input.remaining_ms() as f64) * TYPED_BUDGET_SHARE;
    let mut paced = PacedPlans::new(strokes, plan, budget_ms);
    while let Some(typed) = input.draw(|draws| paced.next_plan(&editing, draws))? {
        forward_plan(adapter, input, tab_id, &typed, None).await?;
    }
    restore_modifiers(adapter, input, tab_id, modifiers).await
}

async fn paste_direct(
    adapter: &Rc<Adapter>,
    input: &Input,
    tab_id: &TabId,
    text: String,
    modifiers: &[NamedKey],
) -> Result<(), Failure> {
    let plan = input.draw(|draws| {
        let mut plan = Plan::new();
        for modifier in modifiers.iter().rev() {
            plan.key(KeyEdge::Up, &plan::Key::from(*modifier));
        }
        if !modifiers.is_empty() {
            plan.wait(KEY_GAP.sample(draws));
        }
        plan
    })?;
    let pasted = {
        let turn = input.turn().await?;
        forward_with_turn(adapter, input, tab_id, &turn, &plan, None).await?;
        input
            .call(Command::FieldPaste {
                tab: input.tab().clone(),
                text,
            })
            .await?
    };
    restore_modifiers(adapter, input, tab_id, modifiers).await?;
    if pasted != Json::Bool(true) {
        return Err(Failure::NotPasted);
    }
    Ok(())
}

async fn paste_chord(
    adapter: &Rc<Adapter>,
    input: &Input,
    tab_id: &TabId,
    text: String,
) -> Result<(), Failure> {
    let (editing, paste) = {
        let mut handoff = adapter.handoff.borrow_mut();
        let editing = handoff.editing();
        let held = handoff.keys.entry(tab_id.clone()).or_default();
        (editing, held.paste_chord(editing))
    };
    let keys = planned(&paste.keys);
    let plan = input.draw(|draws| {
        let mut plan = Plan::new();
        for modifier in paste.released.iter().rev() {
            plan.key(KeyEdge::Up, &plan::Key::from(*modifier));
        }
        if !paste.released.is_empty() {
            plan.wait(KEY_GAP.sample(draws));
        }
        plan.copy(&text, None);
        plan.paste(None, &keys, &editing, draws);
        plan
    })?;
    let ran = forward_plan(adapter, input, tab_id, &plan, None).await?;
    restore_modifiers(adapter, input, tab_id, &paste.released).await?;
    if ran.as_object().and_then(|fields| fields.get("pasted")) != Some(&Json::Bool(true)) {
        return Err(Failure::NotPasted);
    }
    Ok(())
}

async fn plan_pan_start(
    adapter: &Rc<Adapter>,
    input: &Input,
    tab_id: &TabId,
    finger: Point,
    view: &View,
) -> Result<(), Failure> {
    adapter.handoff.borrow_mut().pans.remove(tab_id);
    let pointer = adapter.input.borrow().pointer(tab_id);
    if let Some(pointer) = pointer
        && !same_point(pointer, finger)
    {
        let alike = input
            .call(Command::PanAlike {
                tab: input.tab().clone(),
                pointer: wire_point(Point::new(
                    pointer.x - view.screen.x,
                    pointer.y - view.screen.y,
                ))?,
                finger: wire_point(Point::new(
                    finger.x - view.screen.x,
                    finger.y - view.screen.y,
                ))?,
            })
            .await;
        match alike {
            Ok(Json::Bool(true)) => {
                if input.still_bound() {
                    adapter
                        .handoff
                        .borrow_mut()
                        .pans
                        .insert(tab_id.clone(), pointer);
                }
            }
            Err(Failure::Cancelled) => return Err(Failure::Cancelled),
            Ok(_) | Err(_) => {}
        }
    }
    Ok(())
}

pub async fn forward_input(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::ForwardInput,
) -> Result<(), Failure> {
    let input = Input::open(&adapter, &request, &call.tab_id)?;
    finish_aim(&adapter, &call.tab_id, begins_pan(&call.event)).await;
    let tab_id = call.tab_id;
    let (editing, modifiers) = {
        let mut handoff = adapter.handoff.borrow_mut();
        let editing = handoff.editing();
        let modifiers = handoff.keys.entry(tab_id.clone()).or_default().modifiers();
        (editing, modifiers)
    };
    match call.event {
        ForwardedInput::TextEntry(entry) => {
            type_strokes(
                &adapter,
                &input,
                &tab_id,
                entry.text.chars().map(Stroke::Character),
                &modifiers,
            )
            .await
        }
        ForwardedInput::PastedText(pasted) => {
            if pasted.chord {
                paste_chord(&adapter, &input, &tab_id, pasted.text).await
            } else {
                paste_direct(&adapter, &input, &tab_id, pasted.text, &modifiers).await
            }
        }
        ForwardedInput::FilledLogin(login) => {
            let _turn = input.turn().await?;
            input
                .call(Command::FieldFill {
                    tab: input.tab().clone(),
                    username: login.username,
                    password: login.password,
                    code: login.code,
                })
                .await
                .map(drop)
        }
        ForwardedInput::KeyStroke(stroke) => {
            let key = editing
                .handoff_key(&stroke.key)
                .map_err(|error| Failure::InvalidTarget(error.to_string()))?;
            let count = usize::try_from(stroke.count).unwrap_or(0);
            type_strokes(
                &adapter,
                &input,
                &tab_id,
                std::iter::repeat_n(Stroke::Chord(vec![plan::Key::from(key)]), count),
                &modifiers,
            )
            .await
        }
        ForwardedInput::KeyPress(press) => {
            let key = editing
                .handoff_key(&press.key)
                .map_err(|error| Failure::InvalidTarget(error.to_string()))?;
            let admitted = {
                let mut handoff = adapter.handoff.borrow_mut();
                let held = handoff.keys.entry(tab_id.clone()).or_default();
                if press.pressed {
                    held.press(editing, key)
                } else {
                    held.release(key)
                }
            };
            if !admitted {
                return Ok(());
            }
            let mut plan = Plan::new();
            plan.key(
                if press.pressed {
                    KeyEdge::Down
                } else {
                    KeyEdge::Up
                },
                &plan::Key::from(key),
            );
            forward_plan(&adapter, &input, &tab_id, &plan, None)
                .await
                .map(drop)
        }
        ForwardedInput::PointerMove(moved) => {
            let view = stream_view(&adapter, &input, &tab_id).await?;
            let mut plan = Plan::new();
            plan.viewer_move(&view, client_point(&moved.point));
            forward_plan(&adapter, &input, &tab_id, &plan, None)
                .await
                .map(drop)
        }
        ForwardedInput::PointerPath(path) => {
            let view = stream_view(&adapter, &input, &tab_id).await?;
            let samples: Vec<PathSample> = path
                .points
                .iter()
                .map(|sample| PathSample {
                    point: client_point(&sample.point),
                    at_ms: sample.at_ms.get(),
                })
                .collect();
            let mut plan = Plan::new();
            plan.viewer_path(&view, &samples);
            forward_plan(&adapter, &input, &tab_id, &plan, None)
                .await
                .map(drop)
        }
        ForwardedInput::PointerPress(press) => {
            let view = stream_view(&adapter, &input, &tab_id).await?;
            let point = client_point(&press.point);
            let button = button_of(press.button);
            let plan = input.plan(|draws, known| {
                let mut plan = Plan::new();
                plan.viewer_button(&view, known, point, button, press.pressed, draws);
                plan
            })?;
            forward_plan(&adapter, &input, &tab_id, &plan, None)
                .await
                .map(drop)
        }
        ForwardedInput::PointerAim(aim) => {
            let view = stream_view(&adapter, &input, &tab_id).await?;
            let point = client_point(&aim.point);
            let plan = input.plan(|draws, known| {
                let mut plan = Plan::new();
                plan.viewer_aim(&view, known, point, draws);
                plan
            })?;
            if !plan.is_empty() {
                let number = adapter.handoff.borrow_mut().next_aim_number();
                let stop = AimStop::new(format!("aim-{number}"));
                let (finish, done) = oneshot::channel();
                let browser = input.browser();
                let channel = Rc::clone(input.channel());
                let bg_adapter = Rc::clone(&adapter);
                let bg_tab = tab_id.clone();
                let bg_stop = Rc::clone(&stop);
                tokio::task::spawn_local(async move {
                    let _ = forward_plan(&bg_adapter, &input, &bg_tab, &plan, Some(&bg_stop)).await;
                    let _ = finish.send(());
                });
                adapter.handoff.borrow_mut().aims.insert(
                    tab_id,
                    ActiveAim {
                        browser,
                        channel,
                        stop,
                        done,
                    },
                );
            }
            Ok(())
        }
        ForwardedInput::PointerTap(tap) => {
            let view = stream_view(&adapter, &input, &tab_id).await?;
            let point = client_point(&tap.point);
            let button = button_of(tap.button);
            let clicks = u32::try_from(tap.clicks).unwrap_or(0);
            let plan = input.plan(|draws, known| {
                let mut plan = Plan::new();
                plan.viewer_tap(&view, known, point, button, clicks, draws);
                plan
            })?;
            forward_plan(&adapter, &input, &tab_id, &plan, None)
                .await
                .map(drop)
        }
        ForwardedInput::PanGesture(pan) => {
            let view = stream_view(&adapter, &input, &tab_id).await?;
            let finger = view.clamped(client_point(&pan.point));
            if pan.phase == ProtocolPanPhase::Begin {
                plan_pan_start(&adapter, &input, &tab_id, finger, &view).await?;
            }
            let anchor = adapter.handoff.borrow().pans.get(&tab_id).copied();
            if pan.phase == ProtocolPanPhase::End {
                adapter.handoff.borrow_mut().pans.remove(&tab_id);
            }
            let turn = PanTurn {
                point: client_point(&pan.point),
                phase: pan_phase(pan.phase),
                delta: client_point(&pan.delta),
            };
            let plan = input.plan(|draws, known| {
                let mut plan = Plan::new();
                plan.viewer_pan(&view, known, anchor, turn, draws);
                plan
            })?;
            forward_plan(&adapter, &input, &tab_id, &plan, None)
                .await
                .map(drop)
        }
        ForwardedInput::WheelTurn(wheel) => {
            let view = stream_view(&adapter, &input, &tab_id).await?;
            let mut plan = Plan::new();
            plan.viewer_wheel(
                &view,
                client_point(&wheel.point),
                client_point(&wheel.delta),
            );
            forward_plan(&adapter, &input, &tab_id, &plan, None)
                .await
                .map(drop)
        }
    }
}

fn no_focused_field() -> FocusedField {
    FocusedField {
        editable: false,
        password: false,
        r#box: None,
        caret: None,
        login: LoginRole::None,
        paired: false,
    }
}

fn field_box(value: Option<&Json>) -> Option<Bounds> {
    let [x, y, width, height] = value?.as_array()? else {
        return None;
    };
    let (x, y, width, height) = (number(x)?, number(y)?, number(width)?, number(height)?);
    if width < 0.0 || height < 0.0 {
        return None;
    }
    Some(Bounds {
        x: FiniteF64::new(x)?,
        y: FiniteF64::new(y)?,
        width: FiniteF64::new(width)?,
        height: FiniteF64::new(height)?,
    })
}

fn login_role(value: Option<&str>) -> LoginRole {
    match value {
        Some("username") => LoginRole::Username,
        Some("current-password") => LoginRole::CurrentPassword,
        Some("new-password") => LoginRole::NewPassword,
        Some("one-time-code") => LoginRole::OneTimeCode,
        _ => LoginRole::None,
    }
}

pub(super) fn focused_field_of(value: &Json) -> FocusedField {
    let Some(fields) = value.as_object() else {
        return no_focused_field();
    };
    let Some(rect) = field_box(fields.get("rect")) else {
        return no_focused_field();
    };
    let login = login_role(fields.text("login"));
    FocusedField {
        editable: true,
        password: fields.get("password") == Some(&Json::Bool(true)),
        r#box: Some(rect),
        caret: field_box(fields.get("caret")),
        login,
        paired: login != LoginRole::None && fields.get("paired") == Some(&Json::Bool(true)),
    }
}

pub async fn focused_field(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::FocusedField,
) -> Result<FocusedField, Failure> {
    let TabBinding { browser, handle } = adapter.tabs.borrow().binding(&call.tab_id)?;
    adapter
        .run_for_browser(browser, async {
            let reply = adapter
                .call_command_on(
                    browser,
                    &request,
                    &Command::FieldFocused {
                        tab: TabHandle::new(handle),
                    },
                )
                .await?;
            Ok(focused_field_of(&reply))
        })
        .await
}
