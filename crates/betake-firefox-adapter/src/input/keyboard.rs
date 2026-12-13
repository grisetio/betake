use std::rc::Rc;
use std::time::Duration;

use betake_adapter_protocol::{ElementTarget, ops};
use betake_firefox::keys::{
    Key as NamedKey, SegmentedKind, dropdown_keys, segment_keys, typeahead_prefix,
};
use betake_firefox::page::{Page, Target};
use betake_firefox::plan::{self, Draws, KEY_GAP, PAUSE_BEFORE_KEYS, Pace, Plan, Point};
use betake_firefox::wire::command::Command;
use betake_firefox::wire::error::ExtensionError;
use betake_firefox::wire::json::{Json, Object};

use super::details::{
    DROPDOWN_MISSED_DETAIL, DROPDOWN_UNOPENED_DETAIL, FOCUS_KEPT_DETAIL, FOCUS_LEFT_PAGE_DETAIL,
    FOCUS_MISSED_DETAIL, INVALID_SELECT_DETAIL, MISSING_OPTION_DETAIL, UNCHANGED_CHOICE_DETAIL,
    UNREACHABLE_DETAIL, UNTYPABLE_TARGET_DETAIL,
};
use super::reply::{
    content_value, leading_segment, number, rect, segment_facts, segment_failure, whole,
};
use super::{
    Aim, EDITABLE_STATES, ENABLED_STATES, Input, InputTurn, Run, TAB_LIMIT, WAIT_POLL, editing,
    frame_id, point_json, scoped, target_args, truthy,
};
use crate::adapter::Adapter;
use crate::clock::Stopwatch;
use crate::failure::Failure;
use crate::reading::AdapterPageHost;
use crate::request::Request;

const DROPDOWN_OPEN: Duration = Duration::from_secs(2);
const DROPDOWN_COMMIT: Duration = Duration::from_secs(2);
const DROPDOWN_KEY_BURST: usize = 40;
const DROPDOWN_TYPEAHEAD_SAVING: usize = 4;

fn invalid(detail: &str) -> Failure {
    Failure::InvalidTarget(detail.to_owned())
}

fn planned(keys: &[NamedKey]) -> Vec<plan::Key> {
    keys.iter().copied().map(plan::Key::from).collect()
}

enum Typing {
    Replace(String),
    Append(String),
    Segments(Option<String>),
    Chord(Vec<plan::Key>),
}

impl Typing {
    fn plan(&self, plan: &mut Plan, pause: f64, frame: i64, draws: &mut dyn Draws) {
        let editing = editing();
        match self {
            Self::Replace(text) => {
                if !text.is_empty() {
                    plan.copy(text, Some(frame));
                }
                plan.wait(pause);
                plan.chord(&planned(&editing.select_all()), draws);
                plan.wait(KEY_GAP.sample(draws));
                if text.is_empty() {
                    plan.chord(&planned(&[NamedKey::BACKSPACE]), draws);
                } else {
                    plan.paste(Some(frame), &[], &editing, draws);
                }
            }
            Self::Append(text) => {
                plan.wait(pause);
                plan.chord(&planned(&editing.to_end()), draws);
                plan.wait(KEY_GAP.sample(draws));
                plan.type_text(text, &editing, draws);
            }
            Self::Segments(keys) => {
                plan.wait(pause);
                match keys {
                    None => plan.chord(&planned(&editing.clear_segments()), draws),
                    Some(keys) => plan.type_text(keys, &editing, draws),
                }
            }
            Self::Chord(keys) => {
                plan.wait(pause);
                plan.chord(keys, draws);
            }
        }
    }
}

fn token(replacement: Option<Target>) -> Result<Option<ElementTarget>, Failure> {
    replacement
        .map(|target| target.token().ok_or(Failure::Unexpected("ValueError")))
        .transpose()
}

