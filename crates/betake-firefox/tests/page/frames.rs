use std::cell::Cell;
use std::rc::Rc;

use betake_adapter_protocol::ElementTarget;
use betake_adapter_protocol::types::{RenderedPart, RenderedText, SnapshotEntry};
use betake_firefox::page::{FRAME_READ_LIMIT, FRAME_READY_MS, Host, Page};
use betake_firefox::wire::ids::TabHandle;
use serde_json::{Value, json};

use super::host::{Replay, block_on};

const URL: &str = "https://example.test/";

fn frame_of(key: &Value) -> i64 {
    key["frame"].as_f64().map(|frame| frame as i64).unwrap()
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
    assert_eq!(2, origins.get());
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
