use std::time::Duration;

use serde_json::{Map, Value, json};

use super::handoff_helpers::{
    EVENT_TIMEOUT, READY_PREFIX, begin_handoff, has_prefix, io_failure, take_back_from, viewer,
    waited,
};
use super::slice2_helpers::{Checks as _, number, write_fixture};
use crate::clock;
use crate::handoff_viewer::ScriptedViewer;
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_handoff_touch",
    "HandoffTouchTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_each_gesture_reaches_the_page_as_trusted_mouse_and_scroll_input",
            each_gesture_reaches_the_page_as_trusted_mouse_and_scroll_input,
        ),
        LiveCaseSpec::new(
            "test_a_one_finger_drag_scrolls_by_its_distance_and_momentum_and_never_navigates",
            a_one_finger_drag_scrolls_by_its_distance_and_momentum_and_never_navigates,
        ),
        LiveCaseSpec::new(
            "test_typing_reaches_the_tapped_field_and_its_report_follows_the_caret",
            typing_reaches_the_tapped_field_and_its_report_follows_the_caret,
        ),
    ],
);

const PAGE_PREFIX: &str = "touch:";
const TOUCH: &str = concat!(
    "<html><head><title>Touch</title><style>",
    "body{margin:0;height:8000px;background:linear-gradient(#eee,#9ad)}",
    "#field{position:fixed;left:60px;top:80px;width:240px;height:64px;",
    "box-sizing:border-box;font:16px/20px monospace;padding:4px;",
    "border:1px solid #333}",
    "#secret{position:fixed;left:60px;top:180px;width:240px;height:32px}",
    "#pad{position:fixed;left:400px;top:80px;width:200px;height:120px;",
    "background:#9ad}",
    "</style></head><body>",
    "<textarea id=\"field\"></textarea><input id=\"secret\" type=\"password\">",
    "<div id=\"pad\"></div>",
    "<script>",
    "const report=(value)=>fetch('/input-event?value='+encodeURIComponent(value));",
    "const batch=[];let sent=0;let moves=0;let dragged=0;let wheels=[0,0,true];",
    "const push=(...entry)=>batch.push(entry);",
    "addEventListener('mousemove',(event)=>{moves+=1;",
    "if(event.buttons&1)dragged+=1;},true);",
    "addEventListener('mousedown',(event)=>{dragged=0;",
    "push('down',event.isTrusted,event.button,event.target.id);},true);",
    "addEventListener('mouseup',(event)=>push('up',event.isTrusted,event.button,",
    "dragged),true);",
    "addEventListener('click',(event)=>{push('click',event.isTrusted,",
    "event.target.id,event.detail,moves);moves=0;},true);",
    "addEventListener('dblclick',(event)=>push('dblclick',event.isTrusted,",
    "event.target.id),true);",
    "addEventListener('contextmenu',(event)=>{event.preventDefault();",
    "push('contextmenu',event.isTrusted,event.target.id);},true);",
    "addEventListener('wheel',(event)=>{wheels[0]+=event.deltaX;",
    "wheels[1]+=event.deltaY;wheels[2]=wheels[2]&&event.isTrusted;},",
    "{passive:true,capture:true});",
    "addEventListener('keydown',(event)=>push('key',event.isTrusted,event.key),",
    "true);",
    "const field=document.getElementById('field');",
    "field.addEventListener('input',()=>push('value',field.value));",
    "const changed=(what)=>push('viewport',what,visualViewport.width,",
    "visualViewport.height,visualViewport.scale,visualViewport.offsetLeft,",
    "visualViewport.offsetTop,innerWidth,innerHeight,scrollX,scrollY);",
    "addEventListener('resize',()=>changed('resize'));",
    "visualViewport.addEventListener('resize',()=>changed('visual-resize'));",
    "visualViewport.addEventListener('scroll',()=>changed('visual-scroll'));",
    "for(const query of ['(orientation: portrait)','(max-width: 800px)',",
    "'(pointer: coarse)','(hover: none)','(min-resolution: 2dppx)',",
    "'(prefers-reduced-motion: reduce)'])",
    "matchMedia(query).addEventListener('change',()=>changed(query));",
    "addEventListener('pagehide',()=>report('pagehide'));",
    "let shown='';",
    "setInterval(()=>{const now=[scrollX,scrollY,wheels[0],wheels[1],wheels[2]]",
    ".join(',');if(now!==shown){shown=now;push('scroll',scrollX,scrollY,",
    "wheels[0],wheels[1],wheels[2]);}",
    "if(batch.length){",
    "report('touch:'+(sent++)+':'+JSON.stringify(batch.splice(0)));}},20);",
    "setTimeout(()=>report('ready:'+innerWidth+'x'+innerHeight),1000);",
    "</script></body></html>"
);
const PAD: (f64, f64) = (500.0, 140.0);
const FIELD: [f64; 4] = [60.0, 80.0, 240.0, 64.0];
const PAN_POINT: (f64, f64) = (700.0, 400.0);
const DRAG_PIXELS: f64 = 400.0;
const DRAG_UPDATES: usize = 20;
const MOMENTUM_DECAY: f64 = 0.9;
const MOMENTUM_UPDATES: i32 = 30;
const SIDEWAYS_PIXELS: f64 = 300.0;
const UPDATE: Duration = Duration::from_micros(16_667);
const DRAG_FRAMES: i64 = 30;
const RECT_TOLERANCE_PX: f64 = 1.5;
const SETTLE: Duration = Duration::from_secs(1);
const SCROLL_TOLERANCE_PX: f64 = 1.0;

