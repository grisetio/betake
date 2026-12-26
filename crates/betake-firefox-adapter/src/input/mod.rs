mod details;
mod keyboard;
mod pointer;
mod reply;
mod scroll;
#[cfg(test)]
mod tests;
mod upload;

use std::collections::{BTreeMap, BTreeSet};
use std::pin::pin;
use std::rc::Rc;
use std::time::Duration;

use betake_adapter_protocol::types::{Bounds, Point as ProtocolPoint};
use betake_adapter_protocol::{ElementTarget, Event, TabId};
use betake_firefox::keys::Editing;
use betake_firefox::launch::Platform;
use betake_firefox::page::{Page, Target};
use betake_firefox::plan::Field;
use betake_firefox::plan::{
    Draws, GraceFailure, Plan, Point, PressSpacing, RandomDraws, ReadyGrace, Rect, Step, View,
    admitted_ms, aim_inside, wheel_aim,
};
use betake_firefox::wire::command::{Command, FrameTarget, InputRun, Point as WirePoint};
use betake_firefox::wire::ids::{FrameId, TabHandle};
use betake_firefox::wire::json::{Finite, Json, Number, Object};
use betake_firefox::wire::obstacle;
use betake_page::{OUTSIDE_VIEW_DETAIL, Obstacle};
use betake_protocol::FiniteF64;
use tokio::sync::{Mutex, MutexGuard};

use self::details::{FIXED_OUT_OF_VIEW_DETAIL, UNREVEALABLE_DETAIL};
use self::reply::{content_value, python_text, rect, view, wheel_spot};
pub(crate) use self::reply::{number, whole};
use crate::adapter::{Adapter, admitted};
use betake_firefox::plan::Clock as _;

use crate::channel::ExtensionChannel;
use crate::clock::{Stopwatch, pause, wall_ms, within};
use crate::failure::Failure;
use crate::private::BrowserKind;
use crate::reading::AdapterPageHost;
use crate::request::Request;
use crate::tabs::TabBinding;

pub use keyboard::{fill, press, select, type_text};
pub(crate) use pointer::ClipboardRead;
pub use pointer::{
    check, click, click_at, click_challenge_checkbox, drag, drag_at, drag_held, hover,
    release_drag, uncheck,
};
pub use scroll::scroll;
pub use upload::upload;

const COVERED_KIND: &str = "uncovered";
const REVEAL_ROUNDS: usize = 8;
const WAIT_POLL: Duration = Duration::from_millis(50);
const CHOICE_COMMIT: Duration = Duration::from_secs(2);
const CLEANUP_GRACE: Duration = Duration::from_secs(1);
const POINTER_STATES: &[&str] = &["visible", "enabled", "stable"];
const HOVER_STATES: &[&str] = &["visible", "stable"];
const ENABLED_STATES: &[&str] = &["visible", "enabled"];
const EDITABLE_STATES: &[&str] = &["visible", "enabled", "editable", "stable"];
const VISIBLE_STATES: &[&str] = &["visible"];

#[derive(Default)]
pub struct InputGate(Mutex<()>);

pub struct InputTurn<'gate> {
    _held: MutexGuard<'gate, ()>,
}

impl InputGate {
    pub(crate) async fn lock(&self) -> InputTurn<'_> {
        InputTurn {
            _held: self.0.lock().await,
        }
    }
}

#[derive(Default)]
struct Known {
    pointers: BTreeMap<TabId, Point>,
    wheeled: BTreeMap<TabId, f64>,
    pressed: PressSpacing,
    held: BTreeMap<TabId, ProtocolPoint>,
}

#[derive(Default)]
pub struct InputState {
    draws: Option<Box<dyn Draws>>,
    known: Known,
}

impl InputState {
    #[cfg(test)]
    pub(crate) fn with_draws(draws: Box<dyn Draws>) -> Self {
        Self {
            draws: Some(draws),
            known: Known::default(),
        }
    }

    pub(crate) fn pointer(&self, tab_id: &TabId) -> Option<Point> {
        self.known.pointers.get(tab_id).copied()
    }

    pub(crate) fn set_pointer(&mut self, tab_id: TabId, point: Point) {
        self.known.pointers.insert(tab_id, point);
    }

    pub fn held(&self, tab_id: &TabId) -> Option<ProtocolPoint> {
        self.known.held.get(tab_id).cloned()
    }

