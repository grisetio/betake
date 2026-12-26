use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use betake_adapter_protocol::types::{Point, Scroll, ScrollDirection, ScrollStop};
use betake_adapter_protocol::{Bytes, ElementTarget, Event, FiniteF64, RequestId, TabId, ops};
use betake_page::{FocusBlock, FocusReach, OUTSIDE_VIEW_DETAIL, Obstacle};
use serde_json::{Value, json};
use tokio::sync::{Notify, OwnedMutexGuard};
use tokio::time::{Instant, sleep};

use crate::backend::{Backend, MouseButton, MouseEvent};
use crate::keys::{
    Chord, Editing, Key, Segment, SegmentFacts, SegmentedKind, key_down, key_up, segment_keys,
};
use crate::mirror::Mirror;
use crate::page::{Runner, number};
use crate::reads::element_failure;
use crate::refusal::Refusal;
use crate::scripts;
use crate::server::Shared;
use crate::target::{TOP_FRAME, Target};
use crate::view::{self, Area};

const TARGET_READY_GRACE: Duration = Duration::from_secs(2);
const READY_POLL: Duration = Duration::from_millis(50);
const SCROLL_BUDGET: Duration = Duration::from_secs(4);
const SCROLL_POLL: Duration = Duration::from_millis(25);
const SCROLL_QUIET: Duration = Duration::from_millis(120);
const SCROLL_PATIENCE: Duration = Duration::from_millis(800);
const SCROLL_SETTLE_MAX: Duration = Duration::from_secs(2);
const SCROLL_STEP_PX: f64 = 100.0;
const SCROLL_EVENTS_PER_BURST: usize = 12;
const SCROLL_STEP_VIEW_SHARE: f64 = 0.8;
const SCROLL_TOLERANCE_PX: f64 = 1.0;
const DRAG_HOLD_PAUSE: Duration = Duration::from_millis(80);
const DRAG_DROP_PAUSE: Duration = Duration::from_millis(40);
const CHOICE_COMMIT: Duration = Duration::from_secs(2);
const CHOICE_AVOID_MARGIN_PX: f64 = 2.0;
const CHOICE_MIN_SIDE_PX: f64 = 2.0;

const POINTER_STATES: &[&str] = &["visible", "enabled", "stable"];
const HOVER_STATES: &[&str] = &["visible", "stable"];
const ENABLED_STATES: &[&str] = &["visible", "enabled"];
const EDITABLE_STATES: &[&str] = &["visible", "enabled", "editable", "stable"];

const INPUT_FAILURE: &str = "the page refused the input";
const FIXED_OUT_OF_VIEW_DETAIL: &str =
    "the ref is fixed outside the viewport, so no scroll can bring it into view";
const UNREADY_GUIDANCE: &str =
    "it may still become ready: wait for the page to change, then try again";
const INVALID_CHECK_DETAIL: &str = "check and uncheck require a checkbox or radio button";
const INVALID_SELECT_DETAIL: &str = "select requires a native <select> element; for a control the page draws itself, betake click @REF opens it and betake click chooses the option it lists";
const UNCHANGED_CHOICE_DETAIL: &str = "the choice did not change";
const RESET_CHOICE_DETAIL: &str = "the option was chosen, but the page then set the select to another one; read the page before choosing again, because it may have acted on the choice";
const MISSING_OPTION_DETAIL: &str = "the select has no enabled option with this value or label";
const UNROUTED_SCROLL_DETAIL: &str = "the wheel reaches no visible point of the ref's scroll area";
const NO_PAGE_SCROLL_POINT: &str = "page has no visible point routed to the document scroller";
const UNTYPABLE_TARGET_DETAIL: &str =
    "type and fill need a text field, text area, editable element, or date or time input";
const FOCUS_MISSED_DETAIL: &str = "the click did not focus the field, so no keys were sent; run look again and click the field itself";
const FOCUS_KEPT_DETAIL: &str = "the click left focus on a field that already had it, so no keys were sent; run look again and act on the focused field";
const POINT_OUTSIDE_DETAIL: &str = "the point is outside the ref";
const SCROLLED_SINCE_LOOK_DETAIL: &str = "the page scrolled since look; run look again";
const OUTSIDE_LOOK_DETAIL: &str = "the point is outside the look image";
const NOTHING_HELD_DETAIL: &str = "no drag holds the button; drag --hold starts one";
const LEAVES_VIEW_DETAIL: &str = "the drag would leave the viewport";
const CROWDED_LABEL_DETAIL: &str = "the control's label is covered by links or other controls inside it, so pressing the label would press one of them instead";

pub(crate) struct VisibleInput {
    mirror: Arc<Mirror>,
    request_id: RequestId,
    emitted: AtomicBool,
}

impl VisibleInput {
    pub(crate) fn new(mirror: Arc<Mirror>, request_id: RequestId) -> Self {
        Self {
            mirror,
            request_id,
            emitted: AtomicBool::new(false),
        }
    }