impl Input {
    pub(super) async fn focus_by_keyboard(
        &self,
        turn: &InputTurn<'_>,
        target: &Target,
    ) -> Result<(), Failure> {
        let distance = self
            .read(target.frame(), "tabDistance", target_args(target))
            .await?;
        if number(&distance) == Some(0.0) {
            return Ok(());
        }
        let distance = whole(Some(&distance))
            .filter(|distance| distance.abs() <= TAB_LIMIT)
            .ok_or_else(|| invalid(UNREACHABLE_DETAIL))?;
        let mut forward = distance > 0;
        let mut turned = false;
        self.mark_visible();
        for _ in 0..TAB_LIMIT {
            let keys = if forward {
                planned(&[NamedKey::TAB])
            } else {
                planned(&[NamedKey::SHIFT, NamedKey::TAB])
            };
            let plan = self.draw(|draws| {
                let mut plan = Plan::new();
                plan.wait(KEY_GAP.sample(draws));
                plan.chord(&keys, draws);
                plan
            })?;
            self.send(turn, plan, Run::on(&[target.frame()])).await?;
            let reached = self
                .read(target.frame(), "tabDistance", target_args(target))
                .await?;
            if number(&reached) == Some(0.0) {
                return Ok(());
            }
            if !self.read(0, "focused", Object::new()).await?.is_truthy() {
                return Err(invalid(FOCUS_LEFT_PAGE_DETAIL));
            }
            if let Some(reached) = whole(Some(&reached))
                && (reached > 0) != forward
            {
                if turned {
                    return Err(invalid(UNREACHABLE_DETAIL));
                }
                turned = true;
                forward = !forward;
            }
        }
        Err(invalid(UNREACHABLE_DETAIL))
    }

    async fn typing_focus(
        &self,
        target: &Target,
        spot: Point,
        stand_in: Option<Object>,
    ) -> Result<Option<Target>, Failure> {
        let stood_in = stand_in.is_some();
        let focus = self
            .read(
                target.frame(),
                "typingFocus",
                target_args(target)
                    .with("point", point_json(spot))
                    .with("standIn", stand_in),
            )
            .await?;
        let fields = focus.as_object();
        let is = |name: &str| fields.and_then(|fields| fields.get(name)) == Some(&Json::Bool(true));
        if !is("focused") {
            if is("detached") {
                return Err(Failure::Detached);
            }
            if is("kept") {
                return Err(invalid(FOCUS_KEPT_DETAIL));
            }
            return Err(invalid(FOCUS_MISSED_DETAIL));
        }
        let marker = fields
            .and_then(|fields| fields.get("replacement"))
            .filter(|marker| !marker.is_null());
        let Some(marker) = marker else {
            return Ok(None);
        };
        let marker = marker
            .as_object()
            .filter(|_| stood_in)
            .ok_or_else(|| invalid(FOCUS_MISSED_DETAIL))?;
        match (marker.text("$element"), marker.text("$document")) {
            (Some(handle), Some(document)) => {
                Ok(Some(Target::new(target.frame(), document, handle)))
            }
            (Some(_) | None, _) => Err(invalid(FOCUS_MISSED_DETAIL)),
        }
    }

    async fn click_editable(
        &self,
        target: &Target,
        kind: Option<&str>,
        aim: Aim,
    ) -> Result<(InputTurn<'_>, Stopwatch, Option<Target>), Failure> {
        let pointed = self
            .pointer_target(target, EDITABLE_STATES, None, aim)
            .await?;
        let turn = self.turn().await?;
        let shown = self.view().await?;
        let aim_width = pointed.rect.width.min(pointed.rect.height);
        let press = self.plan(|draws, known| {
            let mut plan = Plan::new();
            plan.click(known, pointed.spot, &shown, aim_width, draws);
            plan
        })?;
        self.mark_visible();
        let run = Run {
            check: Some(pointed.check),
            note_focus: kind.map(|_| target.frame()),
            ..Run::on(&[target.frame()])
        };
        let ran = self.send(&turn, press, run).await?;
        let pressed = Stopwatch::start();
        let stand_in = kind.and_then(|kind| {
            let before = ran.as_object()?.get("focusBefore")?;
            Some(
                Object::new()
                    .with("kind", kind)
                    .with("before", before.clone()),
            )
        });
        let replacement = self.typing_focus(target, pointed.spot, stand_in).await?;
        Ok((turn, pressed, replacement))
    }

    async fn focus_editable(
        &self,
        target: &Target,
        typing: Typing,
        kind: Option<&str>,
        aim: Aim,
    ) -> Result<Option<Target>, Failure> {
        let (turn, pressed, replacement) = self.click_editable(target, kind, aim).await?;
        let plan = self.draw(|draws| {
            let mut plan = Plan::new();
            let pause =
                (PAUSE_BEFORE_KEYS.sample(draws) - pressed.elapsed().as_secs_f64()).max(0.0);
            typing.plan(&mut plan, pause, target.frame(), draws);
            plan
        })?;
        let run = Run {
            focus: Some(replacement.clone().unwrap_or_else(|| target.clone())),
            ..Run::on(&[target.frame()])
        };
        self.send(&turn, plan, run).await?;
        Ok(replacement)
    }

