use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use betake_adapter_protocol::types::{
    AdapterError, ElementInspection, ElementMatch, Geometry, Inertness,
    JsonResponse as ProtocolJsonResponse, Media, MediaBody, PageData as ProtocolPageData,
    PageSignals, PageSnapshot, RenderedText, ShownDocument, ShownFile, View,
};
use betake_adapter_protocol::{Bytes, Json as PageJson, TabId, ops};
use betake_firefox::page::{Host as PageHost, PAGE_DATA_WAIT_MS, Page, Target as PageTarget};
use betake_firefox::plan::{
    Clock as PlanClock, Draws, Field as PlanField, GLIDE_AIM_WIDTH_PX, Plan, Point as PlanPoint,
    RandomDraws, SETTLE_DELAY_SECONDS, Step as PlanStep, View as PlanView, WheelSpot, admitted_ms,
    wheel_aim, wheel_burst, wheel_lead,
};
use betake_firefox::state::responses::CaptureWait;
use betake_firefox::state::standin::TabId as StateTabId;
use betake_firefox::wire::command::{Command as FirefoxCommand, InputRun};
use betake_firefox::wire::ids::{FrameId, TabHandle};
use betake_firefox::wire::json::{Finite, Json as WireJson, Object as WireObject};
use tokio::sync::Mutex;

use crate::adapter::Adapter;
use crate::channel::ExtensionChannel;
use crate::clock::wall_ms;
use crate::failure::Failure;
use crate::request::Request;

const REVEAL_ROUNDS: usize = 8;
const SCROLL_BUDGET_SECONDS: f64 = 4.0;
const SCROLL_POLL: Duration = Duration::from_millis(25);
const SCROLL_QUIET_SECONDS: f64 = 0.12;
const SCROLL_PATIENCE_SECONDS: f64 = 1.0;
const SCROLL_SETTLE_MAX_SECONDS: f64 = 2.0;
const SCROLL_ROOM_TOLERANCE_PX: f64 = 1.0;
const FIXED_OUT_OF_VIEW_DETAIL: &str =
    "the ref is fixed outside the viewport, so no scroll can bring it into view";
const CANNOT_SCROLL_DETAIL: &str = "the element cannot be scrolled into view";
const DETACHED_DETAIL: &str = "element is detached";

struct InputMemory {
    draws: Box<dyn Draws>,
    pointers: BTreeMap<TabId, PlanPoint>,
    wheeled: BTreeMap<TabId, f64>,
}

impl Default for InputMemory {
    fn default() -> Self {
        let draws: Box<dyn Draws> = Box::new(RandomDraws::from_os().unwrap_or_else(|_| {
            let millis = u64::try_from(wall_ms()).unwrap_or(u64::MAX);
            let pid = u64::from(std::process::id());
            RandomDraws::from_seed(millis ^ pid.rotate_left(32))
        }));
        Self {
            draws,
            pointers: BTreeMap::new(),
            wheeled: BTreeMap::new(),
        }
    }
}

#[derive(Default)]
pub(crate) struct InputState {
    memory: RefCell<InputMemory>,
    lock: Arc<Mutex<()>>,
}

impl InputState {
    pub(crate) fn forget(&self, tab_id: &TabId) {
        let mut memory = self.memory.borrow_mut();
        memory.pointers.remove(tab_id);
        memory.wheeled.remove(tab_id);
    }

    pub(crate) fn clear(&self) {
        let mut memory = self.memory.borrow_mut();
        memory.pointers.clear();
        memory.wheeled.clear();
    }
}

struct AdapterClock<'a>(&'a Adapter);

impl PlanClock for AdapterClock<'_> {
    fn seconds(&self) -> f64 {
        self.0.now().as_secs_f64()
    }
}

pub(crate) struct AdapterPageHost {
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    channel: Rc<ExtensionChannel>,
    tab_id: TabId,
    handle: String,
    armed_media: Option<(TabHandle, String)>,
}

