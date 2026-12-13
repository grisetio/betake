use std::rc::Rc;

use betake_adapter_protocol::types::{CaptureOrigins, Point as ProtocolPoint};
use betake_adapter_protocol::{Bytes, SecretText, ops};
use betake_firefox::keys::Key as NamedKey;
use betake_firefox::page::{Page, Target};
use betake_firefox::plan::{
    Action, CHOICE_AVOID_MARGIN_PX, GLIDE_AIM_WIDTH_PX, KEY_GAP, Plan, Point, Settling,
    WIDGET_FRAME_URL, WIDGET_READY_DELAY_SECONDS, aim_clear, aim_inside, clear_areas,
    widget_checkbox,
};
use betake_firefox::wire::command::Command;
use betake_firefox::wire::error::ExtensionError;
use betake_firefox::wire::ids::StopToken;
use betake_firefox::wire::json::{Json, Object};

use super::details::{
    CROWDED_LABEL_DETAIL, DRAG_ENDS_DETAIL, INVALID_CHECK_DETAIL, LEAVES_VIEW_DETAIL,
    NOTHING_HELD_DETAIL, OUTSIDE_LOOK_DETAIL, OUTSIDE_VIEW_DETAIL, POINT_OUTSIDE_DETAIL,
    SCROLLED_SINCE_LOOK_DETAIL, UNCHANGED_CHOICE_DETAIL, UNREACHABLE_DETAIL,
    drop_outside_after_scroll,
};
use super::reply::{choice_area, rect, whole};
use super::{
    Aim, ENABLED_STATES, HOVER_STATES, Input, POINTER_STATES, Run, TAB_LIMIT, VISIBLE_STATES,
    client_point, finite, frame_id, protocol_point, scoped, step_object, target_args, target_check,
    truthy,
};
use crate::adapter::Adapter;
use crate::clock::wall_ms;
use crate::failure::Failure;
use crate::reading::AdapterPageHost;
use crate::request::Request;

const SCROLL_TOLERANCE_PX: f64 = 1.0;
const CLIPBOARD_WAIT_MS: u64 = 1500;

pub(crate) enum ClipboardRead {
    Text(Option<SecretText>),
    NotHeadless,
    OriginChanged,
}

fn clipboard_reply(reply: Json) -> Result<ClipboardRead, Failure> {
    let malformed = Failure::Unexpected("the browser returned an invalid clipboard reply");
    let mut fields = reply.into_object().ok_or_else(|| malformed.clone())?;
    let value = match fields.take("text") {
        Some(text) if !text.is_null() => Some(SecretText::new(
            text.into_string().ok_or_else(|| malformed.clone())?,
        )),
        Some(_) => None,
        None if fields.get("cancelled") == Some(&Json::Bool(true)) => {
            return Err(Failure::Cancelled);
        }
        None if fields.get("ok") == Some(&Json::Bool(false))
            && fields.get("not_headless") == Some(&Json::Bool(true)) =>
        {
            return Ok(ClipboardRead::NotHeadless);
        }
        None => return Err(malformed),
    };
    if fields.get("ok") != Some(&Json::Bool(true)) {
        return Err(malformed);
    }
    Ok(ClipboardRead::Text(value))
}

fn invalid(detail: &str) -> Failure {
    Failure::InvalidTarget(detail.to_owned())
}

fn inside(offset: Point, width: f64, height: f64) -> bool {
    0.0 <= offset.x && offset.x <= width && 0.0 <= offset.y && offset.y <= height
}

fn in_view(point: Point, width: f64, height: f64) -> bool {
    inside(point, width - 1.0, height - 1.0)
}

impl Input {
    async fn click_plan(
        &self,
        target: &Target,
        point: Option<ProtocolPoint>,
    ) -> Result<(Plan, Object), Failure> {
        let pointed = self
            .guarded(
                target.frame(),
                self.pointer_target(target, POINTER_STATES, point, Aim::Inside),
            )
            .await?;
        let shown = self.view().await?;
        let aim_width = pointed.rect.width.min(pointed.rect.height);
        let plan = self.plan(|draws, known| {
            let mut plan = Plan::new();
            plan.click(known, pointed.spot, &shown, aim_width, draws);
            plan
        })?;
        Ok((plan, pointed.check))
    }