    pub(crate) fn mark(&self) {
        if !self.emitted.swap(true, Ordering::AcqRel) {
            self.mirror.emit(Event::InputVisible {
                request_id: self.request_id,
            });
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ViewportInfo {
    width: f64,
    height: f64,
    scroll: (f64, f64),
}

impl ViewportInfo {
    fn from_value(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        Some(Self {
            width: number(object.get("clientWidth")?)?,
            height: number(object.get("clientHeight")?)?,
            scroll: (
                number(object.get("scrollX")?)?,
                number(object.get("scrollY")?)?,
            ),
        })
    }

    fn contains(self, point: (f64, f64)) -> bool {
        point.0 >= 0.0
            && point.0 <= self.width - 1.0
            && point.1 >= 0.0
            && point.1 <= self.height - 1.0
    }
}

#[derive(Debug, Clone, Copy)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Rect {
    fn from_value(value: &Value) -> Option<Self> {
        match value.as_array()?.as_slice() {
            [x, y, width, height] => Some(Self {
                x: number(x)?,
                y: number(y)?,
                width: number(width)?,
                height: number(height)?,
            }),
            _ => None,
        }
    }

    fn shifted(self, offset: (f64, f64)) -> Self {
        Self {
            x: self.x + offset.0,
            y: self.y + offset.1,
            ..self
        }
    }

    fn center(self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    fn clip(self, other: Self) -> Option<Self> {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = (self.x + self.width).min(other.x + other.width);
        let bottom = (self.y + self.height).min(other.y + other.height);
        (right > left && bottom > top).then_some(Self {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        })
    }
}

fn scoped(token: &ElementTarget) -> Result<Target, Refusal> {
    Target::parse(token).ok_or(Refusal::Detached)
}

fn unready_detail(state: &str) -> Option<&'static str> {
    match state {
        "visible" => Some("the ref is hidden"),
        "enabled" => Some("the ref is disabled"),
        "editable" => Some("the ref is read-only"),
        "stable" => Some("the ref is still moving"),
        _ => None,
    }
}

fn unready_refusal(reason: &str) -> Refusal {
    Refusal::InvalidTargetDetail(format!("{reason}; {UNREADY_GUIDANCE}"))
}

fn make_point(x: f64, y: f64) -> Result<Point, Refusal> {
    Ok(Point {
        x: FiniteF64::new(x).ok_or(Refusal::InvalidReply(
            "the browser returned a non-finite coordinate",
        ))?,
        y: FiniteF64::new(y).ok_or(Refusal::InvalidReply(
            "the browser returned a non-finite coordinate",
        ))?,
    })
}

fn drop_outside_after_scroll(before: (f64, f64), after: (f64, f64)) -> String {
    let dx = (after.0 - before.0).round_ties_even() as i64;
    let dy = (after.1 - before.1).round_ties_even() as i64;
    let mut parts = Vec::new();
    if dy != 0 {
        parts.push(format!(
            "{} {} px",
            if dy > 0 { "down" } else { "up" },
            dy.abs()
        ));
    }
    if dx != 0 {
        parts.push(format!(
            "{} {} px",
            if dx > 0 { "right" } else { "left" },
            dx.abs()
        ));
    }
    if parts.is_empty() {
        "the drop point is outside the viewport; scroll so both ends are visible".to_owned()
    } else {
        format!(
            "the drop point is outside the viewport after the page scrolled {} to bring the ref into view; points from the previous page image no longer apply; run look again and scroll so both ends are visible",
            parts.join(" and ")
        )
    }
}

fn minimum_jerk(fraction: f64) -> f64 {
    fraction * fraction * fraction * (10.0 - 15.0 * fraction + 6.0 * fraction * fraction)
}

fn glide_moves(start: (f64, f64), end: (f64, f64), buttons: u32) -> Vec<MouseEvent> {
    let dx = end.0 - start.0;
    let dy = end.1 - start.1;
    let distance = dx.hypot(dy);
    if distance < 0.5 {
        return vec![MouseEvent::Move {
            x: end.0,
            y: end.1,
            buttons,
            modifiers: 0,
        }];
    }
    let steps = ((distance / 32.0).ceil() as usize).clamp(3, 12);
    let mut events = Vec::with_capacity(steps);
    for step in 1..steps {
        let fraction = minimum_jerk(step as f64 / steps as f64);
        events.push(MouseEvent::Move {
            x: start.0 + dx * fraction,
            y: start.1 + dy * fraction,
            buttons,
            modifiers: 0,
        });
    }
    events.push(MouseEvent::Move {
        x: end.0,
        y: end.1,
        buttons,
        modifiers: 0,
    });
    events
}

fn pointer_start<B: Backend>(core: &Shared<B>, tab_id: &TabId, end: (f64, f64)) -> (f64, f64) {
    core.tabs()
        .get(tab_id)
        .ok()
        .and_then(|state| state.pointer)
        .unwrap_or(end)
}

async fn send_mouse<B: Backend>(
    core: &Shared<B>,
    tab_id: &TabId,
    events: Vec<MouseEvent>,
) -> Result<(), Refusal> {
    let last = events.last().map(|event| match *event {
        MouseEvent::Move { x, y, .. }
        | MouseEvent::Press { x, y, .. }
        | MouseEvent::Release { x, y, .. }
        | MouseEvent::Wheel { x, y, .. } => (x, y),
    });
    let page = core.page(tab_id)?;
    core.backend.dispatch_mouse(page, events).await?;
    if let Some(point) = last
        && let Ok(state) = core.tabs().get_mut(tab_id)
    {
        state.pointer = Some(point);
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct ReadyGrace {
    started: Instant,
}

impl ReadyGrace {
    fn start() -> Self {
        Self {
            started: Instant::now(),
        }
    }

    fn expired(self) -> bool {
        self.started.elapsed() >= TARGET_READY_GRACE
    }
}

struct CancelGuard {
    cancelled: Arc<AtomicBool>,
    notify: Arc<Notify>,
    armed: bool,
}

impl CancelGuard {
    fn new() -> (Self, Arc<AtomicBool>, Arc<Notify>) {
        let cancelled = Arc::new(AtomicBool::new(false));
        let notify = Arc::new(Notify::new());
        (
            Self {
                cancelled: Arc::clone(&cancelled),
                notify: Arc::clone(&notify),
                armed: true,
            },
            cancelled,
            notify,
        )
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for CancelGuard {
    fn drop(&mut self) {
        if self.armed {
            self.cancelled.store(true, Ordering::Release);
            self.notify.notify_waiters();
        }
    }
}

async fn pause_or_cancel(duration: Duration, cancelled: &AtomicBool, notify: &Notify) -> bool {
    let notified = notify.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    if cancelled.load(Ordering::Acquire) {
        return true;
    }
    tokio::select! {
        biased;
        () = &mut notified => true,
        () = sleep(duration) => cancelled.load(Ordering::Acquire),
    }
}

fn set_held<B: Backend>(core: &Shared<B>, tab_id: &TabId, point: Option<Point>) {
    let emit = match core.tabs().get_mut(tab_id) {
        Ok(state) => {
            let was_held = state.held.is_some();
            state.held = point.clone();
            point.is_some() || was_held
        }
        Err(_) => false,
    };
    if emit {
        core.mirror.emit(Event::PointerHeld {
            tab_id: tab_id.clone(),
            point,
        });
    }
}

async fn dispatch_chord_in_place<B: Backend>(
    core: &Shared<B>,
    tab_id: &TabId,
    chord: &Chord,
    editing: Editing,
    cancelled: &AtomicBool,
) -> Result<(), Refusal> {
    let page = core.page(tab_id)?;
    let mut pressed = Vec::new();
    let mut held = 0u32;
    let mut outcome = Ok(());
    for key in chord.keys() {
        if cancelled.load(Ordering::Acquire) {
            outcome = Err(Refusal::Stopped);
            break;
        }
        let next_held = held | key.modifier_bit();
        match core
            .backend
            .dispatch_key(page, key_down(key, next_held, editing))
            .await
        {
            Ok(()) => {
                held = next_held;
                pressed.push(key);
            }
            Err(error) => {
                outcome = Err(error.into());
                break;
            }
        }
    }
    for key in pressed.into_iter().rev() {
        held &= !key.modifier_bit();
        if let Err(error) = core.backend.dispatch_key(page, key_up(key, held)).await
            && outcome.is_ok()
        {
            outcome = Err(error.into());
        }
    }
    outcome
}

async fn send_chord<B: Backend>(
    core: &Arc<Shared<B>>,
    tab_id: &TabId,
    serial: OwnedMutexGuard<()>,
    chord: &Chord,
) -> Result<OwnedMutexGuard<()>, Refusal> {
    let (mut guard, cancelled, _) = CancelGuard::new();
    let owned = Arc::clone(core);
    let tab = tab_id.clone();
    let chord = chord.clone();
    let editing = Editing::current();
    let result = core
        .run_to_end(async move {
            let outcome = dispatch_chord_in_place(&owned, &tab, &chord, editing, &cancelled).await;
            (serial, outcome)
        })
        .await;
    guard.disarm();
    let (serial, outcome) = result.ok_or(Refusal::Stopped)?;
    outcome?;
    Ok(serial)
}

fn printable_chord(character: char) -> Option<Chord> {
    let key = Key::printable(character)?;
    let held = if key.needs_shift() {
        vec![Key::SHIFT]
    } else {
        Vec::new()
    };
    Some(Chord::new(held, key))
}

async fn send_typed<B: Backend>(
    core: &Arc<Shared<B>>,
    tab_id: &TabId,
    mut serial: OwnedMutexGuard<()>,
    text: &str,
) -> Result<OwnedMutexGuard<()>, Refusal> {
    let page = core.page(tab_id)?;
    let mut non_ascii = String::new();
    for ch in text.chars() {
        if let Some(chord) = printable_chord(ch) {
            if !non_ascii.is_empty() {
                core.backend.insert_text(page, &non_ascii).await?;
                non_ascii.clear();
            }
            serial = send_chord(core, tab_id, serial, &chord).await?;
        } else {
            non_ascii.push(ch);
        }
    }
    if !non_ascii.is_empty() {
        core.backend.insert_text(page, &non_ascii).await?;
    }
    Ok(serial)
}

async fn read_viewport<B: Backend>(
    runner: &Runner<'_, B>,
    frame: u32,
) -> Result<ViewportInfo, Refusal> {
    let value = match runner
        .run(frame, scripts::INPUT_VIEWPORT, Value::Null, None)
        .await
    {
        Ok(value) => value,
        Err(ran) => return Err(element_failure(runner, ran, None, INPUT_FAILURE).await),
    };
    ViewportInfo::from_value(&value).ok_or(Refusal::InvalidReply(
        "the browser returned an invalid viewport",
    ))
}

async fn frame_offset<B: Backend>(
    runner: &Runner<'_, B>,
    frame: u32,
) -> Result<(f64, f64), Refusal> {
    if frame == TOP_FRAME {
        return Ok((0.0, 0.0));
    }
    runner.frame_offset(frame).await.ok_or(Refusal::Detached)
}

pub(crate) async fn reveal<B: Backend>(
    runner: &Runner<'_, B>,
    target: &Target,
) -> Result<(), Refusal> {
    let reply = match runner
        .run(
            target.frame,
            scripts::INPUT_REVEAL,
            Value::Null,
            Some(target),
        )
        .await
    {
        Ok(reply) => reply,
        Err(ran) => return Err(element_failure(runner, ran, Some(target), INPUT_FAILURE).await),
    };
    if reply.get("stranded") == Some(&Value::Bool(true)) {
        return Err(Refusal::InvalidTarget(FIXED_OUT_OF_VIEW_DETAIL));
    }
    let mut current = target.frame;
    while let Some(parent) = runner.parent(current) {
        if let Err(ran) = runner
            .run(parent, scripts::INPUT_REVEAL_FRAME, json!(current), None)
            .await
        {
            return Err(element_failure(runner, ran, Some(target), INPUT_FAILURE).await);
        }
        current = parent;
    }
    Ok(())
}

fn obstacle(found: &Value, frame: u32) -> Obstacle {
    Obstacle::decode(&found.to_string(), |document, handle| {
        Target::new(frame, document, handle)?.token()
    })
}

async fn covering<B: Backend>(
    runner: &Runner<'_, B>,
    target: &Target,
    rect: Rect,
    top_point: (f64, f64),
) -> Result<Option<Obstacle>, Refusal> {
    let offset = frame_offset(runner, target.frame).await?;
    let local = (top_point.0 - offset.0, top_point.1 - offset.1);
    let hit = match runner
        .run(
            target.frame,
            scripts::INPUT_COVERING,
            json!([local.0, local.1]),
            Some(target),
        )
        .await
    {
        Ok(value) => value,
        Err(ran) => return Err(element_failure(runner, ran, Some(target), INPUT_FAILURE).await),
    };
    if !hit.is_null() {
        return Ok(Some(obstacle(&hit, target.frame)));
    }
    let mut current = target.frame;
    while let Some(parent) = runner.parent(current) {
        let child_view = read_viewport(runner, current).await?;
        let child_offset = frame_offset(runner, current).await?;
        let parent_offset = frame_offset(runner, parent).await?;
        let rel_point = (top_point.0 - parent_offset.0, top_point.1 - parent_offset.1);
        let rel_frame = [
            child_offset.0 - parent_offset.0,
            child_offset.1 - parent_offset.1,
            child_view.width,
            child_view.height,
        ];
        let parent_hit = match runner
            .run(
                parent,
                scripts::INPUT_FRAME_COVERING,
                json!({
                    "point": [rel_point.0, rel_point.1],
                    "frame": rel_frame,
                    "box": [
                        rect.x - parent_offset.0,
                        rect.y - parent_offset.1,
                        rect.width,
                        rect.height,
                    ],
                    "child": current,
                }),
                None,
            )
            .await
        {
            Ok(value) => value,
            Err(ran) => return Err(element_failure(runner, ran, Some(target), INPUT_FAILURE).await),
        };
        if !parent_hit.is_null() {
            return Ok(Some(obstacle(&parent_hit, parent)));
        }
        current = parent;
    }
    Ok(None)
}

async fn ready<B: Backend>(
    runner: &Runner<'_, B>,
    target: &Target,
    states: &[&str],
    aim: Option<&(dyn Fn(Rect) -> (f64, f64) + Sync)>,
    grace: ReadyGrace,
) -> Result<(Rect, ViewportInfo, Option<(f64, f64)>), Refusal> {
    let mut unready = Refusal::InvalidTarget("the ref is not ready");
    loop {
        let reply = match runner
            .run(
                target.frame,
                scripts::INPUT_ACTIONABLE,
                json!({ "states": states }),
                Some(target),
            )
            .await
        {
            Ok(reply) => reply,
            Err(ran) => return Err(element_failure(runner, ran, Some(target), INPUT_FAILURE).await),
        };
        if reply.get("ready") == Some(&Value::Bool(true)) {
            let offset = frame_offset(runner, target.frame).await?;
            let rect = reply
                .get("box")
                .and_then(Rect::from_value)
                .ok_or(Refusal::Detached)?
                .shifted(offset);
            let view = reply
                .get("view")
                .and_then(ViewportInfo::from_value)
                .ok_or(Refusal::Detached)?;
            let Some(aim) = aim else {
                return Ok((rect, view, None));
            };
            let spot = aim(rect);
            match covering(runner, target, rect, spot).await? {
                None => return Ok((rect, view, Some(spot))),
                Some(obstacle) => unready = Refusal::Obstructed(obstacle),
            }
        } else if let Some(state) = reply.get("state").and_then(Value::as_str)
            && let Some(detail) = unready_detail(state)
        {
            unready = unready_refusal(detail);
        }
        if grace.expired() {
            return Err(unready);
        }
        sleep(READY_POLL).await;
    }
}

async fn pointer_target<B: Backend>(
    runner: &Runner<'_, B>,
    target: &Target,
    states: &[&str],
    point: Option<&Point>,
    aim: Option<&(dyn Fn(Rect) -> (f64, f64) + Sync)>,
    grace: ReadyGrace,
) -> Result<(Rect, ViewportInfo, (f64, f64)), Refusal> {
    let (rect, view, spot) = if let Some(point) = point {
        let (rect, _, _) = ready(runner, target, &["visible"], None, grace).await?;
        let px = point.x.get();
        let py = point.y.get();
        if !(0.0 <= px && px <= rect.width && 0.0 <= py && py <= rect.height) {
            return Err(Refusal::InvalidTarget(POINT_OUTSIDE_DETAIL));
        }
        reveal(runner, target).await?;
        let (rect, view, _) = ready(runner, target, &["visible"], None, grace).await?;
        (rect, view, (rect.x + px, rect.y + py))
    } else {
        ready(runner, target, states, None, grace).await?;
        reveal(runner, target).await?;
        let default_aim = |rect: Rect| rect.center();
        let aim_fn: &(dyn Fn(Rect) -> (f64, f64) + Sync) = aim.unwrap_or(&default_aim);
        let (rect, view, aimed) = ready(runner, target, states, Some(aim_fn), grace).await?;
        let spot = aimed.unwrap_or_else(|| rect.center());
        (rect, view, spot)
    };
    let top = read_viewport(runner, TOP_FRAME).await?;
    if !top.contains(spot) {
        return Err(Refusal::InvalidTarget(OUTSIDE_VIEW_DETAIL));
    }
    if target.frame != TOP_FRAME {
        let offset = frame_offset(runner, target.frame).await?;
        let local = (spot.0 - offset.0, spot.1 - offset.1);
        if !view.contains(local) {
            return Err(Refusal::InvalidTarget(OUTSIDE_VIEW_DETAIL));
        }
    }
    Ok((rect, top, spot))
}

async fn press_and_release<B: Backend>(
    core: &Arc<Shared<B>>,
    tab_id: &TabId,
    serial: OwnedMutexGuard<()>,
    spot: (f64, f64),
) -> Result<OwnedMutexGuard<()>, Refusal> {
    let owned = Arc::clone(core);
    let tab = tab_id.clone();
    let (serial, outcome) = core
        .run_to_end(async move {
            let outcome = send_mouse(
                &owned,
                &tab,
                vec![
                    MouseEvent::Press {
                        x: spot.0,
                        y: spot.1,
                        button: MouseButton::Left,
                        buttons: 1,
                        click_count: 1,
                        modifiers: 0,
                    },
                    MouseEvent::Release {
                        x: spot.0,
                        y: spot.1,
                        button: MouseButton::Left,
                        buttons: 0,
                        click_count: 1,
                        modifiers: 0,
                    },
                ],
            )
            .await;
            (serial, outcome)
        })
        .await
        .ok_or(Refusal::Stopped)?;
    outcome?;
    Ok(serial)
}

async fn press_target_at<B: Backend>(
    core: &Arc<Shared<B>>,
    tab_id: &TabId,
    runner: &Runner<'_, B>,
    check: Option<(&Target, Rect)>,
    serial: OwnedMutexGuard<()>,
    spot: (f64, f64),
) -> Result<OwnedMutexGuard<()>, Refusal> {
    let start = pointer_start(core, tab_id, spot);
    send_mouse(core, tab_id, glide_moves(start, spot, 0)).await?;
    if let Some((target, rect)) = check
        && let Some(obstacle) = covering(runner, target, rect, spot).await?
    {
        return Err(Refusal::Obstructed(obstacle));
    }
    press_and_release(core, tab_id, serial, spot).await
}

fn clear_areas(area: Rect, avoid: &[Rect]) -> Vec<Rect> {
    let grown: Vec<Rect> = avoid
        .iter()
        .map(|item| Rect {
            x: item.x - CHOICE_AVOID_MARGIN_PX,
            y: item.y - CHOICE_AVOID_MARGIN_PX,
            width: item.width + 2.0 * CHOICE_AVOID_MARGIN_PX,
            height: item.height + 2.0 * CHOICE_AVOID_MARGIN_PX,
        })
        .collect();
    let mut xs = vec![area.x, area.x + area.width];
    let mut ys = vec![area.y, area.y + area.height];
    for item in &grown {
        xs.push(item.x.clamp(area.x, area.x + area.width));
        xs.push((item.x + item.width).clamp(area.x, area.x + area.width));
        ys.push(item.y.clamp(area.y, area.y + area.height));
        ys.push((item.y + item.height).clamp(area.y, area.y + area.height));
    }
    xs.sort_by(f64::total_cmp);
    xs.dedup();
    ys.sort_by(f64::total_cmp);
    ys.dedup();
    let mut cells = Vec::new();
    for xpair in xs.windows(2) {
        for ypair in ys.windows(2) {
            if let ([left, right], [top, bottom]) = (xpair, ypair) {
                let cell = Rect {
                    x: *left,
                    y: *top,
                    width: right - left,
                    height: bottom - top,
                };
                if cell.width.min(cell.height) >= CHOICE_MIN_SIDE_PX
                    && grown.iter().all(|item| cell.clip(*item).is_none())
                {
                    cells.push(cell);
                }
            }
        }
    }
    cells
}

async fn read_choice<B: Backend>(
    runner: &Runner<'_, B>,
    target: &Target,
) -> Result<Value, Refusal> {
    match runner
        .run(
            target.frame,
            scripts::INPUT_CHOICE,
            Value::Null,
            Some(target),
        )
        .await
    {
        Ok(value) if value.is_object() => Ok(value),
        Ok(_) => Err(Refusal::Detached),
        Err(ran) => Err(element_failure(runner, ran, Some(target), INPUT_FAILURE).await),
    }
}

async fn press_choice_point<B: Backend>(
    core: &Arc<Shared<B>>,
    tab_id: &TabId,
    runner: &Runner<'_, B>,
    target: &Target,
    serial: OwnedMutexGuard<()>,
    visible: &VisibleInput,
) -> Result<(OwnedMutexGuard<()>, bool), Refusal> {
    let listed = match runner
        .run(
            target.frame,
            scripts::INPUT_CHOICE_TARGETS,
            Value::Null,
            Some(target),
        )
        .await
    {
        Ok(value) => value,
        Err(ran) => return Err(element_failure(runner, ran, Some(target), INPUT_FAILURE).await),
    };
    let Some(items) = listed.as_array() else {
        return Ok((serial, false));
    };
    let offset = frame_offset(runner, target.frame).await?;
    let top = read_viewport(runner, TOP_FRAME).await?;
    let top_rect = Rect {
        x: 0.0,
        y: 0.0,
        width: top.width,
        height: top.height,
    };
    let mut crowded = 0usize;
    for item in items {
        let Some(rect) = item
            .get("box")
            .and_then(Rect::from_value)
            .map(|rect| rect.shifted(offset))
        else {
            continue;
        };
        let avoid: Vec<Rect> = item
            .get("avoid")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Rect::from_value)
                    .map(|rect| rect.shifted(offset))
                    .collect()
            })
            .unwrap_or_default();
        if clear_areas(rect, &avoid).is_empty() {
            crowded += 1;
            continue;
        }
        let Some(shown) = rect.clip(top_rect) else {
            continue;
        };
        let clear = clear_areas(shown, &avoid);
        let Some(best) = clear
            .into_iter()
            .max_by(|a, b| (a.width * a.height).total_cmp(&(b.width * b.height)))
        else {
            continue;
        };
        let spot = best.center();
        if covering(runner, target, rect, spot).await?.is_some() {
            continue;
        }
        visible.mark();
        let check = Some((target, rect));
        let serial = press_target_at(core, tab_id, runner, check, serial, spot).await?;
        return Ok((serial, true));
    }
    if !items.is_empty() && crowded == items.len() {
        return Err(Refusal::InvalidTarget(CROWDED_LABEL_DETAIL));
    }
    Ok((serial, false))
}

async fn take_focus<B: Backend>(
    runner: &Runner<'_, B>,
    target: &Target,
    reach: FocusReach,
    visible: &VisibleInput,
) -> Result<(), Refusal> {
    visible.mark();
    let taken = match runner
        .run(
            target.frame,
            scripts::INPUT_TAKE_FOCUS,
            json!({ "around": reach.around() }),
            Some(target),
        )
        .await
    {
        Ok(value) => value,
        Err(ran) => return Err(element_failure(runner, ran, Some(target), INPUT_FAILURE).await),
    };
    let text = |name: &str| taken.get(name).and_then(Value::as_str);
    if let Some(kind) = text("blocked") {
        let block = FocusBlock::named(kind, text("by"), reach).ok_or(Refusal::InvalidReply(
            "the browser named an unknown focus block",
        ))?;
        return Err(Refusal::InvalidTargetDetail(block.to_string()));
    }
    taken
        .get("holder")
        .filter(|holder| !holder.is_null())
        .map(drop)
        .ok_or(Refusal::InvalidReply(
            "the browser named no element that took the focus",
        ))
}

async fn press_hidden_choice<B: Backend>(
    core: &Arc<Shared<B>>,
    tab_id: &TabId,
    runner: &Runner<'_, B>,
    target: &Target,
    serial: OwnedMutexGuard<()>,
    grace: ReadyGrace,
    visible: &VisibleInput,
) -> Result<OwnedMutexGuard<()>, Refusal> {
    ready(runner, target, &["enabled"], None, grace).await?;
    take_focus(runner, target, FocusReach::Control, visible).await?;
    send_chord(core, tab_id, serial, &Chord::new(Vec::new(), Key::SPACE)).await
}

async fn require_look_view<B: Backend>(
    runner: &Runner<'_, B>,
    scroll: &Point,
    points: &[&Point],
) -> Result<ViewportInfo, Refusal> {
    let view = read_viewport(runner, TOP_FRAME).await?;
    if (view.scroll.0 - scroll.x.get()).abs() > SCROLL_TOLERANCE_PX
        || (view.scroll.1 - scroll.y.get()).abs() > SCROLL_TOLERANCE_PX
    {
        return Err(Refusal::InvalidTarget(SCROLLED_SINCE_LOOK_DETAIL));
    }
    for point in points {
        if !view.contains((point.x.get(), point.y.get())) {
            return Err(Refusal::InvalidTarget(OUTSIDE_LOOK_DETAIL));
        }
    }
    Ok(view)
}

pub(crate) async fn click<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::Click,
    visible: VisibleInput,
) -> Result<(), Refusal> {
    let target = scoped(&call.target)?;
    let serial = Arc::clone(&core.input).lock_owned().await;
    let runner = Runner::open(&core, &call.tab_id).await?;
    let grace = ReadyGrace::start();
    if call.point.is_none() {
        let choice = read_choice(&runner, &target).await?;
        let hidden = choice.get("hidden").is_some_and(|value| !value.is_null());
        let labelled = choice.get("labelled") == Some(&Value::Bool(true));
        if hidden && !labelled {
            let (serial, pressed) =
                press_choice_point(&core, &call.tab_id, &runner, &target, serial, &visible).await?;
            if !pressed {
                let _serial = press_hidden_choice(
                    &core,
                    &call.tab_id,
                    &runner,
                    &target,
                    serial,
                    grace,
                    &visible,
                )
                .await?;
            }
            return Ok(());
        }
    }
    let (rect, _, spot) = pointer_target(
        &runner,
        &target,
        POINTER_STATES,
        call.point.as_ref(),
        None,
        grace,
    )
    .await?;
    visible.mark();
    let check = call.point.is_none().then_some((&target, rect));
    let _serial = press_target_at(&core, &call.tab_id, &runner, check, serial, spot).await?;
    Ok(())
}

pub(crate) async fn click_at<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::ClickAt,
    visible: VisibleInput,
) -> Result<Option<Bytes>, Refusal> {
    let serial = Arc::clone(&core.input).lock_owned().await;
    let runner = Runner::open(&core, &call.tab_id).await?;
    require_look_view(&runner, &call.scroll, &[&call.point]).await?;
    let spot = (call.point.x.get(), call.point.y.get());
    let start = pointer_start(&core, &call.tab_id, spot);
    visible.mark();
    send_mouse(&core, &call.tab_id, glide_moves(start, spot, 0)).await?;
    let before = match &call.watch {
        Some(watch) => view::capture_pixels_box(&core, &call.tab_id, watch).await,
        None => None,
    };
    let _serial = press_and_release(&core, &call.tab_id, serial, spot).await?;
    Ok(before)
}

pub(crate) async fn hover<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::Hover,
    visible: VisibleInput,
) -> Result<(), Refusal> {
    let target = scoped(&call.target)?;
    let _serial = Arc::clone(&core.input).lock_owned().await;
    let runner = Runner::open(&core, &call.tab_id).await?;
    let (_, _, spot) = pointer_target(
        &runner,
        &target,
        HOVER_STATES,
        None,
        None,
        ReadyGrace::start(),
    )
    .await?;
    let start = pointer_start(&core, &call.tab_id, spot);
    visible.mark();
    send_mouse(&core, &call.tab_id, glide_moves(start, spot, 0)).await
}