impl AdapterPageHost {
    pub(crate) fn new(
        adapter: Rc<Adapter>,
        request: Rc<Request>,
        channel: Rc<ExtensionChannel>,
        tab_id: TabId,
        handle: String,
    ) -> Self {
        Self {
            adapter,
            request,
            channel,
            tab_id,
            handle,
            armed_media: None,
        }
    }

    fn tab_handle(&self) -> TabHandle {
        TabHandle::new(self.handle.clone())
    }

    fn ensure_bound(&self) -> Result<(), Failure> {
        if !self.adapter.is_active_channel(&self.channel)
            || self
                .adapter
                .tabs
                .borrow()
                .handle(&self.tab_id)
                .ok()
                .as_deref()
                != Some(self.handle.as_str())
        {
            return Err(Failure::TabNotFound);
        }
        Ok(())
    }

    async fn call_bound(&self, command: &FirefoxCommand) -> Result<WireJson, Failure> {
        self.ensure_bound()?;
        self.adapter
            .call_command_on(&self.channel, &self.request, command)
            .await
    }

    async fn input_read(
        &self,
        frame: FrameId,
        name: &str,
        args: WireObject,
    ) -> Result<WireJson, Failure> {
        let reply = self
            .call_bound(&FirefoxCommand::InputRead {
                tab: self.tab_handle(),
                frame,
                name: name.to_owned(),
                args,
            })
            .await?;
        content_value(&reply)
    }

    async fn view(&self) -> Result<PlanView, Failure> {
        let reply = self
            .input_read(FrameId::new(0), "viewport", WireObject::new())
            .await?;
        parse_view(&reply)
    }

    fn wheel_aim_args(&self) -> (WireJson, Vec<WireJson>) {
        let mut memory = self.adapter.input.memory.borrow_mut();
        let pointer = match memory.pointers.get(&self.tab_id).copied() {
            Some(point) => match (Finite::new(point.x), Finite::new(point.y)) {
                (Some(x), Some(y)) => WireJson::from(vec![x, y]),
                (_, _) => WireJson::Null,
            },
            None => WireJson::Null,
        };
        let aim = wheel_aim(memory.draws.as_mut())
            .into_iter()
            .map(|sample| Finite::new(sample).map_or(WireJson::Null, WireJson::from))
            .collect();
        (pointer, aim)
    }

    async fn recover_pointer(&self) {
        let Ok(reply) = self
            .call_bound(&FirefoxCommand::InputPointer {
                tab: self.tab_handle(),
            })
            .await
        else {
            return;
        };
        if let Some([x, y]) = two_numbers(&reply) {
            self.adapter
                .input
                .memory
                .borrow_mut()
                .pointers
                .insert(self.tab_id.clone(), PlanPoint::new(x, y));
        }
    }

    async fn send_plan(&self, plan: &Plan, frames: &[FrameId]) -> Result<(), Failure> {
        if plan.is_empty() {
            return Ok(());
        }
        let lock = Arc::clone(&self.adapter.input.lock);
        let _guard = {
            let _paused = self.request.deadline.pause();
            lock.lock_owned().await
        };
        let budget_ms = self.request.deadline.remaining_ms() as f64;
        if admitted_ms(plan) >= budget_ms {
            return Err(Failure::DeadlineExpired);
        }
        let steps = plan
            .steps()
            .iter()
            .map(step_object)
            .collect::<Result<Vec<_>, _>>()?;
        let deadline = Finite::new(wall_ms() as f64 + budget_ms).ok_or(Failure::DeadlineExpired)?;
        let command = FirefoxCommand::InputRun {
            tab: self.tab_handle(),
            steps,
            deadline,
            run: InputRun::Agent {
                frames: BTreeSet::from_iter(frames.iter().copied()),
                check: None,
                dropdown: false,
                hold: false,
                note_focus: None,
                focus: None,
            },
        };
        match self.call_bound(&command).await {
            Ok(_) => {
                if let Some(point) = plan.pointer() {
                    self.adapter
                        .input
                        .memory
                        .borrow_mut()
                        .pointers
                        .insert(self.tab_id.clone(), point);
                }
                Ok(())
            }
            Err(error) => {
                self.recover_pointer().await;
                Err(error)
            }
        }
    }

