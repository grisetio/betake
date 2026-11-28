use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use betake_adapter_protocol::types::{self, EncodedHeader};
use betake_adapter_protocol::{Event, EventName, TabId, ops};
use serde_json::{Value, json};

use super::slice4_helpers::{
    close_tab, eventually, forward_input, items, number, opened_tab, point, pointer_tap, pump_for,
    round_half_even, run_script, text,
};
use crate::clock;
use crate::firefox_case::{DEFAULT_PROBE, Driver, FixtureServer, adapter_for};
use crate::registry::{
    CaseContext, CaseOutcome, Engine, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, Platform,
    Quarantine,
};

#[derive(Debug, Clone, Copy)]
struct ViewerArea {
    width: f64,
    height: f64,
}

const WINDOW_TESTS: &str = "crates/betake-firefox-adapter/src/handoff/tests.rs";
const WINDOW_STEP: f64 = 40.0;
const MIN_WINDOW_WIDTH: i64 = 600;
const MIN_WINDOW_HEIGHT: i64 = 600;
const FOLDED: ViewerArea = ViewerArea {
    width: 475.0,
    height: 605.0,
};
const UNFOLDED: ViewerArea = ViewerArea {
    width: 840.0,
    height: 700.0,
};
const SETTLE_MS: u64 = 500;
const WAIT: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(20);
const TAP_SLOP_PX: f64 = 1.0;
const RESIZE_EVENTS: &[&str] = &["resize", "visualViewport.resize"];
const POP_UPS_ALLOWED: &str = "dom.disable_open_during_load";
const VISIBLE_SIZE_READING: &str =
    "() => [document.visibilityState, innerWidth, innerHeight, outerWidth, outerHeight]";
const COMPARED: &[&str] = &[
    "inner",
    "outer",
    "position",
    "client",
    "visual",
    "media",
    "screen",
    "ratio",
    "focused",
    "visibility",
    "corner",
];
const KEPT: &[&str] = &["position", "screen", "ratio", "focused", "visibility"];

fn measure_page() -> String {
    format!(
        r#"<!doctype html><meta charset="utf-8"><title>measure</title>
<style>html,body{{margin:0;height:100%;overflow:hidden}}
#corner{{position:fixed;right:24px;bottom:24px;width:64px;height:40px}}</style>
<button id="corner">tap</button>
<script>
const seen = [];
const own = event => event.target === window || event.target === document;
for (const name of ["resize", "visibilitychange", "focus", "blur", "pagehide",
                    "pageshow", "orientationchange", "fullscreenchange", "scroll"]) {{
  window.addEventListener(name, event => {{ if (own(event)) seen.push(name); }}, true);
}}
visualViewport.addEventListener("resize", () => seen.push("visualViewport.resize"));
visualViewport.addEventListener("scroll", () => seen.push("visualViewport.scroll"));
const post = body => fetch("/report", {{method: "POST", body: JSON.stringify(body)}});
const box = element => {{
  const rect = element.getBoundingClientRect();
  return [rect.left, rect.top, rect.width, rect.height];
}};
const matches = query => matchMedia(query).matches;
function reading(kind) {{
  const root = document.documentElement;
  return {{
    page: location.pathname,
    kind,
    inner: [innerWidth, innerHeight],
    outer: [outerWidth, outerHeight],
    position: [screenX, screenY],
    client: [root.clientWidth, root.clientHeight],
    visual: [visualViewport.width, visualViewport.height, visualViewport.scale],
    media: [
      matches(`(width: ${{innerWidth}}px)`),
      matches(`(height: ${{innerHeight}}px)`),
      matches(`(min-width: ${{innerWidth}}px) and (max-width: ${{innerWidth}}px)`),
      matches(`(aspect-ratio: ${{innerWidth}}/${{innerHeight}})`),
      matches(`(device-width: ${{screen.width}}px)`),
      matches(`(device-height: ${{screen.height}}px)`),
    ],
    screen: [screen.width, screen.height, screen.availWidth, screen.availHeight,
             screen.availLeft, screen.availTop],
    ratio: devicePixelRatio,
    focused: document.hasFocus(),
    visibility: document.visibilityState,
    corner: box(document.getElementById("corner")),
    events: seen.splice(0),
  }};
}}
let settling = 0;
window.addEventListener("resize", () => {{
  clearTimeout(settling);
  settling = setTimeout(() => post(reading("settled")), {SETTLE_MS});
}});
document.addEventListener("click", event => post({{
  page: location.pathname, kind: "click", target: event.target.id,
  x: event.clientX, y: event.clientY,
}}));
addEventListener("pageshow", () => setTimeout(() => post(reading("loaded")), {SETTLE_MS}));
</script>"#
    )
}

