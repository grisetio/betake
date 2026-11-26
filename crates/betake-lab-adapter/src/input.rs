use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use betake_adapter_protocol::types::{Point, Scroll, ScrollDirection, ScrollStop};
use betake_adapter_protocol::{Bytes, ElementTarget, Event, FiniteF64, RequestId, TabId, ops};
use serde_json::{Value, json};
use tokio::time::{Instant, sleep};

use crate::backend::{Backend, MouseButton, MouseEvent};
use crate::keys::{
    Chord, Editing, Key, Segment, SegmentFacts, SegmentedKind, chord_events, segment_keys,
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
const TAB_LIMIT: usize = 24;
const CHOICE_AVOID_MARGIN_PX: f64 = 2.0;
const CHOICE_MIN_SIDE_PX: f64 = 2.0;

const POINTER_STATES: &[&str] = &["visible", "enabled", "stable"];
const HOVER_STATES: &[&str] = &["visible", "stable"];
const ENABLED_STATES: &[&str] = &["visible", "enabled"];
const EDITABLE_STATES: &[&str] = &["visible", "enabled", "editable", "stable"];

const INPUT_FAILURE: &str = "the page refused the input";
const FIXED_OUT_OF_VIEW_DETAIL: &str =
    "the ref is fixed outside the viewport, so no scroll can bring it into view";
const COVERED_REF_DETAIL: &str = "the ref is covered by another element";
const UNREADY_GUIDANCE: &str =
    "it may still become ready: wait for the page to change, then try again";
const INVALID_CHECK_DETAIL: &str = "check and uncheck require a checkbox or radio button";
const INVALID_SELECT_DETAIL: &str = "select requires a native <select> element";
const UNCHANGED_CHOICE_DETAIL: &str = "the choice did not change";
const MISSING_OPTION_DETAIL: &str = "the select has no enabled option with this value or label";
const UNROUTED_SCROLL_DETAIL: &str = "the wheel reaches no visible point of the ref's scroll area";
const NO_PAGE_SCROLL_POINT: &str = "page has no visible point routed to the document scroller";
const UNREACHABLE_DETAIL: &str = "the element cannot be reached by keyboard; click it first";
const UNTYPABLE_TARGET_DETAIL: &str =
    "type and fill need a text field, text area, editable element, or date or time input";
const FOCUS_LEFT_PAGE_DETAIL: &str = "Tab moved focus out of the page before reaching the element";
const FOCUS_MISSED_DETAIL: &str = "the click did not focus the field, so no keys were sent; run look again and click the field itself";
const FOCUS_KEPT_DETAIL: &str = "the click left focus on a field that already had it, so no keys were sent; run look again and act on the focused field";
const POINT_OUTSIDE_DETAIL: &str = "the point is outside the ref";
const OUTSIDE_VIEW_DETAIL: &str = "the click point is outside the viewport even with the ref scrolled into view; choose a point in the part of the ref that fits on screen";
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

fn target_from_wire(value: &Value, frame: u32) -> Option<Target> {
    let object = value.as_object()?;
    if object.len() != 2 {
        return None;
    }
    let handle = object.get("$element")?.as_str()?;
    let document = object.get("$document")?.as_str()?;
    Target::new(frame, document, handle)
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

fn set_held<B: Backend>(core: &Shared<B>, tab_id: &TabId, point: Option<Point>) {
    if let Ok(state) = core.tabs().get_mut(tab_id) {
        state.held = point.clone();
    }
    core.mirror.emit(Event::PointerHeld {
        tab_id: tab_id.clone(),
        point,
    });
}

async fn send_chord<B: Backend>(
    core: &Shared<B>,
    tab_id: &TabId,
    chord: &Chord,
) -> Result<(), Refusal> {
    let page = core.page(tab_id)?;
    let editing = Editing::current();
    for event in chord_events(chord, editing) {
        core.backend.dispatch_key(page, event).await?;
    }
    Ok(())
}

async fn send_typed<B: Backend>(
    core: &Shared<B>,
    tab_id: &TabId,
    text: &str,
) -> Result<(), Refusal> {
    let page = core.page(tab_id)?;
    let editing = Editing::current();
    let mut non_ascii = String::new();
    for ch in text.chars() {
        if let Some(key) = Key::printable(ch) {
            if !non_ascii.is_empty() {
                core.backend.insert_text(page, &non_ascii).await?;
                non_ascii.clear();
            }
            let chord = if key.needs_shift() {
                Chord::new(vec![Key::SHIFT], key)
            } else {
                Chord::new(Vec::new(), key)
            };
            for event in chord_events(&chord, editing) {
                core.backend.dispatch_key(page, event).await?;
            }
        } else {
            non_ascii.push(ch);
        }
    }
    if !non_ascii.is_empty() {
        core.backend.insert_text(page, &non_ascii).await?;
    }
    Ok(())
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

async fn covering<B: Backend>(
    runner: &Runner<'_, B>,
    target: &Target,
    top_point: (f64, f64),
) -> Result<Option<String>, Refusal> {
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
    if let Some(blocker) = hit.as_str() {
        return Ok(Some(blocker.to_owned()));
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
                json!({ "point": [rel_point.0, rel_point.1], "frame": rel_frame }),
                None,
            )
            .await
        {
            Ok(value) => value,
            Err(ran) => return Err(element_failure(runner, ran, Some(target), INPUT_FAILURE).await),
        };
        if let Some(blocker) = parent_hit.as_str() {
            return Ok(Some(blocker.to_owned()));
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
) -> Result<(Rect, ViewportInfo, Option<(f64, f64)>), Refusal> {
    let started = Instant::now();
    let mut last_reason: Option<String> = None;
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
            match covering(runner, target, spot).await? {
                None => return Ok((rect, view, Some(spot))),
                Some(blocker) => {
                    last_reason = Some(format!("{COVERED_REF_DETAIL}: {blocker}"));
                }
            }
        } else if let Some(state) = reply.get("state").and_then(Value::as_str)
            && let Some(detail) = unready_detail(state)
        {
            last_reason = Some(detail.to_owned());
        }
        if started.elapsed() >= TARGET_READY_GRACE {
            return Err(match last_reason {
                Some(reason) => unready_refusal(&reason),
                None => Refusal::InvalidTarget("the ref is not ready"),
            });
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
) -> Result<(Rect, ViewportInfo, (f64, f64)), Refusal> {
    let (rect, _view, spot) = if let Some(point) = point {
        let (rect, _, _) = ready(runner, target, &["visible"], None).await?;
        let px = point.x.get();
        let py = point.y.get();
        if !(0.0 <= px && px <= rect.width && 0.0 <= py && py <= rect.height) {
            return Err(Refusal::InvalidTarget(POINT_OUTSIDE_DETAIL));
        }
        reveal(runner, target).await?;
        let (rect, view, _) = ready(runner, target, &["visible"], None).await?;
        (rect, view, (rect.x + px, rect.y + py))
    } else {
        ready(runner, target, states, None).await?;
        reveal(runner, target).await?;
        let default_aim = |rect: Rect| rect.center();
        let aim_fn: &(dyn Fn(Rect) -> (f64, f64) + Sync) = aim.unwrap_or(&default_aim);
        let (rect, view, aimed) = ready(runner, target, states, Some(aim_fn)).await?;
        let spot = aimed.unwrap_or_else(|| rect.center());
        (rect, view, spot)
    };
    let top = read_viewport(runner, TOP_FRAME).await?;
    if !top.contains(spot) {
        return Err(Refusal::InvalidTarget(OUTSIDE_VIEW_DETAIL));
    }
    Ok((rect, top, spot))
}

async fn press_at<B: Backend>(
    core: &Shared<B>,
    tab_id: &TabId,
    spot: (f64, f64),
) -> Result<(), Refusal> {
    let start = pointer_start(core, tab_id, spot);
    let mut events = glide_moves(start, spot, 0);
    events.push(MouseEvent::Press {
        x: spot.0,
        y: spot.1,
        button: MouseButton::Left,
        buttons: 1,
        click_count: 1,
        modifiers: 0,
    });
    events.push(MouseEvent::Release {
        x: spot.0,
        y: spot.1,
        button: MouseButton::Left,
        buttons: 0,
        click_count: 1,
        modifiers: 0,
    });
    send_mouse(core, tab_id, events).await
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
    core: &Shared<B>,
    tab_id: &TabId,
    runner: &Runner<'_, B>,
    target: &Target,
    visible: &VisibleInput,
) -> Result<bool, Refusal> {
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
        return Ok(false);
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
        if covering(runner, target, spot).await?.is_some() {
            continue;
        }
        visible.mark();
        press_at(core, tab_id, spot).await?;
        return Ok(true);
    }
    if !items.is_empty() && crowded == items.len() {
        return Err(Refusal::InvalidTarget(CROWDED_LABEL_DETAIL));
    }
    Ok(false)
}

async fn focus_by_keyboard<B: Backend>(
    core: &Shared<B>,
    tab_id: &TabId,
    runner: &Runner<'_, B>,
    target: &Target,
    visible: &VisibleInput,
) -> Result<(), Refusal> {
    let distance = match runner
        .run(
            target.frame,
            scripts::INPUT_TAB_DISTANCE,
            Value::Null,
            Some(target),
        )
        .await
    {
        Ok(value) => value.as_i64(),
        Err(ran) => return Err(element_failure(runner, ran, Some(target), INPUT_FAILURE).await),
    };
    if distance == Some(0) {
        return Ok(());
    }
    let Some(distance) = distance.filter(|distance| distance.unsigned_abs() <= TAB_LIMIT as u64)
    else {
        return Err(Refusal::InvalidTarget(UNREACHABLE_DETAIL));
    };
    let mut forward = distance > 0;
    let mut turned = false;
    visible.mark();
    for _ in 0..TAB_LIMIT {
        let chord = if forward {
            Chord::new(Vec::new(), Key::TAB)
        } else {
            Chord::new(vec![Key::SHIFT], Key::TAB)
        };
        send_chord(core, tab_id, &chord).await?;
        let reached = match runner
            .run(
                target.frame,
                scripts::INPUT_TAB_DISTANCE,
                Value::Null,
                Some(target),
            )
            .await
        {
            Ok(value) => value.as_i64(),
            Err(ran) => return Err(element_failure(runner, ran, Some(target), INPUT_FAILURE).await),
        };
        if reached == Some(0) {
            return Ok(());
        }
        let focused = match runner
            .run(TOP_FRAME, scripts::INPUT_FOCUSED, Value::Null, None)
            .await
        {
            Ok(value) => value == Value::Bool(true),
            Err(ran) => return Err(element_failure(runner, ran, None, INPUT_FAILURE).await),
        };
        if !focused {
            return Err(Refusal::InvalidTarget(FOCUS_LEFT_PAGE_DETAIL));
        }
        if let Some(reached) = reached
            && (reached > 0) != forward
        {
            if turned {
                return Err(Refusal::InvalidTarget(UNREACHABLE_DETAIL));
            }
            turned = true;
            forward = !forward;
        }
    }
    Err(Refusal::InvalidTarget(UNREACHABLE_DETAIL))
}

async fn press_hidden_choice<B: Backend>(
    core: &Shared<B>,
    tab_id: &TabId,
    runner: &Runner<'_, B>,
    target: &Target,
    visible: &VisibleInput,
) -> Result<(), Refusal> {
    ready(runner, target, &["enabled"], None).await?;
    focus_by_keyboard(core, tab_id, runner, target, visible).await?;
    let steps = match runner
        .run(
            target.frame,
            scripts::INPUT_RADIO_STEPS,
            Value::Null,
            Some(target),
        )
        .await
    {
        Ok(value) => value.as_i64(),
        Err(ran) => return Err(element_failure(runner, ran, Some(target), INPUT_FAILURE).await),
    };
    let Some(steps) = steps.filter(|steps| steps.unsigned_abs() <= TAB_LIMIT as u64) else {
        return Err(Refusal::InvalidTarget(UNREACHABLE_DETAIL));
    };
    visible.mark();
    if steps == 0 {
        send_chord(core, tab_id, &Chord::new(Vec::new(), Key::SPACE)).await?;
    } else {
        let key = if steps > 0 {
            Key::ARROW_DOWN
        } else {
            Key::ARROW_UP
        };
        for _ in 0..steps.unsigned_abs() {
            send_chord(core, tab_id, &Chord::new(Vec::new(), key)).await?;
        }
    }
    Ok(())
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
    let _serial = core.input.lock().await;
    let runner = Runner::open(&core, &call.tab_id).await?;
    if call.point.is_none() {
        let choice = read_choice(&runner, &target).await?;
        let hidden = choice.get("hidden").is_some_and(|value| !value.is_null());
        let labelled = choice.get("labelled") == Some(&Value::Bool(true));
        if hidden && !labelled {
            if !press_choice_point(&core, &call.tab_id, &runner, &target, &visible).await? {
                press_hidden_choice(&core, &call.tab_id, &runner, &target, &visible).await?;
            }
            return Ok(());
        }
    }
    let (_, _, spot) =
        pointer_target(&runner, &target, POINTER_STATES, call.point.as_ref(), None).await?;
    visible.mark();
    press_at(&core, &call.tab_id, spot).await
}

pub(crate) async fn click_at<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::ClickAt,
    visible: VisibleInput,
) -> Result<Option<Bytes>, Refusal> {
    let _serial = core.input.lock().await;
    let runner = Runner::open(&core, &call.tab_id).await?;
    require_look_view(&runner, &call.scroll, &[&call.point]).await?;
    let spot = (call.point.x.get(), call.point.y.get());
    let start = pointer_start(&core, &call.tab_id, spot);
    if let Some(watch) = &call.watch {
        visible.mark();
        send_mouse(&core, &call.tab_id, glide_moves(start, spot, 0)).await?;
        let before = view::capture_pixels_box(&core, &call.tab_id, watch).await?;
        send_mouse(
            &core,
            &call.tab_id,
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
        .await?;
        return Ok(before);
    }
    visible.mark();
    press_at(&core, &call.tab_id, spot).await?;
    Ok(None)
}

pub(crate) async fn hover<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::Hover,
    visible: VisibleInput,
) -> Result<(), Refusal> {
    let target = scoped(&call.target)?;
    let _serial = core.input.lock().await;
    let runner = Runner::open(&core, &call.tab_id).await?;
    let (_, _, spot) = pointer_target(&runner, &target, HOVER_STATES, None, None).await?;
    let start = pointer_start(&core, &call.tab_id, spot);
    visible.mark();
    send_mouse(&core, &call.tab_id, glide_moves(start, spot, 0)).await
}

async fn perform_drag<B: Backend>(
    core: &Shared<B>,
    tab_id: &TabId,
    start: (f64, f64),
    end: (f64, f64),
    already_held: bool,
    hold: bool,
) -> Result<(), Refusal> {
    if !already_held {
        let from = pointer_start(core, tab_id, start);
        let mut approach = glide_moves(from, start, 0);
        approach.push(MouseEvent::Press {
            x: start.0,
            y: start.1,
            button: MouseButton::Left,
            buttons: 1,
            click_count: 1,
            modifiers: 0,
        });
        send_mouse(core, tab_id, approach).await?;
        sleep(DRAG_HOLD_PAUSE).await;
    }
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
    if let Err(error) = send_mouse(core, tab_id, moves).await {
        let _ = send_mouse(
            core,
            tab_id,
            vec![MouseEvent::Release {
                x: end.0,
                y: end.1,
                button: MouseButton::Left,
                buttons: 0,
                click_count: 1,
                modifiers: 0,
            }],
        )
        .await;
        set_held(core, tab_id, None);
        return Err(error);
    }
    if hold {
        set_held(core, tab_id, Some(make_point(end.0, end.1)?));
        return Ok(());
    }
    sleep(DRAG_DROP_PAUSE).await;
    send_mouse(
        core,
        tab_id,
        vec![MouseEvent::Release {
            x: end.0,
            y: end.1,
            button: MouseButton::Left,
            buttons: 0,
            click_count: 1,
            modifiers: 0,
        }],
    )
    .await?;
    if already_held {
        set_held(core, tab_id, None);
    }
    Ok(())
}

pub(crate) async fn drag_at<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::DragAt,
    visible: VisibleInput,
) -> Result<(), Refusal> {
    let _serial = core.input.lock().await;
    let runner = Runner::open(&core, &call.tab_id).await?;
    require_look_view(&runner, &call.scroll, &[&call.start, &call.end]).await?;
    visible.mark();
    perform_drag(
        &core,
        &call.tab_id,
        (call.start.x.get(), call.start.y.get()),
        (call.end.x.get(), call.end.y.get()),
        false,
        call.hold,
    )
    .await
}

pub(crate) async fn drag_held<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::DragHeld,
    visible: VisibleInput,
) -> Result<(), Refusal> {
    let _serial = core.input.lock().await;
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
    perform_drag(
        &core,
        &call.tab_id,
        (held.x.get(), held.y.get()),
        end,
        true,
        call.hold,
    )
    .await
}