async fn perform_drag<B: Backend>(
    core: &Arc<Shared<B>>,
    tab_id: &TabId,
    serial: OwnedMutexGuard<()>,
    start: (f64, f64),
    end: (f64, f64),
    already_held: bool,
    hold: bool,
) -> Result<OwnedMutexGuard<()>, Refusal> {
    let end_point = make_point(end.0, end.1)?;
    let (mut guard, cancelled, notify) = CancelGuard::new();
    let owned = Arc::clone(core);
    let tab = tab_id.clone();
    let result = core
        .run_to_end(async move {
            let mut pressed = already_held;
            let mut position = start;
            let mut outcome: Result<(), Refusal> = Ok(());
            if !already_held {
                if cancelled.load(Ordering::Acquire) {
                    outcome = Err(Refusal::Stopped);
                } else {
                    let from = pointer_start(&owned, &tab, start);
                    let mut approach = glide_moves(from, start, 0);
                    approach.push(MouseEvent::Press {
                        x: start.0,
                        y: start.1,
                        button: MouseButton::Left,
                        buttons: 1,
                        click_count: 1,
                        modifiers: 0,
                    });
                    if let Err(error) = send_mouse(&owned, &tab, approach).await {
                        outcome = Err(error);
                    } else {
                        pressed = true;
                        if pause_or_cancel(DRAG_HOLD_PAUSE, &cancelled, &notify).await {
                            outcome = Err(Refusal::Stopped);
                        }
                    }
                }
            }
            if outcome.is_ok() {
                let mut moves = glide_moves(start, end, 1);
                moves.push(MouseEvent::Move {
                    x: end.0 + 1.0,
                    y: end.1,
                    buttons: 1,
                    modifiers: 0,
                });
                moves.push(MouseEvent::Move {
                    x: end.0,
                    y: end.1,
                    buttons: 1,
                    modifiers: 0,
                });
                if let Err(error) = send_mouse(&owned, &tab, moves).await {
                    outcome = Err(error);
                } else {
                    position = end;
                    if cancelled.load(Ordering::Acquire) {
                        outcome = Err(Refusal::Stopped);
                    }
                }
            }
            if outcome.is_ok() && hold {
                set_held(&owned, &tab, Some(end_point));
                return (serial, Ok(()));
            }
            if outcome.is_ok() && !hold {
                let _ = pause_or_cancel(DRAG_DROP_PAUSE, &cancelled, &notify).await;
            }
            if pressed {
                let release = send_mouse(
                    &owned,
                    &tab,
                    vec![MouseEvent::Release {
                        x: position.0,
                        y: position.1,
                        button: MouseButton::Left,
                        buttons: 0,
                        click_count: 1,
                        modifiers: 0,
                    }],
                )
                .await;
                if outcome.is_ok() {
                    outcome = release;
                }
                set_held(&owned, &tab, None);
            }
            (serial, outcome)
        })
        .await;
    guard.disarm();
    let (serial, outcome) = result.ok_or(Refusal::Stopped)?;
    outcome?;
    Ok(serial)
}

