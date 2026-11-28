use std::time::Duration;

use serde_json::Value;

use super::slice2_helpers::{Checks, items, number, text};
use super::slice2_records::{PostRecord, wheel_record};
use crate::registry::{
    CaseContext, CaseOutcome, EngineScope, HarnessConfig, Lane, LiveCaseSpec, LiveSuiteSpec,
    Platform, PrefValue, Quarantine,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_wheel_points",
    "LiveWheelPointTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_wheels_turn_where_the_pointer_rests_without_jumping_there",
        wheels_turn_where_the_pointer_rests_without_jumping_there,
    )
    .quarantined(&[Quarantine {
        issue: 572,
        platforms: &[Platform::Linux],
    }])],
)
.harness(HarnessConfig {
    firefox_prefs: TWO_DEVICE_PIXELS,
    ..HarnessConfig::DEFAULT
});

const TWO_DEVICE_PIXELS: &[(&str, PrefValue)] =
    &[("layout.css.devPixelsPerPx", PrefValue::text("2"))];

const FIXED_BUTTONS: [&str; 6] = ["North", "West", "South", "East", "Up", "Down"];
const FAR_BUTTONS: [&str; 3] = ["Far one", "Far two", "Far three"];
const QUIET: Duration = Duration::from_millis(500);
const CENTRE_CLEARANCE_PX: f64 = 4.0;
const SAME_POSITION_PX: f64 = 0.01;
const ROUNDED_TO_CSS_PIXEL: f64 = 0.5;

const PAGE: &str = r###"<!doctype html><html><head><title>Wheel points</title><style>body{margin:0;height:9000px;font-family:sans-serif}.fixed{position:fixed;width:100px;height:30px}#pane{position:fixed;left:24px;top:140px;width:200px;height:120px;overflow:auto;background:#eef}#pane div{height:4000px}.far{position:absolute;left:40px;width:150px;height:40px}</style></head><body><button class="fixed" style="left:24px;top:12px">North</button><button class="fixed" style="left:24px;top:52px">West</button><button class="fixed" style="left:24px;top:92px">South</button><button class="fixed" style="left:250px;top:12px">East</button><button class="fixed" style="left:250px;top:52px">Up</button><button class="fixed" style="left:250px;top:92px">Down</button><div id="pane" role="region" aria-label="Pane"><div>pane</div></div><button class="far" style="top:700px">Far one</button><button class="far" style="top:1400px">Far two</button><button class="far" style="top:2100px">Far three</button><script>(()=>{let sequence=0,pending=[];setInterval(()=>{if(!pending.length)return;const batch=pending;pending=[];fetch('/events',{method:'POST',body:JSON.stringify(batch)});},50);const pane=document.getElementById('pane');const record=event=>{const root=document.documentElement;const box=pane.getBoundingClientRect();pending.push({sequence:sequence++,type:event.type,x:event.clientX,y:event.clientY,ratio:devicePixelRatio,inPane:pane.contains(event.target),view:[root.clientWidth/2,root.clientHeight/2],pane:[(box.left+box.right)/2,(box.top+box.bottom)/2]});};for(const type of ['pointermove','mousemove','wheel'])window.addEventListener(type,record,{capture:true,passive:true});})();</script></body></html>"###;

type Position = (f64, f64);

fn position(event: &Value) -> CaseOutcome<Position> {
    Ok((number(&event["x"])?, number(&event["y"])?))
}

fn same(first: Position, second: Position) -> bool {
    (first.0 - second.0).hypot(first.1 - second.1) < SAME_POSITION_PX
}

struct Wheel {
    event: Value,
    mouse: Option<Position>,
    pointer: Option<Position>,
}

impl Wheel {
    fn jumped(&self) -> CaseOutcome<bool> {
        let at = position(&self.event)?;
        Ok(match (self.mouse, self.pointer) {
            (Some(mouse), Some(pointer)) => {
                !same(mouse, at)
                    || (pointer.0 - at.0).abs().max((pointer.1 - at.1).abs()) > ROUNDED_TO_CSS_PIXEL
            }
            (None, _) | (_, None) => true,
        })
    }