fn pages() -> [(&'static str, String); 3] {
    let measure = measure_page();
    [
        ("/measure", measure.clone()),
        ("/sibling", measure.clone()),
        (
            "/opens-sibling",
            format!("{measure}<script>window.open('/sibling', '_blank');</script>"),
        ),
    ]
}

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_window_fit",
    "FirefoxWindowFitTests",
    EngineScope::Specific {
        engines: &[Engine::FirefoxPatched],
        covered_by: WINDOW_TESTS,
    },
    Lane::Serial {
        reason: "sensitive to compositor window sizing under load",
    },
    &[
        LiveCaseSpec::new(
            "test_every_size_a_page_reads_agrees_and_returns_exactly",
            every_size_a_page_reads_agrees_and_returns_exactly,
        )
        .quarantined(&[Quarantine {
            issue: 576,
            platforms: &[Platform::Linux],
        }]),
        LiveCaseSpec::new(
            "test_a_tap_lands_on_its_target_before_after_and_back",
            a_tap_lands_on_its_target_before_after_and_back,
        ),
        LiveCaseSpec::new(
            "test_the_encoded_stream_follows_the_new_viewport",
            the_encoded_stream_follows_the_new_viewport,
        )
        .quarantined(&[Quarantine {
            issue: 575,
            platforms: &[Platform::Linux],
        }]),
        LiveCaseSpec::new(
            "test_the_shown_sibling_follows_the_window_and_a_hidden_one_waits",
            the_shown_sibling_follows_the_window_and_a_hidden_one_waits,
        ),
        LiveCaseSpec::new(
            "test_closing_the_fitted_tab_restores_its_window_for_the_others",
            closing_the_fitted_tab_restores_its_window_for_the_others,
        ),
    ],
);

fn window_size(area: ViewerArea, room: &types::WindowRoom) -> Option<types::WindowSize> {
    let normal = &room.normal;
    let normal_width = normal.width as f64;
    if area.width >= normal_width {
        return None;
    }
    let lowest_width = MIN_WINDOW_WIDTH.min(normal.width) as f64;
    let highest = room.available_height as f64;
    let lowest_height = (MIN_WINDOW_HEIGHT as f64).min(highest);
    let aspect = area.height / area.width;
    let chrome_width = room.chrome.width as f64;
    let chrome_height = room.chrome.height as f64;
    let width_within = |width: f64| width.max(lowest_width).min(normal_width);
    let height_for = |width: f64| (width - chrome_width) * aspect + chrome_height;
    let width_for = |height: f64| (height - chrome_height) / aspect + chrome_width;

    let mut width = width_within(WINDOW_STEP * (area.width / WINDOW_STEP + 0.5).floor());
    let mut height = WINDOW_STEP * (height_for(width) / WINDOW_STEP).floor();
    if height > highest {
        height = highest;
        width = width_within(WINDOW_STEP * (width_for(height) / WINDOW_STEP).ceil());
    } else if height < lowest_height {
        height = WINDOW_STEP * (lowest_height / WINDOW_STEP).ceil();
        width = width_within(WINDOW_STEP * (width_for(height) / WINDOW_STEP).ceil());
    }
    let size = types::WindowSize {
        width: width as i64,
        height: height as i64,
    };
    if (size.width, size.height) == (normal.width, normal.height) {
        return None;
    }
    Some(size)
}

fn pair(reading: &Value, name: &str) -> (f64, f64) {
    let values = items(&reading[name]);
    (
        values.first().map_or(f64::NAN, number),
        values.get(1).map_or(f64::NAN, number),
    )
}