fn momentum() -> Vec<f64> {
    let speed = DRAG_PIXELS / DRAG_UPDATES as f64;
    (1..=MOMENTUM_UPDATES)
        .map(|index| speed * MOMENTUM_DECAY.powi(index))
        .collect()
}

fn page_entries(events: &[String]) -> Vec<Vec<Value>> {
    let mut batches: Vec<(u64, Vec<Vec<Value>>)> = events
        .iter()
        .filter_map(|event| {
            let (number, batch) = event.strip_prefix(PAGE_PREFIX)?.split_once(':')?;
            Some((number.parse().ok()?, serde_json::from_str(batch).ok()?))
        })
        .collect();
    batches.sort_by_key(|(number, _)| *number);
    batches.into_iter().flat_map(|(_, batch)| batch).collect()
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Scroll {
    x: f64,
    y: f64,
    wheel_y: f64,
    trusted: bool,
}

fn near(rect: &Value, expected: [f64; 4]) -> bool {
    ["x", "y", "width", "height"]
        .iter()
        .zip(expected)
        .all(|(key, want)| {
            rect[*key]
                .as_f64()
                .is_some_and(|value| (value - want).abs() <= RECT_TOLERANCE_PX)
        })
}

fn point(at: (f64, f64)) -> Map<String, Value> {
    let mut point = Map::new();
    point.insert("x".into(), Value::from(at.0));
    point.insert("y".into(), Value::from(at.1));
    point
}

fn with_point(mut message: Value, at: (f64, f64)) -> Value {
    if let Value::Object(fields) = &mut message {
        fields.extend(point(at));
    }
    message
}

struct TouchHandoff<'v> {
    viewer: &'v mut ScriptedViewer,
    settled_viewport: usize,
}

