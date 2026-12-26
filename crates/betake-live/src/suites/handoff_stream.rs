use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use super::handoff_helpers::{
    EVENT_TIMEOUT, READY_PREFIX, begin_handoff, end_stream, first_with_prefix, idle_for,
    io_failure, opened, take_back_from, viewer, watch_stream,
};
use super::slice2_helpers::Checks as _;
use super::slice5_helpers::{IOREG, read_displays_asleep};
use crate::handoff_viewer::StreamedFrame;
use crate::registry::{
    CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, Platform,
    PlatformScope,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_handoff_stream",
    "FirefoxHandoffStreamTests",
    EngineScope::Neutral,
    Lane::Serial {
        reason: "measures frame cadence and requires awake display",
    },
    &[
        LiveCaseSpec::new(
            "test_streaming_shows_the_page_nothing_it_would_not_see_idle",
            streaming_shows_the_page_nothing_it_would_not_see_idle,
        ),
        LiveCaseSpec::new(
            "test_the_page_draws_as_often_while_streamed",
            the_page_draws_as_often_while_streamed,
        )
        .platform_specific(PlatformScope {
            platforms: &[Platform::Darwin],
            needs: IOREG,
        })
        .display_awake_only(DISPLAY_ASLEEP),
        LiveCaseSpec::new(
            "test_a_dense_page_sees_few_long_gaps_while_streamed",
            a_dense_page_sees_few_long_gaps_while_streamed,
        ),
    ],
);

const DISPLAY_ASLEEP: &str = "the host display is asleep; E6 (#267) saw the frame rate move with streaming only then, so it is compared only while the display is awake";
const STREAM: Duration = Duration::from_secs(5);
const SETTLE: Duration = Duration::from_secs(1);
const STREAMED_FRAMES_AT_LEAST: usize = 10;
const SEEN_PREFIX: &str = "seen:";
const LONG_TASK: &str = "seen:long-task";
const TICK_PREFIX: &str = "tick:";
const GAPS_PREFIX: &str = "gaps:";
const FRAME_RATE_TOLERANCE: f64 = 0.05;
const DENSE_IDLE: Duration = Duration::from_secs(10);
const DENSE_STREAM: Duration = Duration::from_secs(20);
const DENSE_FRAMES_AT_LEAST: usize = 2;
const GAP_TIMER_MS: f64 = 10.0;
const LONG_GAP_MS: f64 = 50.0;
const AGREED_SNAPSHOT_SPACING: f64 = 10.0;
const ADDED_LONG_GAPS_PER_MINUTE: f64 =
    60_000.0 / (AGREED_SNAPSHOT_SPACING * (LONG_GAP_MS - GAP_TIMER_MS));
const JPEG_START: &[u8] = b"\xff\xd8\xff";

const ANIMATING: &str = concat!(
    "<html><head><title>Animating</title><style>",
    "body{margin:0;font-family:sans-serif}",
    "#spin{position:absolute;left:40px;top:40px;width:80px;height:80px;",
    "background:#d9a;animation:spin 0.5s linear infinite}",
    "@keyframes spin{to{transform:rotate(360deg)}}",
    "#drift{position:absolute;left:0;top:200px;width:60px;height:60px;",
    "background:#36c}",
    "#watched{position:absolute;left:300px;top:300px;width:100px;height:100px;",
    "background:#9ad}",
    "</style></head><body>",
    "<div id=\"spin\"></div><div id=\"drift\"></div><div id=\"watched\"></div>",
    "<p id=\"count\">0</p>",
    "<script>",
    "const report=(value)=>fetch('/input-event?value='+encodeURIComponent(value));",
    "let settled=false;let frames=0;",
    "const seen=(what)=>{if(settled)report('seen:'+what);};",
    "const state=()=>[innerWidth,innerHeight,outerWidth,outerHeight,",
    "devicePixelRatio,screen.width,screen.height,document.visibilityState,",
    "document.hasFocus()].join(',');",
    "const drift=document.getElementById('drift');",
    "const count=document.getElementById('count');",
    "const frame=()=>{frames+=1;",
    "drift.style.transform='translateX('+((frames*4)%600)+'px)';",
    "count.textContent=String(frames);requestAnimationFrame(frame);};",
    "requestAnimationFrame(frame);",
    "for(const type of ['visibilitychange','focus','blur','resize','scroll',",
    "'pagehide','pageshow','freeze','resume'])",
    "addEventListener(type,()=>seen(type),true);",
    "document.addEventListener('visibilitychange',()=>seen('document-visibility'));",
    "new IntersectionObserver(()=>seen('intersection-observer'))",
    ".observe(document.getElementById('watched'));",
    "new ResizeObserver(()=>seen('resize-observer'))",
    ".observe(document.documentElement);",
    "try{new PerformanceObserver((list)=>{for(const entry of list.getEntries())",
    "seen('long-task');}).observe({type:'longtask'});}catch(error){}",
    "const gaps=[];let last=performance.now();",
    "setInterval(()=>{const now=performance.now();const gap=now-last;last=now;",
    "const usual=gaps.length?[...gaps].sort((a,b)=>a-b)[gaps.length>>1]:10;",
    "if(gap-usual>=50)seen('long-task');",
    "gaps.push(gap);if(gaps.length>20)gaps.shift();},10);",
    "setInterval(()=>{if(settled)",
    "report('tick:'+state()+'|'+frames+'|'+performance.now());},1000);",
    "setTimeout(()=>{settled=true;report('ready:'+state());},1000);",
    "</script></body></html>"
);