    async fn press_target(
        &self,
        target: &Target,
        point: Option<ProtocolPoint>,
    ) -> Result<(), Failure> {
        let (plan, check) = self.click_plan(target, point).await?;
        self.mark_visible();
        let run = Run {
            check: Some(check),
            ..Run::on(&[target.frame()])
        };
        self.send_alone(plan, run).await.map(drop)
    }

    pub(crate) async fn capture_clipboard(
        &self,
        page: &mut Page<'_, AdapterPageHost>,
        target: &Target,
        origins: &CaptureOrigins,
    ) -> Result<ClipboardRead, Failure> {
        let (mut plan, check) = match self.click_plan(target, None).await {
            Err(Failure::Extension(ExtensionError::Other(class))) if class == "not_headless" => {
                return Ok(ClipboardRead::NotHeadless);
            }
            other => other?,
        };
        let _turn = self.turn().await?;
        if !page
            .check_capture_origins(target.frame(), origins)
            .await
            .map_err(Failure::Page)?
        {
            return Ok(ClipboardRead::OriginChanged);
        }
        let budget_ms = self.prepare_plan(&mut plan)?;
        let token = StopToken::new(format!("capture-{}", self.request.id.get()));
        let command = Command::InputCaptureClipboard {
            tab: self.tab.clone(),
            frames: [frame_id(target.frame())?].into(),
            steps: plan.steps().iter().map(step_object).collect(),
            check,
            token: token.clone(),
            deadline: finite(wall_ms() as f64 + budget_ms as f64)?,
            wait_ms: Some(CLIPBOARD_WAIT_MS.min(budget_ms)),
        };
        self.mark_visible();
        let outcome = match self.call(command).await {
            Err(failure @ (Failure::Cancelled | Failure::DeadlineExpired)) => {
                let _ = self.channel.request_command(&Command::InputStop { token });
                Err(failure)
            }
            Err(failure) => Err(failure),
            Ok(reply) => clipboard_reply(reply),
        };
        if matches!(outcome, Ok(ClipboardRead::NotHeadless)) {
            return outcome;
        }
        self.finish_plan(&plan, outcome).await
    }

    async fn press_choice_point(&self, target: &Target) -> Result<bool, Failure> {
        let listed = self
            .read(target.frame(), "choiceTargets", target_args(target))
            .await?;
        let areas = match listed.as_array() {
            Some(items) => items.iter().map(choice_area).collect::<Result<_, _>>()?,
            None => Vec::new(),
        };
        let top = self.view().await?;
        let mut crowded = 0;
        for (area, avoid) in &areas {
            if clear_areas(area, avoid, CHOICE_AVOID_MARGIN_PX).is_empty() {
                crowded += 1;
                continue;
            }
            let Some(shown) = area.clip(&top.rect()) else {
                continue;
            };
            let clear = clear_areas(&shown, avoid, CHOICE_AVOID_MARGIN_PX);
            let Some(spot) = self.draw(|draws| aim_clear(&clear, draws))? else {
                continue;
            };
            if !self.covering(target, spot).await?.is_null() {
                continue;
            }
            let aim_width = shown.width.min(shown.height);
            let plan = self.plan(|draws, known| {
                let mut plan = Plan::new();
                plan.click(known, spot, &top, aim_width, draws);
                plan
            })?;
            self.mark_visible();
            let run = Run {
                check: Some(target_check(target, spot, None, true)),
                ..Run::on(&[target.frame()])
            };
            self.send_alone(plan, run).await?;
            return Ok(true);
        }
        if !areas.is_empty() && crowded == areas.len() {
            return Err(invalid(CROWDED_LABEL_DETAIL));
        }
        Ok(false)
    }

    async fn choice(&self, target: &Target) -> Result<Object, Failure> {
        self.read(target.frame(), "choice", target_args(target))
            .await?
            .into_object()
            .ok_or(Failure::Detached)
    }

    async fn press_hidden_choice(&self, target: &Target) -> Result<(), Failure> {
        let mut grace = self.grace();
        self.ready(target, &["enabled"], None, &mut grace).await?;
        let turn = self.turn().await?;
        self.focus_by_keyboard(&turn, target).await?;
        let steps = self
            .read(target.frame(), "radioSteps", target_args(target))
            .await?;
        let steps = whole(Some(&steps))
            .filter(|steps| steps.abs() <= TAB_LIMIT)
            .ok_or_else(|| invalid(UNREACHABLE_DETAIL))?;
        let key = if steps > 0 {
            NamedKey::ARROW_DOWN
        } else {
            NamedKey::ARROW_UP
        };
        let keys = if steps == 0 {
            vec![NamedKey::SPACE]
        } else {
            vec![key; usize::try_from(steps.unsigned_abs()).unwrap_or_default()]
        };
        let plan = self.draw(|draws| {
            let mut plan = Plan::new();
            for key in keys {
                plan.wait(KEY_GAP.sample(draws));
                plan.chord(&[key.into()], draws);
            }
            plan
        })?;
        self.mark_visible();
        self.send(&turn, plan, Run::on(&[target.frame()]))
            .await
            .map(drop)
    }

