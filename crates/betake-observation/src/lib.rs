mod bounds;
mod difflib;
mod input;
mod python;
mod rendered;
mod role;
mod unicode_tables;

pub use bounds::{
    BoundedItems, BoundedText, DEFAULT_CONTENT_BYTES, DEFAULT_LIST_ITEMS, FIND_TEXT_CONTEXT_CHARS,
    HARD_OUTPUT_BYTES, Lines, TEXT_CUT, bound_items, bound_text, text_excerpt,
};
pub use difflib::similarity;
pub use input::{
    ChildFrame, ControlMark, ElementMatch, ElementTarget, LookupKind, ObservationFailure,
    PageSnapshot, RenderedPart, RenderedText, SnapshotDocument, SnapshotEntry, SnapshotFrame,
    SnapshotNode, TextChunk,
};
pub use python::{Escape, casefold, is_alnum, is_space, json_quoted, split_join};
pub use rendered::{
    FrameBoundary, FrameMarkers, normalize_rendered_text, render_page_text, rendered_controls,
};
pub use role::{AriaRole, Role};
