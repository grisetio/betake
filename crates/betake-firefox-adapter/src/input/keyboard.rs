use std::rc::Rc;
use std::time::Duration;

use betake_adapter_protocol::{ElementTarget, ops};
use betake_firefox::keys::{
    Key as NamedKey, SegmentedKind, dropdown_keys, segment_keys, typeahead_prefix,
};
use betake_firefox::page::{Page, Target};
use betake_firefox::plan::{self, Draws, KEY_GAP, PAUSE_BEFORE_KEYS, Plan, Point};
use betake_firefox::wire::command::Command;
use betake_firefox::wire::error::ExtensionError;
use betake_firefox::wire::json::{Json, Object};
use betake_page::{FocusBlock, FocusReach};

use super::details::{
    DROPDOWN_RESTLESS_DETAIL, DROPDOWN_UNOPENED_DETAIL, FOCUS_KEPT_DETAIL, FOCUS_MISSED_DETAIL,
    INVALID_SELECT_DETAIL, MISSING_OPTION_DETAIL, RESET_CHOICE_DETAIL, UNTYPABLE_TARGET_DETAIL,
};
use super::reply::{content_value, leading_segment, rect, segment_facts, segment_failure, whole};
use super::{
    Aim, CHOICE_COMMIT, EDITABLE_STATES, ENABLED_STATES, FocusHolder, Input, InputTurn, Run,
    WAIT_POLL, editing, frame_id, point_json, scoped, target_args, truthy,
};
use crate::adapter::Adapter;
use crate::clock::Stopwatch;
use crate::failure::Failure;
use crate::reading::AdapterPageHost;
use crate::request::Request;

const TAB_LIMIT: i64 = 24;
const DROPDOWN_OPEN: Duration = Duration::from_secs(2);
const DROPDOWN_OPENINGS: usize = 2;
const DROPDOWN_ROUNDS: usize = 8;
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

fn marked(frame: i64, marker: &Object) -> Option<Target> {
    Some(Target::new(
        frame,
        marker.text("$document")?,
        marker.text("$element")?,
    ))
}

struct Listed {
    index: i64,
    selected: Option<i64>,
    choices: Vec<(i64, String)>,
}

impl Listed {
    fn read(option: &Object) -> Result<Self, Failure> {
        let choices = dropdown_choices(option.get("choices"));
        let index = whole(option.get("index"))
            .filter(|index| choices.iter().any(|(choice, _)| choice == index))
            .ok_or_else(|| invalid(MISSING_OPTION_DETAIL))?;
        Ok(Self {
            index,
            selected: whole(option.get("selectedIndex")),
            choices,
        })
    }

    fn chosen(&self) -> bool {
        self.selected == Some(self.index)
    }

    fn opener(&self) -> Vec<NamedKey> {
        let arrow = if self.selected.is_some_and(|selected| self.index > selected) {
            NamedKey::ARROW_DOWN
        } else {
            NamedKey::ARROW_UP
        };
        if cfg!(target_os = "macos") {
            vec![arrow]
        } else {
            vec![NamedKey::ALT, arrow]
        }
    }

    fn route(&self, active: Option<i64>) -> Vec<NamedKey> {
        let order: Vec<i64> = self.choices.iter().map(|(choice, _)| *choice).collect();
        dropdown_keys(&order, active, self.index).unwrap_or_default()
    }

    fn prefix_shorter_than(&self, route: usize) -> Option<String> {
        let labelled: Vec<(i64, &str)> = self
            .choices
            .iter()
            .map(|(choice, label)| (*choice, label.as_str()))
            .collect();
        typeahead_prefix(&labelled, self.index)
            .filter(|prefix| prefix.chars().count() + DROPDOWN_TYPEAHEAD_SAVING < route)
    }
}

fn token(replacement: Option<Target>) -> Result<Option<ElementTarget>, Failure> {
    replacement
        .map(|target| target.token().ok_or(Failure::Unexpected("ValueError")))
        .transpose()
}