    pub fn forget(&mut self, tab_id: &TabId) -> bool {
        self.known.pointers.remove(tab_id);
        self.known.wheeled.remove(tab_id);
        self.known.held.remove(tab_id).is_some()
    }

    fn draws(&mut self) -> Result<(&mut dyn Draws, &mut Known), Failure> {
        let draws = match &mut self.draws {
            Some(draws) => draws,
            empty @ None => {
                let seeded = RandomDraws::from_os().map_err(|_| Failure::Unexpected("OSError"))?;
                empty.insert(Box::new(seeded))
            }
        };
        Ok((draws.as_mut(), &mut self.known))
    }
}

#[derive(Debug, Clone, Copy)]
enum Aim {
    Inside,
    Lead(betake_firefox::plan::LeadingSegment),
}

#[derive(Debug, Clone)]
pub(super) struct FocusHolder {
    pub(super) target: Target,
    pub(super) exact: bool,
}

#[derive(Debug, Clone, Default)]
struct Run {
    frames: Vec<i64>,
    check: Option<Object>,
    dropdown: bool,
    hold: bool,
    note_focus: Option<i64>,
    focus: Option<FocusHolder>,
    highlight: Option<i64>,
}

impl Run {
    fn on(frames: &[i64]) -> Self {
        Self {
            frames: frames.to_vec(),
            ..Self::default()
        }
    }
}

struct Pointed {
    rect: Rect,
    spot: Point,
    check: Object,
}

pub(crate) fn scoped(token: &ElementTarget) -> Result<Target, Failure> {
    Target::parse(token).ok_or(Failure::Detached)
}

fn frame_id(frame: i64) -> Result<FrameId, Failure> {
    u64::try_from(frame)
        .map(FrameId::new)
        .map_err(|_| Failure::Detached)
}

pub(crate) fn finite(value: f64) -> Result<Finite, Failure> {
    Finite::new(value).ok_or(Failure::Unexpected("ValueError"))
}

fn number_json(value: f64) -> Json {
    Number::from_f64(value).map_or(Json::Null, Json::from)
}

fn point_json(point: Point) -> Json {
    Json::Array(vec![number_json(point.x), number_json(point.y)])
}

fn rect_json(rect: &Rect) -> Json {
    Json::Array(
        [rect.x, rect.y, rect.width, rect.height]
            .into_iter()
            .map(number_json)
            .collect(),
    )
}

pub(crate) fn wire_point(point: Point) -> Result<WirePoint, Failure> {
    Ok(WirePoint {
        x: finite(point.x)?,
        y: finite(point.y)?,
    })
}

fn protocol_point(point: Point) -> Result<ProtocolPoint, Failure> {
    let coordinate = |value: f64| FiniteF64::new(value).ok_or(Failure::Unexpected("ValueError"));
    Ok(ProtocolPoint {
        x: coordinate(point.x)?,
        y: coordinate(point.y)?,
    })
}

pub(crate) fn client_point(point: &ProtocolPoint) -> Point {
    Point::new(point.x.get(), point.y.get())
}

pub(crate) fn step_object(step: &Step) -> Object {
    let mut object = Object::new();
    for (name, field) in step.fields() {
        let value = match field {
            Field::Number(number) => number_json(number),
            Field::Whole(number) => Json::from(number),
            Field::Text(text) => Json::from(text),
            Field::Null => Json::Null,
        };
        object.set(name, value);
    }
    object
}

fn target_args(target: &Target) -> Object {
    Object::new().with("target", &target.marker())
}

fn target_check(target: &Target, point: Point, rect: Option<&Rect>, uncovered: bool) -> Object {
    Object::new()
        .with("frame", target.frame())
        .with("target", &target.marker())
        .with("point", point_json(point))
        .with("box", rect.map_or(Json::Null, rect_json))
        .with("uncovered", uncovered)
}

fn truthy(fields: &Object, name: &str) -> bool {
    fields.get(name).is_some_and(Json::is_truthy)
}

fn grace_failure(failure: GraceFailure, obstacle: Option<Obstacle>) -> Failure {
    match (failure, obstacle) {
        (GraceFailure::DeadlineExpired, _) => Failure::DeadlineExpired,
        (GraceFailure::Unready(_), Some(obstacle)) => Failure::Obstructed(obstacle),
        (GraceFailure::Unready(reason), None) => {
            Failure::InvalidTarget(details::unready_target(&reason))
        }
    }
}