pub(crate) async fn release_drag<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::ReleaseDrag,
    visible: VisibleInput,
) -> Result<Option<Bytes>, Refusal> {
    let _serial = core.input.lock().await;
    let held = core
        .tabs()
        .get(&call.tab_id)?
        .held
        .clone()
        .ok_or(Refusal::InvalidTarget(NOTHING_HELD_DETAIL))?;
    visible.mark();
    let before = match &call.watch {
        Some(watch) => view::capture_pixels_box(&core, &call.tab_id, watch).await?,
        None => None,
    };
    send_mouse(
        &core,
        &call.tab_id,
        vec![MouseEvent::Release {
            x: held.x.get(),
            y: held.y.get(),
            button: MouseButton::Left,
            buttons: 0,
            click_count: 1,
            modifiers: 0,
        }],
    )
    .await?;
    set_held(&core, &call.tab_id, None);
    Ok(before)
}

async fn drag_ends<B: Backend>(
    runner: &Runner<'_, B>,
    source: &Target,
    source_point: Option<&Point>,
    destination: Option<&Target>,
    destination_point: Option<&Point>,
    offset: Option<&Point>,
) -> Result<((f64, f64), (f64, f64), ViewportInfo), Refusal> {
    let (source_rect, _, _) = ready(runner, source, ENABLED_STATES, None).await?;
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
            let (drop_rect, _, _) = ready(runner, drop, &["visible"], None).await?;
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
    let _serial = core.input.lock().await;
    let runner = Runner::open(&core, &call.tab_id).await?;
    let (mut start, mut end, top) = drag_ends(
        &runner,
        &source,
        call.source_point.as_ref(),
        destination.as_ref(),
        call.destination_point.as_ref(),
        call.offset.as_ref(),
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
    perform_drag(&core, &call.tab_id, start, end, false, call.hold).await
}

async fn choose<B: Backend>(
    core: Arc<Shared<B>>,
    tab_id: TabId,
    target: ElementTarget,
    desired: bool,
    visible: VisibleInput,
) -> Result<(), Refusal> {
    let target = scoped(&target)?;
    let _serial = core.input.lock().await;
    let runner = Runner::open(&core, &tab_id).await?;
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
    if hidden.is_none() {
        let (_, _, spot) = pointer_target(&runner, &target, POINTER_STATES, None, None).await?;
        visible.mark();
        press_at(&core, &tab_id, spot).await?;
    } else if !press_choice_point(&core, &tab_id, &runner, &target, &visible).await? {
        press_hidden_choice(&core, &tab_id, &runner, &target, &visible).await?;
    }
    let after = read_choice(&runner, &target).await?;
    if after.get("checked") != Some(&Value::Bool(desired)) {
        return Err(Refusal::InvalidTarget(UNCHANGED_CHOICE_DETAIL));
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

async fn focus_editable<B: Backend>(
    core: &Shared<B>,
    tab_id: &TabId,
    runner: &Runner<'_, B>,
    target: &Target,
    kind: Option<&str>,
    aim: Option<&(dyn Fn(Rect) -> (f64, f64) + Sync)>,
    visible: &VisibleInput,
) -> Result<Option<ElementTarget>, Refusal> {
    let (_, _, spot) = pointer_target(runner, target, EDITABLE_STATES, None, aim).await?;
    let focus_before = if kind.is_some() {
        runner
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
    visible.mark();
    press_at(core, tab_id, spot).await?;
    let offset = frame_offset(runner, target.frame).await?;
    let local_point = [spot.0 - offset.0, spot.1 - offset.1];
    let stand_in = kind.map(|kind| {
        json!({
            "kind": kind,
            "before": focus_before.unwrap_or(Value::Null),
        })
    });
    let focus = match runner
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
        Err(ran) => return Err(element_failure(runner, ran, Some(target), INPUT_FAILURE).await),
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
        return Ok(None);
    };
    let replacement = target_from_wire(replacement, target.frame)
        .and_then(|target| target.token())
        .ok_or(Refusal::InvalidTarget(FOCUS_MISSED_DETAIL))?;
    Ok(Some(replacement))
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
    core: &Shared<B>,
    tab_id: &TabId,
    runner: &Runner<'_, B>,
    target: &Target,
    text: &str,
    kind: &str,
    visible: &VisibleInput,
) -> Result<Option<ElementTarget>, Refusal> {
    let raw = match runner
        .run(
            target.frame,
            scripts::INPUT_SEGMENTS,
            Value::Null,
            Some(target),
        )
        .await
    {
        Ok(value) => value,
        Err(ran) => return Err(element_failure(runner, ran, Some(target), INPUT_FAILURE).await),
    };
    let (facts, insets, lead, rtl) =
        parse_segments(&raw).ok_or(Refusal::InvalidTarget(UNTYPABLE_TARGET_DETAIL))?;
    let keys = if text.is_empty() {
        None
    } else {
        let segments = facts
            .segments()
            .map_err(|error| Refusal::InvalidTargetDetail(error.to_string()))?;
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
    let replacement = focus_editable(
        core,
        tab_id,
        runner,
        target,
        Some(kind),
        Some(&aim),
        visible,
    )
    .await?;
    match keys {
        None => send_chord(core, tab_id, &Editing::current().clear_segments()).await?,
        Some(keys) => send_typed(core, tab_id, &keys).await?,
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

pub(crate) async fn fill<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::Fill,
    visible: VisibleInput,
) -> Result<Option<ElementTarget>, Refusal> {
    let target = scoped(&call.target)?;
    let _serial = core.input.lock().await;
    let runner = Runner::open(&core, &call.tab_id).await?;
    let kind = read_typable(&runner, &target).await?;
    if SegmentedKind::named(&kind).is_some() {
        return key_segments(
            &core,
            &call.tab_id,
            &runner,
            &target,
            &call.text,
            &kind,
            &visible,
        )
        .await;
    }
    let replacement = focus_editable(
        &core,
        &call.tab_id,
        &runner,
        &target,
        Some(&kind),
        None,
        &visible,
    )
    .await?;
    send_chord(&core, &call.tab_id, &Editing::current().select_all()).await?;
    send_chord(&core, &call.tab_id, &Chord::new(Vec::new(), Key::BACKSPACE)).await?;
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
    let _serial = core.input.lock().await;
    let runner = Runner::open(&core, &call.tab_id).await?;
    let kind = read_typable(&runner, &target).await?;
    if SegmentedKind::named(&kind).is_some() {
        return key_segments(
            &core,
            &call.tab_id,
            &runner,
            &target,
            &call.text,
            &kind,
            &visible,
        )
        .await;
    }
    let replacement = focus_editable(
        &core,
        &call.tab_id,
        &runner,
        &target,
        Some(&kind),
        None,
        &visible,
    )
    .await?;
    send_chord(&core, &call.tab_id, &Editing::current().to_end()).await?;
    if !call.text.is_empty() {
        send_typed(&core, &call.tab_id, &call.text).await?;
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
    let _serial = core.input.lock().await;
    let Some(token) = &call.target else {
        core.page(&call.tab_id)?;
        visible.mark();
        return send_chord(&core, &call.tab_id, &chord).await;
    };
    let target = scoped(token)?;
    let runner = Runner::open(&core, &call.tab_id).await?;
    ready(&runner, &target, ENABLED_STATES, None).await?;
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
        return send_chord(&core, &call.tab_id, &chord).await;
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
        focus_editable(&core, &call.tab_id, &runner, &target, None, None, &visible).await?;
        return send_chord(&core, &call.tab_id, &chord).await;
    }
    focus_by_keyboard(&core, &call.tab_id, &runner, &target, &visible).await?;
    visible.mark();
    send_chord(&core, &call.tab_id, &chord).await
}

pub(crate) async fn select<B: Backend>(
    core: Arc<Shared<B>>,
    call: ops::Select,
    visible: VisibleInput,
) -> Result<(), Refusal> {
    let target = scoped(&call.target)?;
    let _serial = core.input.lock().await;
    let runner = Runner::open(&core, &call.tab_id).await?;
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
    ready(&runner, &target, ENABLED_STATES, None).await?;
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
        return press_at(&core, &call.tab_id, rect.center()).await;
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
            json!({ "index": index }),
            Some(&target),
        )
        .await
    {
        Ok(value) => value == Value::Bool(true),
        Err(ran) => return Err(element_failure(&runner, ran, Some(&target), INPUT_FAILURE).await),
    };
    if !applied {
        return Err(Refusal::InvalidTarget(UNCHANGED_CHOICE_DETAIL));
    }
    Ok(())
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
    ready(&runner, &target, HOVER_STATES, None).await?;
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
