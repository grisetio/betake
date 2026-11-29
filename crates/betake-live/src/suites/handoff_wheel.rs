use std::time::Duration;

use betake_adapter_protocol::types;
use serde_json::{Value, json};

use super::handoff_helpers::{
    EVENT_TIMEOUT, READY_PREFIX, ViewerBrowser, begin_handoff, io_failure, opened, take_back_from,
    viewer, waited,
};
use super::slice2_helpers::Checks as _;
use super::slice4_helpers::point;
use crate::clock;
use crate::registry::{
    CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, Platform, Quarantine,
};

const LINUX_OVERSHOOT: &[Quarantine] = &[Quarantine {
    issue: 572,
    platforms: &[Platform::Linux],
}];

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_handoff_wheel",
    "HandoffWheelTests",
    EngineScope::Neutral,
    Lane::Serial {
        reason: "asserts 120 Hz wheel delivery and 500 ms scroll latency",
    },
    &[
        LiveCaseSpec::new(
            "test_a_trackpad_flick_scrolls_promptly_and_a_click_after_it_lands_after",
            a_trackpad_flick_scrolls_promptly_and_a_click_after_it_lands_after,
        )
        .quarantined(LINUX_OVERSHOOT),
        LiveCaseSpec::new(
            "test_wheel_ticks_from_the_viewer_page_scroll_the_tab_by_their_total",
            wheel_ticks_from_the_viewer_page_scroll_the_tab_by_their_total,
        )
        .quarantined(LINUX_OVERSHOOT),
    ],
);

const SCROLL_PREFIX: &str = "scroll:";
const SCROLLED: &str = concat!(
    "<html><head><title>Scrolled</title><style>",
    "body{margin:0;height:20000px;background:linear-gradient(#eee,#9ad)}",
    "</style></head><body><script>",
    "const report=(value)=>fetch('/input-event?value='+encodeURIComponent(value));",
    "let batch=[];let sent=0;",
    "const now=()=>performance.timeOrigin+performance.now();",
    "addEventListener('wheel',(event)=>batch.push(['wheel',now(),",
    "event.deltaX,event.deltaY,event.deltaMode,event.isTrusted]),{passive:true});",
    "addEventListener('scroll',()=>batch.push(['scroll',now(),scrollX,scrollY]),",
    "{passive:true});",
    "addEventListener('click',(event)=>batch.push(['click',now(),scrollY,",
    "event.isTrusted]));",
    "setInterval(()=>{if(batch.length){",
    "report('scroll:'+(sent++)+':'+JSON.stringify(batch));batch=[];}},20);",
    "setTimeout(()=>report('ready:'),1000);",
    "</script></body></html>"
);
const WHEEL_POINT: (f64, f64) = (400.0, 300.0);
const FLICK_HZ: f64 = 120.0;
const FLICK_EVENTS: i32 = 90;
const FLICK_PIXELS: f64 = 688.0;
const FLICK_DECAY: f64 = 0.965;
const DELTA_STEP: f64 = 0.25;
const PROMPT_MS: f64 = 500.0;
const VIEWER_TICKS: usize = 5;
const VIEWER_TICK_PIXELS: f64 = 40.0;
const VIEWER_TICK: Duration = Duration::from_millis(50);
const SETTLE: Duration = Duration::from_millis(500);
const CONNECTED: &str =
    "() => document.getElementById('status').textContent.startsWith('Connected')";

fn flick_deltas() -> Vec<f64> {
    let shape: Vec<f64> = (0..FLICK_EVENTS)
        .map(|index| FLICK_DECAY.powi(index))
        .collect();
    let scale = FLICK_PIXELS / shape.iter().sum::<f64>();
    let mut deltas: Vec<f64> = shape
        .iter()
        .map(|each| (scale * each / DELTA_STEP).round_ties_even() * DELTA_STEP)
        .collect();
    let short = FLICK_PIXELS - deltas.iter().sum::<f64>();
    if let Some(first) = deltas.first_mut() {
        *first += short;
    }
    deltas
}

#[derive(Debug, Clone, PartialEq)]
enum PageEntry {
    Wheel {
        dx: f64,
        dy: f64,
        mode: i64,
        trusted: bool,
    },
    Scroll {
        at_ms: f64,
        y: f64,
    },
    Click {
        at_ms: f64,
        trusted: bool,
    },
}