impl TouchHandoff<'_> {
    fn kinds(ctx: &CaseContext<'_>, kind: &str) -> Vec<Vec<Value>> {
        page_entries(&ctx.pages.input_events())
            .into_iter()
            .filter(|entry| entry.first().and_then(Value::as_str) == Some(kind))
            .map(|entry| entry.get(1..).unwrap_or_default().to_vec())
            .collect()
    }

    fn viewport_changes(&self, ctx: &CaseContext<'_>) -> Vec<Vec<Value>> {
        Self::kinds(ctx, "viewport").split_off(self.settled_viewport)
    }

    fn wait_for(ctx: &CaseContext<'_>, kind: &str, count: usize) -> CaseOutcome<Vec<Vec<Value>>> {
        waited(ctx, &format!("{count} {kind} entries"), || {
            Self::kinds(ctx, kind).len() >= count
        })?;
        Ok(Self::kinds(ctx, kind))
    }

    fn scroll(ctx: &CaseContext<'_>) -> Scroll {
        match Self::kinds(ctx, "scroll").last().map(Vec::as_slice) {
            Some([x, y, _, wheel_y, trusted]) => Scroll {
                x: x.as_f64().unwrap_or_default(),
                y: y.as_f64().unwrap_or_default(),
                wheel_y: wheel_y.as_f64().unwrap_or_default(),
                trusted: trusted.as_bool().unwrap_or_default(),
            },
            Some(_) | None => Scroll {
                x: 0.0,
                y: 0.0,
                wheel_y: 0.0,
                trusted: true,
            },
        }
    }

    fn settled_scroll(ctx: &CaseContext<'_>) -> Scroll {
        loop {
            let before = ctx.pages.input_events().len();
            clock::pause(SETTLE);
            if ctx.pages.input_events().len() == before {
                return Self::scroll(ctx);
            }
        }
    }

    fn send(&mut self, message: &Value) -> CaseOutcome {
        self.viewer.send(message).map_err(io_failure)
    }

    fn tap(&mut self, at: (f64, f64), clicks: i64, button: &str) -> CaseOutcome {
        self.send(&with_point(
            json!({"type": "tap", "button": button, "clicks": clicks}),
            at,
        ))
    }

    fn field(&mut self, ctx: &CaseContext<'_>, expected: &Value) -> CaseOutcome<Value> {
        let deadline = clock::now() + EVENT_TIMEOUT;
        while clock::now() < deadline {
            let left = deadline.saturating_duration_since(clock::now());
            if left.is_zero() {
                break;
            }
            let message = self
                .viewer
                .receive_message("field", left)
                .map_err(io_failure)?;
            let matches = expected
                .as_object()
                .is_none_or(|wanted| wanted.iter().all(|(key, value)| message[key] == *value));
            if matches {
                return Ok(message);
            }
        }
        ctx.fail(format!("no field report with {expected}"))
    }

    fn caret(&mut self, ctx: &CaseContext<'_>, below: f64) -> CaseOutcome<Value> {
        let deadline = clock::now() + EVENT_TIMEOUT;
        while clock::now() < deadline {
            let caret = self.field(ctx, &json!({"editable": true}))?["caret"].clone();
            if caret["y"].as_f64().is_some_and(|y| y > below) {
                return Ok(caret);
            }
        }
        ctx.fail(format!("no caret report below {below}"))
    }

    fn pan(&mut self, deltas: &[(f64, f64)]) -> CaseOutcome {
        self.send(&with_point(
            json!({"type": "pan", "phase": "begin", "dx": 0, "dy": 0}),
            PAN_POINT,
        ))?;
        for (dx, dy) in deltas {
            clock::pause(UPDATE);
            self.send(&with_point(
                json!({"type": "pan", "phase": "update", "dx": dx, "dy": dy}),
                PAN_POINT,
            ))?;
        }
        self.send(&with_point(
            json!({"type": "pan", "phase": "end", "dx": 0, "dy": 0}),
            PAN_POINT,
        ))
    }
}

fn touch_handoff(
    ctx: &mut CaseContext<'_>,
    body: impl FnOnce(&CaseContext<'_>, &mut TouchHandoff<'_>) -> CaseOutcome,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let url = write_fixture(ctx, "touch.html", TOUCH)?;
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new", &ctx.pages.index_url()])?;
        ctx.session_result(&session, &["open", &url])?;
        waited(ctx, "the touch page", || has_prefix(ctx, READY_PREFIX))?;
        let mut current = viewer(&begin_handoff(ctx, &session, Value::Null)?)?;
        current
            .receive_message("handoff", EVENT_TIMEOUT)
            .map_err(io_failure)?;
        current.receive_frame().map_err(io_failure)?;
        let mut touch = TouchHandoff {
            settled_viewport: TouchHandoff::kinds(ctx, "viewport").len(),
            viewer: &mut current,
        };
        let checked = body(ctx, &mut touch);
        let returned = take_back_from(ctx, &session, &mut current);
        checked.and(returned)
    })
}