fn editing() -> Editing {
    Editing::of(Platform::current())
}

pub(crate) struct Input {
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    browser: BrowserKind,
    channel: Rc<ExtensionChannel>,
    tab_id: TabId,
    tab: TabHandle,
}

impl Input {
    pub(crate) fn open(
        adapter: &Rc<Adapter>,
        request: &Rc<Request>,
        tab_id: &TabId,
    ) -> Result<Self, Failure> {
        let TabBinding { browser, handle } = adapter.tabs.borrow().binding(tab_id)?;
        let channel = match adapter.channel_for(browser) {
            Ok(channel) => channel,
            Err(failure) => {
                if browser == BrowserKind::Private && failure.is_browser_crashed() {
                    adapter.probe_private_soon();
                }
                return Err(failure);
            }
        };
        Ok(Self {
            adapter: Rc::clone(adapter),
            request: Rc::clone(request),
            browser,
            channel,
            tab_id: tab_id.clone(),
            tab: TabHandle::new(handle),
        })
    }

    pub(crate) fn bound(
        adapter: Rc<Adapter>,
        request: Rc<Request>,
        browser: BrowserKind,
        channel: Rc<ExtensionChannel>,
        tab_id: TabId,
        tab: TabHandle,
    ) -> Self {
        Self {
            adapter,
            request,
            browser,
            channel,
            tab_id,
            tab,
        }
    }

    pub(crate) fn browser(&self) -> BrowserKind {
        self.browser
    }

    pub(crate) fn channel(&self) -> &Rc<ExtensionChannel> {
        &self.channel
    }

    pub(crate) fn tab(&self) -> &TabHandle {
        &self.tab
    }

    pub(crate) fn still_bound(&self) -> bool {
        self.adapter
            .is_active_channel_for(self.browser, &self.channel)
            && self
                .adapter
                .tabs
                .borrow()
                .binding(&self.tab_id)
                .ok()
                .is_some_and(|binding| {
                    binding.browser == self.browser && binding.handle == self.tab.as_str()
                })
    }

    pub(crate) async fn sleep(&self, duration: Duration) -> Result<(), Failure> {
        self.adapter
            .bounded(&self.request, async {
                pause(duration).await;
                Ok(())
            })
            .await
    }

    async fn sleep_seconds(&self, seconds: f64) -> Result<(), Failure> {
        self.sleep(Duration::try_from_secs_f64(seconds).unwrap_or_default())
            .await
    }

    fn clock(&self) -> Stopwatch {
        self.adapter.clock()
    }

    pub(crate) fn remaining_ms(&self) -> u64 {
        self.request.deadline().remaining_ms()
    }

    fn mark_visible(&self) {
        if self.request.first_visible_input() {
            self.adapter.emit(Event::InputVisible {
                request_id: self.request.id,
            });
        }
    }

    fn is_visible(&self) -> bool {
        self.request.is_visible()
    }

    pub(crate) fn plan<T>(
        &self,
        build: impl FnOnce(&mut dyn Draws, Option<Point>) -> T,
    ) -> Result<T, Failure> {
        let mut state = self.adapter.input.borrow_mut();
        let (draws, known) = state.draws()?;
        let pointer = known.pointers.get(&self.tab_id).copied();
        Ok(build(draws, pointer))
    }

    pub(crate) fn draw<T>(&self, draw: impl FnOnce(&mut dyn Draws) -> T) -> Result<T, Failure> {
        self.plan(|draws, _| draw(draws))
    }

    fn wheeled(&self) -> Option<f64> {
        self.adapter
            .input
            .borrow()
            .known
            .wheeled
            .get(&self.tab_id)
            .copied()
    }

    fn note_wheel(&self) {
        if !self.still_bound() {
            return;
        }
        let now = self.clock().seconds();
        self.adapter
            .input
            .borrow_mut()
            .known
            .wheeled
            .insert(self.tab_id.clone(), now);
    }

    fn hold(&self, point: Option<ProtocolPoint>) {
        if !self.still_bound() {
            return;
        }
        let before = {
            let mut state = self.adapter.input.borrow_mut();
            match &point {
                Some(point) => state.known.held.insert(self.tab_id.clone(), point.clone()),
                None => state.known.held.remove(&self.tab_id),
            }
        };
        if before != point {
            self.adapter.emit(Event::PointerHeld {
                tab_id: self.tab_id.clone(),
                point,
            });
        }
    }

