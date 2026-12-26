use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use betake_adapter_protocol::ElementTarget;
use betake_adapter_protocol::types::{RenderedPart, RenderedText, SnapshotEntry};
use betake_firefox::page::{
    FRAME_DEPTH_LIMIT, FRAME_READ_LIMIT, FRAME_READY_MS, Host, LOOK_FRAME_LIMIT, Page, WAIT_POLL_MS,
};
use betake_firefox::wire::ids::TabHandle;
use serde_json::{Value, json};

use super::host::{Replay, block_on};

const URL: &str = "https://example.test/";

fn frame_of(key: &Value) -> i64 {
    key["frame"].as_f64().map(|frame| frame as i64).unwrap()
}

fn run_in(key: &Value) -> Option<i64> {
    key["frame"].as_f64().map(|frame| frame as i64)
}

fn script_of(key: &Value) -> &str {
    key["script"].as_str().unwrap_or_default()
}

fn holding(children: &[i64]) -> Value {
    let mut entries = vec![json!({"depth": 0, "role": "document"})];
    entries.extend(
        children
            .iter()
            .enumerate()
            .map(|(index, child)| json!({"depth": 1, "role": "iframe", "ref": format!("frame-{index}"), "frame": child})),
    );
    json!({"value": {"ready": true, "document": "doc", "url": URL, "entries": entries}})
}

fn pages(children: impl Fn(i64) -> Vec<i64> + 'static) -> (Replay, Rc<Cell<usize>>) {
    let reads = Rc::new(Cell::new(0));
    let counted = Rc::clone(&reads);
    let host = Replay::answering(move |key, _| match key["method"].as_str().unwrap() {
        "describe_tab" => json!({"url": URL, "title": "frames"}),
        "page_frames" => json!([]),
        _ => {
            assert_eq!("OBSERVE_SOURCE", script_of(key));
            counted.set(counted.get() + 1);
            holding(&children(frame_of(key)))
        }
    });
    (host, reads)
}

fn loaded_frames(host: &mut Replay) -> (usize, usize) {
    let mut page = Page::new(host, TabHandle::new("tab"));
    let snapshot = block_on(page.capture(None)).unwrap();
    let mut loaded = (0, 0);
    for entry in snapshot.document.entries.entries() {
        if let SnapshotEntry::Frame(frame) = entry {
            if frame.loaded {
                loaded.0 += 1;
            } else {
                loaded.1 += 1;
            }
        }
    }
    loaded
}

#[test]
fn a_frame_that_holds_its_own_ancestor_is_read_once() {
    let (mut host, reads) = pages(|frame| match frame {
        0 => vec![1],
        _ => vec![0, 1],
    });
    assert_eq!((1, 2), loaded_frames(&mut host));
    assert_eq!(2, reads.get());
}

#[test]
fn frames_that_fan_out_without_end_are_read_up_to_the_limit() {
    let (mut host, reads) = pages(|frame| vec![frame + 1, frame + 1]);
    let (loaded, _) = loaded_frames(&mut host);
    assert_eq!(FRAME_READ_LIMIT, loaded);
    assert_eq!(FRAME_READ_LIMIT + 1, reads.get());
}

fn rendering(child: impl Fn(i64) -> i64 + 'static) -> (Replay, Rc<Cell<usize>>) {
    let reads = Rc::new(Cell::new(0));
    let counted = Rc::clone(&reads);
    let host = Replay::answering(move |key, _| {
        assert_eq!("RENDERED_BODY_SOURCE", script_of(key));
        counted.set(counted.get() + 1);
        let frame = frame_of(key);
        json!({"value": {"frames": [child(frame)], "parts": [{"text": format!("frame {frame}")}, {"frame": 0}]}})
    });
    (host, reads)
}

fn read_text(host: &mut Replay) -> RenderedText {
    let mut page = Page::new(host, TabHandle::new("tab"));
    block_on(page.read_rendered_text(None, &[], &[])).unwrap()
}

fn text(text: &str) -> RenderedPart {
    RenderedPart::Text(betake_adapter_protocol::types::TextChunk {
        text: text.to_owned(),
    })
}