pub(crate) async fn drag_at<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::DragAt,
    visible: VisibleInput,
) -> Result<(), Refusal> {
    let serial = Arc::clone(&core.input).lock_owned().await;
    let runner = Runner::open(&core, &call.tab_id).await?;
    require_look_view(&runner, &call.scroll, &[&call.start, &call.end]).await?;
    visible.mark();
    let _serial = perform_drag(
        &core,
        &call.tab_id,
        serial,
        (call.start.x.get(), call.start.y.get()),
        (call.end.x.get(), call.end.y.get()),
        false,
        call.hold,
    )
    .await?;
    Ok(())
}

pub(crate) async fn drag_held<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::DragHeld,
    visible: VisibleInput,
) -> Result<(), Refusal> {
    let serial = Arc::clone(&core.input).lock_owned().await;
    let held = core
        .tabs()
        .get(&call.tab_id)?
        .held
        .clone()
        .ok_or(Refusal::InvalidTarget(NOTHING_HELD_DETAIL))?;
    let runner = Runner::open(&core, &call.tab_id).await?;
    let end = (call.end.x.get(), call.end.y.get());
    if let Some(scroll) = &call.scroll {
        require_look_view(&runner, scroll, &[&call.end]).await?;
    } else {
        let view = read_viewport(&runner, TOP_FRAME).await?;
        if !view.contains(end) {
            return Err(Refusal::InvalidTarget(LEAVES_VIEW_DETAIL));
        }
    }
    visible.mark();
    let _serial = perform_drag(
        &core,
        &call.tab_id,
        serial,
        (held.x.get(), held.y.get()),
        end,
        true,
        call.hold,
    )
    .await?;
    Ok(())
}