const DENSE: &str = concat!(
    "<html><head><title>Dense</title><style>",
    "body{margin:0;overflow:hidden}",
    "#cells{position:fixed;inset:0;display:grid;",
    "grid-template-columns:repeat(auto-fill,22px);grid-auto-rows:22px;gap:1px}",
    "#cells span{font:9px/22px serif;text-align:center;border-radius:6px;",
    "box-shadow:0 1px 3px rgba(0,0,0,.4),inset 0 0 4px rgba(255,255,255,.6);",
    "background:linear-gradient(135deg,#fde,#9cf);opacity:.85;overflow:hidden}",
    "#drift{position:fixed;left:0;top:300px;width:80px;height:80px;",
    "background:#36c}",
    "</style></head><body><div id='cells'></div><div id='drift'></div>",
    "<script>",
    "const report=(value)=>fetch('/input-event?value='+encodeURIComponent(value));",
    "const cells=[];for(let i=0;i<4000;i++)",
    "cells.push('<span>'+((i*7919)%1000)+'</span>');",
    "document.getElementById('cells').innerHTML=cells.join('');",
    "const drift=document.getElementById('drift');let frames=0;",
    "const frame=()=>{frames+=1;",
    "drift.style.transform='translateX('+((frames*4)%1200)+'px)';",
    "requestAnimationFrame(frame);};",
    "requestAnimationFrame(frame);",
    "let gaps=0;let last=performance.now();",
    "setInterval(()=>{const now=performance.now();",
    "if(now-last>=50)gaps+=1;last=now;},10);",
    "setInterval(()=>report('gaps:'+gaps+'|'+performance.now()),1000);",
    "setTimeout(()=>report('ready:'),1000);",
    "</script></body></html>"
);

#[derive(Debug, Clone, PartialEq)]
struct Tick {
    state: String,
    frames: f64,
    at_ms: f64,
}

fn tick_of(event: &str) -> Option<Tick> {
    let mut parts = event.strip_prefix(TICK_PREFIX)?.split('|');
    let state = parts.next()?.to_owned();
    let frames = parts.next()?.parse().ok()?;
    let at_ms = parts.next()?.parse().ok()?;
    Some(Tick {
        state,
        frames,
        at_ms,
    })
}

fn ticks_of(events: &[String]) -> Vec<Tick> {
    events.iter().filter_map(|event| tick_of(event)).collect()
}

fn frame_rate(ticks: &[Tick]) -> f64 {
    match (ticks.first(), ticks.last()) {
        (Some(first), Some(last)) => {
            (last.frames - first.frames) / ((last.at_ms - first.at_ms) / 1000.0)
        }
        (None, _) | (_, None) => 0.0,
    }
}

fn gaps_of(event: &str) -> Option<(f64, f64)> {
    let (count, at_ms) = event.strip_prefix(GAPS_PREFIX)?.split_once('|')?;
    Some((count.parse().ok()?, at_ms.parse().ok()?))
}

fn long_gaps_per_minute(events: &[String]) -> f64 {
    let reports: Vec<(f64, f64)> = events.iter().filter_map(|event| gaps_of(event)).collect();
    match (reports.first(), reports.last()) {
        (Some(first), Some(last)) => (last.0 - first.0) / ((last.1 - first.1) / 60_000.0),
        (None, _) | (_, None) => 0.0,
    }
}

fn signals(events: &[String], besides: Option<&str>) -> Vec<String> {
    events
        .iter()
        .filter(|event| event.starts_with(SEEN_PREFIX) && Some(event.as_str()) != besides)
        .cloned()
        .collect()
}

fn jpeg_files(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file()
                && std::fs::File::open(&path).is_ok_and(|mut file| {
                    let mut start = [0_u8; 3];
                    std::io::Read::read_exact(&mut file, &mut start).is_ok() && start == JPEG_START
                })
            {
                found.push(path);
            }
        }
    }
    found
}

struct Streamed {
    ready: String,
    idle: Vec<String>,
    streamed: Vec<String>,
    after: Vec<String>,
    frames: Vec<StreamedFrame>,
}