fn comparable(reading: &Value) -> Value {
    Value::Object(
        COMPARED
            .iter()
            .map(|name| ((*name).to_owned(), reading[*name].clone()))
            .collect(),
    )
}

fn corner_center(reading: &Value) -> (f64, f64) {
    let corner: Vec<f64> = items(&reading["corner"]).iter().map(number).collect();
    match corner.as_slice() {
        [left, top, width, height, ..] => (left + width / 2.0, top + height / 2.0),
        _ => (f64::NAN, f64::NAN),
    }
}

fn shown_pair(pair: (f64, f64)) -> String {
    format!("({}, {})", json!(pair.0), json!(pair.1))
}

struct Fit {
    server: FixtureServer,
    driver: Driver,
    opened: Rc<RefCell<Vec<TabId>>>,
}

impl Drop for Fit {
    fn drop(&mut self) {
        self.server.close();
    }
}

impl Fit {
    fn set_up(ctx: &mut CaseContext<'_>) -> CaseOutcome<Self> {
        let pages = pages();
        let served: Vec<(&str, &str)> = pages
            .iter()
            .map(|(path, page)| (*path, page.as_str()))
            .collect();
        let server = FixtureServer::new(DEFAULT_PROBE, &served)?;
        let opened: Rc<RefCell<Vec<TabId>>> = Rc::default();
        let config = ctx.config_with(json!({"firefox_prefs": {POP_UPS_ALLOWED: false}}))?;
        let mut driver = adapter_for(config)?;
        let recorded = Rc::clone(&opened);
        driver.set_handler(EventName::PageOpened, move |event| {
            if let Event::PageOpened { opened } = event {
                recorded.borrow_mut().push(opened.tab.tab_id.clone());
            }
        });
        let driver = ctx.started(Some(driver))?;
        Ok(Self {
            server,
            driver,
            opened,
        })
    }

    fn reports(&self, page: &str, kind: &str) -> Vec<Value> {
        self.server
            .reports()
            .into_iter()
            .filter(|report| {
                report.is_object()
                    && report.get("page").and_then(Value::as_str) == Some(page)
                    && report.get("kind").and_then(Value::as_str) == Some(kind)
            })
            .collect()
    }

    fn next_report(&mut self, page: &str, kind: &str, seen: usize) -> CaseOutcome<Value> {
        let server = &self.server;
        let counted = |server: &FixtureServer| {
            server
                .reports()
                .iter()
                .filter(|report| {
                    report.get("page").and_then(Value::as_str) == Some(page)
                        && report.get("kind").and_then(Value::as_str) == Some(kind)
                })
                .count()
        };
        eventually(
            &mut self.driver,
            WAIT,
            POLL,
            |_| Ok(counted(server) > seen),
            &format!("no {kind} report"),
        )?;
        Ok(self
            .reports(page, kind)
            .get(seen)
            .cloned()
            .unwrap_or(Value::Null))
    }

    fn window_room(&mut self, tab: &TabId) -> CaseOutcome<types::WindowRoom> {
        let room = self.driver.call(
            ops::WindowRoom {
                tab_id: tab.clone(),
            },
            None,
        )?;
        room.ok_or_else(|| crate::registry::CaseError::Failed("the tab has no window room".into()))
    }

    fn size_window(&mut self, tab: &TabId, size: Option<types::WindowSize>) -> CaseOutcome {
        Ok(self.driver.call(
            ops::SizeWindow {
                tab_id: tab.clone(),
                size,
            },
            None,
        )?)
    }

    fn opened_measure(&mut self) -> CaseOutcome<(TabId, Value, types::WindowRoom)> {
        let tab = opened_tab(&mut self.driver, &format!("{}measure", self.server.url()))?;
        let loaded = self.next_report("/measure", "loaded", 0)?;
        let room = self.window_room(&tab)?;
        Ok((tab, loaded, room))
    }

    fn resized(&mut self, tab: &TabId, size: Option<types::WindowSize>) -> CaseOutcome<Value> {
        let seen = self.reports("/measure", "settled").len();
        self.size_window(tab, size)?;
        self.next_report("/measure", "settled", seen)
    }