    async fn glide_pointer(&self, end: PlanPoint, frame: FrameId) -> Result<(), Failure> {
        let view = self.view().await?;
        let plan = {
            let mut memory = self.adapter.input.memory.borrow_mut();
            let known = memory.pointers.get(&self.tab_id).copied();
            let mut plan = Plan::new();
            plan.glide_to(known, end, &view, GLIDE_AIM_WIDTH_PX, memory.draws.as_mut());
            let settle = memory
                .draws
                .uniform(SETTLE_DELAY_SECONDS.0, SETTLE_DELAY_SECONDS.1);
            plan.wait(settle);
            plan.move_to(end);
            plan
        };
        self.send_plan(&plan, &[frame]).await
    }

    async fn scroller_state(
        &self,
        frame: FrameId,
        token: &WireJson,
        horizontal: bool,
    ) -> Result<(f64, f64, f64), Failure> {
        let reply = self
            .input_read(
                frame,
                "scrollerState",
                WireObject::new()
                    .with("token", token.clone())
                    .with("horizontal", horizontal),
            )
            .await?;
        parse_scroll_state(&reply)
    }

    async fn settled_scroll(
        &self,
        frame: FrameId,
        token: &WireJson,
        horizontal: bool,
        origin: f64,
        patient: bool,
    ) -> Result<(f64, f64, f64), Failure> {
        let begun = self.adapter.now().as_secs_f64();
        let mut changed = begun;
        let mut state = self.scroller_state(frame, token, horizontal).await?;
        loop {
            let now = self.adapter.now().as_secs_f64();
            let moved = (state.0 - origin).abs() >= SCROLL_ROOM_TOLERANCE_PX;
            let quiet = now - changed >= SCROLL_QUIET_SECONDS;
            if now - begun >= SCROLL_SETTLE_MAX_SECONDS
                || (quiet && (moved || !patient || now - begun >= SCROLL_PATIENCE_SECONDS))
            {
                return Ok(state);
            }
            tokio::time::sleep(SCROLL_POLL).await;
            let current = self.scroller_state(frame, token, horizontal).await?;
            if current != state {
                changed = self.adapter.now().as_secs_f64();
            }
            state = current;
        }
    }

    async fn wheel_scroll(
        &self,
        frame: FrameId,
        token: &WireJson,
        spot: WheelSpot,
        horizontal: bool,
        sign: i64,
        pixels: i64,
    ) -> Result<(), Failure> {
        if !spot.still {
            self.glide_pointer(spot.point, frame).await?;
        }
        let budget =
            SCROLL_BUDGET_SECONDS.min(self.request.deadline.remaining_ms() as f64 / 2000.0);
        let deadline = self.adapter.now().as_secs_f64() + budget;
        let (mut position, mut limit, mut size) =
            self.scroller_state(frame, token, horizontal).await?;
        let start = position;
        let mut sent = 0i64;
        let mut rechecked = false;
        while self.adapter.now().as_secs_f64() < deadline {
            let remaining = pixels as f64 - (sign as f64) * (position - start);
            if remaining < SCROLL_ROOM_TOLERANCE_PX {
                break;
            }
            let room = if sign > 0 { limit - position } else { position };
            let distance = ((pixels - sent) as f64).min(room).floor() as i64;
            if distance < 1 {
                if sent >= pixels && !rechecked {
                    rechecked = true;
                    (position, limit, size) = self
                        .settled_scroll(frame, token, horizontal, position, true)
                        .await?;
                    continue;
                }
                break;
            }
            let plan = {
                let mut memory = self.adapter.input.memory.borrow_mut();
                let clock = AdapterClock(&self.adapter);
                let lead = if sent == 0 {
                    let wheeled = memory.wheeled.get(&self.tab_id).copied();
                    wheel_lead(&spot, wheeled, &clock, memory.draws.as_mut())
                } else {
                    0.0
                };
                wheel_burst(
                    spot.point,
                    horizontal,
                    sign,
                    distance,
                    size,
                    lead,
                    memory.draws.as_mut(),
                )
            };
            self.send_plan(&plan, &[frame]).await?;
            self.adapter
                .input
                .memory
                .borrow_mut()
                .wheeled
                .insert(self.tab_id.clone(), self.adapter.now().as_secs_f64());
            sent += distance;
            let before = position;
            (position, limit, size) = self
                .settled_scroll(frame, token, horizontal, before, room >= 1.0)
                .await?;
            if (position - before).abs() < SCROLL_ROOM_TOLERANCE_PX {
                break;
            }
        }
        Ok(())
    }