    fn grace(&self) -> ReadyGrace {
        ReadyGrace::begin(&self.clock(), self.remaining_ms() as f64)
    }

    pub(crate) async fn call(&self, command: Command) -> Result<Json, Failure> {
        if !self.still_bound() {
            return Err(Failure::TabNotFound);
        }
        let outcome = self
            .adapter
            .call_command_on_channel(&self.channel, &self.request, &command)
            .await;
        if self.browser == BrowserKind::Private
            && let Err(ref failure) = outcome
            && failure.is_browser_crashed()
        {
            self.adapter.probe_private_soon();
        }
        outcome
    }

    async fn cleanup(&self, command: Command) -> Option<Json> {
        let budget = self.remaining_ms();
        let mut pending = self
            .channel
            .request_command_with_timeout(&command, Some(budget))
            .ok()?;
        let reply = within(
            Duration::from_millis(budget) + CLEANUP_GRACE,
            pending.reply(),
        )
        .await?;
        match reply {
            Ok(Ok(value)) => Some(value),
            Ok(Err(_)) | Err(_) => None,
        }
    }

    pub(crate) async fn read(&self, frame: i64, name: &str, args: Object) -> Result<Json, Failure> {
        let targeted = args.get("target").is_some();
        let reply = self
            .call(Command::InputRead {
                tab: self.tab.clone(),
                frame: frame_id(frame)?,
                name: name.to_owned(),
                args,
            })
            .await
            .map_err(|failure| {
                if targeted && failure.is_document_gone() {
                    Failure::Detached
                } else {
                    failure
                }
            })?;
        content_value(reply)
    }

    async fn read_frames(&self, name: &str, args: Object) -> Result<Vec<(i64, Json)>, Failure> {
        let replies = self
            .call(Command::InputFrames {
                tab: self.tab.clone(),
                name: name.to_owned(),
                args,
            })
            .await?;
        let mut found = Vec::new();
        for reply in replies.as_array().unwrap_or_default() {
            let Some(reply) = reply.as_object() else {
                continue;
            };
            let frame = whole(reply.get("frameId"));
            let value = reply
                .get("result")
                .and_then(Json::as_object)
                .and_then(|result| result.get("value"));
            if let (Some(frame), Some(value)) = (frame, value) {
                found.push((frame, value.clone()));
            }
        }
        Ok(found)
    }

    pub(crate) async fn view(&self) -> Result<View, Failure> {
        view(Some(&self.read(0, "viewport", Object::new()).await?))
    }