    fn centred(&self) -> CaseOutcome<bool> {
        let mut centres = vec![&self.event["view"]];
        if self.event["inPane"].as_bool() == Some(true) {
            centres.push(&self.event["pane"]);
        }
        let (x, y) = position(&self.event)?;
        for centre in centres {
            let (cx, cy) = (number(&centre[0])?, number(&centre[1])?);
            if (x - cx).hypot(y - cy) <= CENTRE_CLEARANCE_PX {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn sequence(event: &Value) -> i64 {
    event["sequence"].as_i64().unwrap_or(i64::MAX)
}

fn wheels_of(events: &[Value]) -> CaseOutcome<Vec<Wheel>> {
    let mut mouse = None;
    let mut pointer = None;
    let mut wheels = Vec::new();
    for event in events {
        match event["type"].as_str() {
            Some("wheel") => wheels.push(Wheel {
                event: event.clone(),
                mouse,
                pointer,
            }),
            Some("mousemove") => mouse = Some(position(event)?),
            Some("pointermove") => pointer = Some(position(event)?),
            Some(_) | None => {
                position(event)?;
            }
        }
    }
    Ok(wheels)
}

fn rests(wheels: &[&Wheel]) -> Vec<Position> {
    let mut rested: Vec<Position> = Vec::new();
    for wheel in wheels {
        if let Some(pointer) = wheel.pointer
            && !rested.last().is_some_and(|last| same(*last, pointer))
        {
            rested.push(pointer);
        }
    }
    rested
}

fn ref_of(ctx: &CaseContext<'_>, session: &str, role: &str, name: &str) -> CaseOutcome<String> {
    let found = ctx.session_result(session, &["find", "role", role, "--name", name])?;
    let matches = items(&found["matches"]);
    ctx.assert_eq_shown(1, matches.len(), &found["matches"])?;
    Ok(matches
        .first()
        .map(|found| text(&found["ref"]))
        .unwrap_or_default())
}

fn acted(
    ctx: &CaseContext<'_>,
    record: &PostRecord,
    session: &str,
    command: &[&str],
) -> CaseOutcome<Vec<Position>> {
    let start = i64::try_from(record.settled().len()).unwrap_or(i64::MAX);
    ctx.session_result(session, command)?;
    let events = record.settled();
    let wheels = wheels_of(&events)?;
    let after: Vec<&Wheel> = wheels
        .iter()
        .filter(|wheel| sequence(&wheel.event) >= start)
        .collect();
    Ok(rests(&after))
}

fn wheels_turn_where_the_pointer_rests_without_jumping_there(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let record = wheel_record(PAGE.to_owned(), QUIET)?;
    let (turns, events) = ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new", &record.url("wheel.html")])?;
        ctx.session_result(&session, &["wait", "--text", "pane"])?;
        let pane = ref_of(ctx, &session, "region", "Pane")?;
        let mut fixed = Vec::new();
        for name in FIXED_BUTTONS {
            fixed.push(ref_of(ctx, &session, "button", name)?);
        }
        let mut far = Vec::new();
        for name in FAR_BUTTONS {
            far.push(ref_of(ctx, &session, "button", name)?);
        }
        let mut turns: Vec<Vec<Position>> = Vec::new();
        for ((first, second), far) in fixed
            .iter()
            .step_by(2)
            .zip(fixed.iter().skip(1).step_by(2))
            .zip(&far)
        {
            acted(ctx, &record, &session, &["click", first])?;
            turns.push(acted(ctx, &record, &session, &["scroll", "down", "300"])?);
            turns.push(acted(
                ctx,
                &record,
                &session,
                &["scroll", &pane, "down", "200"],
            )?);
            turns.push(acted(ctx, &record, &session, &["click", far])?);
            acted(ctx, &record, &session, &["click", second])?;
            turns.push(acted(ctx, &record, &session, &["scroll", "up", "250"])?);
        }
        Ok((turns, record.settled()))
    })?;

    let wheels = wheels_of(&events)?;
    ctx.assert_true(!wheels.is_empty(), "")?;
    let mut jumped = Vec::new();
    let mut centred = Vec::new();
    for wheel in &wheels {
        if wheel.jumped()? {
            jumped.push(wheel.event.clone());
        }
        if wheel.centred()? {
            centred.push(wheel.event.clone());
        }
    }
    ctx.assert_eq(Vec::<Value>::new(), jumped)?;
    ctx.assert_eq(Vec::<Value>::new(), centred)?;
    let turned: Vec<Position> = turns.iter().flatten().copied().collect();
    let shown_turns = serde_json::to_string(&turns).unwrap_or_default();
    ctx.assert_greater_equal(
        turned.len() as f64,
        (3 * FAR_BUTTONS.len()) as f64,
        &shown_turns,
    )?;
    let repeated: Vec<(Position, Position)> = turned
        .iter()
        .enumerate()
        .flat_map(|(index, first)| {
            turned
                .iter()
                .skip(index + 1)
                .filter(|second| same(*first, **second))
                .map(|second| (*first, *second))
        })
        .collect();
    ctx.assert_eq(Vec::<(Position, Position)>::new(), repeated)?;
    ctx.assert_true(
        turned
            .iter()
            .any(|(x, y)| x.rem_euclid(1.0) != 0.0 || y.rem_euclid(1.0) != 0.0),
        &shown_turns,
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Wheel, rests, wheels_of};

    #[test]
    fn a_wheel_carries_the_last_mouse_and_pointer_positions_before_it() {
        let events = [
            json!({"type": "mousemove", "x": 10, "y": 20}),
            json!({"type": "pointermove", "x": 10.25, "y": 20}),
            json!({"type": "wheel", "x": 10, "y": 20, "view": [50, 50], "inPane": false}),
        ];
        let wheels = wheels_of(&events).unwrap();
        assert_eq!(Some((10.0, 20.0)), wheels[0].mouse);
        assert_eq!(Some((10.25, 20.0)), wheels[0].pointer);
        assert!(!wheels[0].jumped().unwrap());
        assert!(!wheels[0].centred().unwrap());
    }

    #[test]
    fn rests_skip_a_pointer_that_has_not_moved() {
        let wheel = |pointer| Wheel {
            event: json!({}),
            mouse: None,
            pointer,
        };
        let wheels = [
            wheel(Some((1.0, 1.0))),
            wheel(Some((1.0, 1.0))),
            wheel(None),
            wheel(Some((2.0, 1.0))),
        ];
        let wheels: Vec<&Wheel> = wheels.iter().collect();
        assert_eq!(vec![(1.0, 1.0), (2.0, 1.0)], rests(&wheels));
    }
}