    async fn reveal_target(&self, target: &PageTarget) -> Result<(), Failure> {
        let frame = u64::try_from(target.frame())
            .map(FrameId::new)
            .map_err(|_| Failure::StaleRef(DETACHED_DETAIL.to_owned()))?;
        for _ in 0..REVEAL_ROUNDS {
            let (pointer, aim) = self.wheel_aim_args();
            let route = self
                .input_read(
                    frame,
                    "revealRoute",
                    WireObject::new()
                        .with("target", &target.marker())
                        .with("pointer", pointer)
                        .with("aim", aim),
                )
                .await?;
            if route.is_null() {
                return Ok(());
            }
            let Some(fields) = route.as_object() else {
                return Err(Failure::InvalidTarget(CANNOT_SCROLL_DETAIL.to_owned()));
            };
            if fields.get("stranded").is_some_and(WireJson::is_truthy) {
                return Err(Failure::InvalidTarget(FIXED_OUT_OF_VIEW_DETAIL.to_owned()));
            }
            let token = fields
                .get("token")
                .filter(|token| !token.is_null())
                .cloned();
            let scrolled = async {
                let spot = parse_wheel_spot(fields.get("wheel"))?
                    .ok_or_else(|| Failure::InvalidTarget(CANNOT_SCROLL_DETAIL.to_owned()))?;
                let horizontal = fields.get("horizontal").is_some_and(WireJson::is_truthy);
                let sign = fields
                    .get("sign")
                    .and_then(WireJson::as_i64)
                    .ok_or_else(|| Failure::InvalidTarget(CANNOT_SCROLL_DETAIL.to_owned()))?;
                let distance = fields
                    .get("distance")
                    .and_then(WireJson::as_number)
                    .and_then(|number| number.as_f64())
                    .filter(|distance| distance.is_finite())
                    .map(|distance| (distance.ceil() as i64).max(1))
                    .ok_or_else(|| Failure::InvalidTarget(CANNOT_SCROLL_DETAIL.to_owned()))?;
                let empty = WireJson::Null;
                let token_arg = token.as_ref().unwrap_or(&empty);
                self.wheel_scroll(frame, token_arg, spot, horizontal, sign, distance)
                    .await
            }
            .await;
            if let Some(token) = token {
                let forgot = self
                    .input_read(
                        frame,
                        "forgetScroller",
                        WireObject::new().with("token", token),
                    )
                    .await;
                if scrolled.is_ok() {
                    forgot?;
                }
            }
            scrolled?;
        }
        Err(Failure::InvalidTarget(CANNOT_SCROLL_DETAIL.to_owned()))
    }
}

impl Drop for AdapterPageHost {
    fn drop(&mut self) {
        if let Some((tab, url)) = self.armed_media.take()
            && self.adapter.is_active_channel(&self.channel)
            && self.channel.is_open()
            && self
                .adapter
                .tabs
                .borrow()
                .handle(&self.tab_id)
                .ok()
                .as_deref()
                == Some(self.handle.as_str())
            && let Ok(pending) = self
                .channel
                .request_command(&FirefoxCommand::MediaUnexpect { tab, url })
        {
            pending.abandon();
        }
    }
}