    async fn choose(&self, target: &Target, checked: bool) -> Result<(), Failure> {
        let choice = self.choice(target).await?;
        if !truthy(&choice, "checkable") {
            return Err(invalid(INVALID_CHECK_DETAIL));
        }
        if choice.get("checked") == Some(&Json::Bool(checked)) {
            return Ok(());
        }
        let hidden = choice.get("hidden").filter(|hidden| !hidden.is_null());
        if hidden.and_then(Json::as_str) == Some("radio") && !checked {
            return Err(invalid(INVALID_CHECK_DETAIL));
        }
        if hidden.is_none() {
            self.press_target(target, None).await?;
        } else if !self.press_choice_point(target).await? {
            self.press_hidden_choice(target).await?;
        }
        let after = self.choice(target).await?;
        if after.get("checked") != Some(&Json::Bool(checked)) {
            return Err(invalid(UNCHANGED_CHOICE_DETAIL));
        }
        Ok(())
    }

    async fn require_look_view(
        &self,
        scroll: ProtocolPoint,
        points: &[ProtocolPoint],
    ) -> Result<betake_firefox::plan::View, Failure> {
        let shown = self.view().await?;
        let scroll = client_point(&scroll);
        if (shown.scroll.x - scroll.x).abs() > SCROLL_TOLERANCE_PX
            || (shown.scroll.y - scroll.y).abs() > SCROLL_TOLERANCE_PX
        {
            return Err(invalid(SCROLLED_SINCE_LOOK_DETAIL));
        }
        if !points
            .iter()
            .all(|point| in_view(client_point(point), shown.width, shown.height))
        {
            return Err(invalid(OUTSIDE_LOOK_DETAIL));
        }
        Ok(shown)
    }

    async fn drag_ends(
        &self,
        source: &Target,
        source_point: Option<ProtocolPoint>,
        destination: Option<&Target>,
        destination_point: Option<ProtocolPoint>,
        offset: Option<ProtocolPoint>,
    ) -> Result<(Point, Point, betake_firefox::plan::View), Failure> {
        let mut grace = self.grace();
        let (found, _, _) = self.ready(source, ENABLED_STATES, None, &mut grace).await?;
        let top = self.view().await?;
        let start = match source_point.as_ref().map(client_point) {
            None => {
                let shown = found.clip(&top.rect()).unwrap_or(found);
                self.draw(|draws| aim_inside(&shown, draws))?
            }
            Some(offset) if inside(offset, found.width, found.height) => {
                Point::new(found.x + offset.x, found.y + offset.y)
            }
            Some(_) => return Err(invalid(POINT_OUTSIDE_DETAIL)),
        };
        let Some(destination) = destination else {
            let offset = client_point(&offset.ok_or(Failure::Unexpected("AssertionError"))?);
            return Ok((
                start,
                Point::new(start.x + offset.x, start.y + offset.y),
                top,
            ));
        };
        let mut grace = self.grace();
        let (landing, _, _) = self
            .ready(destination, VISIBLE_STATES, None, &mut grace)
            .await?;
        let end = match destination_point.as_ref().map(client_point) {
            None => self.draw(|draws| aim_inside(&landing, draws))?,
            Some(offset) if inside(offset, landing.width, landing.height) => {
                Point::new(landing.x + offset.x, landing.y + offset.y)
            }
            Some(_) => return Err(invalid(POINT_OUTSIDE_DETAIL)),
        };
        Ok((start, end, top))
    }
}

pub async fn click(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Click,
) -> Result<(), Failure> {
    let target = scoped(&call.target)?;
    let input = Input::open(&adapter, &request, &call.tab_id)?;
    if call.point.is_none() {
        let choice = input.choice(&target).await?;
        let hidden = choice.get("hidden").is_some_and(|hidden| !hidden.is_null());
        if hidden && !truthy(&choice, "labelled") {
            if !input.press_choice_point(&target).await? {
                input.press_hidden_choice(&target).await?;
            }
            return Ok(());
        }
    }
    input.press_target(&target, call.point).await
}