fn page_entry(entry: &Value) -> Option<PageEntry> {
    let at_ms = entry[1].as_f64()?;
    match entry[0].as_str()? {
        "wheel" => Some(PageEntry::Wheel {
            dx: entry[2].as_f64()?,
            dy: entry[3].as_f64()?,
            mode: entry[4].as_i64()?,
            trusted: entry[5].as_bool()?,
        }),
        "scroll" => Some(PageEntry::Scroll {
            at_ms,
            y: entry[3].as_f64()?,
        }),
        "click" => Some(PageEntry::Click {
            at_ms,
            trusted: entry[3].as_bool()?,
        }),
        _ => None,
    }
}

fn page_entries(events: &[String]) -> Vec<PageEntry> {
    let mut batches: Vec<(u64, Vec<Value>)> = events
        .iter()
        .filter_map(|event| {
            let (number, batch) = event.strip_prefix(SCROLL_PREFIX)?.split_once(':')?;
            Some((number.parse().ok()?, serde_json::from_str(batch).ok()?))
        })
        .collect();
    batches.sort_by_key(|(number, _)| *number);
    batches
        .iter()
        .flat_map(|(_, batch)| batch.iter().filter_map(page_entry))
        .collect()
}

fn page_since(ctx: &CaseContext<'_>, start: usize) -> Vec<PageEntry> {
    page_entries(&ctx.pages.input_events()).split_off(start)
}

fn wheel_total(page: &[PageEntry]) -> (f64, f64) {
    page.iter().fold((0.0, 0.0), |(x, y), entry| match entry {
        PageEntry::Wheel { dx, dy, .. } => (x + dx, y + dy),
        PageEntry::Scroll { .. } | PageEntry::Click { .. } => (x, y),
    })
}

fn final_scroll(page: &[PageEntry]) -> Option<(f64, f64)> {
    let final_y = page.iter().rev().find_map(|entry| match entry {
        PageEntry::Scroll { y, .. } => Some(*y),
        PageEntry::Wheel { .. } | PageEntry::Click { .. } => None,
    })?;
    page.iter().find_map(|entry| match entry {
        PageEntry::Scroll { at_ms, y } if *y == final_y => Some((*at_ms, final_y)),
        PageEntry::Scroll { .. } | PageEntry::Wheel { .. } | PageEntry::Click { .. } => None,
    })
}

fn has_click(page: &[PageEntry]) -> bool {
    page.iter()
        .any(|entry| matches!(entry, PageEntry::Click { .. }))
}

fn a_trackpad_flick_scrolls_promptly_and_a_click_after_it_lands_after(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let (page, last_sent_ms, sent) = ctx.with_broker(true, |ctx| {
        let (session, _) = opened(ctx, "scrolled.html", SCROLLED, READY_PREFIX)?;
        let mut current = viewer(&begin_handoff(ctx, &session, Value::Null)?)?;
        current
            .receive_message("handoff", EVENT_TIMEOUT)
            .map_err(io_failure)?;
        current.receive_frame().map_err(io_failure)?;
        let (x, y) = WHEEL_POINT;
        current
            .send(&json!({"type": "move", "x": x, "y": y}))
            .map_err(io_failure)?;
        clock::pause(SETTLE);
        let start = page_entries(&ctx.pages.input_events()).len();
        let deltas = flick_deltas();
        let began = clock::now();
        let mut last_sent_ms = 0.0;
        for (index, dy) in deltas.iter().enumerate() {
            let due = began + Duration::from_secs_f64(index as f64 / FLICK_HZ);
            clock::pause(due.saturating_duration_since(clock::now()));
            current
                .send(&json!({"type": "wheel", "x": x, "y": y, "dx": 0, "dy": dy}))
                .map_err(io_failure)?;
            last_sent_ms = clock::unix_ms();
        }
        for kind in ["down", "up"] {
            current
                .send(&json!({"type": kind, "x": x, "y": y, "button": "left", "clicks": 1}))
                .map_err(io_failure)?;
        }
        waited(ctx, "the click after the flick", || {
            has_click(&page_since(ctx, start))
        })?;
        clock::pause(SETTLE);
        let page = page_since(ctx, start);
        take_back_from(ctx, &session, &mut current)?;
        Ok((page, last_sent_ms, deltas.len()))
    })?;

    let summary = format!("sent {sent} wheels; the page saw {page:?}");
    let wheels: Vec<&PageEntry> = page
        .iter()
        .filter(|entry| matches!(entry, PageEntry::Wheel { .. }))
        .collect();
    ctx.assert_true(
        wheels.iter().all(|entry| {
            matches!(
                entry,
                PageEntry::Wheel {
                    mode: 0,
                    trusted: true,
                    ..
                }
            )
        }),
        &summary,
    )?;
    ctx.assert_eq_msg(FLICK_PIXELS, wheel_total(&page).1, &summary)?;
    let Some((reached_ms, final_y)) = final_scroll(&page) else {
        return ctx.fail(format!("the page never scrolled: {summary}"));
    };
    ctx.assert_eq_msg(FLICK_PIXELS, final_y, &summary)?;
    ctx.assert_less(reached_ms - last_sent_ms, PROMPT_MS, &summary)?;
    let clicks: Vec<(usize, f64, bool)> = page
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| match entry {
            PageEntry::Click { at_ms, trusted } => Some((index, *at_ms, *trusted)),
            PageEntry::Wheel { .. } | PageEntry::Scroll { .. } => None,
        })
        .collect();
    let [(click_at, clicked_ms, trusted)] = clicks.as_slice() else {
        return ctx.fail(format!("expected one click: {summary}"));
    };
    ctx.assert_true(*trusted, &summary)?;
    ctx.assert_less(clicked_ms - last_sent_ms, PROMPT_MS, &summary)?;
    let last_wheel = page
        .iter()
        .rposition(|entry| matches!(entry, PageEntry::Wheel { .. }))
        .unwrap_or_default();
    ctx.assert_less(last_wheel as f64, *click_at as f64, &summary)
}