impl PageHost for AdapterPageHost {
    async fn call(&mut self, command: FirefoxCommand) -> Result<WireJson, AdapterError> {
        let expect = if let FirefoxCommand::MediaExpect { tab, url } = &command {
            Some((tab.clone(), url.clone()))
        } else {
            None
        };
        let clears = matches!(
            command,
            FirefoxCommand::MediaArrived { .. } | FirefoxCommand::MediaUnexpect { .. }
        );
        let outcome = self.call_bound(&command).await.map_err(AdapterError::from);
        if outcome.is_ok() {
            if let Some(armed) = expect {
                self.armed_media = Some(armed);
            } else if clears {
                self.armed_media = None;
            }
        }
        outcome
    }

    async fn reveal(&mut self, target: &PageTarget) -> Result<(), AdapterError> {
        self.reveal_target(target).await.map_err(AdapterError::from)
    }

    async fn pause(&mut self, ms: u64) {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.adapter.now().as_millis()).unwrap_or(u64::MAX)
    }

    fn engine_timeout_ms(&self) -> u64 {
        self.request.deadline.remaining_ms()
    }

    fn requests_holding(&self) -> usize {
        self.adapter
            .bookkeeping
            .borrow()
            .responses
            .holding(&StateTabId::new(self.tab_id.as_str()), self.adapter.now())
    }
}

fn content_value(reply: &WireJson) -> Result<WireJson, Failure> {
    let Some(fields) = reply.as_object() else {
        return Err(Failure::StaleRef(DETACHED_DETAIL.to_owned()));
    };
    if fields.get("stale").is_some_and(WireJson::is_truthy) {
        return Err(Failure::StaleRef(DETACHED_DETAIL.to_owned()));
    }
    if let Some(value) = fields.get("value") {
        return Ok(value.clone());
    }
    let thrown = match fields.get("thrown") {
        None | Some(WireJson::Null) => "None".to_owned(),
        Some(WireJson::String(text)) => text.clone(),
        Some(other) => other.to_text(),
    };
    Err(Failure::InvalidTarget(format!(
        "the page refused the input: {thrown}"
    )))
}

fn finite_number(value: &WireJson) -> Option<f64> {
    value
        .as_number()
        .and_then(|number| number.as_f64())
        .filter(|number| number.is_finite())
}

fn two_numbers(value: &WireJson) -> Option<[f64; 2]> {
    let [x, y] = value.as_array()? else {
        return None;
    };
    Some([finite_number(x)?, finite_number(y)?])
}

fn parse_view(value: &WireJson) -> Result<PlanView, Failure> {
    let detached = || Failure::StaleRef(DETACHED_DETAIL.to_owned());
    let fields = value.as_object().ok_or_else(detached)?;
    let number = |name: &str| {
        fields
            .get(name)
            .and_then(finite_number)
            .ok_or_else(detached)
    };
    Ok(PlanView {
        width: number("clientWidth")?,
        height: number("clientHeight")?,
        scroll: PlanPoint::new(number("scrollX")?, number("scrollY")?),
        screen: PlanPoint::new(number("screenX")?, number("screenY")?),
    })
}

fn parse_wheel_spot(value: Option<&WireJson>) -> Result<Option<WheelSpot>, Failure> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let detached = || Failure::StaleRef(DETACHED_DETAIL.to_owned());
    let fields = value.as_object().ok_or_else(detached)?;
    let [x, y] = fields
        .get("point")
        .and_then(two_numbers)
        .ok_or_else(detached)?;
    Ok(Some(WheelSpot {
        point: PlanPoint::new(x, y),
        still: fields.get("still").is_some_and(WireJson::is_truthy),
        same: fields.get("same").is_some_and(WireJson::is_truthy),
    }))
}