pub(crate) async fn release_drag<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::ReleaseDrag,
    visible: VisibleInput,
) -> Result<Option<Bytes>, Refusal> {
    let serial = Arc::clone(&core.input).lock_owned().await;
    let held = core
        .tabs()
        .get(&call.tab_id)?
        .held
        .clone()
        .ok_or(Refusal::InvalidTarget(NOTHING_HELD_DETAIL))?;
    visible.mark();
    let before = match &call.watch {
        Some(watch) => view::capture_pixels_box(&core, &call.tab_id, watch).await,
        None => None,
    };
    let owned = Arc::clone(&core);
    let tab = call.tab_id.clone();
    let outcome = core
        .run_to_end(async move {
            let _serial = serial;
            let outcome = send_mouse(
                &owned,
                &tab,
                vec![MouseEvent::Release {
                    x: held.x.get(),
                    y: held.y.get(),
                    button: MouseButton::Left,
                    buttons: 0,
                    click_count: 1,
                    modifiers: 0,
                }],
            )
            .await;
            if outcome.is_ok() {
                set_held(&owned, &tab, None);
            }
            outcome
        })
        .await
        .ok_or(Refusal::Stopped)?;
    outcome?;
    Ok(before)
}

async fn drag_ends<B: Backend>(
    runner: &Runner<'_, B>,
    source: &Target,
    source_point: Option<&Point>,
    destination: Option<&Target>,
    destination_point: Option<&Point>,
    offset: Option<&Point>,
    grace: ReadyGrace,
) -> Result<((f64, f64), (f64, f64), ViewportInfo), Refusal> {
    let (source_rect, _, _) = ready(runner, source, ENABLED_STATES, None, grace).await?;
    let top = read_viewport(runner, TOP_FRAME).await?;
    let top_rect = Rect {
        x: 0.0,
        y: 0.0,
        width: top.width,
        height: top.height,
    };
    let start = match source_point {
        None => source_rect.clip(top_rect).unwrap_or(source_rect).center(),
        Some(point) => {
            let px = point.x.get();
            let py = point.y.get();
            if !(0.0 <= px && px <= source_rect.width && 0.0 <= py && py <= source_rect.height) {
                return Err(Refusal::InvalidTarget(POINT_OUTSIDE_DETAIL));
            }
            (source_rect.x + px, source_rect.y + py)
        }
    };
    let end = match (destination, offset) {
        (None, Some(offset)) => (start.0 + offset.x.get(), start.1 + offset.y.get()),
        (Some(drop), None) => {
            let (drop_rect, _, _) = ready(runner, drop, &["visible"], None, grace).await?;
            match destination_point {
                None => drop_rect.center(),
                Some(point) => {
                    let px = point.x.get();
                    let py = point.y.get();
                    if !(0.0 <= px && px <= drop_rect.width && 0.0 <= py && py <= drop_rect.height)
                    {
                        return Err(Refusal::InvalidTarget(POINT_OUTSIDE_DETAIL));
                    }
                    (drop_rect.x + px, drop_rect.y + py)
                }
            }
        }
        (Some(_), Some(_)) | (None, None) => {
            return Err(Refusal::InvalidTarget(
                "a drag needs a destination ref or an offset",
            ));
        }
    };
    Ok((start, end, top))
}

pub(crate) async fn drag<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::Drag,
    visible: VisibleInput,
) -> Result<(), Refusal> {
    let source = scoped(&call.target)?;
    let destination = call.destination.as_ref().map(scoped).transpose()?;
    if destination.is_some() == call.offset.is_some() {
        return Err(Refusal::InvalidTarget(
            "a drag needs a destination ref or an offset",
        ));
    }
    let serial = Arc::clone(&core.input).lock_owned().await;
    let runner = Runner::open(&core, &call.tab_id).await?;
    let grace = ReadyGrace::start();
    let (mut start, mut end, top) = drag_ends(
        &runner,
        &source,
        call.source_point.as_ref(),
        destination.as_ref(),
        call.destination_point.as_ref(),
        call.offset.as_ref(),
        grace,
    )
    .await?;
    if !(top.contains(start) && top.contains(end)) {
        let before = top.scroll;
        reveal(&runner, &source).await?;
        let (next_start, next_end, next_top) = drag_ends(
            &runner,
            &source,
            call.source_point.as_ref(),
            destination.as_ref(),
            call.destination_point.as_ref(),
            call.offset.as_ref(),
            grace,
        )
        .await?;
        if !next_top.contains(next_end) {
            return Err(Refusal::InvalidTargetDetail(drop_outside_after_scroll(
                before,
                next_top.scroll,
            )));
        }
        if !next_top.contains(next_start) {
            return Err(Refusal::InvalidTarget(OUTSIDE_VIEW_DETAIL));
        }
        start = next_start;
        end = next_end;
    }
    visible.mark();
    let _serial = perform_drag(&core, &call.tab_id, serial, start, end, false, call.hold).await?;
    Ok(())
}

async fn choose<B: Backend>(
    core: Arc<Shared<B>>,
    tab_id: TabId,
    target: ElementTarget,
    desired: bool,
    visible: VisibleInput,
) -> Result<(), Refusal> {
    let target = scoped(&target)?;
    let serial = Arc::clone(&core.input).lock_owned().await;
    let runner = Runner::open(&core, &tab_id).await?;
    let grace = ReadyGrace::start();
    let choice = read_choice(&runner, &target).await?;
    if choice.get("checkable") != Some(&Value::Bool(true)) {
        return Err(Refusal::InvalidTarget(INVALID_CHECK_DETAIL));
    }
    if choice.get("checked") == Some(&Value::Bool(desired)) {
        return Ok(());
    }
    let hidden = choice.get("hidden").and_then(Value::as_str);
    if hidden == Some("radio") && !desired {
        return Err(Refusal::InvalidTarget(INVALID_CHECK_DETAIL));
    }
    let _serial = if hidden.is_none() {
        let (rect, _, spot) =
            pointer_target(&runner, &target, POINTER_STATES, None, None, grace).await?;
        visible.mark();
        let check = Some((&target, rect));
        press_target_at(&core, &tab_id, &runner, check, serial, spot).await?
    } else {
        let (serial, pressed) =
            press_choice_point(&core, &tab_id, &runner, &target, serial, &visible).await?;
        if pressed {
            serial
        } else {
            press_hidden_choice(&core, &tab_id, &runner, &target, serial, grace, &visible).await?
        }
    };
    let pressed = Instant::now();
    while read_choice(&runner, &target).await?.get("checked") != Some(&Value::Bool(desired)) {
        if pressed.elapsed() >= CHOICE_COMMIT {
            return Err(Refusal::InvalidTarget(UNCHANGED_CHOICE_DETAIL));
        }
        sleep(READY_POLL).await;
    }
    Ok(())
}

pub(crate) async fn check<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::Check,
    visible: VisibleInput,
) -> Result<(), Refusal> {
    choose(core, call.tab_id, call.target, true, visible).await
}

pub(crate) async fn uncheck<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::Uncheck,
    visible: VisibleInput,
) -> Result<(), Refusal> {
    choose(core, call.tab_id, call.target, false, visible).await
}

struct Action<'a, B: Backend> {
    core: &'a Arc<Shared<B>>,
    tab_id: &'a TabId,
    runner: &'a Runner<'a, B>,
    grace: ReadyGrace,
    visible: &'a VisibleInput,
}

async fn focus_editable<B: Backend>(
    action: &Action<'_, B>,
    target: &Target,
    serial: OwnedMutexGuard<()>,
    kind: Option<&str>,
    aim: Option<&(dyn Fn(Rect) -> (f64, f64) + Sync)>,
) -> Result<(OwnedMutexGuard<()>, Option<ElementTarget>), Refusal> {
    let (rect, _, spot) = pointer_target(
        action.runner,
        target,
        EDITABLE_STATES,
        None,
        aim,
        action.grace,
    )
    .await?;
    let focus_before = if kind.is_some() {
        action
            .runner
            .run(
                target.frame,
                scripts::INPUT_FOCUSED_ELEMENT,
                Value::Null,
                None,
            )
            .await
            .ok()
            .filter(|value| !value.is_null())
    } else {
        None
    };
    action.visible.mark();
    let serial = press_target_at(
        action.core,
        action.tab_id,
        action.runner,
        Some((target, rect)),
        serial,
        spot,
    )
    .await?;
    let offset = frame_offset(action.runner, target.frame).await?;
    let local_point = [spot.0 - offset.0, spot.1 - offset.1];
    let stand_in = kind.map(|kind| {
        json!({
            "kind": kind,
            "before": focus_before.unwrap_or(Value::Null),
        })
    });
    let focus = match action
        .runner
        .run(
            target.frame,
            scripts::INPUT_TYPING_FOCUS,
            json!({
                "target": target.marker(),
                "point": local_point,
                "standIn": stand_in,
            }),
            None,
        )
        .await
    {
        Ok(value) => value,
        Err(ran) => {
            return Err(element_failure(action.runner, ran, Some(target), INPUT_FAILURE).await);
        }
    };
    if focus.get("focused") != Some(&Value::Bool(true)) {
        if focus.get("detached") == Some(&Value::Bool(true)) {
            return Err(Refusal::Detached);
        }
        if focus.get("kept") == Some(&Value::Bool(true)) {
            return Err(Refusal::InvalidTarget(FOCUS_KEPT_DETAIL));
        }
        return Err(Refusal::InvalidTarget(FOCUS_MISSED_DETAIL));
    }
    let Some(replacement) = focus.get("replacement").filter(|value| !value.is_null()) else {
        return Ok((serial, None));
    };
    let replacement = Target::from_wire(replacement, target.frame)
        .and_then(|target| target.token())
        .ok_or(Refusal::InvalidTarget(FOCUS_MISSED_DETAIL))?;
    Ok((serial, Some(replacement)))
}