    pub(crate) async fn turn(&self) -> Result<InputTurn<'_>, Failure> {
        admitted(&self.request)?;
        let _paused = self.request.deadline().pause();
        let held = tokio::select! {
            biased;
            () = self.request.cancel.observed() => return Err(Failure::Cancelled),
            () = self.adapter.closed() => return Err(Failure::Cancelled),
            held = self.adapter.input_gate.0.lock() => held,
        };
        Ok(InputTurn { _held: held })
    }

    async fn cleanup_turn(&self) -> Option<InputTurn<'_>> {
        tokio::select! {
            biased;
            () = self.adapter.closed() => None,
            held = self.adapter.input_gate.0.lock() => Some(InputTurn { _held: held }),
        }
    }

    async fn activate(&self, _turn: &InputTurn<'_>) -> Result<(), Failure> {
        let deadline = finite(wall_ms() as f64 + self.remaining_ms() as f64)?;
        self.call(Command::InputActivate {
            tab: self.tab.clone(),
            deadline,
        })
        .await
        .map(drop)
    }

    async fn bring_forward(&self) -> Result<(), Failure> {
        let turn = self.turn().await?;
        self.activate(&turn).await
    }

    async fn input_allowed(&self, frames: &[i64]) -> Result<(), Failure> {
        let allowed = async {
            self.bring_forward().await?;
            let frames: BTreeSet<i64> = frames.iter().copied().chain([0]).collect();
            for frame in frames {
                self.read(frame, "inputAllowed", Object::new()).await?;
            }
            Ok(())
        }
        .await;
        match allowed {
            Err(Failure::Cancelled) => Err(Failure::Cancelled),
            Ok(()) | Err(_) => Ok(()),
        }
    }

    async fn guarded<T>(
        &self,
        frame: i64,
        work: impl Future<Output = Result<T, Failure>>,
    ) -> Result<T, Failure> {
        let frames = [frame];
        let mut guard = pin!(self.input_allowed(&frames));
        let mut work = pin!(work);
        let mut guarded = false;
        let done = loop {
            tokio::select! {
                biased;
                done = &mut work => break done,
                allowed = &mut guard, if !guarded => {
                    guarded = true;
                    if allowed.is_err() {
                        self.request.cancel.pass_on();
                        (&mut work).await?;
                        self.request.cancel.observe();
                        return Err(Failure::Cancelled);
                    }
                }
            }
        };
        let done = done?;
        if !guarded {
            guard.await?;
        }
        Ok(done)
    }

    pub(crate) async fn recover_pointer(&self) {
        let point = self
            .cleanup(Command::InputPointer {
                tab: self.tab.clone(),
            })
            .await;
        let recovered = point.as_ref().and_then(|point| {
            let [x, y] = point.as_array()? else {
                return None;
            };
            Some(Point::new(reply::number(x)?, reply::number(y)?))
        });
        if let Some(point) = recovered.filter(|_| self.still_bound()) {
            self.adapter
                .input
                .borrow_mut()
                .known
                .pointers
                .insert(self.tab_id.clone(), point);
        }
    }

    fn record_press(&self, plan: &Plan) {
        let clock = self.clock();
        self.adapter
            .input
            .borrow_mut()
            .known
            .pressed
            .record(plan, &clock);
    }

    fn command(&self, plan: &Plan, budget_ms: u64, run: Run) -> Result<Command, Failure> {
        let frames = run
            .frames
            .iter()
            .map(|frame| frame_id(*frame))
            .collect::<Result<BTreeSet<_>, _>>()?;
        let focus = run
            .focus
            .map(|holder| {
                Ok::<_, Failure>(FrameTarget {
                    frame: frame_id(holder.target.frame())?,
                    target: holder.target.marker(),
                    exact: holder.exact,
                })
            })
            .transpose()?;
        Ok(Command::InputRun {
            tab: self.tab.clone(),
            steps: plan.steps().iter().map(step_object).collect(),
            deadline: finite(wall_ms() as f64 + budget_ms as f64)?,
            run: InputRun::Agent {
                frames,
                check: run.check,
                dropdown: run.dropdown,
                hold: run.hold,
                note_focus: run.note_focus.map(frame_id).transpose()?,
                focus,
                highlight: run.highlight,
            },
        })
    }

    fn prepare_plan(&self, plan: &mut Plan) -> Result<u64, Failure> {
        let clock = self.clock();
        {
            let mut state = self.adapter.input.borrow_mut();
            let (draws, known) = state.draws()?;
            known.pressed.space(plan, &clock, draws);
        }
        let budget_ms = self.remaining_ms();
        if admitted_ms(plan) >= budget_ms as f64 {
            return Err(Failure::DeadlineExpired);
        }
        Ok(budget_ms)
    }

    async fn finish_plan<T>(&self, plan: &Plan, outcome: Result<T, Failure>) -> Result<T, Failure> {
        match outcome {
            Ok(ran) => {
                if let Some(pointer) = plan.pointer().filter(|_| self.still_bound()) {
                    self.adapter
                        .input
                        .borrow_mut()
                        .known
                        .pointers
                        .insert(self.tab_id.clone(), pointer);
                }
                self.record_press(plan);
                Ok(ran)
            }
            Err(failure) => {
                self.recover_pointer().await;
                if failure.leaves_input_unknown() {
                    self.record_press(plan);
                }
                Err(failure)
            }
        }
    }

    async fn send(&self, _turn: &InputTurn<'_>, mut plan: Plan, run: Run) -> Result<Json, Failure> {
        if plan.is_empty() {
            return Ok(Json::Null);
        }
        let budget_ms = self.prepare_plan(&mut plan)?;
        let command = self.command(&plan, budget_ms, run)?;
        self.finish_plan(&plan, self.call(command).await).await
    }

    async fn send_alone(&self, plan: Plan, run: Run) -> Result<Json, Failure> {
        let turn = self.turn().await?;
        self.send(&turn, plan, run).await
    }

    async fn release(&self, _turn: &InputTurn<'_>) {
        self.cleanup(Command::InputRelease {
            tab: self.tab.clone(),
        })
        .await;
    }

    pub(crate) async fn let_go(&self) -> Result<(), Failure> {
        if self.adapter.input.borrow().held(&self.tab_id).is_none() {
            return Ok(());
        }
        self.hold(None);
        match self.turn().await {
            Ok(turn) => self.release(&turn).await,
            Err(Failure::Cancelled) => return Err(Failure::Cancelled),
            Err(_) => {}
        }
        Ok(())
    }

    async fn send_holding(
        &self,
        plan: Plan,
        frames: &[i64],
        holding: Option<ProtocolPoint>,
    ) -> Result<(), Failure> {
        let run = Run {
            hold: true,
            ..Run::on(frames)
        };
        let turn = match self.turn().await {
            Ok(turn) => turn,
            Err(failure) => {
                self.hold(None);
                if let Some(turn) = self.cleanup_turn().await {
                    self.release(&turn).await;
                }
                return Err(failure);
            }
        };
        match self.send(&turn, plan, run).await {
            Ok(_) => {
                self.hold(holding);
                Ok(())
            }
            Err(failure) => {
                self.hold(None);
                self.release(&turn).await;
                Err(failure)
            }
        }
    }

    fn aim(&self, aim: Aim, rect: &Rect) -> Result<Point, Failure> {
        self.draw(|draws| match aim {
            Aim::Inside => aim_inside(rect, draws),
            Aim::Lead(lead) => aim_inside(&lead.within(rect), draws),
        })
    }

    async fn covering(&self, target: &Target, point: Point) -> Result<Option<Obstacle>, Failure> {
        let found = self
            .call(Command::InputCovered {
                tab: self.tab.clone(),
                frame: frame_id(target.frame())?,
                target: target.marker(),
                point: wire_point(point)?,
            })
            .await?;
        Ok((!found.is_null()).then(|| obstacle::decode(&found)))
    }

    async fn ready(
        &self,
        target: &Target,
        states: &[&str],
        aim: Option<Aim>,
        grace: &mut ReadyGrace,
    ) -> Result<(Rect, View, Option<Point>), Failure> {
        if states.contains(&"stable") {
            self.bring_forward().await?;
        }
        let wanted = Json::Array(states.iter().map(|state| Json::from(*state)).collect());
        loop {
            let state = self
                .read(
                    target.frame(),
                    "actionable",
                    target_args(target).with("states", wanted.clone()),
                )
                .await?;
            let fields = state.as_object();
            let mut kind = fields.map(|fields| python_text(fields.get("state")));
            let mut unready = kind
                .as_deref()
                .and_then(details::unready_detail)
                .map(str::to_owned);
            let mut obstacle = None;
            if let Some(fields) = fields.filter(|fields| truthy(fields, "ready")) {
                let found = rect(fields.get("box"))?;
                let shown = view(fields.get("view"))?;
                let Some(aim) = aim else {
                    return Ok((found, shown, None));
                };
                let point = self.aim(aim, &found)?;
                obstacle = self.covering(target, point).await?;
                let Some(obstacle) = &obstacle else {
                    return Ok((found, shown, Some(point)));
                };
                kind = Some(COVERED_KIND.to_owned());
                unready = Some(obstacle.to_string());
            }
            let clock = self.clock();
            let noted = unready.as_ref().and(kind.as_deref());
            grace.note(
                noted,
                unready.as_deref(),
                &clock,
                self.remaining_ms() as f64,
            );
            if grace.expired(&clock) {
                return Err(grace_failure(grace.failure(), obstacle));
            }
            self.sleep(WAIT_POLL).await?;
        }
    }

    async fn pointer_target(
        &self,
        target: &Target,
        states: &[&str],
        point: Option<ProtocolPoint>,
        aim: Aim,
    ) -> Result<Pointed, Failure> {
        let mut grace = self.grace();
        let (found, shown, spot) = match &point {
            Some(point) => {
                let offset = client_point(point);
                let (found, _, _) = self.ready(target, VISIBLE_STATES, None, &mut grace).await?;
                if !(0.0 <= offset.x
                    && offset.x <= found.width
                    && 0.0 <= offset.y
                    && offset.y <= found.height)
                {
                    return Err(Failure::InvalidTarget(
                        details::POINT_OUTSIDE_DETAIL.to_owned(),
                    ));
                }
                self.reveal(target).await?;
                let (found, shown, _) =
                    self.ready(target, VISIBLE_STATES, None, &mut grace).await?;
                let spot = Point::new(found.x + offset.x, found.y + offset.y);
                (found, shown, spot)
            }
            None => {
                self.ready(target, states, None, &mut grace).await?;
                self.reveal(target).await?;
                let (found, shown, aimed) =
                    self.ready(target, states, Some(aim), &mut grace).await?;
                (
                    found,
                    shown,
                    aimed.ok_or(Failure::Unexpected("AssertionError"))?,
                )
            }
        };
        let top = self.view().await?;
        if !top.rect().contains(spot) || !shown.rect().contains(spot) {
            return Err(Failure::InvalidTarget(OUTSIDE_VIEW_DETAIL.to_owned()));
        }
        Ok(Pointed {
            rect: found,
            spot,
            check: target_check(target, spot, Some(&found), point.is_none()),
        })
    }

    fn wheel_aim(&self, mut args: Object) -> Result<Object, Failure> {
        let (pointer, aim) = self.plan(|draws, pointer| (pointer, wheel_aim(draws)))?;
        args.set("pointer", pointer.map_or(Json::Null, point_json));
        args.set(
            "aim",
            Json::Array(aim.into_iter().map(number_json).collect()),
        );
        Ok(args)
    }

    pub(crate) async fn reveal(&self, target: &Target) -> Result<(), Failure> {
        for _ in 0..REVEAL_ROUNDS {
            let route = self
                .read(
                    target.frame(),
                    "revealRoute",
                    self.wheel_aim(target_args(target))?,
                )
                .await?;
            if route.is_null() {
                return Ok(());
            }
            let Some(route) = route.as_object() else {
                return Err(Failure::InvalidTarget(UNREVEALABLE_DETAIL.to_owned()));
            };
            if truthy(route, "stranded") {
                return Err(Failure::InvalidTarget(FIXED_OUT_OF_VIEW_DETAIL.to_owned()));
            }
            let token = route.get("token").cloned().unwrap_or_default();
            let scrolled = self.reveal_round(target, route, &token).await;
            if !token.is_null() {
                self.forget_scroller(target.frame(), token, scrolled.is_ok())
                    .await?;
            }
            scrolled?;
        }
        Err(Failure::InvalidTarget(UNREVEALABLE_DETAIL.to_owned()))
    }

    async fn forget_scroller(&self, frame: i64, token: Json, read: bool) -> Result<(), Failure> {
        let args = Object::new().with("token", token);
        if read {
            return self.read(frame, "forgetScroller", args).await.map(drop);
        }
        self.cleanup(Command::InputRead {
            tab: self.tab.clone(),
            frame: frame_id(frame)?,
            name: "forgetScroller".to_owned(),
            args,
        })
        .await;
        Ok(())
    }

    async fn reveal_round(
        &self,
        target: &Target,
        route: &Object,
        token: &Json,
    ) -> Result<(), Failure> {
        let spot = wheel_spot(route.get("wheel"))?
            .ok_or_else(|| Failure::InvalidTarget(UNREVEALABLE_DETAIL.to_owned()))?;
        let horizontal = route
            .get("horizontal")
            .map(Json::is_truthy)
            .ok_or(Failure::Unexpected("KeyError"))?;
        let sign = route
            .get("sign")
            .and_then(reply::number)
            .ok_or(Failure::Unexpected("KeyError"))?
            .trunc() as i64;
        let distance = route
            .get("distance")
            .and_then(reply::number)
            .ok_or(Failure::Unexpected("KeyError"))?
            .ceil()
            .max(1.0) as i64;
        let scroller = scroll::Scroller {
            frame: target.frame(),
            token: token.clone(),
            document: false,
        };
        self.wheel_scroll(&scroller, spot, horizontal, sign, distance)
            .await
            .map(drop)
    }

    pub(crate) fn page_host(&self) -> AdapterPageHost {
        AdapterPageHost::new(
            Rc::clone(&self.adapter),
            Rc::clone(&self.request),
            self.browser,
            Rc::clone(&self.channel),
            self.tab_id.clone(),
            self.tab.as_str().to_owned(),
        )
    }

    async fn capture_pixels(
        &self,
        watch: &Bounds,
    ) -> Result<Option<betake_adapter_protocol::Bytes>, Failure> {
        let mut host = self.page_host();
        Page::new(&mut host, self.tab.clone())
            .capture_pixels(watch)
            .await
            .map_err(Failure::Page)
    }
}
