use std::collections::BTreeSet;
use std::time::Duration;

use betake_adapter_protocol::types;
use serde_json::Value;

use super::handoff_helpers::{
    EVENT_TIMEOUT, READY_PREFIX, TAKEN_BACK, ViewerBrowser, begin_handoff, opened, take_back,
    waited,
};
use super::slice4_helpers::{finite, point};
use crate::clock;
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_handoff",
    "HandoffPointerTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_coalesced_points_from_the_viewer_page_reach_the_tab_in_order",
        coalesced_points_from_the_viewer_page_reach_the_tab_in_order,
    )],
);

const POINTER_PREFIX: &str = "pointer:";
const POINTER: &str = concat!(
    "<html><head><title>Pointer</title><style>",
    "body{margin:0;height:100vh;background:#eee}",
    "</style></head><body><script>",
    "const report=(value)=>fetch('/input-event?value='+encodeURIComponent(value));",
    "let batch=[];let sent=0;let frame=0;",
    "const tick=()=>{frame+=1;requestAnimationFrame(tick);};",
    "requestAnimationFrame(tick);",
    "const now=()=>performance.timeOrigin+performance.now();",
    "addEventListener('pointermove',(event)=>batch.push(['move',frame,now(),",
    "event.getCoalescedEvents().map((each)=>",
    "[each.clientX,each.clientY,each.timeStamp])]),true);",
    "for(const type of ['pointerdown','pointerup'])addEventListener(type,",
    "(event)=>batch.push([type,frame,now(),event.button]),true);",
    "for(const type of ['keydown','keyup'])addEventListener(type,",
    "(event)=>batch.push([type,frame,now(),event.key]),true);",
    "setInterval(()=>{if(batch.length){",
    "report('pointer:'+(sent++)+':'+JSON.stringify(batch));batch=[];}},50);",
    "setTimeout(()=>report('ready:'),1000);",
    "</script></body></html>"
);
const BURST_POINTS: usize = 20;
const BURST_SPACING_MS: f64 = 2.0;
const BURST_START: (f64, f64) = (500.0, 400.0);
const BURST_STEP: (f64, f64) = (3.0, 2.0);
const POINT_TOLERANCE_PX: f64 = 0.75;
const SETTLE: Duration = Duration::from_millis(500);
const POLL: Duration = Duration::from_millis(100);
const CONNECTED: &str =
    "() => document.getElementById('status').textContent.startsWith('Connected')";

#[derive(Debug, Clone, PartialEq)]
struct PageInput {
    kind: String,
    frame: i64,
    points: Vec<(f64, f64)>,
}

fn page_input(entry: &Value) -> Option<PageInput> {
    let kind = entry[0].as_str()?.to_owned();
    let frame = entry[1].as_i64()?;
    let points = if kind == "move" {
        entry[3]
            .as_array()?
            .iter()
            .map(|each| Some((each[0].as_f64()?, each[1].as_f64()?)))
            .collect::<Option<Vec<_>>>()?
    } else {
        Vec::new()
    };
    Some(PageInput {
        kind,
        frame,
        points,
    })
}

fn page_inputs(events: &[String]) -> Vec<PageInput> {
    let mut batches: Vec<(u64, Vec<Value>)> = events
        .iter()
        .filter_map(|event| {
            let (number, batch) = event.strip_prefix(POINTER_PREFIX)?.split_once(':')?;
            Some((number.parse().ok()?, serde_json::from_str(batch).ok()?))
        })
        .collect();
    batches.sort_by_key(|(number, _)| *number);
    batches
        .iter()
        .flat_map(|(_, batch)| batch.iter().filter_map(page_input))
        .collect()
}

fn inputs_since(ctx: &CaseContext<'_>, start: usize) -> Vec<PageInput> {
    page_inputs(&ctx.pages.input_events()).split_off(start)
}

fn page_points(inputs: &[PageInput]) -> Vec<(f64, f64)> {
    inputs
        .iter()
        .flat_map(|each| each.points.iter().copied())
        .collect()
}

fn evenly_spaced(points: &[(f64, f64)]) -> bool {
    let steps: Vec<(f64, f64)> = points
        .windows(2)
        .filter_map(|pair| match pair {
            [first, second] => Some((second.0 - first.0, second.1 - first.1)),
            _ => None,
        })
        .collect();
    let Some(first) = steps.first() else {
        return false;
    };
    let scale = first.0 / BURST_STEP.0;
    scale > 0.0
        && steps.iter().all(|step| {
            (step.0 - first.0).abs() <= 2.0 * POINT_TOLERANCE_PX
                && (step.1 - BURST_STEP.1 * scale).abs() <= 2.0 * POINT_TOLERANCE_PX
        })
}