impl Input {
    pub(super) async fn focus_control(
        &self,
        turn: &InputTurn<'_>,
        target: &Target,
        reach: FocusReach,
    ) -> Result<FocusHolder, Failure> {
        self.activate(turn).await?;
        if let Some(holder) = self.tab_to(turn, target).await? {
            return Ok(FocusHolder {
                target: holder,
                exact: false,
            });
        }
        self.activate(turn).await?;
        self.take_focus(target, reach).await
    }

    async fn tab_distance(
        &self,
        target: &Target,
    ) -> Result<Option<(i64, Option<Target>)>, Failure> {
        let reply = self
            .read(target.frame(), "tabDistance", target_args(target))
            .await?;
        if let Some(fields) = reply.as_object() {
            let Some(distance) = whole(fields.get("distance")) else {
                return Ok(None);
            };
            let holder = fields
                .get("holder")
                .and_then(Json::as_object)
                .and_then(|marker| marked(target.frame(), marker));
            return Ok(Some((distance, holder)));
        }
        Ok(whole(Some(&reply)).map(|distance| (distance, None)))
    }

    async fn tab_to(
        &self,
        turn: &InputTurn<'_>,
        target: &Target,
    ) -> Result<Option<Target>, Failure> {
        let Some((mut distance, mut holder)) = self
            .tab_distance(target)
            .await?
            .filter(|(distance, _)| distance.abs() <= TAB_LIMIT)
        else {
            return Ok(None);
        };
        let mut turned = false;
        while distance != 0 {
            let keys = if distance > 0 {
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
            self.mark_visible();
            self.send(turn, plan, Run::on(&[target.frame()])).await?;
            let Some((left, next_holder)) = self.tab_distance(target).await? else {
                return Ok(None);
            };
            let overshot = left.signum() == -distance.signum();
            if (overshot && turned) || (!overshot && left.abs() >= distance.abs()) {
                return Ok(None);
            }
            turned = turned || overshot;
            distance = left;
            holder = next_holder;
        }
        Ok(Some(holder.unwrap_or_else(|| target.clone())))
    }

    async fn take_focus(&self, target: &Target, reach: FocusReach) -> Result<FocusHolder, Failure> {
        self.mark_visible();
        let taken = self
            .read(
                target.frame(),
                "takeFocus",
                target_args(target).with("around", reach.around()),
            )
            .await?;
        let fields = taken.as_object().ok_or(Failure::Unexpected("TypeError"))?;
        if let Some(kind) = fields.text("blocked") {
            let block = FocusBlock::named(kind, fields.text("by"), reach)
                .ok_or(Failure::Unexpected("ValueError"))?;
            return Err(Failure::InvalidTarget(block.to_string()));
        }
        let holder = fields
            .get("holder")
            .and_then(Json::as_object)
            .and_then(|marker| marked(target.frame(), marker))
            .ok_or(Failure::Unexpected("KeyError"))?;
        Ok(FocusHolder {
            target: holder,
            exact: truthy(fields, "exact"),
        })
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
        marker
            .as_object()
            .filter(|_| stood_in)
            .and_then(|marker| marked(target.frame(), marker))
            .map(Some)
            .ok_or_else(|| invalid(FOCUS_MISSED_DETAIL))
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
        if let Typing::Replace(text) = &typing
            && kind == Some("editor")
            && self
                .read(target.frame(), "editorFocused", target_args(target))
                .await?
                == Json::Bool(true)
        {
            self.ready(
                target,
                &["visible", "enabled", "editable"],
                None,
                &mut self.grace(),
            )
            .await?;
            let turn = self.turn().await?;
            self.fill_editor(&turn, target, text).await?;
            return Ok(None);
        }
        let (turn, pressed, replacement) = self.click_editable(target, kind, aim).await?;
        let effective = replacement.as_ref().unwrap_or(target);
        if let Typing::Replace(text) = &typing {
            let swapped_to_editor = kind == Some("lines")
                && replacement.is_some()
                && self.typable(effective).await? == "editor";
            if kind == Some("editor") || swapped_to_editor {
                self.fill_editor(&turn, effective, text).await?;
                return Ok(replacement);
            }
        }
        let plan = self.draw(|draws| {
            let mut plan = Plan::new();
            let pause =
                (PAUSE_BEFORE_KEYS.sample(draws) - pressed.elapsed().as_secs_f64()).max(0.0);
            typing.plan(&mut plan, pause, target.frame(), draws);
            plan
        })?;
        let run = Run {
            focus: Some(FocusHolder {
                target: effective.clone(),
                exact: false,
            }),
            ..Run::on(&[target.frame()])
        };
        self.send(&turn, plan, run).await?;
        Ok(replacement)
    }

    async fn fill_editor(
        &self,
        turn: &InputTurn<'_>,
        target: &Target,
        text: &str,
    ) -> Result<(), Failure> {
        let mut plan = Plan::new();
        plan.add(plan::Action::ReplaceEditor {
            text: text.to_owned(),
        });
        let run = Run {
            focus: Some(FocusHolder {
                target: target.clone(),
                exact: false,
            }),
            ..Run::on(&[target.frame()])
        };
        self.mark_visible();
        let ran = self.send(turn, plan, run).await?;
        if ran.as_object().and_then(|fields| fields.get("edited")) != Some(&Json::Bool(true)) {
            return Err(invalid(
                "the editor lost focus or refused the edit; run look again",
            ));
        }
        Ok(())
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
            focus: Some(FocusHolder {
                target: replacement.clone().unwrap_or_else(|| target.clone()),
                exact: false,
            }),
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

    async fn dropdown_opened(&self) -> Result<bool, Failure> {
        let waiting = Stopwatch::start();
        loop {
            let (opened, _) = self.dropdown().await?;
            if opened || waiting.elapsed() >= DROPDOWN_OPEN {
                return Ok(opened);
            }
            self.sleep(WAIT_POLL).await?;
        }
    }

    async fn option(&self, target: &Target, value: &str) -> Result<Object, Failure> {
        self.read(
            target.frame(),
            "option",
            target_args(target).with("value", value),
        )
        .await?
        .into_object()
        .filter(|option| truthy(option, "select"))
        .ok_or_else(|| invalid(INVALID_SELECT_DETAIL))
    }

    async fn listed(&self, target: &Target, value: &str) -> Result<Listed, Failure> {
        Listed::read(&self.option(target, value).await?)
    }

    async fn open_dropdown(
        &self,
        turn: &InputTurn<'_>,
        target: &Target,
        value: &str,
    ) -> Result<(), Failure> {
        for _ in 0..DROPDOWN_OPENINGS {
            let holder = self
                .focus_control(turn, target, FocusReach::Control)
                .await?;
            let opener = self.listed(target, value).await?.opener();
            let plan = self.draw(|draws| {
                let mut plan = Plan::new();
                plan.wait(PAUSE_BEFORE_KEYS.sample(draws));
                plan.chord(&planned(&opener), draws);
                plan
            })?;
            self.mark_visible();
            let run = Run {
                focus: Some(holder),
                ..Run::on(&[target.frame()])
            };
            self.send(turn, plan, run).await?;
            if self.dropdown_opened().await? {
                return Ok(());
            }
        }
        Err(invalid(DROPDOWN_UNOPENED_DETAIL))
    }

    async fn key_dropdown(
        &self,
        turn: &InputTurn<'_>,
        target: &Target,
        plan: Plan,
        highlight: Option<i64>,
    ) -> Result<(), Failure> {
        self.mark_visible();
        let run = Run {
            dropdown: true,
            highlight,
            ..Run::on(&[target.frame()])
        };
        self.send(turn, plan, run).await.map(drop)
    }

    async fn enter_option(
        &self,
        turn: &InputTurn<'_>,
        target: &Target,
        route: &[NamedKey],
        index: i64,
    ) -> Result<(), Failure> {
        let earlier = route.len().saturating_sub(1) / DROPDOWN_KEY_BURST * DROPDOWN_KEY_BURST;
        let (earlier, last) = route.split_at(earlier);
        let arrows = |keys: &[NamedKey], draws: &mut dyn Draws| {
            let mut plan = Plan::new();
            for key in keys {
                plan.wait(KEY_GAP.sample(draws));
                plan.chord(&[plan::Key::from(*key)], draws);
            }
            plan
        };
        for burst in earlier.chunks(DROPDOWN_KEY_BURST) {
            let plan = self.draw(|draws| arrows(burst, draws))?;
            self.key_dropdown(turn, target, plan, None).await?;
        }
        let plan = self.draw(|draws| {
            let mut plan = arrows(last, draws);
            plan.wait(PAUSE_BEFORE_KEYS.sample(draws));
            plan.chord(&[NamedKey::ENTER.into()], draws);
            plan
        })?;
        self.key_dropdown(turn, target, plan, Some(index)).await
    }

    async fn choose_from_dropdown(&self, target: &Target, value: &str) -> Result<(), Failure> {
        let turn = self.turn().await?;
        self.open_dropdown(&turn, target, value).await?;
        let mut typed = false;
        for _ in 0..DROPDOWN_ROUNDS {
            let listed = self.listed(target, value).await?;
            let (opened, active) = self.dropdown().await?;
            if !opened {
                self.open_dropdown(&turn, target, value).await?;
                continue;
            }
            let route = listed.route(active);
            let prefix = if typed {
                None
            } else {
                listed.prefix_shorter_than(route.len())
            };
            let sent = if let Some(prefix) = &prefix {
                typed = true;
                let keyboard = editing();
                let plan = self.draw(|draws| {
                    let mut plan = Plan::new();
                    plan.wait(PAUSE_BEFORE_KEYS.sample(draws));
                    plan.type_text(prefix, &keyboard, draws);
                    plan
                })?;
                self.key_dropdown(&turn, target, plan, None).await
            } else {
                self.enter_option(&turn, target, &route, listed.index).await
            };
            match sent {
                Ok(()) if prefix.is_none() => return self.option_kept(target, value).await,
                Ok(())
                | Err(Failure::Extension(
                    ExtensionError::DropdownClosed | ExtensionError::HighlightMoved,
                )) => {}
                Err(failure) => return Err(failure),
            }
        }
        if self.dropdown().await?.0 {
            let plan = self.draw(|draws| {
                let mut plan = Plan::new();
                plan.wait(KEY_GAP.sample(draws));
                plan.chord(&[NamedKey::ESCAPE.into()], draws);
                plan
            })?;
            self.key_dropdown(&turn, target, plan, None).await?;
        }
        Err(invalid(DROPDOWN_RESTLESS_DETAIL))
    }

    async fn option_kept(&self, target: &Target, value: &str) -> Result<(), Failure> {
        let waiting = Stopwatch::start();
        loop {
            match self.listed(target, value).await {
                Ok(listed) if listed.chosen() => return Ok(()),
                Err(Failure::Detached) => return Ok(()),
                Ok(_) | Err(Failure::InvalidTarget(_)) => {}
                Err(failure) => return Err(failure),
            }
            if waiting.elapsed() >= CHOICE_COMMIT {
                return Err(invalid(RESET_CHOICE_DETAIL));
            }
            self.sleep(WAIT_POLL).await?;
        }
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
    let holder = input
        .focus_control(&turn, &target, FocusReach::ControlOrEnclosing)
        .await?;
    let plan = input.draw(|draws| {
        let mut plan = Plan::new();
        plan.wait(KEY_GAP.sample(draws));
        plan.chord(&keys, draws);
        plan
    })?;
    input.mark_visible();
    let run = Run {
        focus: Some(holder),
        ..Run::on(&[target.frame()])
    };
    input.send(&turn, plan, run).await.map(drop)
}

pub async fn select(
    adapter: Rc<Adapter>,
    request: Rc<Request>,
    call: ops::Select,
) -> Result<(), Failure> {
    let target = scoped(&call.target)?;
    let input = Input::open(&adapter, &request, &call.tab_id)?;
    let option = input.option(&target, &call.value).await?;
    if whole(option.get("index")).is_none_or(|index| index < 0) {
        return Err(invalid(MISSING_OPTION_DETAIL));
    }
    let mut grace = input.grace();
    input
        .ready(&target, ENABLED_STATES, None, &mut grace)
        .await?;
    if truthy(&option, "listbox") {
        input.reveal(&target).await?;
        let refreshed = input.option(&target, &call.value).await?;
        let listed = refreshed
            .get("box")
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
    if Listed::read(&option)?.chosen() {
        return Ok(());
    }
    input.choose_from_dropdown(&target, &call.value).await
}