    pub(crate) async fn type_digit(
        &self,
        page: &mut Page<'_, AdapterPageHost>,
        field: &ElementTarget,
        digit: char,
    ) -> Result<Option<ElementTarget>, Failure> {
        let target = scoped(field)?;
        let turn = self.turn().await?;
        let state = page
            .otp_box(&target)
            .await
            .map_err(Failure::Page)?
            .ok_or(Failure::Detached)?;
        let (turn, replacement, state) = if state.focused {
            (turn, None, state)
        } else {
            drop(turn);
            let kind = self.typable(&target).await?;
            let (turn, _, replacement) = self
                .click_editable(&target, Some(&kind), Aim::Inside)
                .await?;
            let state = page
                .otp_box(replacement.as_ref().unwrap_or(&target))
                .await
                .map_err(Failure::Page)?
                .ok_or(Failure::Detached)?;
            if !state.focused {
                return Err(invalid(FOCUS_MISSED_DETAIL));
            }
            (turn, replacement, state)
        };
        let run = Run {
            focus: Some(replacement.clone().unwrap_or_else(|| target.clone())),
            ..Run::on(&[target.frame()])
        };
        self.mark_visible();
        if state.occupied {
            let clear = self.draw(|draws| {
                let mut plan = Plan::new();
                Typing::Replace(String::new()).plan(&mut plan, 0.0, target.frame(), draws);
                plan
            })?;
            self.send(&turn, clear, run.clone()).await?;
        }
        let key = self.draw(|draws| {
            let mut plan = Plan::new();
            plan.character(digit, &editing(), draws);
            plan
        })?;
        self.send(&turn, key, run).await?;
        token(replacement)
    }

    async fn typable(&self, target: &Target) -> Result<String, Failure> {
        let kind = self
            .read(target.frame(), "typable", target_args(target))
            .await?;
        kind.as_str()
            .map(str::to_owned)
            .ok_or_else(|| invalid(UNTYPABLE_TARGET_DETAIL))
    }

    async fn key_segments(
        &self,
        target: &Target,
        text: &str,
        kind: &str,
    ) -> Result<Option<Target>, Failure> {
        let reply = self
            .call(Command::InputSegments {
                tab: self.tab.clone(),
                frame: frame_id(target.frame())?,
                target: target.marker(),
            })
            .await?;
        let reply = content_value(reply)?;
        let facts = segment_facts(&reply)?.ok_or_else(|| invalid(UNTYPABLE_TARGET_DETAIL))?;
        let keys = if text.is_empty() {
            None
        } else {
            let segments = facts.segments().map_err(segment_failure)?;
            Some(segment_keys(facts.kind, text, &segments).map_err(segment_failure)?)
        };
        let lead = leading_segment(&reply)?;
        self.focus_editable(target, Typing::Segments(keys), Some(kind), Aim::Lead(lead))
            .await
    }

    async fn type_into(
        &self,
        target: &Target,
        text: &str,
        typing: Typing,
    ) -> Result<Option<Target>, Failure> {
        let kind = self.typable(target).await?;
        if SegmentedKind::named(&kind).is_some() {
            return self.key_segments(target, text, &kind).await;
        }
        self.focus_editable(target, typing, Some(&kind), Aim::Inside)
            .await
    }

    async fn key_dropdown(
        &self,
        turn: &InputTurn<'_>,
        target: &Target,
        keys: &[NamedKey],
        pace: Pace,
        dropdown: bool,
    ) -> Result<(), Failure> {
        let plan = self.draw(|draws| {
            let mut plan = Plan::new();
            for key in keys {
                plan.wait(pace.sample(draws));
                plan.chord(&[plan::Key::from(*key)], draws);
            }
            plan
        })?;
        self.mark_visible();
        let run = Run {
            dropdown,
            ..Run::on(&[target.frame()])
        };
        self.send(turn, plan, run).await.map(drop)
    }

    async fn dropdown(&self) -> Result<(bool, Option<i64>), Failure> {
        let reply = self
            .call(Command::InputDropdown {
                tab: self.tab.clone(),
            })
            .await?;
        let Some(fields) = reply.as_object() else {
            return Ok((false, None));
        };
        let open = fields.get("open") == Some(&Json::Bool(true));
        Ok((open, whole(fields.get("active"))))
    }

