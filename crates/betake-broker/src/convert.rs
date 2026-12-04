use betake_adapter_protocol::{ElementTarget as EngineTarget, TabId as EngineTabId, types};
use betake_classifier::{AbckState, PageSignals};
use betake_core::TabId;
use betake_core::inputs::{ByteCount, Geometry, PageBox, Placement, Point, ShownFile};
use betake_core::navigation::PageLoad;
use betake_observation::{
    ChildFrame, ControlMark, ElementMatch, ElementTarget, PageSnapshot, RenderedPart, RenderedText,
    SnapshotDocument, SnapshotEntry, SnapshotFrame, SnapshotNode, TextChunk,
};

pub fn engine_tab(tab: TabId) -> EngineTabId {
    EngineTabId::new(tab.to_string())
}

fn count(value: i64) -> usize {
    usize::try_from(value).unwrap_or(0)
}

fn status(value: Option<i64>) -> Option<u16> {
    value.and_then(|status| u16::try_from(status).ok())
}

pub fn signals(signals: types::PageSignals) -> PageSignals {
    PageSignals {
        url: signals.url,
        title: signals.title,
        status: status(signals.status),
        frame_urls: signals.frame_urls,
        shown_frame_urls: signals.shown_frame_urls,
        cookie_names: signals.cookie_names,
        abck_state: match signals.abck_state {
            types::AbckState::Absent => AbckState::Absent,
            types::AbckState::Valid => AbckState::Valid,
            types::AbckState::Invalid => AbckState::Invalid,
            types::AbckState::Unknown => AbckState::Unknown,
        },
        body_prefix: signals.body_prefix,
        body_length: count(signals.body_length),
        link_count: count(signals.link_count),
        control_count: count(signals.control_count),
        content_type: signals.content_type,
    }
}

pub fn page_load(load: types::PageLoad) -> PageLoad {
    PageLoad {
        url: load.url,
        status: status(load.status),
    }
}

pub fn engine_load(load: &PageLoad) -> types::PageLoad {
    types::PageLoad {
        url: load.url.clone(),
        status: load.status.map(i64::from),
    }
}

pub fn shown_file(shown: types::ShownFile) -> ShownFile {
    ShownFile {
        url: shown.url,
        media_type: shown.media_type,
        file_name: shown.file_name,
        size: shown.size.and_then(ByteCount::new),
    }
}

pub fn observed_target(target: EngineTarget) -> Option<ElementTarget> {
    ElementTarget::new(target.as_str())
}

pub fn engine_target(target: &ElementTarget) -> Option<EngineTarget> {
    EngineTarget::new(target.as_str())
}

pub fn engine_targets<'a>(
    targets: impl IntoIterator<Item = &'a ElementTarget>,
) -> Option<Vec<EngineTarget>> {
    targets.into_iter().map(engine_target).collect()
}

fn entry(entry: types::SnapshotEntry) -> SnapshotEntry {
    match entry {
        types::SnapshotEntry::Node(node) => SnapshotEntry::Node(SnapshotNode {
            depth: node.depth,
            role: node.role,
            name: node.name,
            states: node.states,
            target: node.target.and_then(observed_target),
            interactive: node.interactive,
        }),
        types::SnapshotEntry::Frame(frame) => SnapshotEntry::Frame(SnapshotFrame {
            depth: frame.depth,
            loaded: frame.loaded,
            target: frame.target.and_then(observed_target),
            url: frame.url,
        }),
    }
}

pub fn snapshot(page: types::PageSnapshot) -> PageSnapshot {
    PageSnapshot {
        url: page.url,
        document: SnapshotDocument {
            entries: page
                .document
                .entries
                .into_entries()
                .into_iter()
                .map(entry)
                .collect(),
        },
    }
}

pub fn element_match(found: types::ElementMatch) -> ElementMatch {
    ElementMatch {
        role: found.role,
        name: found.name,
        target: found.target.and_then(observed_target),
        text: found.text,
        name_mismatch: found.name_mismatch,
    }
}

fn part(part: types::RenderedPart) -> Option<RenderedPart> {
    Some(match part {
        types::RenderedPart::Text(chunk) => RenderedPart::Text(TextChunk { text: chunk.text }),
        types::RenderedPart::Control(control) => RenderedPart::Control(ControlMark {
            target: observed_target(control.target)?,
            value: control.value,
            placeholder: control.placeholder,
            shown_text: control.shown_text,
        }),
        types::RenderedPart::Frame(frame) => RenderedPart::Frame(ChildFrame {
            document: match frame.document {
                Some(document) => Some(rendered(document)?),
                None => None,
            },
        }),
    })
}

pub fn rendered(text: types::RenderedText) -> Option<RenderedText> {
    Some(RenderedText {
        parts: text.parts.into_iter().map(part).collect::<Option<_>>()?,
    })
}

fn point(point: &types::Point) -> Point {
    Point {
        x: point.x.get(),
        y: point.y.get(),
    }
}

pub fn geometry(geometry: &types::Geometry) -> Geometry {
    Geometry {
        placements: geometry
            .placements
            .iter()
            .map(|placement| {
                placement.as_ref().map(|placement| Placement {
                    page_box: PageBox {
                        x: placement.r#box.x.get(),
                        y: placement.r#box.y.get(),
                        width: placement.r#box.width.get(),
                        height: placement.r#box.height.get(),
                    },
                    view: point(&placement.view),
                })
            })
            .collect(),
        viewport: geometry.viewport.as_ref().map(point),
    }
}