fn framed(document: Option<RenderedText>) -> RenderedPart {
    RenderedPart::Frame(betake_adapter_protocol::types::ChildFrame { document })
}

#[test]
fn rendered_text_does_not_enter_a_frame_inside_itself() {
    let (mut host, reads) = rendering(|frame| 1 - frame);
    let inner = RenderedText {
        parts: vec![text("frame 1"), framed(None)],
    };
    assert_eq!(
        RenderedText {
            parts: vec![text("frame 0"), framed(Some(inner))],
        },
        read_text(&mut host)
    );
    assert_eq!(2, reads.get());
}

fn on_a_small_stack<T: Send + 'static>(run: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap()
}

#[test]
fn rendered_text_of_frames_nested_without_end_stops_at_the_limit_without_recursion() {
    let (depth, reads) = on_a_small_stack(|| {
        let (mut host, reads) = rendering(|frame| frame + 1);
        let mut current = Some(read_text(&mut host));
        let mut depth = 0;
        while let Some(rendered) = current.take() {
            depth += 1;
            current = rendered.parts.into_iter().find_map(|part| match part {
                RenderedPart::Frame(frame) => frame.document,
                RenderedPart::Text(_) | RenderedPart::Control(_) => None,
            });
        }
        (depth, reads.get())
    });
    assert_eq!(FRAME_READ_LIMIT + 1, depth);
    assert_eq!(FRAME_READ_LIMIT + 1, reads);
}

#[test]
fn geometry_in_a_frame_whose_parents_loop_has_no_placement() {
    let origins = Rc::new(Cell::new(0));
    let counted = Rc::clone(&origins);
    let mut host = Replay::answering(move |key, _| {
        if key["method"] == "page_frames" {
            return json!([
                {"frame": 0, "parent": null},
                {"frame": 1, "parent": 2},
                {"frame": 2, "parent": 1},
            ]);
        }
        match (script_of(key), frame_of(key)) {
            ("GEOMETRY_SCRIPT", 0) => json!({"value": [[0, 0], [], [800, 600]]}),
            ("GEOMETRY_SCRIPT", _) => {
                json!({"value": [[0, 0], [[1, 2, 3, 4, 5, 6, 7, 8]], [0, 0]]})
            }
            ("FRAME_ORIGIN_SOURCE", _) => {
                counted.set(counted.get() + 1);
                assert!(counted.get() <= 2, "the frame parents were followed round");
                json!({"value": [10, 10]})
            }
            (script, frame) => panic!("{script} in frame {frame}"),
        }
    });
    let mut page = Page::new(&mut host, TabHandle::new("tab"));
    let target = ElementTarget::new("[1, \"doc\", \"1\"]").unwrap();
    let geometry = block_on(page.geometry(&[target], false)).unwrap();
    assert_eq!(vec![None], geometry.placements);
    assert_eq!(0, origins.get());
}

fn chained_geometry(depth: i64) -> (bool, usize) {
    let origins = Rc::new(Cell::new(0));
    let counted = Rc::clone(&origins);
    let mut host = Replay::answering(move |key, _| {
        if key["method"] == "page_frames" {
            let mut frames = vec![json!({"frame": 0, "parent": null})];
            frames.extend((1..=depth).map(|frame| json!({"frame": frame, "parent": frame - 1})));
            return Value::Array(frames);
        }
        match (script_of(key), frame_of(key)) {
            ("GEOMETRY_SCRIPT", 0) => json!({"value": [[0, 0], [], [800, 600]]}),
            ("GEOMETRY_SCRIPT", _) => {
                json!({"value": [[0, 0], [[1, 2, 3, 4, 5, 6, 7, 8]], [0, 0]]})
            }
            ("FRAME_ORIGIN_SOURCE", _) => {
                counted.set(counted.get() + 1);
                json!({"value": [10, 10]})
            }
            (script, frame) => panic!("{script} in frame {frame}"),
        }
    });
    let mut page = Page::new(&mut host, TabHandle::new("tab"));
    let target = ElementTarget::new(format!("[{depth}, \"doc\", \"1\"]")).unwrap();
    let geometry = block_on(page.geometry(&[target], false)).unwrap();
    (geometry.placements[0].is_some(), origins.get())
}