    fn visible_size(&mut self, tab: &TabId) -> CaseOutcome<Value> {
        run_script(&mut self.driver, tab, VISIBLE_SIZE_READING)
    }

    fn eventually_reads(&mut self, tab: &TabId, expected: &Value) -> CaseOutcome {
        let deadline = clock::now() + WAIT;
        while self.visible_size(tab)? != *expected {
            if clock::now() > deadline {
                return Err(crate::registry::CaseError::Failed(format!(
                    "{tab} never read {expected}"
                )));
            }
            pump_for(&mut self.driver, POLL)?;
        }
        Ok(())
    }

    fn opened_sibling(
        &mut self,
    ) -> CaseOutcome<(TabId, TabId, types::WindowRoom, types::WindowSize)> {
        let opener = opened_tab(
            &mut self.driver,
            &format!("{}opens-sibling", self.server.url()),
        )?;
        let opened = Rc::clone(&self.opened);
        eventually(
            &mut self.driver,
            WAIT,
            POLL,
            |_| Ok(!opened.borrow().is_empty()),
            "no sibling tab opened",
        )?;
        let Some(sibling) = self.opened.borrow().first().cloned() else {
            return Err(crate::registry::CaseError::Failed(
                "no sibling tab opened".into(),
            ));
        };
        self.next_report("/sibling", "loaded", 0)?;
        self.next_report("/opens-sibling", "loaded", 0)?;
        let room = self.window_room(&opener)?;
        let Some(size) = window_size(FOLDED, &room) else {
            return Err(crate::registry::CaseError::Failed(
                "the folded area needs no window size".into(),
            ));
        };
        Ok((opener, sibling, room, size))
    }
}

fn assert_consistent(ctx: &CaseContext<'_>, reading: &Value, chrome: (f64, f64)) -> CaseOutcome {
    let shown = reading.to_string();
    let inner = pair(reading, "inner");
    let outer = pair(reading, "outer");
    ctx.assert_eq_msg(
        [chrome.0, chrome.1],
        [outer.0 - inner.0, outer.1 - inner.1],
        &shown,
    )?;
    ctx.assert_eq_msg(
        [inner.0, inner.1],
        {
            let client = pair(reading, "client");
            [client.0, client.1]
        },
        &shown,
    )?;
    ctx.assert_eq_msg(json!([inner.0, inner.1, 1]), &reading["visual"], &shown)?;
    ctx.assert_eq_msg([true; 6], &reading["media"], &shown)?;
    let (left, top) = pair(reading, "position");
    let screen: Vec<f64> = items(&reading["screen"]).iter().map(number).collect();
    let [_, _, avail_width, avail_height, avail_left, avail_top] = screen.as_slice() else {
        return ctx.fail(format!("the screen reading is short: {shown}"));
    };
    ctx.assert_true(left >= *avail_left, &shown)?;
    ctx.assert_true(top >= *avail_top, &shown)?;
    ctx.assert_true(left + outer.0 <= avail_left + avail_width, &shown)?;
    ctx.assert_true(top + outer.1 <= avail_top + avail_height, &shown)
}

fn assert_only_resizes(ctx: &CaseContext<'_>, reading: &Value) -> CaseOutcome {
    let shown = reading.to_string();
    let events: Vec<String> = items(&reading["events"]).iter().map(text).collect();
    ctx.assert_true(events.iter().any(|event| event == "resize"), &shown)?;
    ctx.assert_true(
        events
            .iter()
            .all(|event| RESIZE_EVENTS.contains(&event.as_str())),
        &shown,
    )
}

