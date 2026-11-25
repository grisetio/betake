#![cfg(test)]
#![recursion_limit = "256"]

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;

use betake_firefox::plan::{
    APPROACH_DISTANCE, Action, Button, CHOICE_AVOID_MARGIN_PX, CHOICE_MIN_SIDE_PX, CHORD_STAGGER,
    Clock, DOUBLE_CLICK_JITTER_SECONDS, DOUBLE_CLICK_RADIUS_PX, DOUBLE_CLICK_SECONDS,
    DRAG_DROP_PAUSE_SECONDS, DRAG_HOLD_SECONDS, Draws, Field, GLIDE_AIM_WIDTH_PX,
    GLIDE_BASE_SECONDS, GLIDE_BEND, GLIDE_BEND_LIMIT_PX, GLIDE_LIMITS_SECONDS,
    GLIDE_SECONDS_PER_BIT, GLIDE_TEMPO, GraceFailure, KEY_GAP, KEY_HOLD, Key, KeyEdge, Keyboard,
    LeadingSegment, PASTE_SETTLE_MS, PAUSE_BEFORE_KEYS, PLAN_ADMIT_FACTOR, PLAN_ADMIT_MARGIN_MS,
    POINTER_SPACING_MS, PRESS_DELAY_SECONDS, Pace, PacedPlans, PanPhase, PanTurn, PathSample, Plan,
    Point, PressSpacing, RandomDraws, ReadyGrace, Rect, SAME_POINT_PX, SCROLL_EVENT_GAP_SECONDS,
    SCROLL_EVENTS_PER_BURST, SCROLL_FLICK_EVENTS, SCROLL_FLICK_PAUSE_SECONDS, SCROLL_STEP_JITTER,
    SCROLL_STEP_PX, SCROLL_STEP_VIEW_SHARE, SETTLE_DELAY_SECONDS, Settling, Step, Stroke,
    TARGET_MARGIN, TARGET_READY_GRACE_MS, TYPED_BUDGET_SHARE, VIEWER_SETTLE_SECONDS, View,
    WHEEL_LEAD_SECONDS, WHEEL_TRANSACTION_SECONDS, WIDGET_CHECKBOX_INSET, WIDGET_CHECKBOX_SIDE,
    WIDGET_FRAME_URL, WIDGET_READY_DELAY_SECONDS, WheelSpot, admitted_ms, aim_clear, aim_inside,
    approach_from, clear_areas, glide_path, glide_seconds, minimum_jerk, same_point, wheel_aim,
    wheel_burst, wheel_lead, widget_checkbox,
};
use rand::SeedableRng;
use rand::rngs::StdRng;
use serde_json::{Value, json};

const TOLERANCE: f64 = 1e-9;
const PACE_SEED: u64 = 20_261_120;
const PACE_AGREEMENT: f64 = 0.02;
const PERCENTILES: [(&str, f64); 3] = [("p5", 0.05), ("p50", 0.5), ("p95", 0.95)];