fn each_gesture_reaches_the_page_as_trusted_mouse_and_scroll_input(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    touch_handoff(ctx, |ctx, touch| {
        touch.tap(PAD, 1, "left")?;
        let clicks = TouchHandoff::wait_for(ctx, "click", 1)?;
        let click = clicks.first().cloned().unwrap_or_default();
        ctx.assert_eq_msg(
            json!([true, "pad", 1]),
            click.get(..3).unwrap_or_default(),
            &format!("{click:?}"),
        )?;
        ctx.assert_greater(
            number(click.get(3).unwrap_or(&Value::Null))?,
            1.0,
            &format!("{click:?}"),
        )?;

        touch.tap(PAD, 1, "left")?;
        touch.tap(PAD, 2, "left")?;
        ctx.assert_eq(
            json!([[true, "pad"]]),
            TouchHandoff::wait_for(ctx, "dblclick", 1)?,
        )?;

        touch.tap(PAD, 1, "right")?;
        let downs = TouchHandoff::wait_for(ctx, "down", 4)?;
        ctx.assert_true(
            downs.contains(&vec![json!(true), json!(2), json!("pad")]),
            &format!("{downs:?}"),
        )?;
        let ups = TouchHandoff::wait_for(ctx, "up", 4)?.len();
        touch.send(&with_point(
            json!({"type": "down", "button": "left", "clicks": 1}),
            PAD,
        ))?;
        let mut last = PAD;
        for frame in 1..=DRAG_FRAMES {
            clock::pause(UPDATE);
            let points: Vec<Value> = [2 * frame - 1, 2 * frame]
                .iter()
                .map(|step| {
                    let at = (PAD.0 - (*step as f64) * 2.0, PAD.1 + *step as f64);
                    last = at;
                    json!({"x": at.0, "y": at.1, "t": step * 8})
                })
                .collect();
            touch.send(&json!({"type": "moves", "points": points}))?;
        }
        touch.send(&with_point(
            json!({"type": "up", "button": "left", "clicks": 1}),
            last,
        ))?;
        let up = TouchHandoff::wait_for(ctx, "up", ups + 1)?
            .last()
            .cloned()
            .unwrap_or_default();
        ctx.assert_eq_msg(
            json!([true, 0]),
            up.get(..2).unwrap_or_default(),
            &format!("{up:?}"),
        )?;
        ctx.assert_greater_equal(
            number(up.get(2).unwrap_or(&Value::Null))?,
            (DRAG_FRAMES / 2) as f64,
            &format!("{up:?}"),
        )?;
        ctx.assert_eq(Vec::<Vec<Value>>::new(), touch.viewport_changes(ctx))
    })
}

fn a_one_finger_drag_scrolls_by_its_distance_and_momentum_and_never_navigates(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    touch_handoff(ctx, |ctx, touch| {
        let glide = momentum();
        let step = DRAG_PIXELS / DRAG_UPDATES as f64;
        let mut deltas = vec![(0.0, step); DRAG_UPDATES];
        deltas.extend(glide.iter().map(|each| (0.0, *each)));
        touch.pan(&deltas)?;
        let scrolled = TouchHandoff::settled_scroll(ctx);
        let expected = DRAG_PIXELS + glide.iter().sum::<f64>();
        ctx.assert_almost(expected, scrolled.y, SCROLL_TOLERANCE_PX)?;
        ctx.assert_almost(expected, scrolled.wheel_y, SCROLL_TOLERANCE_PX)?;
        ctx.assert_true(scrolled.trusted, &format!("{scrolled:?}"))?;

        touch.pan(&vec![
            (-SIDEWAYS_PIXELS / DRAG_UPDATES as f64, 0.0);
            DRAG_UPDATES
        ])?;
        touch.pan(&vec![
            (SIDEWAYS_PIXELS / DRAG_UPDATES as f64, 0.0);
            DRAG_UPDATES
        ])?;
        let sideways = TouchHandoff::settled_scroll(ctx);
        ctx.assert_eq(0.0, sideways.x)?;
        ctx.assert_almost(expected, sideways.y, SCROLL_TOLERANCE_PX)?;
        ctx.assert_false(
            ctx.pages
                .input_events()
                .iter()
                .any(|event| event == "pagehide"),
            "the page navigated",
        )?;
        ctx.assert_eq(Vec::<Vec<Value>>::new(), touch.viewport_changes(ctx))
    })
}