fn parse_scroll_state(value: &WireJson) -> Result<(f64, f64, f64), Failure> {
    let detached = || Failure::StaleRef(DETACHED_DETAIL.to_owned());
    let [position, limit, size] = value.as_array().ok_or_else(detached)? else {
        return Err(detached());
    };
    Ok((
        finite_number(position).ok_or_else(detached)?,
        finite_number(limit).ok_or_else(detached)?,
        finite_number(size).ok_or_else(detached)?,
    ))
}

fn step_object(step: &PlanStep) -> Result<WireObject, Failure> {
    let mut object = WireObject::new();
    for (name, field) in step.fields() {
        let value = match field {
            PlanField::Number(value) => WireJson::from(
                Finite::new(value)
                    .ok_or_else(|| Failure::InvalidTarget(CANNOT_SCROLL_DETAIL.to_owned()))?,
            ),
            PlanField::Whole(value) => WireJson::from(value),
            PlanField::Text(value) => WireJson::from(value),
            PlanField::Null => WireJson::Null,
        };
        object.set(name, value);
    }
    Ok(object)
}

macro_rules! page_operation {
    ($adapter:expr, $request:expr, $tab_id:expr, |$page:ident| $body:expr) => {{
        let handle = $adapter.tabs.borrow().handle(&$tab_id)?;
        let channel = $adapter.channel()?;
        let mut host = AdapterPageHost::new(
            Rc::clone(&$adapter),
            Rc::clone(&$request),
            channel,
            $tab_id.clone(),
            handle.clone(),
        );
        $adapter
            .bounded(&$request, async move {
                let mut $page = Page::new(&mut host, TabHandle::new(handle));
                $body.await.map_err(Failure::Page)
            })
            .await
    }};
}

pub async fn settle(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Settle,
) -> Result<(), Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.settle(call.quiet_ms, call.timeout_ms)
    })
}

pub async fn capture(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Capture,
) -> Result<PageSnapshot, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.capture(call.target.as_ref())
    })
}

pub async fn find(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Find,
) -> Result<Vec<ElementMatch>, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.find(call.kind, &call.query, call.name.as_deref(), call.limit)
    })
}

pub async fn resolve_url(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::ResolveUrl,
) -> Result<Option<String>, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.resolve_url(&call.target)
    })
}

pub async fn wait_for_element(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::WaitForElement,
) -> Result<(), Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.wait_for_element(&call.target, call.state, call.timeout_ms)
    })
}

pub async fn wait_for_url(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::WaitForUrl,
) -> Result<(), Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.wait_for_url(&call.url_glob, call.timeout_ms)
    })
}

pub async fn wait_for_text(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::WaitForText,
) -> Result<(), Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.wait_for_text(&call.text, call.timeout_ms)
    })
}

pub async fn read_rendered_text(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::ReadRenderedText,
) -> Result<RenderedText, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.read_rendered_text(call.target.as_ref(), &call.controls, &call.media)
    })
}

pub async fn inspect_element(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::InspectElement,
) -> Result<ElementInspection, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.inspect_element(&call.target, call.kind, call.attribute_name.as_deref())
    })
}

pub async fn inertness(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Inertness,
) -> Result<Inertness, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.inertness(&call.dialogs)
    })
}

pub async fn consent_handler_busy(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::ConsentHandlerBusy,
) -> Result<bool, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.consent_handler_busy()
    })
}

pub async fn behind_dialog(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::BehindDialog,
) -> Result<Vec<bool>, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.behind_dialog(&call.dialog, &call.targets)
    })
}

pub async fn same_elements(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::SameElements,
) -> Result<Vec<Option<i64>>, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.same_elements(&call.known, &call.found)
    })
}

pub async fn row_texts(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::RowTexts,
) -> Result<Vec<Option<String>>, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.row_texts(&call.targets)
    })
}

