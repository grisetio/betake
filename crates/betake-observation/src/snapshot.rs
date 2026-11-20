use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;

use crate::bounds::{HARD_OUTPUT_BYTES, Lines, bound_text};
use crate::error::ObservationError;
use crate::input::ElementTarget;
use crate::page::{Entry, ObservedPage};
use crate::python::{Escape, json_quoted};
use crate::reference::{Ref, RefNumbers};
use crate::rendered::FrameMarkers;
use crate::survey::{Scope, describe};
use crate::table::{HeldRefs, LifecycleToken, ObservationKind, Observed, Prepared};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    All,
    Interactive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extent {
    Bounded(NonZeroUsize),
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotRequest {
    pub mode: Mode,
    pub scope: Scope,
    pub extent: Extent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub content: String,
    pub returned_bytes: usize,
    pub total_bytes: usize,
}

impl Snapshot {
    pub fn truncated(&self) -> bool {
        self.returned_bytes < self.total_bytes
    }
}

impl Observed for Snapshot {
    const KIND: ObservationKind = ObservationKind::Snapshot;
}

struct Line {
    content: String,
    shown_ref: Option<Ref>,
}

struct Open {
    child_depth: usize,
    closing: Option<String>,
    depth: usize,
}

pub fn prepare_snapshot(
    token: LifecycleToken,
    tab_id: &str,
    page: &ObservedPage,
    held: &HeldRefs,
    numbers: &mut RefNumbers,
    request: SnapshotRequest,
) -> Result<Prepared<Snapshot>, ObservationError> {
    let listed = page.listed();
    let held: HashMap<&ElementTarget, Ref> = held
        .iter()
        .filter_map(|(index, reference)| Some((listed.get(index)?, reference)))
        .collect();
    let mut refs: Vec<(Ref, ElementTarget)> = Vec::new();
    let mut taken: HashSet<Ref> = HashSet::new();
    let mut lines = vec![Line {
        content: format!(
            "[tab={tab_id} url={}]",
            json_quoted(page.url(), Escape::Controls)
        ),
        shown_ref: None,
    }];
    let mut frames = FrameMarkers::default();
    let mut open: Vec<Open> = Vec::new();
    let close = |open: Open, lines: &mut Vec<Line>| {
        if let Some(closing) = open.closing {
            lines.push(Line {
                content: format!("{}{closing}", indent(open.depth)),
                shown_ref: None,
            });
        }
    };
    for entry in page.entries() {
        while open.len() > entry.depth() {
            if let Some(closed) = open.pop() {
                close(closed, &mut lines);
            }
        }
        let depth = open.last().map_or(0, |parent| parent.child_depth);
        let mut opened = Open {
            child_depth: depth,
            closing: None,
            depth,
        };
        match entry {
            Entry::Frame(frame) if !frame.loaded => lines.push(Line {
                content: format!("{}{}", indent(depth), frames.unavailable()),
                shown_ref: None,
            }),
            Entry::Frame(_) => {
                let boundary = frames.attached();
                lines.push(Line {
                    content: format!("{}{}", indent(depth), boundary.opening),
                    shown_ref: None,
                });
                opened.child_depth = depth + 1;
                opened.closing = Some(boundary.closing);
            }
            Entry::Node(node)
                if request.mode == Mode::All || node.interactive || node.target.is_some() =>
            {
                opened.child_depth = depth + 1;
                let mut metadata = Vec::new();
                let mut shown_ref = None;
                if node.ref_eligible() {
                    if let Some(target) = &node.target {
                        let reference = held
                            .get(target)
                            .copied()
                            .filter(|reference| !taken.contains(reference))
                            .unwrap_or_else(|| numbers.reserve());
                        refs.push((reference, target.clone()));
                        taken.insert(reference);
                        metadata.push(reference.snapshot_label());
                        shown_ref = Some(reference);
                    } else if node.interactive {
                        metadata.push("no-ref".to_owned());
                    }
                }
                metadata.extend(node.states.iter().cloned());
                let name = node.name.as_deref().map_or(String::new(), |name| {
                    format!(" {}", json_quoted(name, Escape::Controls))
                });
                let suffix: String = metadata.iter().map(|item| format!(" [{item}]")).collect();
                lines.push(Line {
                    content: format!("{}- {}{name}{suffix}", indent(depth), node.role),
                    shown_ref,
                });
            }
            Entry::Node(_) => {}
        }
        open.push(opened);
    }
    while let Some(closed) = open.pop() {
        close(closed, &mut lines);
    }
    let content = lines
        .iter()
        .map(|line| line.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let limit = match request.extent {
        Extent::Bounded(limit) => limit.get(),
        Extent::Full => HARD_OUTPUT_BYTES,
    };
    let bounded = bound_text(&content, limit, Lines::Complete);
    if request.extent == Extent::Full && bounded.truncated() {
        return Err(ObservationError::OutputTooLarge);
    }
    let visible = visible_refs(&lines, bounded.returned_bytes);
    refs.retain(|(reference, _)| visible.contains(reference));
    let described: HashMap<ElementTarget, _> = describe(page, request.scope)
        .into_iter()
        .filter_map(|element| Some((element.target?, element.descriptor)))
        .collect();
    let descriptors = refs
        .iter()
        .filter_map(|(reference, target)| Some((*reference, described.get(target)?.clone())))
        .collect();
    let view = Snapshot {
        content: bounded.content.to_owned(),
        returned_bytes: bounded.returned_bytes,
        total_bytes: bounded.total_bytes,
    };
    Ok(Prepared::new(token, refs, descriptors, view))
}

fn indent(depth: usize) -> String {
    "  ".repeat(depth)
}

fn visible_refs(lines: &[Line], returned_bytes: usize) -> HashSet<Ref> {
    let mut visible = HashSet::new();
    let mut consumed = 0;
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            consumed += 1;
        }
        if consumed + line.content.len() > returned_bytes {
            break;
        }
        visible.extend(line.shown_ref);
        consumed += line.content.len();
    }
    visible
}