fn streamed_after_idle(ctx: &mut CaseContext<'_>) -> CaseOutcome<Streamed> {
    ctx.with_broker(true, |ctx| {
        let (session, _) = opened(ctx, "animating.html", ANIMATING, READY_PREFIX)?;
        let ready = first_with_prefix(ctx, READY_PREFIX)?;
        let idle = idle_for(ctx, STREAM);
        let url = begin_handoff(ctx, &session, Value::Null)?;
        let mut current = viewer(&url)?;
        current
            .receive_message("handoff", EVENT_TIMEOUT)
            .map_err(io_failure)?;
        let (streamed, frames) = watch_stream(ctx, &mut current, STREAM)?;
        end_stream(current);
        let after = idle_for(ctx, SETTLE);
        let mut current = viewer(&url)?;
        take_back_from(ctx, &session, &mut current)?;
        Ok(Streamed {
            ready,
            idle,
            streamed,
            after,
            frames,
        })
    })
}

fn streaming_shows_the_page_nothing_it_would_not_see_idle(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let run = streamed_after_idle(ctx)?;
    let streamed: Vec<String> = run.streamed.iter().chain(&run.after).cloned().collect();
    for (window, events) in [("idle", &run.idle), ("streaming", &streamed)] {
        ctx.assert_eq_msg(
            Vec::<String>::new(),
            signals(events, Some(LONG_TASK)),
            window,
        )?;
        let ticks = ticks_of(events);
        ctx.assert_true(!ticks.is_empty(), &format!("{window}: {events:?}"))?;
        let states: BTreeSet<String> = ticks.into_iter().map(|tick| tick.state).collect();
        ctx.assert_eq_msg(BTreeSet::from([run.ready.clone()]), states, window)?;
    }
    if signals(&run.idle, None).is_empty() {
        ctx.assert_eq(Vec::<String>::new(), signals(&streamed, None))?;
    }
    ctx.assert_greater_equal(
        run.frames.len() as f64,
        STREAMED_FRAMES_AT_LEAST as f64,
        "too few frames streamed",
    )?;
    let sizes: BTreeSet<(u32, u32)> = run
        .frames
        .iter()
        .map(|frame| (frame.width, frame.height))
        .collect();
    ctx.assert_eq(1, sizes.len())?;
    ctx.assert_eq(Vec::<PathBuf>::new(), jpeg_files(&ctx.root))
}

fn the_page_draws_as_often_while_streamed(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    if read_displays_asleep() {
        return ctx.skip(DISPLAY_ASLEEP);
    }
    let run = streamed_after_idle(ctx)?;
    if read_displays_asleep() {
        return ctx.skip(DISPLAY_ASLEEP);
    }
    let idle_rate = frame_rate(&ticks_of(&run.idle));
    let streamed_rate = frame_rate(&ticks_of(&run.streamed));
    ctx.assert_true(
        (streamed_rate - idle_rate).abs() <= idle_rate * FRAME_RATE_TOLERANCE,
        &format!("idle {idle_rate}, streamed {streamed_rate}"),
    )
}

fn a_dense_page_sees_few_long_gaps_while_streamed(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let (idle, streamed, frames) = ctx.with_broker(true, |ctx| {
        let (session, _) = opened(ctx, "dense.html", DENSE, READY_PREFIX)?;
        let idle = idle_for(ctx, DENSE_IDLE);
        let mut current = viewer(&begin_handoff(ctx, &session, Value::Null)?)?;
        current
            .receive_message("handoff", EVENT_TIMEOUT)
            .map_err(io_failure)?;
        let (streamed, frames) = watch_stream(ctx, &mut current, DENSE_STREAM)?;
        take_back_from(ctx, &session, &mut current)?;
        Ok((idle, streamed, frames.len()))
    })?;
    ctx.assert_greater_equal(
        frames as f64,
        DENSE_FRAMES_AT_LEAST as f64,
        "too few frames streamed",
    )?;
    let idle_rate = long_gaps_per_minute(&idle);
    let streamed_rate = long_gaps_per_minute(&streamed);
    ctx.assert_true(
        streamed_rate <= idle_rate + ADDED_LONG_GAPS_PER_MINUTE,
        &format!("idle {idle_rate}, streamed {streamed_rate}"),
    )
}

#[cfg(test)]
mod tests {
    use super::{frame_rate, long_gaps_per_minute, signals, tick_of, ticks_of};

    #[test]
    fn ticks_give_the_frames_drawn_per_second_between_the_first_and_last() {
        let events = [
            "tick:800,600|10|1000".to_owned(),
            "seen:scroll".to_owned(),
            "tick:800,600|70|2000".to_owned(),
        ];
        let ticks = ticks_of(&events);
        assert_eq!("800,600", tick_of(&events[0]).unwrap().state);
        assert!((frame_rate(&ticks) - 60.0).abs() < 1e-9);
        assert_eq!(
            vec!["seen:scroll".to_owned()],
            signals(&events, Some("seen:long-task"))
        );
    }

    #[test]
    fn gap_reports_give_long_gaps_per_minute() {
        let events = ["gaps:1|1000".to_owned(), "gaps:3|31000".to_owned()];
        assert!((long_gaps_per_minute(&events) - 4.0).abs() < 1e-9);
    }
}