fn parse_segments(value: &Value) -> Option<(SegmentFacts, Area, f64, bool)> {
    let object = value.as_object()?;
    let kind = SegmentedKind::named(object.get("type")?.as_str()?)?;
    let read_parts = |key: &str| -> Option<Vec<Segment>> {
        Some(
            object
                .get(key)?
                .as_array()?
                .iter()
                .filter_map(|item| item.as_str().and_then(Segment::laid_out))
                .collect(),
        )
    };
    let insets = match object.get("insets")?.as_array()?.as_slice() {
        [left, top, right, bottom] => Area {
            x: number(left)?,
            y: number(top)?,
            width: number(right)?,
            height: number(bottom)?,
        },
        _ => return None,
    };
    let lead = number(object.get("lead")?)?;
    let rtl = object.get("rtl") == Some(&Value::Bool(true));
    Some((
        SegmentFacts {
            kind,
            value: object
                .get("value")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            minimum: object.get("min").and_then(Value::as_str).map(str::to_owned),
            default: object
                .get("defaultValue")
                .and_then(Value::as_str)
                .map(str::to_owned),
            step: object
                .get("step")
                .and_then(Value::as_str)
                .map(str::to_owned),
            minutes: read_parts("minutes")?,
            seconds: read_parts("seconds")?,
        },
        insets,
        lead,
        rtl,
    ))
}

async fn key_segments<B: Backend>(
    action: &Action<'_, B>,
    target: &Target,
    serial: OwnedMutexGuard<()>,
    text: &str,
    kind: &str,
) -> Result<Option<ElementTarget>, Refusal> {
    let raw = match action
        .runner
        .run(
            target.frame,
            scripts::INPUT_SEGMENTS,
            Value::Null,
            Some(target),
        )
        .await
    {
        Ok(value) => value,
        Err(ran) => {
            return Err(element_failure(action.runner, ran, Some(target), INPUT_FAILURE).await);
        }
    };
    let (facts, insets, lead, rtl) =
        parse_segments(&raw).ok_or(Refusal::InvalidTarget(UNTYPABLE_TARGET_DETAIL))?;
    let laid_out = match action.runner.frame_key(target.frame) {
        Some(frame_key) => {
            let page = action.core.page(action.tab_id)?;
            action
                .core
                .backend
                .laid_out_segments(page, &frame_key, &target.document, &target.handle)
                .await?
        }
        None => None,
    };
    let segments = facts
        .resolve_segments(laid_out.as_deref())
        .map_err(|error| Refusal::InvalidTargetDetail(error.to_string()))?;
    let keys = if text.is_empty() {
        None
    } else {
        Some(
            segment_keys(facts.kind, text, &segments)
                .map_err(|error| Refusal::InvalidTargetDetail(error.to_string()))?,
        )
    };
    let aim = |rect: Rect| {
        let room = (rect.width - insets.x - insets.width).max(1.0);
        let width = room.min(lead.max(1.0));
        let x = if rtl {
            rect.x + rect.width - insets.width - width
        } else {
            rect.x + insets.x
        };
        let height = (rect.height - insets.y - insets.height).max(1.0);
        Rect {
            x,
            y: rect.y + insets.y,
            width,
            height,
        }
        .center()
    };
    let (mut serial, replacement) =
        focus_editable(action, target, serial, Some(kind), Some(&aim)).await?;
    match keys {
        None => {
            let next_key = if rtl {
                Key::ARROW_LEFT
            } else {
                Key::ARROW_RIGHT
            };
            for index in 0..segments.len() {
                if index > 0 {
                    serial = send_chord(
                        action.core,
                        action.tab_id,
                        serial,
                        &Chord::new(Vec::new(), next_key),
                    )
                    .await?;
                }
                serial = send_chord(
                    action.core,
                    action.tab_id,
                    serial,
                    &Chord::new(Vec::new(), Key::BACKSPACE),
                )
                .await?;
            }
            drop(serial);
        }
        Some(keys) => {
            let _serial = send_typed(action.core, action.tab_id, serial, &keys).await?;
        }
    }
    Ok(replacement)
}

async fn read_typable<B: Backend>(
    runner: &Runner<'_, B>,
    target: &Target,
) -> Result<String, Refusal> {
    let value = match runner
        .run(
            target.frame,
            scripts::INPUT_TYPABLE,
            Value::Null,
            Some(target),
        )
        .await
    {
        Ok(value) => value,
        Err(ran) => return Err(element_failure(runner, ran, Some(target), INPUT_FAILURE).await),
    };
    value
        .as_str()
        .map(str::to_owned)
        .ok_or(Refusal::InvalidTarget(UNTYPABLE_TARGET_DETAIL))
}

struct OtpBox {
    focused: bool,
    occupied: bool,
}

async fn otp_box<B: Backend>(runner: &Runner<'_, B>, target: &Target) -> Result<OtpBox, Refusal> {
    let state = match runner
        .run(target.frame, scripts::OTP_BOX, Value::Null, Some(target))
        .await
    {
        Ok(Value::Null) => return Err(Refusal::Detached),
        Ok(state) => state,
        Err(ran) => return Err(element_failure(runner, ran, Some(target), INPUT_FAILURE).await),
    };
    let flag = |name: &str| {
        state
            .get(name)
            .and_then(Value::as_bool)
            .ok_or(Refusal::InvalidReply(
                "the browser returned an invalid code box",
            ))
    };
    Ok(OtpBox {
        focused: flag("focused")?,
        occupied: flag("occupied")?,
    })
}

async fn clear_field<B: Backend>(
    core: &Arc<Shared<B>>,
    tab_id: &TabId,
    serial: OwnedMutexGuard<()>,
) -> Result<OwnedMutexGuard<()>, Refusal> {
    let serial = send_chord(core, tab_id, serial, &Editing::current().select_all()).await?;
    send_chord(
        core,
        tab_id,
        serial,
        &Chord::new(Vec::new(), Key::BACKSPACE),
    )
    .await
}

pub(crate) async fn type_digit<B: Backend>(
    core: &Arc<Shared<B>>,
    tab_id: &TabId,
    runner: &Runner<'_, B>,
    visible: &VisibleInput,
    mut serial: OwnedMutexGuard<()>,
    target: &Target,
    digit: char,
) -> Result<(OwnedMutexGuard<()>, Option<ElementTarget>), Refusal> {
    let chord = printable_chord(digit).ok_or(Refusal::InvalidTarget(UNTYPABLE_TARGET_DETAIL))?;
    let mut state = otp_box(runner, target).await?;
    let mut replacement = None;
    let mut effective = target.clone();
    if !state.focused {
        let action = Action {
            core,
            tab_id,
            runner,
            grace: ReadyGrace::start(),
            visible,
        };
        let kind = read_typable(runner, target).await?;
        (serial, replacement) = focus_editable(&action, target, serial, Some(&kind), None).await?;
        if let Some(token) = &replacement {
            effective = scoped(token)?;
        }
        state = otp_box(runner, &effective).await?;
        if !state.focused {
            return Err(Refusal::InvalidTarget(FOCUS_MISSED_DETAIL));
        }
    }
    visible.mark();
    if state.occupied {
        serial = clear_field(core, tab_id, serial).await?;
        if !otp_box(runner, &effective).await?.focused {
            return Err(Refusal::InvalidTarget(FOCUS_MISSED_DETAIL));
        }
    }
    let serial = send_chord(core, tab_id, serial, &chord).await?;
    Ok((serial, replacement))
}

async fn editor_focused<B: Backend>(
    runner: &Runner<'_, B>,
    target: &Target,
) -> Result<bool, Refusal> {
    match runner
        .run(
            target.frame,
            scripts::INPUT_EDITOR_FOCUSED,
            Value::Null,
            Some(target),
        )
        .await
    {
        Ok(value) => Ok(value == Value::Bool(true)),
        Err(ran) => Err(element_failure(runner, ran, Some(target), INPUT_FAILURE).await),
    }
}

async fn fill_editor<B: Backend>(
    action: &Action<'_, B>,
    serial: OwnedMutexGuard<()>,
    target: &Target,
    text: String,
) -> Result<(), Refusal> {
    let runner = action.runner;
    let mut result = runner
        .run(
            target.frame,
            scripts::INPUT_REPLACE_EDITOR,
            Value::String(text),
            Some(target),
        )
        .await;
    if matches!(&result, Ok(Value::String(key)) if key == "backspace") {
        let _serial = send_chord(
            action.core,
            action.tab_id,
            serial,
            &Chord::new(Vec::new(), Key::BACKSPACE),
        )
        .await?;
        result = runner
            .run(
                target.frame,
                scripts::INPUT_EDITOR_CLEARED,
                Value::Null,
                Some(target),
            )
            .await;
    }
    match result {
        Ok(Value::Bool(true)) => Ok(()),
        Ok(_) => Err(Refusal::InvalidTarget(
            "the editor lost focus or refused the edit; run look again",
        )),
        Err(ran) => Err(element_failure(runner, ran, Some(target), INPUT_FAILURE).await),
    }
}