pub async fn geometry(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Geometry,
) -> Result<Geometry, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.geometry(&call.targets, call.shown)
    })
}

pub async fn finish_animations(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::FinishAnimations,
) -> Result<bool, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.finish_animations(&call.around, call.margin_px, call.timeout_ms)
    })
}

pub async fn shown_document(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::ShownDocument,
) -> Result<ShownDocument, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.shown_document()
    })
}

pub async fn shown_file(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::ShownFile,
) -> Result<Option<ShownFile>, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| page.shown_file())
}

pub async fn run_page_script(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::RunPageScript,
) -> Result<PageJson, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.run_page_script(&call.script, &call.argument)
    })
}

pub async fn capture_view(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::CaptureView,
) -> Result<View, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.capture_view(
            call.target.as_ref(),
            &call.marks,
            &call.media,
            call.region.as_ref(),
        )
    })
}

pub async fn capture_pixels(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::CapturePixels,
) -> Result<Option<Bytes>, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.capture_pixels(&call.r#box)
    })
}

pub async fn page_data(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::PageData,
) -> Result<ProtocolPageData, Failure> {
    let handle = adapter.tabs.borrow().handle(&call.tab_id)?;
    let channel = adapter.channel()?;
    let state_id = StateTabId::new(call.tab_id.as_str());
    let wait_budget = Duration::from_millis(PAGE_DATA_WAIT_MS);
    let mut host = AdapterPageHost::new(
        Rc::clone(&adapter),
        Rc::clone(&request),
        channel,
        call.tab_id.clone(),
        handle.clone(),
    );
    let reader = Rc::clone(&adapter);
    adapter
        .bounded(&request, async move {
            let capture =
                reader
                    .bookkeeping
                    .borrow()
                    .responses
                    .capture(&state_id, reader.now(), wait_budget);
            loop {
                let notified = reader.responses_changed.notified();
                let wait = reader
                    .bookkeeping
                    .borrow()
                    .responses
                    .capture_wait(&capture, reader.now());
                match wait {
                    CaptureWait::Ready => break,
                    CaptureWait::Pause(pause) => {
                        tokio::select! {
                            () = notified => {}
                            () = tokio::time::sleep(pause) => {}
                        }
                    }
                }
            }
            host.ensure_bound()?;
            let (responses, loading) = {
                let bookkeeping = reader.bookkeeping.borrow();
                let responses = bookkeeping
                    .responses
                    .kept(&state_id)
                    .map(|entry| ProtocolJsonResponse {
                        sequence: i64::try_from(entry.sequence).unwrap_or(i64::MAX),
                        url: entry.url.clone(),
                        size: i64::try_from(entry.size).unwrap_or(i64::MAX),
                        content: Bytes::from(entry.content.clone()),
                    })
                    .collect();
                let loading =
                    i64::try_from(bookkeeping.responses.loading(&state_id)).unwrap_or(i64::MAX);
                (responses, loading)
            };
            let (embedded, meta) = Page::new(&mut host, TabHandle::new(handle))
                .embedded_data()
                .await
                .map_err(Failure::Page)?;
            Ok(ProtocolPageData {
                responses,
                embedded,
                loading,
                meta,
            })
        })
        .await
}

pub async fn find_media(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::FindMedia,
) -> Result<Media, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.find_media(&call.target)
    })
}

pub async fn received_media(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::ReceivedMedia,
) -> Result<Option<MediaBody>, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.received_media(&call.url)
    })
}

pub async fn request_media(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::RequestMedia,
) -> Result<MediaBody, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.request_media(&call.url)
    })
}

pub async fn read_page_signals(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::ReadPageSignals,
) -> Result<PageSignals, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.read_page_signals(&call.load)
    })
}

pub async fn read_current_page_signals(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::ReadCurrentPageSignals,
) -> Result<PageSignals, Failure> {
    page_operation!(adapter, request, call.tab_id, |page| {
        page.read_current_page_signals()
    })
}