    async fn opened_dropdown(&self) -> Result<Option<i64>, Failure> {
        let waiting = Stopwatch::start();
        loop {
            let (opened, active) = self.dropdown().await?;
            if opened {
                return Ok(active);
            }
            if waiting.elapsed() >= DROPDOWN_OPEN {
                return Err(invalid(DROPDOWN_UNOPENED_DETAIL));
            }
            self.sleep(WAIT_POLL).await?;
        }
    }

    async fn option(&self, target: &Target, value: &str) -> Result<Json, Failure> {
        self.read(
            target.frame(),
            "option",
            target_args(target).with("value", value),
        )
        .await
    }

    async fn choose_from_dropdown(
        &self,
        target: &Target,
        index: i64,
        selected: Option<i64>,
        choices: &[(i64, String)],
    ) -> Result<(), Failure> {
        let order: Vec<i64> = choices.iter().map(|(choice, _)| *choice).collect();
        let labelled: Vec<(i64, &str)> = choices
            .iter()
            .map(|(choice, label)| (*choice, label.as_str()))
            .collect();
        let route = |active: Option<i64>| dropdown_keys(&order, active, index).unwrap_or_default();
        let turn = self.turn().await?;
        self.focus_by_keyboard(&turn, target).await?;
        let opener = if selected.is_some_and(|selected| index > selected) {
            NamedKey::ARROW_DOWN
        } else {
            NamedKey::ARROW_UP
        };
        self.key_dropdown(&turn, target, &[opener], PAUSE_BEFORE_KEYS, false)
            .await?;
        let mut active = self.opened_dropdown().await?;
        if let Some(prefix) = typeahead_prefix(&labelled, index)
            && prefix.chars().count() + DROPDOWN_TYPEAHEAD_SAVING < route(active).len()
        {
            let keyboard = editing();
            let plan = self.draw(|draws| {
                let mut plan = Plan::new();
                plan.wait(PAUSE_BEFORE_KEYS.sample(draws));
                plan.type_text(&prefix, &keyboard, draws);
                plan
            })?;
            self.mark_visible();
            let run = Run {
                dropdown: true,
                ..Run::on(&[target.frame()])
            };
            self.send(&turn, plan, run).await?;
            active = self.opened_dropdown().await?;
        }
        for burst in route(active).chunks(DROPDOWN_KEY_BURST) {
            self.key_dropdown(&turn, target, burst, KEY_GAP, true)
                .await?;
        }
        let (opened, active) = self.dropdown().await?;
        if !opened {
            return Err(Failure::InvalidTarget(
                ExtensionError::DropdownClosed.to_string(),
            ));
        }
        let finish = if active == Some(index) {
            NamedKey::ENTER
        } else {
            NamedKey::ESCAPE
        };
        self.key_dropdown(&turn, target, &[finish], PAUSE_BEFORE_KEYS, true)
            .await?;
        if active != Some(index) {
            return Err(invalid(DROPDOWN_MISSED_DETAIL));
        }
        Ok(())
    }
}

fn dropdown_choices(choices: Option<&Json>) -> Vec<(i64, String)> {
    choices
        .and_then(Json::as_array)
        .unwrap_or_default()
        .iter()
        .filter_map(|choice| {
            let fields = choice.as_object()?;
            Some((
                whole(fields.get("index"))?,
                fields.text("label")?.to_owned(),
            ))
        })
        .collect()
}

pub async fn fill(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Fill,
) -> Result<Option<ElementTarget>, Failure> {
    let target = scoped(&call.target)?;
    let input = Input::open(&adapter, &request, &call.tab_id)?;
    let typing = Typing::Replace(call.text.clone());
    token(input.type_into(&target, &call.text, typing).await?)
}

pub async fn type_text(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::TypeText,
) -> Result<Option<ElementTarget>, Failure> {
    let target = scoped(&call.target)?;
    let input = Input::open(&adapter, &request, &call.tab_id)?;
    let typing = Typing::Append(call.text.clone());
    token(input.type_into(&target, &call.text, typing).await?)
}