fn typing_reaches_the_tapped_field_and_its_report_follows_the_caret(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    touch_handoff(ctx, |ctx, touch| {
        touch.tap((180.0, 110.0), 1, "left")?;
        let empty = touch.field(ctx, &json!({"editable": true, "password": false}))?;
        ctx.assert_true(near(&empty["rect"], FIELD), &empty.to_string())?;

        touch.send(&json!({"type": "text", "text": "hello"}))?;
        let hello = vec![json!("hello")];
        waited(ctx, "hello in the field", || {
            TouchHandoff::kinds(ctx, "value").contains(&hello)
        })?;
        let first = touch.caret(ctx, -1.0)?;
        touch.send(&json!({"type": "key", "key": "Backspace"}))?;
        touch.send(&json!({"type": "key", "key": "Enter"}))?;
        touch.send(&json!({"type": "text", "text": "x"}))?;
        let edited = vec![json!("hell\nx")];
        waited(ctx, "the edited text in the field", || {
            TouchHandoff::kinds(ctx, "value").contains(&edited)
        })?;
        let keys: Vec<Vec<Value>> = TouchHandoff::kinds(ctx, "key")
            .into_iter()
            .filter(|entry| entry.get(1) != Some(&json!("Shift")))
            .collect();
        ctx.assert_true(
            keys.contains(&vec![json!(true), json!("Backspace")]),
            &format!("{keys:?}"),
        )?;
        ctx.assert_true(
            keys.contains(&vec![json!(true), json!("Enter")]),
            &format!("{keys:?}"),
        )?;
        ctx.assert_true(
            keys.iter().all(|entry| entry.first() == Some(&json!(true))),
            &format!("{keys:?}"),
        )?;
        let second = touch.caret(ctx, number(&first["y"])?)?;
        ctx.assert_true(near(&empty["rect"], FIELD), &second.to_string())?;

        touch.tap((180.0, 196.0), 1, "left")?;
        let secret = touch.field(ctx, &json!({"editable": true, "password": true}))?;
        ctx.assert_eq(true, &secret["password"])?;
        touch.tap(PAD, 1, "left")?;
        touch.field(ctx, &json!({"editable": false}))?;
        ctx.assert_eq(Vec::<Vec<Value>>::new(), touch.viewport_changes(ctx))
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{FIELD, momentum, near, page_entries};

    #[test]
    fn page_batches_join_in_the_order_the_page_numbered_them() {
        let events = [
            "touch:1:[[\"up\",true,0,3]]".to_owned(),
            "ready:800x600".to_owned(),
            "touch:0:[[\"down\",true,0,\"pad\"]]".to_owned(),
        ];
        let entries = page_entries(&events);
        assert_eq!(json!("down"), entries[0][0]);
        assert_eq!(json!("up"), entries[1][0]);
    }

    #[test]
    fn a_rect_is_near_when_each_side_is_within_the_tolerance() {
        assert!(near(
            &json!({"x": 61, "y": 80, "width": 240, "height": 63}),
            FIELD
        ));
        assert!(!near(
            &json!({"x": 70, "y": 80, "width": 240, "height": 64}),
            FIELD
        ));
        assert!((momentum()[0] - 18.0).abs() < 1e-9);
    }
}