pub async fn click_at(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::ClickAt,
) -> Result<Option<Bytes>, Failure> {
    let input = Input::open(&adapter, &request, &call.tab_id)?;
    let shown = input
        .require_look_view(call.scroll, std::slice::from_ref(&call.point))
        .await?;
    let spot = shown.on_screen(client_point(&call.point));
    let Some(watch) = call.watch else {
        let plan = input.plan(|draws, known| {
            let mut plan = Plan::new();
            plan.click(known, spot, &shown, GLIDE_AIM_WIDTH_PX, draws);
            plan
        })?;
        input.mark_visible();
        input.send_alone(plan, Run::default()).await?;
        return Ok(None);
    };
    let plan = input.plan(|draws, known| {
        let mut plan = Plan::new();
        plan.glide_to(known, spot, &shown, GLIDE_AIM_WIDTH_PX, draws);
        plan
    })?;
    input.mark_visible();
    input.send_alone(plan, Run::default()).await?;
    let clock = input.clock();
    let settling = input.draw(|draws| Settling::begin(&clock, draws))?;
    let before = input.capture_pixels(&watch).await?;
    let press = input.draw(|draws| settling.press(spot, &clock, draws))?;
    input.send_alone(press, Run::default()).await?;
    Ok(before)
}

pub async fn hover(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Hover,
) -> Result<(), Failure> {
    let target = scoped(&call.target)?;
    let input = Input::open(&adapter, &request, &call.tab_id)?;
    let pointed = input
        .pointer_target(&target, HOVER_STATES, None, Aim::Inside)
        .await?;
    let shown = input.view().await?;
    let aim_width = pointed.rect.width.min(pointed.rect.height);
    let plan = input.plan(|draws, known| {
        let mut plan = Plan::new();
        plan.glide_to(known, pointed.spot, &shown, aim_width, draws);
        plan
    })?;
    input.mark_visible();
    let run = Run {
        check: Some(pointed.check),
        ..Run::on(&[target.frame()])
    };
    input.send_alone(plan, run).await.map(drop)
}

pub async fn check(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Check,
) -> Result<(), Failure> {
    let target = scoped(&call.target)?;
    Input::open(&adapter, &request, &call.tab_id)?
        .choose(&target, true)
        .await
}

pub async fn uncheck(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Uncheck,
) -> Result<(), Failure> {
    let target = scoped(&call.target)?;
    Input::open(&adapter, &request, &call.tab_id)?
        .choose(&target, false)
        .await
}

pub async fn drag_at(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::DragAt,
) -> Result<(), Failure> {
    let input = Input::open(&adapter, &request, &call.tab_id)?;
    let shown = input
        .require_look_view(call.scroll, &[call.start.clone(), call.end.clone()])
        .await?;
    let start = shown.on_screen(client_point(&call.start));
    let end = shown.on_screen(client_point(&call.end));
    let plan = input.plan(|draws, known| {
        let mut plan = Plan::new();
        plan.drag(known, start, end, &shown, call.hold, draws);
        plan
    })?;
    input.mark_visible();
    if call.hold {
        input.send_holding(plan, &[], Some(call.end)).await
    } else {
        input.send_alone(plan, Run::default()).await.map(drop)
    }
}

pub async fn drag_held(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::DragHeld,
) -> Result<(), Failure> {
    let start = adapter
        .input
        .borrow()
        .held(&call.tab_id)
        .ok_or_else(|| invalid(NOTHING_HELD_DETAIL))?;
    let input = Input::open(&adapter, &request, &call.tab_id)?;
    let shown = match call.scroll {
        None => {
            let shown = input.view().await?;
            if !in_view(client_point(&call.end), shown.width, shown.height) {
                return Err(invalid(LEAVES_VIEW_DETAIL));
            }
            shown
        }
        Some(scroll) => {
            input
                .require_look_view(scroll, std::slice::from_ref(&call.end))
                .await?
        }
    };
    let from = shown.on_screen(client_point(&start));
    let to = shown.on_screen(client_point(&call.end));
    let plan = input.draw(|draws| {
        let mut plan = Plan::new();
        plan.drag_along(from, to, call.hold, draws);
        plan
    })?;
    input.mark_visible();
    let holding = call.hold.then_some(call.end);
    input.send_holding(plan, &[], holding).await
}