pub async fn press(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Press,
) -> Result<(), Failure> {
    let chord = editing()
        .page_chord(&call.key)
        .map_err(|error| Failure::InvalidTarget(error.to_string()))?;
    let keys: Vec<plan::Key> = chord.keys().map(plan::Key::from).collect();
    let Some(token) = &call.target else {
        let input = Input::open(&adapter, &request, &call.tab_id)?;
        let plan = input.draw(|draws| {
            let mut plan = Plan::new();
            plan.chord(&keys, draws);
            plan
        })?;
        input.mark_visible();
        return input.send_alone(plan, Run::default()).await.map(drop);
    };
    let target = scoped(token)?;
    let input = Input::open(&adapter, &request, &call.tab_id)?;
    let mut grace = input.grace();
    input
        .ready(&target, ENABLED_STATES, None, &mut grace)
        .await?;
    let control = input
        .read(target.frame(), "control", target_args(&target))
        .await?
        .into_object()
        .ok_or(Failure::Detached)?;
    if truthy(&control, "focused") && truthy(&control, "documentFocused") {
        let plan = input.draw(|draws| {
            let mut plan = Plan::new();
            plan.chord(&keys, draws);
            plan
        })?;
        input.mark_visible();
        return input
            .send_alone(plan, Run::on(&[target.frame()]))
            .await
            .map(drop);
    }
    let editable = input
        .read(
            target.frame(),
            "actionable",
            target_args(&target).with("states", Json::Array(vec![Json::from("editable")])),
        )
        .await?;
    if editable
        .as_object()
        .is_some_and(|fields| truthy(fields, "ready"))
    {
        input
            .focus_editable(&target, Typing::Chord(keys), None, Aim::Inside)
            .await?;
        return Ok(());
    }
    let turn = input.turn().await?;
    input.focus_by_keyboard(&turn, &target).await?;
    let plan = input.draw(|draws| {
        let mut plan = Plan::new();
        plan.wait(KEY_GAP.sample(draws));
        plan.chord(&keys, draws);
        plan
    })?;
    input.mark_visible();
    input
        .send(&turn, plan, Run::on(&[target.frame()]))
        .await
        .map(drop)
}

pub async fn select(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Select,
) -> Result<(), Failure> {
    let target = scoped(&call.target)?;
    let input = Input::open(&adapter, &request, &call.tab_id)?;
    let option = input.option(&target, &call.value).await?;
    let option = option
        .as_object()
        .filter(|option| truthy(option, "select"))
        .ok_or_else(|| invalid(INVALID_SELECT_DETAIL))?;
    let index = whole(option.get("index"))
        .filter(|index| *index >= 0)
        .ok_or_else(|| invalid(MISSING_OPTION_DETAIL))?;
    let mut grace = input.grace();
    input
        .ready(&target, ENABLED_STATES, None, &mut grace)
        .await?;
    if truthy(option, "listbox") {
        input.reveal(&target).await?;
        let refreshed = input.option(&target, &call.value).await?;
        let listed = refreshed
            .as_object()
            .and_then(|refreshed| refreshed.get("box"))
            .filter(|listed| !listed.is_null())
            .ok_or_else(|| invalid(MISSING_OPTION_DETAIL))?;
        let listed = rect(Some(listed))?;
        let spot = input.draw(|draws| betake_firefox::plan::aim_inside(&listed, draws))?;
        let shown = input.view().await?;
        let plan = input.plan(|draws, known| {
            let mut plan = Plan::new();
            plan.click(known, spot, &shown, listed.height, draws);
            plan
        })?;
        input.mark_visible();
        return input
            .send_alone(plan, Run::on(&[target.frame()]))
            .await
            .map(drop);
    }
    let selected = whole(option.get("selectedIndex"));
    if selected == Some(index) {
        return Ok(());
    }
    let choices = dropdown_choices(option.get("choices"));
    if !choices.iter().any(|(choice, _)| *choice == index) {
        return Err(invalid(MISSING_OPTION_DETAIL));
    }
    input
        .choose_from_dropdown(&target, index, selected, &choices)
        .await?;
    let waiting = Stopwatch::start();
    loop {
        let chosen = input.option(&target, &call.value).await?;
        let chosen = chosen
            .as_object()
            .and_then(|chosen| whole(chosen.get("selectedIndex")));
        if chosen == Some(index) {
            return Ok(());
        }
        if waiting.elapsed() >= DROPDOWN_COMMIT {
            return Err(invalid(UNCHANGED_CHOICE_DETAIL));
        }
        input.sleep(WAIT_POLL).await?;
    }
}