pub(crate) async fn fill<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::Fill,
    visible: VisibleInput,
) -> Result<Option<ElementTarget>, Refusal> {
    let target = scoped(&call.target)?;
    let serial = Arc::clone(&core.input).lock_owned().await;
    let runner = Runner::open(&core, &call.tab_id).await?;
    let action = Action {
        core: &core,
        tab_id: &call.tab_id,
        runner: &runner,
        grace: ReadyGrace::start(),
        visible: &visible,
    };
    let kind = read_typable(&runner, &target).await?;
    if SegmentedKind::named(&kind).is_some() {
        return key_segments(&action, &target, serial, &call.text, &kind).await;
    }
    let (serial, replacement) = if kind == "editor" && editor_focused(&runner, &target).await? {
        ready(
            &runner,
            &target,
            &["visible", "enabled", "editable"],
            None,
            action.grace,
        )
        .await?;
        (serial, None)
    } else {
        focus_editable(&action, &target, serial, Some(&kind), None).await?
    };
    let effective = replacement.as_ref().map(scoped).transpose()?;
    let editor = match (&effective, kind.as_str()) {
        (Some(field), "lines" | "editor") => read_typable(&runner, field).await? == "editor",
        _ => kind == "editor",
    };
    if editor {
        visible.mark();
        fill_editor(
            &action,
            serial,
            effective.as_ref().unwrap_or(&target),
            call.text,
        )
        .await?;
        return Ok(replacement);
    }
    let _serial = clear_field(&core, &call.tab_id, serial).await?;
    if !call.text.is_empty() {
        let page = core.page(&call.tab_id)?;
        core.backend.insert_text(page, &call.text).await?;
    }
    Ok(replacement)
}

pub(crate) async fn type_text<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::TypeText,
    visible: VisibleInput,
) -> Result<Option<ElementTarget>, Refusal> {
    let target = scoped(&call.target)?;
    let serial = Arc::clone(&core.input).lock_owned().await;
    let runner = Runner::open(&core, &call.tab_id).await?;
    let action = Action {
        core: &core,
        tab_id: &call.tab_id,
        runner: &runner,
        grace: ReadyGrace::start(),
        visible: &visible,
    };
    let kind = read_typable(&runner, &target).await?;
    if SegmentedKind::named(&kind).is_some() {
        return key_segments(&action, &target, serial, &call.text, &kind).await;
    }
    let (serial, replacement) = focus_editable(&action, &target, serial, Some(&kind), None).await?;
    let serial = send_chord(&core, &call.tab_id, serial, &Editing::current().to_end()).await?;
    if !call.text.is_empty() {
        let _serial = send_typed(&core, &call.tab_id, serial, &call.text).await?;
    }
    Ok(replacement)
}

pub(crate) async fn press<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::Press,
    visible: VisibleInput,
) -> Result<(), Refusal> {
    let chord = Editing::current()
        .page_chord(&call.key)
        .map_err(|error| Refusal::InvalidTargetDetail(error.to_string()))?;
    let serial = Arc::clone(&core.input).lock_owned().await;
    let Some(token) = &call.target else {
        core.page(&call.tab_id)?;
        visible.mark();
        let _serial = send_chord(&core, &call.tab_id, serial, &chord).await?;
        return Ok(());
    };
    let target = scoped(token)?;
    let runner = Runner::open(&core, &call.tab_id).await?;
    let grace = ReadyGrace::start();
    ready(&runner, &target, ENABLED_STATES, None, grace).await?;
    let control = match runner
        .run(
            target.frame,
            scripts::INPUT_CONTROL,
            Value::Null,
            Some(&target),
        )
        .await
    {
        Ok(value) => value,
        Err(ran) => return Err(element_failure(&runner, ran, Some(&target), INPUT_FAILURE).await),
    };
    if control.get("focused") == Some(&Value::Bool(true))
        && control.get("documentFocused") == Some(&Value::Bool(true))
    {
        visible.mark();
        let _serial = send_chord(&core, &call.tab_id, serial, &chord).await?;
        return Ok(());
    }
    let editable = runner
        .run(
            target.frame,
            scripts::INPUT_ACTIONABLE,
            json!({ "states": ["editable"] }),
            Some(&target),
        )
        .await
        .ok()
        .is_some_and(|value| value.get("ready") == Some(&Value::Bool(true)));
    if editable {
        let action = Action {
            core: &core,
            tab_id: &call.tab_id,
            runner: &runner,
            grace,
            visible: &visible,
        };
        let (serial, _) = focus_editable(&action, &target, serial, None, None).await?;
        let _serial = send_chord(&core, &call.tab_id, serial, &chord).await?;
        return Ok(());
    }
    take_focus(&runner, &target, FocusReach::ControlOrEnclosing, &visible).await?;
    let _serial = send_chord(&core, &call.tab_id, serial, &chord).await?;
    Ok(())
}

pub(crate) async fn select<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::Select,
    visible: VisibleInput,
) -> Result<(), Refusal> {
    let target = scoped(&call.target)?;
    let serial = Arc::clone(&core.input).lock_owned().await;
    let runner = Runner::open(&core, &call.tab_id).await?;
    let grace = ReadyGrace::start();
    let option = match runner
        .run(
            target.frame,
            scripts::INPUT_OPTION,
            json!({ "value": call.value }),
            Some(&target),
        )
        .await
    {
        Ok(value) => value,
        Err(ran) => return Err(element_failure(&runner, ran, Some(&target), INPUT_FAILURE).await),
    };
    if option.get("select") != Some(&Value::Bool(true)) {
        return Err(Refusal::InvalidTarget(INVALID_SELECT_DETAIL));
    }
    let index = option
        .get("index")
        .and_then(Value::as_i64)
        .filter(|index| *index >= 0)
        .ok_or(Refusal::InvalidTarget(MISSING_OPTION_DETAIL))?;
    ready(&runner, &target, ENABLED_STATES, None, grace).await?;
    if option.get("listbox") == Some(&Value::Bool(true)) {
        reveal(&runner, &target).await?;
        let refreshed = match runner
            .run(
                target.frame,
                scripts::INPUT_OPTION,
                json!({ "value": call.value }),
                Some(&target),
            )
            .await
        {
            Ok(value) => value,
            Err(ran) => {
                return Err(element_failure(&runner, ran, Some(&target), INPUT_FAILURE).await);
            }
        };
        let offset = frame_offset(&runner, target.frame).await?;
        let rect = refreshed
            .get("box")
            .and_then(Rect::from_value)
            .ok_or(Refusal::InvalidTarget(MISSING_OPTION_DETAIL))?
            .shifted(offset);
        visible.mark();
        let _serial =
            press_target_at(&core, &call.tab_id, &runner, None, serial, rect.center()).await?;
        return Ok(());
    }
    if option.get("selectedIndex").and_then(Value::as_i64) == Some(index) {
        return Ok(());
    }
    reveal(&runner, &target).await?;
    visible.mark();
    let applied = match runner
        .run(
            target.frame,
            scripts::INPUT_SELECT_OPTION,
            json!({ "value": call.value }),
            Some(&target),
        )
        .await
    {
        Ok(value) => value == Value::Bool(true),
        Err(ran) => return Err(element_failure(&runner, ran, Some(&target), INPUT_FAILURE).await),
    };
    if !applied {
        return Err(Refusal::InvalidTarget(MISSING_OPTION_DETAIL));
    }
    option_kept(&runner, &target, &call.value).await
}

async fn option_kept<B: Backend>(
    runner: &Runner<'_, B>,
    target: &Target,
    value: &str,
) -> Result<(), Refusal> {
    let applied = Instant::now();
    loop {
        let option = match runner
            .run(
                target.frame,
                scripts::INPUT_OPTION,
                json!({ "value": value }),
                Some(target),
            )
            .await
        {
            Ok(option) => option,
            Err(ran) => {
                let refusal = element_failure(runner, ran, Some(target), INPUT_FAILURE).await;
                return if refusal == Refusal::Detached {
                    Ok(())
                } else {
                    Err(refusal)
                };
            }
        };
        let place = |name: &str| option.get(name).and_then(Value::as_i64);
        if place("index").is_some_and(|index| index >= 0)
            && place("index") == place("selectedIndex")
        {
            return Ok(());
        }
        if applied.elapsed() >= CHOICE_COMMIT {
            return Err(Refusal::InvalidTarget(RESET_CHOICE_DETAIL));
        }
        sleep(READY_POLL).await;
    }
}

struct WheelSpot {
    point: (f64, f64),
    still: bool,
}

impl WheelSpot {
    fn from_value(value: &Value, offset: (f64, f64)) -> Option<Self> {
        let object = value.as_object()?;
        let point = match object.get("point")?.as_array()?.as_slice() {
            [x, y] => (number(x)? + offset.0, number(y)? + offset.1),
            _ => return None,
        };
        Some(Self {
            point,
            still: object.get("still") == Some(&Value::Bool(true)),
        })
    }
}

fn parse_scroll_state(value: &Value) -> Option<(f64, f64, f64)> {
    match value.as_array()?.as_slice() {
        [position, limit, size] => Some((number(position)?, number(limit)?, number(size)?)),
        _ => None,
    }
}

async fn read_scroll_state<B: Backend>(
    runner: &Runner<'_, B>,
    frame: u32,
    token: Option<i64>,
    horizontal: bool,
) -> Result<(f64, f64, f64), Refusal> {
    let (source, arg) = match token {
        Some(token) => (
            scripts::INPUT_SCROLLER_STATE,
            json!({ "token": token, "horizontal": horizontal }),
        ),
        None => (
            scripts::INPUT_PAGE_SCROLL_STATE,
            json!({ "horizontal": horizontal }),
        ),
    };
    let raw = match runner.run(frame, source, arg, None).await {
        Ok(value) => value,
        Err(ran) => return Err(element_failure(runner, ran, None, INPUT_FAILURE).await),
    };
    parse_scroll_state(&raw).ok_or(Refusal::Detached)
}