fn every_size_a_page_reads_agrees_and_returns_exactly(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let mut fit = Fit::set_up(ctx)?;
    let (tab, before, room) = fit.opened_measure()?;
    let outer = pair(&before, "outer");
    let inner = pair(&before, "inner");
    let chrome = (outer.0 - inner.0, outer.1 - inner.1);
    ctx.assert_eq(
        [room.normal.width as f64, room.normal.height as f64],
        [outer.0, outer.1],
    )?;
    ctx.assert_eq(
        [room.chrome.width as f64, room.chrome.height as f64],
        [chrome.0, chrome.1],
    )?;
    assert_consistent(ctx, &before, chrome)?;
    let Some(size) = window_size(FOLDED, &room) else {
        return ctx.fail("the folded area needs no window size");
    };

    let after = fit.resized(&tab, Some(size.clone()))?;

    let outer_after = pair(&after, "outer");
    ctx.assert_eq(
        [size.width as f64, size.height as f64],
        [outer_after.0, outer_after.1],
    )?;
    assert_consistent(ctx, &after, chrome)?;
    for kept in KEPT {
        ctx.assert_eq_msg(&before[*kept], &after[*kept], kept)?;
    }
    assert_only_resizes(ctx, &after)?;

    let restored = fit.resized(&tab, None)?;

    ctx.assert_eq(comparable(&before), comparable(&restored))?;
    assert_only_resizes(ctx, &restored)
}

fn tapped(
    ctx: &CaseContext<'_>,
    fit: &mut Fit,
    tab: &TabId,
    reading: &Value,
    seen: usize,
) -> CaseOutcome {
    let (x, y) = corner_center(reading);
    forward_input(&mut fit.driver, tab, pointer_tap(point(x, y)?))?;
    let click = fit.next_report("/measure", "click", seen)?;
    ctx.assert_eq_msg("corner", &click["target"], &click.to_string())?;
    let landed = |name: &str, expected: f64| (expected - number(&click[name])).abs() <= TAP_SLOP_PX;
    ctx.assert_true(
        landed("x", x),
        &format!("{x} != {} within {TAP_SLOP_PX} delta", click["x"]),
    )?;
    ctx.assert_true(
        landed("y", y),
        &format!("{y} != {} within {TAP_SLOP_PX} delta", click["y"]),
    )
}

fn shown_at(fit: &mut Fit, frames: &Rc<RefCell<Vec<(i64, i64)>>>, reading: &Value) -> CaseOutcome {
    let inner = pair(reading, "inner");
    eventually(
        &mut fit.driver,
        WAIT,
        POLL,
        |_| {
            Ok(frames
                .borrow()
                .last()
                .is_some_and(|(width, height)| (*width as f64, *height as f64) == inner))
        },
        &format!("no frame showed the {} viewport", shown_pair(inner)),
    )
}

fn a_tap_lands_on_its_target_before_after_and_back(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let mut fit = Fit::set_up(ctx)?;
    let (tab, loaded, room) = fit.opened_measure()?;
    let frames: Rc<RefCell<Vec<(i64, i64)>>> = Rc::default();
    let Some(size) = window_size(UNFOLDED, &room) else {
        return ctx.fail("the unfolded area needs no window size");
    };
    let kept = Rc::clone(&frames);
    let stream = fit.driver.stream_tab(tab.clone(), move |frame| {
        kept.borrow_mut().push((frame.width, frame.height));
    })?;
    let result = (|| {
        tapped(ctx, &mut fit, &tab, &loaded, 0)?;
        let after = fit.resized(&tab, Some(size))?;
        shown_at(&mut fit, &frames, &after)?;
        tapped(ctx, &mut fit, &tab, &after, 1)?;
        let restored = fit.resized(&tab, None)?;
        shown_at(&mut fit, &frames, &restored)?;
        tapped(ctx, &mut fit, &tab, &restored, 2)
    })();
    fit.driver.close_stream(stream)?;
    result
}