pub async fn release_drag(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::ReleaseDrag,
) -> Result<Option<Bytes>, Failure> {
    let held = adapter
        .input
        .borrow()
        .held(&call.tab_id)
        .ok_or_else(|| invalid(NOTHING_HELD_DETAIL))?;
    let input = Input::open(&adapter, &request, &call.tab_id)?;
    let shown = input.view().await?;
    input.mark_visible();
    let before = match &call.watch {
        Some(watch) => input.capture_pixels(watch).await?,
        None => None,
    };
    let point = shown.on_screen(client_point(&held));
    let mut plan = Plan::new();
    plan.add(Action::Up {
        point,
        button: None,
    });
    input.send_holding(plan, &[], None).await?;
    Ok(before)
}

pub async fn drag(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Drag,
) -> Result<(), Failure> {
    let source = scoped(&call.target)?;
    let landing = call.destination.as_ref().map(scoped).transpose()?;
    if landing.is_none() == call.offset.is_none() {
        return Err(invalid(DRAG_ENDS_DETAIL));
    }
    let input = Input::open(&adapter, &request, &call.tab_id)?;
    let ends = || {
        input.drag_ends(
            &source,
            call.source_point.clone(),
            landing.as_ref(),
            call.destination_point.clone(),
            call.offset.clone(),
        )
    };
    let (mut start, mut end, mut top) = ends().await?;
    if !(top.rect().contains(start) && top.rect().contains(end)) {
        let before = top.scroll;
        input.reveal(&source).await?;
        (start, end, top) = ends().await?;
        if !top.rect().contains(end) {
            return Err(Failure::InvalidTarget(drop_outside_after_scroll(
                before, top.scroll,
            )));
        }
        if !top.rect().contains(start) {
            return Err(invalid(OUTSIDE_VIEW_DETAIL));
        }
    }
    let plan = input.plan(|draws, known| {
        let mut plan = Plan::new();
        plan.drag(known, start, end, &top, call.hold, draws);
        plan
    })?;
    input.mark_visible();
    let frames: Vec<i64> = match &landing {
        None => vec![source.frame()],
        Some(landing) => vec![source.frame(), landing.frame()],
    };
    if call.hold {
        let held = protocol_point(Point::new(end.x - top.screen.x, end.y - top.screen.y))?;
        input.send_holding(plan, &frames, Some(held)).await
    } else {
        input.send_alone(plan, Run::on(&frames)).await.map(drop)
    }
}

pub async fn click_challenge_checkbox(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::ClickChallengeCheckbox,
) -> Result<bool, Failure> {
    let input = Input::open(&adapter, &request, &call.tab_id)?;
    let found = input.read_frames("checkbox", Object::new()).await?;
    let ordered = found
        .iter()
        .filter(|(frame, _)| *frame != 0)
        .chain(found.iter().filter(|(frame, _)| *frame == 0));
    let mut aimed = None;
    for (frame, value) in ordered {
        if let Some(fields) = value.as_object() {
            let found = fields.get("box").ok_or(Failure::Unexpected("KeyError"))?;
            aimed = Some((rect(Some(found))?, *frame));
            break;
        }
    }
    if aimed.is_none() {
        let widgets = input
            .read(
                0,
                "widgets",
                Object::new().with("pattern", WIDGET_FRAME_URL),
            )
            .await?;
        for widget in widgets.as_array().unwrap_or_default() {
            let fields = widget.as_object().ok_or(Failure::Unexpected("TypeError"))?;
            let frame_box = rect(Some(
                fields.get("box").ok_or(Failure::Unexpected("KeyError"))?,
            ))?;
            if let Some(inner) = widget_checkbox(&frame_box) {
                let (low, high) = WIDGET_READY_DELAY_SECONDS;
                input
                    .sleep_seconds(input.draw(|draws| draws.uniform(low, high))?)
                    .await?;
                aimed = Some((inner, 0));
                break;
            }
        }
    }
    let Some((found, frame)) = aimed else {
        return Ok(false);
    };
    let shown = input.view().await?;
    let spot = input.draw(|draws| aim_inside(&found, draws))?;
    if !shown.rect().contains(spot) {
        return Ok(false);
    }
    let aim_width = found.width.min(found.height);
    let plan = input.plan(|draws, known| {
        let mut plan = Plan::new();
        plan.click(known, spot, &shown, aim_width, draws);
        plan
    })?;
    input.send_alone(plan, Run::on(&[frame])).await?;
    Ok(true)
}