#[test]
fn geometry_follows_a_chain_of_distinct_parents_only_to_the_depth_limit() {
    let limit = i64::try_from(FRAME_DEPTH_LIMIT).unwrap();
    assert_eq!((true, FRAME_DEPTH_LIMIT), chained_geometry(limit));
    assert_eq!((false, 0), chained_geometry(limit + 1));
}

#[test]
fn look_places_no_more_frames_than_it_shows() {
    let holders = i64::try_from(LOOK_FRAME_LIMIT).unwrap() + 4;
    let placed = Rc::new(RefCell::new(Vec::new()));
    let recorded = Rc::clone(&placed);
    let mut host = Replay::answering(move |key, _| match key["method"].as_str().unwrap() {
        "page_frames" => Value::Array(
            (0..=holders)
                .map(|frame| json!({"frame": frame, "parent": (frame > 0).then_some(0)}))
                .collect(),
        ),
        "page_image" => json!({"png": "cG5n", "width": 800, "height": 600}),
        _ => match (script_of(key), frame_of(key)) {
            ("LOOK_SETTLE_SCRIPT", _) => json!({"value": null}),
            ("VIEWPORT_SCRIPT", _) => json!({"value": [800, 600]}),
            ("SCROLL_SCRIPT", _) => json!({"value": [0, 0]}),
            ("SCALE_SOURCE", _) => json!({"value": 2}),
            ("CLICKABLES_SOURCE", _) => {
                json!({"value": {"found": [], "described": {"details": [], "absorbed": []}}})
            }
            ("FRAME_BOXES_SOURCE", 0) => json!({
                "value": (1..=holders).map(|child| json!([child, 0, 0, 10, 10])).collect::<Vec<_>>()
            }),
            ("FRAME_BOXES_SOURCE", _) => json!({"value": []}),
            ("FRAME_ORIGIN_SOURCE", _) => {
                recorded
                    .borrow_mut()
                    .push(key["arg"].as_f64().unwrap() as i64);
                json!({"value": [0, 0]})
            }
            (script, frame) => panic!("{script} in frame {frame}"),
        },
    });
    let mut page = Page::new(&mut host, TabHandle::new("tab"));
    block_on(page.capture_view(None, &[], &[], None, &[])).unwrap();
    let mut placed = placed.borrow().clone();
    placed.sort_unstable();
    placed.dedup();
    assert_eq!(
        (1..=i64::try_from(LOOK_FRAME_LIMIT).unwrap()).collect::<Vec<_>>(),
        placed
    );
}

#[test]
fn sibling_frames_are_read_together_and_wait_for_readiness_side_by_side() {
    const SIBLINGS: i64 = 3;
    const READY_AT_MS: u64 = FRAME_READY_MS * 4 / 5;
    let reads = Rc::new(std::cell::RefCell::new(Vec::new()));
    let recorded = Rc::clone(&reads);
    let mut host = Replay::answering(move |key, now_ms| match key["method"].as_str().unwrap() {
        "describe_tab" => json!({"url": URL, "title": "siblings"}),
        _ => {
            let frame = frame_of(key);
            recorded.borrow_mut().push((frame, now_ms));
            match frame {
                0 => holding(&(1..=SIBLINGS).collect::<Vec<_>>()),
                _ if now_ms < READY_AT_MS => json!({"value": {"ready": false}}),
                _ => holding(&[]),
            }
        }
    });
    assert_eq!(
        (usize::try_from(SIBLINGS).unwrap(), 0),
        loaded_frames(&mut host)
    );
    let reads = reads.borrow();
    let first_reads: Vec<(i64, u64)> = (1..=SIBLINGS)
        .map(|frame| *reads.iter().find(|(read, _)| *read == frame).unwrap())
        .collect();
    assert_eq!(vec![(1, 0), (2, 0), (3, 0)], first_reads);
    assert!(host.now_ms() < FRAME_READY_MS, "{}", host.now_ms());
}