fn wheel_ticks_from_the_viewer_page_scroll_the_tab_by_their_total(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let total = VIEWER_TICKS as f64 * VIEWER_TICK_PIXELS;
    let page = ctx.with_broker(true, |ctx| {
        let (session, _) = opened(ctx, "scrolled.html", SCROLLED, READY_PREFIX)?;
        let url = begin_handoff(ctx, &session, Value::Null)?;
        let mut browser = ViewerBrowser::open(ctx, &url)?;
        let connected = (|| -> CaseOutcome<Vec<PageEntry>> {
            let deadline = clock::now() + EVENT_TIMEOUT;
            while browser.script(CONNECTED)? != Value::Bool(true) {
                if clock::now() > deadline {
                    return ctx.fail(format!("the viewer page says {:?}", browser.status()?));
                }
                clock::pause(SETTLE);
            }
            clock::pause(SETTLE);
            let start = page_entries(&ctx.pages.input_events()).len();
            let (x, y) = WHEEL_POINT;
            for _ in 0..VIEWER_TICKS {
                browser.forward(types::ForwardedInput::WheelTurn(types::WheelTurn {
                    point: point(x, y)?,
                    delta: point(0.0, VIEWER_TICK_PIXELS)?,
                }))?;
                clock::pause(VIEWER_TICK);
            }
            waited(ctx, "the tab to scroll by every tick", || {
                final_scroll(&page_since(ctx, start)).is_some_and(|(_, y)| y >= total)
            })?;
            clock::pause(SETTLE);
            Ok(page_since(ctx, start))
        })();
        browser.close();
        let page = connected?;
        take_back_from(ctx, &session, &mut viewer(&url)?)?;
        Ok(page)
    })?;
    let (dx, dy) = wheel_total(&page);
    ctx.assert_eq_msg(total, dy, &format!("{page:?}"))?;
    ctx.assert_eq_msg(0.0, dx, &format!("{page:?}"))?;
    ctx.assert_true(
        page.iter()
            .all(|entry| !matches!(entry, PageEntry::Wheel { trusted: false, .. })),
        &format!("{page:?}"),
    )?;
    ctx.assert_eq_msg(
        Some(total),
        final_scroll(&page).map(|(_, y)| y),
        &format!("{page:?}"),
    )
}

#[cfg(test)]
mod tests {
    use super::{FLICK_PIXELS, PageEntry, final_scroll, flick_deltas, page_entries, wheel_total};

    #[test]
    fn a_flick_sums_to_its_distance_in_quarter_pixels() {
        let deltas = flick_deltas();
        assert_eq!(90, deltas.len());
        assert!((deltas.iter().sum::<f64>() - FLICK_PIXELS).abs() < 1e-9);
        assert!(
            deltas
                .iter()
                .all(|delta| *delta > 0.0 && (delta * 4.0).fract() == 0.0)
        );
    }

    #[test]
    fn the_page_reports_join_in_order_and_the_scroll_settles_where_it_first_reached() {
        let events = [
            "scroll:1:[[\"scroll\",30,0,40],[\"click\",31,40,true]]".to_owned(),
            "scroll:0:[[\"wheel\",10,0,40,0,true],[\"scroll\",20,0,40]]".to_owned(),
        ];
        let page = page_entries(&events);
        assert_eq!(
            PageEntry::Wheel {
                dx: 0.0,
                dy: 40.0,
                mode: 0,
                trusted: true
            },
            page[0]
        );
        assert_eq!((0.0, 40.0), wheel_total(&page));
        assert_eq!(Some((20.0, 40.0)), final_scroll(&page));
    }
}