fn vectors(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/firefox/input/plans")
        .join(name);
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn entries(value: &Value) -> &[Value] {
    let entries = value.as_array().unwrap();
    assert!(!entries.is_empty());
    entries
}

fn number(value: &Value) -> f64 {
    value.as_f64().unwrap()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn flag(value: &Value) -> bool {
    value.as_bool().unwrap()
}

fn pair(value: &Value) -> (f64, f64) {
    (number(&value[0]), number(&value[1]))
}

fn point(value: &Value) -> Point {
    Point::new(number(&value[0]), number(&value[1]))
}

fn optional_point(value: &Value) -> Option<Point> {
    (!value.is_null()).then(|| point(value))
}

fn rect(value: &Value) -> Rect {
    Rect::new(
        number(&value[0]),
        number(&value[1]),
        number(&value[2]),
        number(&value[3]),
    )
}

fn optional_rect(value: &Value) -> Option<Rect> {
    (!value.is_null()).then(|| rect(value))
}

fn view(value: &Value) -> View {
    View {
        width: number(&value["width"]),
        height: number(&value["height"]),
        scroll: point(&value["scroll"]),
        screen: point(&value["screen"]),
    }
}

fn key(value: &Value) -> Key {
    Key {
        key: text(&value["key"]).to_owned(),
        code: text(&value["code"]).to_owned(),
        key_code: u32::try_from(value["key_code"].as_u64().unwrap()).unwrap(),
        location: u8::try_from(value["location"].as_u64().unwrap()).unwrap(),
        shift: flag(&value["shift"]),
    }
}

fn keys(value: &Value) -> Vec<Key> {
    value.as_array().unwrap().iter().map(key).collect()
}

fn button(value: &Value) -> Button {
    match text(value) {
        "left" => Button::Left,
        "middle" => Button::Middle,
        "right" => Button::Right,
        other => panic!("unknown button {other}"),
    }
}

fn native_button(value: &Value) -> Option<Button> {
    value.as_i64().map(|native| {
        [Button::Left, Button::Middle, Button::Right]
            .into_iter()
            .find(|button| button.native() == native)
            .unwrap()
    })
}

fn phase(value: &Value) -> PanPhase {
    [PanPhase::Begin, PanPhase::Update, PanPhase::End]
        .into_iter()
        .find(|phase| phase.name() == text(value))
        .unwrap()
}

fn pace(name: &str) -> Pace {
    match name {
        "key_hold" => KEY_HOLD,
        "key_gap" => KEY_GAP,
        "chord_stagger" => CHORD_STAGGER,
        "pause_before_keys" => PAUSE_BEFORE_KEYS,
        other => panic!("unknown pace {other}"),
    }
}

fn close(expected: f64, actual: f64) -> bool {
    (expected - actual).abs() <= TOLERANCE * expected.abs().max(1.0)
}

fn assert_close(expected: f64, actual: f64, what: &str) {
    assert!(
        close(expected, actual),
        "{what}: {expected} became {actual}"
    );
}

fn assert_point(expected: &Value, actual: Point, what: &str) {
    assert_close(number(&expected[0]), actual.x, what);
    assert_close(number(&expected[1]), actual.y, what);
}

fn assert_optional_point(expected: &Value, actual: Option<Point>, what: &str) {
    match actual {
        Some(actual) => assert_point(expected, actual, what),
        None => assert!(expected.is_null(), "{what}: {expected} became no point"),
    }
}

fn assert_rect(expected: &Value, actual: &Rect, what: &str) {
    for (index, side) in [actual.x, actual.y, actual.width, actual.height]
        .into_iter()
        .enumerate()
    {
        assert_close(number(&expected[index]), side, what);
    }
}

fn agrees(expected: &Value, actual: &Value) -> bool {
    match (expected, actual) {
        (Value::Number(expected), Value::Number(actual)) => expected.as_f64() == actual.as_f64(),
        (Value::Array(expected), Value::Array(actual)) => {
            expected.len() == actual.len()
                && expected
                    .iter()
                    .zip(actual)
                    .all(|(expected, actual)| agrees(expected, actual))
        }
        (Value::Object(expected), Value::Object(actual)) => {
            expected.len() == actual.len()
                && expected.iter().all(|(name, value)| {
                    actual.get(name).is_some_and(|actual| agrees(value, actual))
                })
        }
        _ => expected == actual,
    }
}

struct Replay {
    name: String,
    draws: VecDeque<Value>,
}

impl Replay {
    fn new(name: &str, draws: &Value) -> Self {
        Self {
            name: name.to_owned(),
            draws: draws.as_array().unwrap().iter().cloned().collect(),
        }
    }

    fn next(&mut self, kind: &str, arguments: [(&str, f64); 2]) -> Value {
        let name = &self.name;
        let Some(draw) = self.draws.pop_front() else {
            panic!("{name}: a {kind} draw that Python never made")
        };
        assert_eq!(kind, text(&draw["kind"]), "{name}");
        for (argument, value) in arguments {
            assert_close(
                number(&draw[argument]),
                value,
                &format!("{name}: {kind} {argument}"),
            );
        }
        draw["value"].clone()
    }

    fn finish(self) {
        assert!(
            self.draws.is_empty(),
            "{}: {} draws Python made were never asked for",
            self.name,
            self.draws.len()
        );
    }
}

impl Draws for Replay {
    fn uniform(&mut self, low: f64, high: f64) -> f64 {
        number(&self.next("uniform", [("low", low), ("high", high)]))
    }

    fn log_normal(&mut self, median: f64, spread: f64) -> f64 {
        number(&self.next("log_normal", [("median", median), ("spread", spread)]))
    }

    fn integer(&mut self, low: i64, high: i64) -> i64 {
        self.next("integer", [("low", low as f64), ("high", high as f64)])
            .as_i64()
            .unwrap()
    }
}

struct FakeClock(Cell<f64>);

impl Clock for FakeClock {
    fn seconds(&self) -> f64 {
        self.0.get()
    }
}

#[derive(Clone)]
struct TableKeyboard {
    shift: Key,
    printable: HashMap<char, Key>,
    pastes: HashMap<String, Vec<Key>>,
    paste: Vec<Key>,
}

impl TableKeyboard {
    fn recorded() -> Self {
        let keyboard = &vectors("plans.json")["keyboard"];
        Self {
            shift: key(&keyboard["shift"]),
            printable: keyboard["printable"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(character, named)| {
                    let mut characters = character.chars();
                    let only = characters.next().unwrap();
                    assert_eq!(None, characters.next());
                    (only, key(named))
                })
                .collect(),
            pastes: keyboard["paste"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(platform, chord)| (platform.clone(), keys(chord)))
                .collect(),
            paste: Vec::new(),
        }
    }

    fn on(&self, platform: &Value) -> Self {
        Self {
            paste: platform
                .as_str()
                .map(|platform| self.pastes[platform].clone())
                .unwrap_or_default(),
            ..self.clone()
        }
    }
}

impl Keyboard for TableKeyboard {
    fn printable(&self, character: char) -> Option<Key> {
        self.printable.get(&character).cloned()
    }

    fn shift(&self) -> Key {
        self.shift.clone()
    }

    fn paste(&self) -> Vec<Key> {
        self.paste.clone()
    }
}

fn assert_field(expected: &Value, actual: &Field, what: &str) {
    match actual {
        Field::Number(actual) if what.ends_with(" at") => {
            assert_eq!(number(expected), *actual, "{what}");
        }
        Field::Number(actual) => assert_close(number(expected), *actual, what),
        Field::Whole(actual) => assert_eq!(expected.as_i64(), Some(*actual), "{what}"),
        Field::Text(actual) => assert_eq!(expected.as_str(), Some(actual.as_str()), "{what}"),
        Field::Null => assert!(expected.is_null(), "{what}: {expected} became null"),
    }
}

fn assert_steps(expected: &Value, actual: &[Step], name: &str) {
    let expected = expected.as_array().unwrap();
    assert_eq!(expected.len(), actual.len(), "{name}: step count");
    for (index, (expected, actual)) in expected.iter().zip(actual).enumerate() {
        let expected = expected.as_object().unwrap();
        let fields = actual.fields();
        assert_eq!(
            expected.keys().map(String::as_str).collect::<BTreeSet<_>>(),
            fields
                .iter()
                .map(|(field, _)| *field)
                .collect::<BTreeSet<_>>(),
            "{name}: fields of step {index}"
        );
        for (field, value) in &fields {
            assert_field(
                &expected[*field],
                value,
                &format!("{name}: step {index} {field}"),
            );
        }
    }
}

fn assert_plan(expected: &Value, actual: &Plan, name: &str) {
    assert_steps(&expected["steps"], actual.steps(), name);
    assert_close(number(&expected["elapsed_ms"]), actual.elapsed_ms(), name);
    assert_optional_point(&expected["pointer"], actual.pointer(), name);
    assert_close(number(&expected["admitted_ms"]), admitted_ms(actual), name);
}

fn run(plan: &mut Plan, op: &Value, keyboard: &TableKeyboard, draws: &mut Replay) {
    match text(&op["op"]) {
        "wait" => plan.wait(number(&op["seconds"])),
        "wait_uniform" => {
            let seconds = draws.uniform(number(&op["low"]), number(&op["high"]));
            plan.wait(seconds);
        }
        "wait_pace" => plan.wait(pace(text(&op["pace"])).sample(draws)),
        "shift" => plan.shift(number(&op["seconds"])),
        "move" => plan.move_to(point(&op["point"])),
        "glide" => plan.glide(
            point(&op["start"]),
            point(&op["end"]),
            number(&op["aim_width"]),
            draws,
        ),
        "press" => plan.press(point(&op["point"]), pair(&op["hold"]), draws),
        "down" => plan.add(Action::Down {
            point: point(&op["point"]),
            button: native_button(&op["button"]),
        }),
        "up" => plan.add(Action::Up {
            point: point(&op["point"]),
            button: native_button(&op["button"]),
        }),
        "key" => {
            let edge = match text(&op["kind"]) {
                "keydown" => KeyEdge::Down,
                "keyup" => KeyEdge::Up,
                other => panic!("unknown key edge {other}"),
            };
            plan.key(edge, &key(&op["key"]));
        }
        "chord" => plan.chord(&keys(&op["keys"]), draws),
        "character" => {
            plan.character(
                text(&op["character"]).chars().next().unwrap(),
                keyboard,
                draws,
            );
        }
        "type" => plan.type_text(text(&op["text"]), keyboard, draws),
        "copy" => plan.copy(text(&op["text"]), op["frame"].as_i64()),
        "paste" => plan.paste(
            op["frame"].as_i64(),
            &keys(&op["keys"]),
            &keyboard.on(&op["platform"]),
            draws,
        ),
        "wheel" => plan.add(Action::Wheel {
            point: point(&op["point"]),
            dx: number(&op["dx"]),
            dy: number(&op["dy"]),
        }),
        "pan" => plan.add(Action::Pan {
            phase: phase(&op["phase"]),
            point: point(&op["point"]),
            dx: number(&op["dx"]),
            dy: number(&op["dy"]),
        }),
        "glide_to" => plan.glide_to(
            optional_point(&op["known"]),
            point(&op["end"]),
            &view(&op["view"]),
            number(&op["aim_width"]),
            draws,
        ),
        "click" => plan.click(
            optional_point(&op["known"]),
            point(&op["point"]),
            &view(&op["view"]),
            number(&op["aim_width"]),
            draws,
        ),
        "drag" => plan.drag(
            optional_point(&op["known"]),
            point(&op["start"]),
            point(&op["end"]),
            &view(&op["view"]),
            flag(&op["hold"]),
            draws,
        ),
        "drag_along" => plan.drag_along(
            point(&op["start"]),
            point(&op["end"]),
            flag(&op["hold"]),
            draws,
        ),
        "reach" => plan.reach(
            optional_point(&op["known"]),
            point(&op["point"]),
            pair(&op["settle"]),
            draws,
        ),
        other => panic!("unknown plan step {other}"),
    }
}

fn scripted(script: &Value, keyboard: &TableKeyboard, draws: &mut Replay) -> Plan {
    let mut plan = Plan::new();
    for op in script.as_array().unwrap() {
        run(&mut plan, op, keyboard, draws);
    }
    plan
}

#[test]
fn the_constants_are_pythons() {
    let range = |(low, high): (f64, f64)| json!([low, high]);
    let ours = json!({
        "pointer_spacing_ms": POINTER_SPACING_MS,
        "glide_base_seconds": GLIDE_BASE_SECONDS,
        "glide_seconds_per_bit": GLIDE_SECONDS_PER_BIT,
        "glide_limits_seconds": range(GLIDE_LIMITS_SECONDS),
        "glide_tempo": range(GLIDE_TEMPO),
        "glide_bend": GLIDE_BEND,
        "glide_bend_limit_px": GLIDE_BEND_LIMIT_PX,
        "glide_aim_width_px": GLIDE_AIM_WIDTH_PX,
        "same_point_px": SAME_POINT_PX,
        "drag_hold_seconds": range(DRAG_HOLD_SECONDS),
        "drag_drop_pause_seconds": range(DRAG_DROP_PAUSE_SECONDS),
        "double_click_seconds": DOUBLE_CLICK_SECONDS,
        "double_click_jitter_seconds": range(DOUBLE_CLICK_JITTER_SECONDS),
        "double_click_radius_px": DOUBLE_CLICK_RADIUS_PX,
        "scroll_events_per_burst": SCROLL_EVENTS_PER_BURST,
        "scroll_step_px": SCROLL_STEP_PX,
        "scroll_step_view_share": SCROLL_STEP_VIEW_SHARE,
        "scroll_step_jitter": range(SCROLL_STEP_JITTER),
        "scroll_event_gap_seconds": range(SCROLL_EVENT_GAP_SECONDS),
        "scroll_flick_events": [SCROLL_FLICK_EVENTS.0, SCROLL_FLICK_EVENTS.1],
        "scroll_flick_pause_seconds": range(SCROLL_FLICK_PAUSE_SECONDS),
        "wheel_lead_seconds": range(WHEEL_LEAD_SECONDS),
        "wheel_transaction_seconds": WHEEL_TRANSACTION_SECONDS,
        "paste_settle_ms": PASTE_SETTLE_MS,
        "choice_avoid_margin_px": CHOICE_AVOID_MARGIN_PX,
        "choice_min_side_px": CHOICE_MIN_SIDE_PX,
        "settle_delay_seconds": range(SETTLE_DELAY_SECONDS),
        "press_delay_seconds": range(PRESS_DELAY_SECONDS),
        "approach_distance": range(APPROACH_DISTANCE),
        "target_margin": TARGET_MARGIN,
        "widget_checkbox_inset": WIDGET_CHECKBOX_INSET,
        "widget_checkbox_side": WIDGET_CHECKBOX_SIDE,
        "widget_ready_delay_seconds": range(WIDGET_READY_DELAY_SECONDS),
        "widget_frame_url": WIDGET_FRAME_URL,
        "viewer_settle_seconds": range(VIEWER_SETTLE_SECONDS),
        "typed_budget_share": TYPED_BUDGET_SHARE,
        "plan_admit_factor": PLAN_ADMIT_FACTOR,
        "plan_admit_margin_ms": PLAN_ADMIT_MARGIN_MS,
        "target_ready_grace_ms": TARGET_READY_GRACE_MS,
        "native_buttons": {
            "left": Button::Left.native(),
            "middle": Button::Middle.native(),
            "right": Button::Right.native(),
        },
        "pan_phases": [PanPhase::Begin.name(), PanPhase::Update.name(), PanPhase::End.name()],
    });
    let theirs = &vectors("geometry.json")["constants"];
    let ours: BTreeMap<&String, &Value> = ours.as_object().unwrap().iter().collect();
    let theirs: BTreeMap<&String, &Value> = theirs.as_object().unwrap().iter().collect();
    assert_eq!(
        theirs.keys().collect::<Vec<_>>(),
        ours.keys().collect::<Vec<_>>()
    );
    for (name, value) in theirs {
        assert!(
            agrees(value, ours[name]),
            "{name}: {value} is {}",
            ours[name]
        );
    }
}

#[test]
fn geometry_is_pythons() {
    let recorded = vectors("geometry.json");
    for case in entries(&recorded["boxes"]) {
        let area = rect(&case["box"]);
        assert_point(&case["center"], area.center(), "center");
        for probe in entries(&case["contains"]) {
            assert_eq!(
                flag(&probe["inside"]),
                area.contains(point(&probe["point"])),
                "{} in {}",
                probe["point"],
                case["box"]
            );
        }
        for clip in entries(&case["clips"]) {
            let what = format!("{} clipped to {}", case["box"], clip["other"]);
            match (
                optional_rect(&clip["clipped"]),
                area.clip(&rect(&clip["other"])),
            ) {
                (Some(_), Some(clipped)) => assert_rect(&clip["clipped"], &clipped, &what),
                (None, None) => {}
                (expected, clipped) => panic!("{what}: {expected:?} became {clipped:?}"),
            }
        }
    }
    for case in entries(&recorded["views"]) {
        let shown = view(&case["view"]);
        assert_rect(&case["box"], &shown.rect(), "view box");
        for probe in entries(&case["points"]) {
            let client = point(&probe["point"]);
            assert_point(&probe["on_screen"], shown.on_screen(client), "on screen");
            assert_point(&probe["clamped"], shown.clamped(client), "clamped");
        }
    }
    for case in entries(&recorded["same_point"]) {
        assert_eq!(
            flag(&case["same"]),
            same_point(point(&case["first"]), point(&case["second"])),
            "{} and {}",
            case["first"],
            case["second"]
        );
    }
    for case in entries(&recorded["clear_areas"]) {
        let name = text(&case["name"]);
        let avoid: Vec<Rect> = case["avoid"].as_array().unwrap().iter().map(rect).collect();
        let areas = clear_areas(&rect(&case["box"]), &avoid, CHOICE_AVOID_MARGIN_PX);
        let expected = case["areas"].as_array().unwrap();
        assert_eq!(expected.len(), areas.len(), "{name}");
        for (expected, area) in expected.iter().zip(&areas) {
            assert_rect(expected, area, name);
        }
    }
    for case in entries(&recorded["leading_segments"]) {
        let segment = LeadingSegment {
            left: number(&case["insets"][0]),
            top: number(&case["insets"][1]),
            right: number(&case["insets"][2]),
            bottom: number(&case["insets"][3]),
            width: number(&case["lead"]),
            rtl: flag(&case["rtl"]),
        };
        assert_rect(
            &case["within"],
            &segment.within(&rect(&case["box"])),
            "leading segment",
        );
    }
    for case in entries(&recorded["widget_checkboxes"]) {
        match (
            optional_rect(&case["checkbox"]),
            widget_checkbox(&rect(&case["frame"])),
        ) {
            (Some(_), Some(checkbox)) => assert_rect(&case["checkbox"], &checkbox, "checkbox"),
            (None, None) => {}
            (expected, checkbox) => panic!("{}: {expected:?} became {checkbox:?}", case["frame"]),
        }
    }
    for case in entries(&recorded["minimum_jerk"]) {
        assert_close(
            number(&case["value"]),
            minimum_jerk(number(&case["fraction"])),
            "minimum jerk",
        );
    }
}

#[test]
fn aims_and_glides_replay_pythons_draws() {
    let recorded = vectors("aims.json");
    for case in entries(&recorded["aim_inside"]) {
        let mut draws = Replay::new("aim inside", &case["draws"]);
        assert_point(
            &case["point"],
            aim_inside(&rect(&case["box"]), &mut draws),
            "aim inside",
        );
        draws.finish();
    }
    for case in entries(&recorded["aim_clear"]) {
        let mut draws = Replay::new("aim clear", &case["draws"]);
        let areas: Vec<Rect> = entries(&case["areas"]).iter().map(rect).collect();
        assert_optional_point(&case["point"], aim_clear(&areas, &mut draws), "aim clear");
        draws.finish();
    }
    for case in entries(&recorded["approach_from"]) {
        let mut draws = Replay::new("approach", &case["draws"]);
        let from = approach_from(point(&case["target"]), &rect(&case["view"]), &mut draws);
        assert_point(&case["point"], from, "approach");
        draws.finish();
    }
    for case in entries(&recorded["glide_seconds"]) {
        let mut draws = Replay::new("glide seconds", &case["draws"]);
        let seconds = glide_seconds(
            number(&case["distance"]),
            number(&case["aim_width"]),
            &mut draws,
        );
        assert_close(number(&case["seconds"]), seconds, "glide seconds");
        draws.finish();
    }
    for case in entries(&recorded["glide_path"]) {
        let mut draws = Replay::new("glide path", &case["draws"]);
        let path = glide_path(
            point(&case["start"]),
            point(&case["end"]),
            number(&case["aim_width"]),
            &mut draws,
        );
        let expected = entries(&case["path"]);
        assert_eq!(expected.len(), path.len(), "glide path length");
        for (expected, moved) in expected.iter().zip(path) {
            assert_point(expected, moved, "glide path");
        }
        draws.finish();
    }
    assert_eq!(
        None,
        aim_clear(&[], &mut Replay::new("no areas", &json!([])))
    );
}

#[test]
fn plans_replay_pythons_draws_step_for_step() {
    let keyboard = TableKeyboard::recorded();
    for case in entries(&vectors("plans.json")["cases"]) {
        let name = text(&case["name"]);
        let mut draws = Replay::new(name, &case["draws"]);
        let plan = scripted(&case["script"], &keyboard, &mut draws);
        assert_plan(case, &plan, name);
        draws.finish();
    }
}

#[test]
fn wheels_replay_pythons_draws() {
    let recorded = vectors("wheels.json");
    for (index, case) in entries(&recorded["bursts"]).iter().enumerate() {
        let name = format!("burst {index}");
        let mut draws = Replay::new(&name, &case["draws"]);
        let plan = wheel_burst(
            point(&case["point"]),
            flag(&case["horizontal"]),
            case["sign"].as_i64().unwrap(),
            case["distance"].as_i64().unwrap(),
            number(&case["view_size"]),
            number(&case["lead"]),
            &mut draws,
        );
        assert_plan(case, &plan, &name);
        draws.finish();
    }
    for case in entries(&recorded["leads"]) {
        let mut draws = Replay::new("wheel lead", &case["draws"]);
        let spot = WheelSpot {
            point: Point::new(1.0, 1.0),
            still: flag(&case["still"]),
            same: flag(&case["same"]),
        };
        let clock = FakeClock(Cell::new(number(&case["now"])));
        let lead = wheel_lead(&spot, case["wheeled"].as_f64(), &clock, &mut draws);
        assert_close(number(&case["lead"]), lead, "wheel lead");
        draws.finish();
    }
    for case in entries(&recorded["aims"]) {
        let mut draws = Replay::new("wheel aim", &case["draws"]);
        let aim = wheel_aim(&mut draws);
        assert!(agrees(&case["aim"], &json!(aim)));
        draws.finish();
    }
}

#[test]
fn presses_are_spaced_as_python_spaces_them() {
    let keyboard = TableKeyboard::recorded();
    for case in entries(&vectors("timing.json")["press_spacing"]) {
        let name = text(&case["name"]);
        let mut spacing = PressSpacing::default();
        let clock = FakeClock(Cell::new(0.0));
        for event in entries(&case["events"]) {
            clock.0.set(number(&event["now"]));
            let mut draws = Replay::new(name, &event["draws"]);
            let mut plan = scripted(&event["script"], &keyboard, &mut draws);
            spacing.space(&mut plan, &clock, &mut draws);
            draws.finish();
            assert_steps(&event["steps"], plan.steps(), name);
            assert_close(number(&event["elapsed_ms"]), plan.elapsed_ms(), name);
            clock
                .0
                .set(number(&event["now"]) + number(&event["ran_seconds"]));
            spacing.record(&plan, &clock);
            match spacing.last() {
                Some(last) => {
                    assert_close(number(&event["pressed"]["at"]), last.at, name);
                    assert_point(&event["pressed"]["point"], last.point, name);
                }
                None => assert!(event["pressed"].is_null(), "{name}"),
            }
        }
    }
}

#[test]
fn a_watched_click_sends_its_glide_and_its_press_apart_as_python_does() {
    for case in entries(&vectors("timing.json")["watched_click"]) {
        let name = text(&case["name"]);
        let shown = view(&case["view"]);
        let spot = shown.on_screen(point(&case["point"]));
        let clock = FakeClock(Cell::new(number(&case["now"])));
        let mut draws = Replay::new(name, &case["draws"]);
        let mut glide = Plan::new();
        glide.glide_to(
            optional_point(&case["known"]),
            spot,
            &shown,
            GLIDE_AIM_WIDTH_PX,
            &mut draws,
        );
        let mut sent = Vec::new();
        if !glide.is_empty() {
            clock.0.set(clock.seconds() + number(&case["ran_seconds"]));
            sent.push(glide);
        }
        let settling = Settling::begin(&clock, &mut draws);
        clock
            .0
            .set(clock.seconds() + number(&case["capture_seconds"]));
        sent.push(settling.press(spot, &clock, &mut draws));
        draws.finish();
        let runs = entries(&case["runs"]);
        assert_eq!(runs.len(), sent.len(), "{name}: runs");
        for (steps, plan) in runs.iter().zip(&sent) {
            assert_steps(steps, plan.steps(), name);
        }
    }
}

#[test]
fn the_ready_grace_runs_as_pythons() {
    for case in entries(&vectors("timing.json")["ready_grace"]) {
        let name = text(&case["name"]);
        let events = entries(&case["events"]);
        let clock = FakeClock(Cell::new(number(&events[0]["now"])));
        let mut grace = ReadyGrace::begin(&clock, number(&events[0]["remaining_ms"]));
        for event in events {
            clock.0.set(number(&event["now"]));
            if text(&event["event"]) == "note" {
                grace.note(
                    event["kind"].as_str(),
                    event["reason"].as_str(),
                    &clock,
                    number(&event["remaining_ms"]),
                );
            }
            assert_close(number(&event["ends_at"]), grace.ends_at(), name);
            assert_eq!(flag(&event["short"]), grace.short(), "{name}");
            assert_eq!(flag(&event["expired"]), grace.expired(&clock), "{name}");
            let failure = match event["failure"].as_str() {
                Some(reason) => GraceFailure::Unready(reason.to_owned()),
                None => GraceFailure::DeadlineExpired,
            };
            assert_eq!(failure, grace.failure(), "{name}");
        }
    }
}

#[test]
fn typed_text_is_split_into_the_plans_python_splits_it_into() {
    let keyboard = TableKeyboard::recorded();
    for case in entries(&vectors("timing.json")["paced_plans"]) {
        let name = text(&case["name"]);
        let mut draws = Replay::new(name, &case["draws"]);
        let first = scripted(&case["prefix"], &keyboard, &mut draws);
        let strokes: Vec<Stroke> = case["strokes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|stroke| match stroke["character"].as_str() {
                Some(character) => Stroke::Character(character.chars().next().unwrap()),
                None => Stroke::Chord(keys(&stroke["chord"])),
            })
            .collect();
        let mut paced = PacedPlans::new(&strokes, first, number(&case["budget_ms"]));
        let mut plans = Vec::new();
        while let Some(plan) = paced.next_plan(&keyboard, &mut draws) {
            plans.push(plan);
            draws.uniform(SETTLE_DELAY_SECONDS.0, SETTLE_DELAY_SECONDS.1);
        }
        draws.finish();
        let expected = case["plans"].as_array().unwrap();
        assert_eq!(expected.len(), plans.len(), "{name}");
        for (expected, plan) in expected.iter().zip(&plans) {
            assert_plan(expected, plan, name);
        }
    }
}

#[test]
fn viewer_input_becomes_the_plans_python_sends() {
    for case in entries(&vectors("viewer.json")) {
        let name = text(&case["name"]);
        let shown = view(&case["view"]);
        for forwarded in entries(&case["events"]) {
            let event = &forwarded["event"];
            let known = optional_point(&forwarded["known"]);
            let mut draws = Replay::new(name, &forwarded["draws"]);
            let mut plan = Plan::new();
            match text(&event["kind"]) {
                "move" => plan.viewer_move(&shown, point(&event["point"])),
                "path" => {
                    let samples: Vec<PathSample> = entries(&event["points"])
                        .iter()
                        .map(|sample| PathSample {
                            point: point(&sample["point"]),
                            at_ms: number(&sample["at_ms"]),
                        })
                        .collect();
                    plan.viewer_path(&shown, &samples);
                }
                "press" => plan.viewer_button(
                    &shown,
                    known,
                    point(&event["point"]),
                    button(&event["button"]),
                    flag(&event["pressed"]),
                    &mut draws,
                ),
                "aim" => plan.viewer_aim(&shown, known, point(&event["point"]), &mut draws),
                "tap" => plan.viewer_tap(
                    &shown,
                    known,
                    point(&event["point"]),
                    button(&event["button"]),
                    u32::try_from(event["clicks"].as_u64().unwrap()).unwrap(),
                    &mut draws,
                ),
                "pan" => plan.viewer_pan(
                    &shown,
                    known,
                    optional_point(&forwarded["anchor"]),
                    PanTurn {
                        point: point(&event["point"]),
                        phase: phase(&event["phase"]),
                        delta: point(&event["delta"]),
                    },
                    &mut draws,
                ),
                "wheel" => {
                    plan.viewer_wheel(&shown, point(&event["point"]), point(&event["delta"]))
                }
                other => panic!("unknown viewer event {other}"),
            }
            draws.finish();
            match forwarded["runs"].as_array().unwrap().as_slice() {
                [] => assert!(plan.is_empty(), "{name}: Python sent nothing"),
                [steps] => assert_steps(steps, plan.steps(), name),
                runs => panic!("{name}: {} runs for one event", runs.len()),
            }
            assert_optional_point(&forwarded["pointer"], plan.pointer().or(known), name);
        }
    }
}

fn percentile(ordered: &[f64], share: f64) -> f64 {
    ordered[(share * ordered.len() as f64).ceil() as usize - 1]
}

#[test]
fn each_pace_draws_the_distribution_python_draws() {
    let mut draws = RandomDraws::new(StdRng::seed_from_u64(PACE_SEED));
    for case in entries(&vectors("paces.json")) {
        let name = text(&case["name"]);
        let pace = pace(name);
        assert!(agrees(
            &json!([case["median"], case["spread"], case["low"], case["high"]]),
            &json!([pace.median, pace.spread, pace.low, pace.high])
        ));
        let count = usize::try_from(case["drawn"]["count"].as_u64().unwrap()).unwrap();
        let mut drawn: Vec<f64> = (0..count).map(|_| pace.sample(&mut draws)).collect();
        drawn.sort_by(f64::total_cmp);
        let measured = std::iter::once(("mean", drawn.iter().sum::<f64>() / count as f64)).chain(
            PERCENTILES
                .iter()
                .map(|(label, share)| (*label, percentile(&drawn, *share))),
        );
        for (label, ours) in measured {
            let theirs = number(&case["drawn"][label]);
            let exact = number(&case["exact"][label]);
            let apart = (ours - theirs).abs() / theirs;
            println!(
                "{name} {label}: rust {ours:.6} python {theirs:.6} exact {exact:.6} apart {:.2}%",
                apart * 100.0
            );
            assert!(
                apart <= PACE_AGREEMENT,
                "{name} {label}: {ours} against {theirs}"
            );
        }
    }
}

#[test]
fn two_production_sources_seeded_by_the_operating_system_draw_differently() {
    let mut first = RandomDraws::from_os().unwrap();
    let mut second = RandomDraws::from_os().unwrap();
    let drawn = |draws: &mut dyn Draws| {
        [
            draws.uniform(0.0, 1.0),
            draws.log_normal(KEY_GAP.median, KEY_GAP.spread),
            draws.integer(0, i64::MAX) as f64,
        ]
    };
    assert_ne!(drawn(&mut first), drawn(&mut second));
}