fn unready_siblings(took: impl FnMut(&Value, u64) -> u64 + 'static) -> (Replay, Vec<(i64, u64)>) {
    const SIBLINGS: i64 = 3;
    let reads = Rc::new(RefCell::new(Vec::new()));
    let recorded = Rc::clone(&reads);
    let mut host = Replay::answering(move |key, now_ms| match key["method"].as_str().unwrap() {
        "describe_tab" => json!({"url": URL, "title": "siblings"}),
        "page_frames" => json!([]),
        _ => match frame_of(key) {
            0 => holding(&(1..=SIBLINGS).collect::<Vec<_>>()),
            frame => {
                recorded.borrow_mut().push((frame, now_ms));
                json!({"value": {"ready": false}})
            }
        },
    })
    .calls_taking(took);
    loaded_frames(&mut host);
    let reads = reads.borrow().clone();
    (host, reads)
}

#[test]
fn no_sibling_frame_is_read_once_the_shared_wait_ends_inside_a_browser_call() {
    let (_, reads) = unready_siblings(|key, now_ms| {
        if run_in(key).is_some_and(|frame| frame > 0) && now_ms > 0 {
            FRAME_READY_MS
        } else {
            0
        }
    });
    let retried: Vec<u64> = reads
        .iter()
        .map(|(_, read_ms)| *read_ms)
        .filter(|read_ms| *read_ms > 0)
        .collect();
    assert_eq!(vec![WAIT_POLL_MS], retried, "{reads:?}");
    assert_eq!(3, reads.len() - retried.len());
}

#[test]
fn the_last_pause_for_sibling_frames_ends_at_the_shared_deadline() {
    const CALL_MS: u64 = 35;
    let (host, reads) = unready_siblings(|key, _| match run_in(key) {
        Some(0) | None => 0,
        Some(_) => CALL_MS,
    });
    assert_eq!(
        vec![
            (reads[0].0, FRAME_READY_MS),
            (reads[1].0, FRAME_READY_MS + CALL_MS),
            (reads[2].0, FRAME_READY_MS + 2 * CALL_MS),
        ],
        reads
            .iter()
            .copied()
            .filter(|(_, read_ms)| *read_ms >= FRAME_READY_MS)
            .collect::<Vec<_>>(),
        "{reads:?}"
    );
    assert_eq!(FRAME_READY_MS + 3 * CALL_MS, host.now_ms());
}

#[test]
fn a_frame_ready_in_the_final_poll_window_is_observed_at_the_deadline() {
    const SIBLINGS: i64 = 3;
    const READY_AT_MS: u64 = FRAME_READY_MS - WAIT_POLL_MS / 2;
    let mut host = Replay::answering(move |key, now_ms| match key["method"].as_str().unwrap() {
        "describe_tab" => json!({"url": URL, "title": "siblings"}),
        _ => match frame_of(key) {
            0 => holding(&(1..=SIBLINGS).collect::<Vec<_>>()),
            _ if now_ms < READY_AT_MS => json!({"value": {"ready": false}}),
            _ => holding(&[]),
        },
    });
    assert_eq!(
        (usize::try_from(SIBLINGS).unwrap(), 0),
        loaded_frames(&mut host)
    );
    assert_eq!(FRAME_READY_MS, host.now_ms());
}

#[test]
fn a_frame_ready_in_the_final_poll_window_is_observed_when_the_final_pause_overshoots() {
    const SIBLINGS: i64 = 3;
    const CALL_MS: u64 = 5;
    const READY_AT_MS: u64 = FRAME_READY_MS - WAIT_POLL_MS / 2;
    let mut host = Replay::answering(move |key, now_ms| match key["method"].as_str().unwrap() {
        "describe_tab" => json!({"url": URL, "title": "siblings"}),
        _ => match frame_of(key) {
            0 => holding(&(1..=SIBLINGS).collect::<Vec<_>>()),
            _ if now_ms < READY_AT_MS => json!({"value": {"ready": false}}),
            _ => holding(&[]),
        },
    })
    .calls_taking(|key, _| match run_in(key) {
        Some(0) | None => 0,
        Some(_) => CALL_MS,
    })
    .pauses_overshooting(1);
    assert_eq!(
        (usize::try_from(SIBLINGS).unwrap(), 0),
        loaded_frames(&mut host)
    );
    assert!(host.now_ms() > FRAME_READY_MS, "{}", host.now_ms());
}