fn the_encoded_stream_follows_the_new_viewport(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let mut fit = Fit::set_up(ctx)?;
    let (tab, loaded, room) = fit.opened_measure()?;
    let sources: Rc<RefCell<Vec<(i64, i64)>>> = Rc::default();
    let Some(size) = window_size(FOLDED, &room) else {
        return ctx.fail("the folded area needs no window size");
    };
    let ratio = number(&loaded["ratio"]);

    let shows = |fit: &mut Fit, reading: &Value, what: &str| -> CaseOutcome {
        let (width, height) = pair(reading, "inner");
        let wanted = (
            round_half_even(width * ratio),
            round_half_even(height * ratio),
        );
        eventually(
            &mut fit.driver,
            WAIT,
            POLL,
            |_| {
                Ok(sources
                    .borrow()
                    .last()
                    .is_some_and(|(width, height)| (*width as f64, *height as f64) == wanted))
            },
            what,
        )
    };

    let kept = Rc::clone(&sources);
    let stream = fit.driver.stream_encoded(
        ops::StreamEncodedOpen {
            tab_id: tab.clone(),
            codec: types::EncodedCodec::H264,
            stills: true,
            profile: types::EncodedProfile::ConstrainedBaseline,
            bitrate: None,
            max_fps: None,
            width: None,
            height: None,
        },
        move |message| {
            if let EncodedHeader::Frame(unit) = &message.header {
                kept.borrow_mut()
                    .push((unit.source.width, unit.source.height));
            }
        },
    )?;
    let result = (|| {
        shows(&mut fit, &loaded, "no unit showed the normal viewport")?;
        let after = fit.resized(&tab, Some(size))?;
        shows(&mut fit, &after, "no unit showed the fitted viewport")?;
        let restored = fit.resized(&tab, None)?;
        shows(&mut fit, &restored, "no unit showed the restored viewport")
    })();
    fit.driver.close_stream(stream)?;
    result
}

fn the_shown_sibling_follows_the_window_and_a_hidden_one_waits(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let mut fit = Fit::set_up(ctx)?;
    let (opener, _, room, size) = fit.opened_sibling()?;
    let normal = [room.normal.width, room.normal.height];
    let hidden = fit.visible_size(&opener)?;

    fit.size_window(&opener, Some(size.clone()))?;
    let during = fit.next_report("/sibling", "settled", 0)?;
    let hidden_during = fit.visible_size(&opener)?;
    fit.size_window(&opener, None)?;
    let after = fit.next_report("/sibling", "settled", 1)?;

    ctx.assert_eq("hidden", &hidden[0])?;
    ctx.assert_eq([size.width, size.height], &during["outer"])?;
    assert_only_resizes(ctx, &during)?;
    ctx.assert_eq(&hidden, &hidden_during)?;
    ctx.assert_eq(normal, &after["outer"])?;
    assert_only_resizes(ctx, &after)?;
    ctx.assert_eq(
        Vec::<Value>::new(),
        fit.reports("/opens-sibling", "settled"),
    )
}

fn closing_the_fitted_tab_restores_its_window_for_the_others(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let mut fit = Fit::set_up(ctx)?;
    let (opener, sibling, _, size) = fit.opened_sibling()?;
    let before = fit.visible_size(&opener)?;
    fit.size_window(&sibling, Some(size.clone()))?;
    let during = fit.next_report("/sibling", "settled", 0)?;

    close_tab(&mut fit.driver, &sibling)?;

    ctx.assert_eq([size.width, size.height], &during["outer"])?;
    let mut shown = vec![Value::from("visible")];
    shown.extend(items(&before).iter().skip(1).cloned());
    let shown = Value::Array(shown);
    fit.eventually_reads(&opener, &shown)?;
    pump_for(&mut fit.driver, Duration::from_millis(SETTLE_MS * 2))?;
    ctx.assert_eq(&shown, fit.visible_size(&opener)?)?;
    ctx.assert_eq(
        Vec::<Value>::new(),
        fit.reports("/opens-sibling", "settled"),
    )
}

#[cfg(test)]
mod tests {
    use betake_adapter_protocol::types::{WindowRoom, WindowSize};

    use super::{FOLDED, UNFOLDED, round_half_even, window_size};

    fn room(width: i64, height: i64, available_height: i64) -> WindowRoom {
        WindowRoom {
            normal: WindowSize { width, height },
            chrome: WindowSize {
                width: 0,
                height: 80,
            },
            available_height,
        }
    }

    #[test]
    fn a_viewer_area_picks_a_window_size_on_the_step_grid() {
        assert_eq!(
            Some(WindowSize {
                width: 600,
                height: 840,
            }),
            window_size(FOLDED, &room(1280, 900, 1000))
        );
        assert_eq!(None, window_size(UNFOLDED, &room(800, 900, 1000)));
        assert_eq!(2.0, round_half_even(2.5));
        assert_eq!(4.0, round_half_even(3.5));
    }
}