async fn settled_scroll<B: Backend>(
    runner: &Runner<'_, B>,
    frame: u32,
    token: Option<i64>,
    horizontal: bool,
    origin: f64,
    patient: bool,
) -> Result<(f64, f64, f64), Refusal> {
    let begun = Instant::now();
    let mut changed = begun;
    let mut state = read_scroll_state(runner, frame, token, horizontal).await?;
    loop {
        let now = Instant::now();
        let moved = (state.0 - origin).abs() >= SCROLL_TOLERANCE_PX;
        let quiet = now.saturating_duration_since(changed) >= SCROLL_QUIET;
        if now.saturating_duration_since(begun) >= SCROLL_SETTLE_MAX
            || (quiet
                && (moved || !patient || now.saturating_duration_since(begun) >= SCROLL_PATIENCE))
        {
            return Ok(state);
        }
        sleep(SCROLL_POLL).await;
        let current = read_scroll_state(runner, frame, token, horizontal).await?;
        if (current.0 - state.0).abs() >= 0.1 || (current.1 - state.1).abs() >= 0.1 {
            changed = Instant::now();
        }
        state = current;
    }
}

fn wheel_burst(
    point: (f64, f64),
    horizontal: bool,
    sign: i64,
    distance: i64,
    view_size: f64,
) -> Vec<MouseEvent> {
    let cap = (view_size * SCROLL_STEP_VIEW_SHARE).max(1.0);
    let step_size = cap.min(SCROLL_STEP_PX.max(distance as f64 / SCROLL_EVENTS_PER_BURST as f64));
    let mut events = Vec::new();
    let mut sent = 0i64;
    while sent < distance {
        let remaining = (distance - sent) as f64;
        let step = (remaining.min(step_size).round_ties_even() as i64).max(1);
        let delta = (sign * step) as f64;
        events.push(MouseEvent::Wheel {
            x: point.0,
            y: point.1,
            delta_x: if horizontal { delta } else { 0.0 },
            delta_y: if horizontal { 0.0 } else { delta },
            modifiers: 0,
        });
        sent += step;
    }
    events
}

struct WheelRequest {
    frame: u32,
    token: Option<i64>,
    spot: WheelSpot,
    horizontal: bool,
    sign: i64,
    pixels: i64,
}

async fn wheel_scroll<B: Backend>(
    core: &Shared<B>,
    tab_id: &TabId,
    runner: &Runner<'_, B>,
    request: WheelRequest,
) -> Result<Scroll, Refusal> {
    let WheelRequest {
        frame,
        token,
        spot,
        horizontal,
        sign,
        pixels,
    } = request;
    if !spot.still {
        let from = pointer_start(core, tab_id, spot.point);
        send_mouse(core, tab_id, glide_moves(from, spot.point, 0)).await?;
    }
    let deadline = Instant::now() + SCROLL_BUDGET;
    let (mut position, mut limit, mut size) =
        read_scroll_state(runner, frame, token, horizontal).await?;
    let start = position;
    let mut sent = 0i64;
    let mut rechecked = false;
    while Instant::now() < deadline {
        let remaining = pixels as f64 - (sign as f64) * (position - start);
        if remaining < SCROLL_TOLERANCE_PX {
            break;
        }
        let room = if sign > 0 { limit - position } else { position };
        let distance = ((pixels - sent) as f64).min(room).floor() as i64;
        if distance < 1 {
            if sent >= pixels && !rechecked {
                rechecked = true;
                (position, limit, size) =
                    settled_scroll(runner, frame, token, horizontal, position, true).await?;
                continue;
            }
            if sent > 0 || token.is_some() {
                break;
            }
            let probe = (remaining.floor() as i64).min(SCROLL_STEP_PX as i64);
            if probe < 1 {
                break;
            }
            send_mouse(
                core,
                tab_id,
                wheel_burst(spot.point, horizontal, sign, probe, size),
            )
            .await?;
            sent += probe;
            let before = position;
            (position, limit, size) =
                settled_scroll(runner, frame, token, horizontal, before, room >= 1.0).await?;
            if (position - before).abs() < SCROLL_TOLERANCE_PX {
                break;
            }
            continue;
        }
        send_mouse(
            core,
            tab_id,
            wheel_burst(spot.point, horizontal, sign, distance, size),
        )
        .await?;
        sent += distance;
        let before = position;
        (position, limit, size) =
            settled_scroll(runner, frame, token, horizontal, before, room >= 1.0).await?;
        if (position - before).abs() < SCROLL_TOLERANCE_PX {
            break;
        }
    }
    let moved = (((sign as f64) * (position - start)).round_ties_even() as i64).max(0);
    if moved as f64 >= pixels as f64 - SCROLL_TOLERANCE_PX {
        return Ok(Scroll { moved, stop: None });
    }
    let at_edge = if sign > 0 {
        limit - position < SCROLL_TOLERANCE_PX
    } else {
        position < SCROLL_TOLERANCE_PX
    };
    Ok(Scroll {
        moved,
        stop: Some(if at_edge {
            ScrollStop::Edge
        } else {
            ScrollStop::Stalled
        }),
    })
}

pub(crate) async fn scroll<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::Scroll,
    visible: VisibleInput,
) -> Result<Option<Scroll>, Refusal> {
    let horizontal = matches!(
        call.direction,
        ScrollDirection::Left | ScrollDirection::Right
    );
    let sign = match call.direction {
        ScrollDirection::Down | ScrollDirection::Right => 1,
        ScrollDirection::Up | ScrollDirection::Left => -1,
    };
    let _serial = core.input.lock().await;
    let runner = Runner::open(&core, &call.tab_id).await?;
    let pointer = core
        .tabs()
        .get(&call.tab_id)?
        .pointer
        .map(|(x, y)| json!([x, y]));
    let aim = json!([0.5, 0.5, 0.5]);
    let Some(token) = &call.target else {
        let raw = match runner
            .run(
                TOP_FRAME,
                scripts::INPUT_PAGE_SCROLL_POINT,
                json!({
                    "horizontal": horizontal,
                    "sign": sign,
                    "distance": call.pixels,
                    "pointer": pointer,
                    "aim": aim,
                }),
                None,
            )
            .await
        {
            Ok(value) => value,
            Err(ran) => return Err(element_failure(&runner, ran, None, INPUT_FAILURE).await),
        };
        let Some(spot) = WheelSpot::from_value(&raw, (0.0, 0.0)) else {
            return Err(Refusal::Page(NO_PAGE_SCROLL_POINT));
        };
        visible.mark();
        let scrolled = wheel_scroll(
            &core,
            &call.tab_id,
            &runner,
            WheelRequest {
                frame: TOP_FRAME,
                token: None,
                spot,
                horizontal,
                sign,
                pixels: call.pixels,
            },
        )
        .await?;
        return Ok(Some(scrolled));
    };
    let target = scoped(token)?;
    ready(&runner, &target, HOVER_STATES, None, ReadyGrace::start()).await?;
    let offset = frame_offset(&runner, target.frame).await?;
    let local_pointer = core
        .tabs()
        .get(&call.tab_id)?
        .pointer
        .map(|(x, y)| json!([x - offset.0, y - offset.1]));
    let route_arg = json!({
        "horizontal": horizontal,
        "sign": sign,
        "distance": call.pixels,
        "pointer": local_pointer,
        "aim": aim,
    });
    let mut route = match runner
        .run(
            target.frame,
            scripts::INPUT_SCROLL_ROUTE,
            route_arg.clone(),
            Some(&target),
        )
        .await
    {
        Ok(value) => value,
        Err(ran) => return Err(element_failure(&runner, ran, Some(&target), INPUT_FAILURE).await),
    };
    if let Some(scroller_token) = route.get("token").and_then(Value::as_i64)
        && route.get("wheel").is_none_or(Value::is_null)
    {
        drop(
            runner
                .run(
                    target.frame,
                    scripts::INPUT_FORGET_SCROLLER,
                    json!({ "token": scroller_token }),
                    None,
                )
                .await,
        );
        reveal(&runner, &target).await?;
        route = match runner
            .run(
                target.frame,
                scripts::INPUT_SCROLL_ROUTE,
                route_arg,
                Some(&target),
            )
            .await
        {
            Ok(value) => value,
            Err(ran) => {
                return Err(element_failure(&runner, ran, Some(&target), INPUT_FAILURE).await);
            }
        };
    }
    if route.is_null() {
        return Ok(Some(Scroll {
            moved: 0,
            stop: Some(ScrollStop::Unscrollable),
        }));
    }
    let Some(scroller_token) = route.get("token").and_then(Value::as_i64) else {
        return Err(Refusal::Detached);
    };
    let offset = frame_offset(&runner, target.frame).await?;
    let outcome = match route
        .get("wheel")
        .and_then(|wheel| WheelSpot::from_value(wheel, offset))
    {
        None => Err(Refusal::InvalidTarget(UNROUTED_SCROLL_DETAIL)),
        Some(spot) => {
            visible.mark();
            wheel_scroll(
                &core,
                &call.tab_id,
                &runner,
                WheelRequest {
                    frame: target.frame,
                    token: Some(scroller_token),
                    spot,
                    horizontal,
                    sign,
                    pixels: call.pixels,
                },
            )
            .await
            .map(Some)
        }
    };
    drop(
        runner
            .run(
                target.frame,
                scripts::INPUT_FORGET_SCROLLER,
                json!({ "token": scroller_token }),
                None,
            )
            .await,
    );
    outcome
}
