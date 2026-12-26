mod bounds;
mod difflib;
mod error;
mod find;
mod input;
mod page;
mod python;
mod reference;
mod rendered;
mod role;
mod snapshot;
mod survey;
mod table;
mod unicode_tables;

pub use bounds::{
    BoundedItems, BoundedText, DEFAULT_CONTENT_BYTES, DEFAULT_LIST_ITEMS, FIND_TEXT_CONTEXT_CHARS,
    HARD_OUTPUT_BYTES, Lines, TEXT_CUT, bound_items, bound_text, text_excerpt,
};
pub use difflib::similarity;
pub use error::{
    BROWSER_PAGE_DETAIL, ErrorCode, ObservationError, PAGE_NOT_OBSERVABLE_DETAIL, VIEWER_DETAIL,
};
pub use find::{
    Cell, CheckedMatch, CheckedMatches, FindExtent, FindRequest, Found, FoundRow, NEAR_NAME_LIMIT,
    NEAR_NAME_RATIO, PendingFind, collect_addressable, collect_find_matches, near_names,
    prepare_find, rows_json,
};
pub use input::{
    ChildFrame, ControlMark, ElementMatch, ElementTarget, LookupKind, ObservationFailure,
    PageSnapshot, RenderedPart, RenderedText, SnapshotDocument, SnapshotEntry, SnapshotFrame,
    SnapshotNode, TextChunk,
};
pub use page::ObservedPage;
pub use python::{Escape, casefold, is_alnum, is_space, json_quoted, split_join};
pub use reference::{Ref, RefNumbers};
pub use rendered::{
    FrameBoundary, FrameMarkers, frames_show_text, normalize_rendered_text, render_page_text,
    rendered_controls,
};
pub use role::{AriaRole, Role};
pub use snapshot::{Extent, Mode, Snapshot, SnapshotRequest, prepare_snapshot};
pub use survey::{DescribedElement, ElementDescriptor, PageSurvey, PathStep, Scope, survey};
pub use table::{
    ACTIVE_REFS_KEPT, HeldQuery, HeldRefs, LifecycleToken, ObservationKind, Observed, Prepared,
    Published, RefLimits, RefStatus, RefTable, Replacement, SUPERSEDED_REFS_KEPT, Supersession,
};