fn burst() -> CaseOutcome<types::ForwardedInput> {
    let points = (0..BURST_POINTS)
        .map(|index| {
            let step = index as f64;
            Ok(types::PathPoint {
                point: point(
                    BURST_START.0 + BURST_STEP.0 * step,
                    BURST_START.1 + BURST_STEP.1 * step,
                )?,
                at_ms: finite(step * BURST_SPACING_MS)?,
            })
        })
        .collect::<CaseOutcome<Vec<_>>>()?;
    Ok(types::ForwardedInput::PointerPath(types::PointerPath {
        points,
    }))
}

fn driven(
    ctx: &CaseContext<'_>,
    session: &str,
    browser: &mut ViewerBrowser,
) -> CaseOutcome<Vec<PageInput>> {
    let deadline = clock::now() + EVENT_TIMEOUT;
    while browser.script(CONNECTED)? != Value::Bool(true) {
        if clock::now() > deadline {
            return ctx.fail(format!("the viewer page says {:?}", browser.status()?));
        }
        clock::pause(POLL);
    }
    ctx.assert_false(
        browser.has_ending_controls()?,
        "the viewer page offers ending controls",
    )?;
    let mut hover = 0.0;
    let deadline = clock::now() + EVENT_TIMEOUT;
    while !inputs_since(ctx, 0).iter().any(|each| each.kind == "move") {
        if clock::now() > deadline {
            return ctx.fail("no hover reached the tab");
        }
        hover += 1.0;
        browser.forward(types::ForwardedInput::PointerMove(types::PointerMove {
            point: point(BURST_START.0 - 100.0 + hover, BURST_START.1)?,
        }))?;
        clock::pause(POLL);
    }
    clock::pause(SETTLE);
    let start = page_inputs(&ctx.pages.input_events()).len();
    browser.forward(burst()?)?;
    waited(ctx, "every burst point to reach the tab", || {
        page_points(&inputs_since(ctx, start)).len() >= BURST_POINTS
    })?;
    clock::pause(SETTLE);
    ctx.assert_eq("taken_back", &take_back(ctx, session, None)?["outcome"])?;
    let deadline = clock::now() + EVENT_TIMEOUT;
    while browser.status()? != TAKEN_BACK {
        if clock::now() > deadline {
            return ctx.fail(format!("the viewer page says {:?}", browser.status()?));
        }
        clock::pause(POLL);
    }
    Ok(inputs_since(ctx, start))
}

fn coalesced_points_from_the_viewer_page_reach_the_tab_in_order(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let received = ctx.with_broker(true, |ctx| {
        let (session, _) = opened(ctx, "pointer.html", POINTER, READY_PREFIX)?;
        let url = begin_handoff(ctx, &session, Value::Null)?;
        let mut browser = ViewerBrowser::open(ctx, &url)?;
        let received = driven(ctx, &session, &mut browser);
        browser.close();
        received
    })?;
    let landed = page_points(&received);
    let shown = format!("{received:?}");
    ctx.assert_eq_msg(BURST_POINTS, landed.len(), &shown)?;
    ctx.assert_true(evenly_spaced(&landed), &shown)?;
    let frames: Vec<i64> = received
        .iter()
        .filter(|each| each.kind == "move")
        .map(|each| each.frame)
        .collect();
    let distinct: BTreeSet<i64> = frames.iter().copied().collect();
    ctx.assert_eq_msg(frames.len(), distinct.len(), &shown)
}

#[cfg(test)]
mod tests {
    use super::{evenly_spaced, page_inputs, page_points};

    #[test]
    fn landed_points_are_even_when_each_step_keeps_the_bursts_slope() {
        assert!(evenly_spaced(&[(10.0, 20.0), (11.5, 21.0), (13.0, 22.0)]));
        assert!(!evenly_spaced(&[(10.0, 20.0), (11.5, 21.0), (20.0, 22.0)]));
        assert!(!evenly_spaced(&[(10.0, 20.0)]));
    }

    #[test]
    fn coalesced_moves_join_in_the_order_the_page_numbered_them() {
        let events = [
            "pointer:1:[[\"move\",4,9.0,[[3,4,1.0]]]]".to_owned(),
            "pointer:0:[[\"move\",2,8.0,[[1,2,0.5]]],[\"pointerdown\",3,8.5,0]]".to_owned(),
        ];
        let inputs = page_inputs(&events);
        assert_eq!(3, inputs.len());
        assert_eq!(vec![(1.0, 2.0), (3.0, 4.0)], page_points(&inputs));
    }
}