#[test]
fn a_zero_viewport_keeps_page_signals_with_no_shown_frames() {
    let mut host = Replay::answering(|key, _| match key["method"].as_str().unwrap() {
        "describe_tab" => json!({"url": URL, "title": "Sign in"}),
        "page_frames" => json!([
            {"frame": 0, "parent": null, "url": URL},
            {"frame": 1, "parent": 0, "url": "https://geo.captcha-delivery.com/captcha/"}
        ]),
        "page_cookies" => json!({"names": [], "abck": "absent"}),
        _ => match script_of(key) {
            "PAGE_SIGNALS_SOURCE" => json!({
                "value": ["Sign in", ["Welcome", 7, 0, 1, "text/html"]]
            }),
            "VIEWPORT_SCRIPT" => json!({"value": [0, 0]}),
            other => panic!("unexpected script {other}"),
        },
    });
    let mut page = Page::new(&mut host, TabHandle::new("tab"));
    let signals = block_on(page.read_current_page_signals()).unwrap();
    assert_eq!(signals.url, URL);
    assert_eq!(signals.title, "Sign in");
    assert_eq!(
        signals.frame_urls,
        vec![
            URL.to_owned(),
            "https://geo.captcha-delivery.com/captcha/".to_owned(),
        ]
    );
    assert!(signals.shown_frame_urls.is_empty());
}

const QUIET_MS: u64 = 500;
const SETTLE_MS: u64 = 3_000;

fn drawing(
    children: impl Fn(i64) -> Vec<i64> + 'static,
    drawn_at: impl Fn(i64) -> u64 + 'static,
) -> Replay {
    let mut watched = HashMap::new();
    Replay::answering(move |key, now| {
        assert_eq!("QUIET_SOURCE", script_of(key));
        let frame = frame_of(key);
        let watched = *watched.entry(frame).or_insert(now);
        let changed = watched.max(now.min(drawn_at(frame)));
        json!({"value": {"quietMs": now - changed, "frames": children(frame)}})
    })
}

fn settled_at(host: &mut Replay) -> u64 {
    let mut page = Page::new(host, TabHandle::new("tab"));
    let limit = |ms: u64| i64::try_from(ms).unwrap();
    block_on(page.settle(true, limit(QUIET_MS), limit(SETTLE_MS))).unwrap();
    host.now_ms()
}

fn nested(frame: i64) -> Vec<i64> {
    match frame {
        0 => vec![1, 2],
        2 => vec![3],
        _ => Vec::new(),
    }
}

#[test]
fn frames_settle_together_after_one_quiet_time() {
    assert_eq!(QUIET_MS, settled_at(&mut drawing(nested, |_| 0)));
}

#[test]
fn a_settle_outlasts_whichever_frame_draws_longest() {
    for drawer in [0, 1, 3] {
        let mut host = drawing(nested, move |frame| if frame == drawer { 2_000 } else { 0 });
        assert_eq!(2_000 + QUIET_MS, settled_at(&mut host), "frame {drawer}");
    }
}

#[test]
fn a_frame_that_never_stops_drawing_holds_a_settle_only_to_its_timeout() {
    let mut host = drawing(nested, |frame| if frame == 3 { u64::MAX } else { 0 });
    assert_eq!(SETTLE_MS, settled_at(&mut host));
}

#[test]
fn a_frame_that_cannot_be_read_does_not_hold_a_settle() {
    let mut host = Replay::answering(|key, now| match frame_of(key) {
        0 => json!({"value": {"quietMs": now, "frames": [1, null]}}),
        _ => json!({"gone": true}),
    });
    assert_eq!(QUIET_MS, settled_at(&mut host));
}

#[test]
fn a_request_starts_the_quiet_time_of_every_frame_again() {
    let mut host = Replay::answering(
        |_, _| json!({"value": {"quietMs": SETTLE_MS, "frames": Vec::<i64>::new()}}),
    )
    .holding_until(300);
    assert_eq!(300 + QUIET_MS, settled_at(&mut host));
}
