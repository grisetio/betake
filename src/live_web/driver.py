"""Private semantic browser-driver interface."""

from __future__ import annotations

from collections.abc import Awaitable, Callable
from dataclasses import dataclass
from enum import StrEnum
from typing import Protocol

from .protocol.errors import BROWSER_CRASHED, ProtocolError


class DiagnosticStage(StrEnum):
    SNAPSHOT_CAPTURE = "snapshot_capture"
    PARSING = "parsing"
    FRAME_RESOLUTION = "frame_resolution"
    ELEMENT_REF_RESOLUTION = "element_ref_resolution"
    TRANSPORT = "transport"
    REQUEST_OUTPUT_BOUNDING = "request_output_bounding"
    BROWSER_RECOVERY = "browser_recovery"


class SanitizedCause(StrEnum):
    INVALID_LINE_SHAPE = "invalid_line_shape"
    INVALID_STRING_ESCAPE = "invalid_string_escape"
    ORPHAN_INDENTATION = "orphan_indentation"
    MISSING_FRAME_REF = "missing_frame_ref"
    UNRESOLVED_FRAME = "unresolved_frame"
    UNRESOLVED_TARGET = "unresolved_target"
    ENGINE_TRANSPORT_FAILURE = "engine_transport_failure"
    OUTPUT_LIMIT_EXCEEDED = "output_limit_exceeded"
    RECOVERY_FAILURE = "recovery_failure"


class DriverFailureError(ProtocolError):
    """A safe driver failure carrying typed internal diagnostic metadata."""

    stage: DiagnosticStage
    cause: SanitizedCause

    def __init__(
        self,
        stage: DiagnosticStage,
        cause: SanitizedCause,
        detail: str,
    ) -> None:
        super().__init__(BROWSER_CRASHED, detail)
        self.stage = stage
        self.cause = cause


NAMED_REF_ROLES = frozenset(
    {
        "article",
        "cell",
        "heading",
        "listitem",
        "navigation",
        "region",
    }
)


@dataclass(frozen=True)
class DriverTab:
    """Browser page metadata returned after a DOM-content-loaded operation."""

    tab_id: str
    url: str
    title: str


@dataclass(frozen=True)
class DriverPageOpened:
    """A page created outside an explicit broker create-tab request."""

    tab: DriverTab
    opener_tab_id: str | None


@dataclass(frozen=True)
class DriverTextChunk:
    """Rendered text at one position in a document."""

    text: str


@dataclass(frozen=True)
class DriverRenderedText:
    """Rendered text and attached child frames in document order."""

    parts: tuple[DriverTextChunk | DriverChildFrame, ...]


@dataclass(frozen=True)
class DriverElementTextInspection:
    """Rendered text and input type read in one element inspection."""

    input_type: str | None
    rendered_text: DriverRenderedText


@dataclass(frozen=True)
class DriverElementValueInspection:
    """Current value and input type read in one element inspection."""

    input_type: str | None
    value: str


@dataclass(frozen=True)
class DriverElementAttributeInspection:
    """Named attribute and input type read in one element inspection."""

    input_type: str | None
    value: str


@dataclass(frozen=True)
class DriverElementAttributeMissing:
    """An absent named attribute and the input type read with it."""

    input_type: str | None


type DriverElementInspection = (
    DriverElementTextInspection
    | DriverElementValueInspection
    | DriverElementAttributeInspection
    | DriverElementAttributeMissing
)


@dataclass(frozen=True)
class DriverChildFrame:
    """An attached child frame, or an unavailable frame at that position."""

    document: DriverRenderedText | None


@dataclass(frozen=True)
class DriverAccessibilityNode:
    """One accessibility node and its broker-private element target."""

    role: str
    name: str | None = None
    states: tuple[str, ...] = ()
    target: object | None = None
    interactive: bool = False
    children: tuple[DriverAccessibilityNode | DriverChildFrameSnapshot, ...] = ()


@dataclass(frozen=True)
class DriverSnapshotDocument:
    """Accessibility nodes and attached child frames in document order."""

    parts: tuple[DriverAccessibilityNode | DriverChildFrameSnapshot, ...]


@dataclass(frozen=True)
class DriverChildFrameSnapshot:
    """An attached child-frame snapshot, or an unavailable frame."""

    document: DriverSnapshotDocument | None


@dataclass(frozen=True)
class DriverPageSnapshot:
    """An accessibility document paired with its observed current URL."""

    url: str
    document: DriverSnapshotDocument


@dataclass(frozen=True)
class DriverElementMatch:
    """One semantic lookup match and its broker-private element target."""

    role: str
    name: str | None
    target: object


PageOpenedHandler = Callable[[DriverPageOpened], Awaitable[None]]
VisibleInputMarker = Callable[[], None]


class LoadState(StrEnum):
    """Browser load states accepted by the semantic driver."""

    DOM_CONTENT_LOADED = "domcontentloaded"


class HistoryDirection(StrEnum):
    """History traversal directions accepted by the semantic driver."""

    BACK = "back"
    FORWARD = "forward"


class ScrollDirection(StrEnum):
    """Page and element scroll directions accepted by the semantic driver."""

    UP = "up"
    DOWN = "down"
    LEFT = "left"
    RIGHT = "right"


class ElementInspectionKind(StrEnum):
    """Element values available through the semantic inspection interface."""

    TEXT = "text"
    VALUE = "value"
    ATTRIBUTE = "attribute"


class ElementWaitState(StrEnum):
    """Element states accepted by semantic waits."""

    VISIBLE = "visible"
    HIDDEN = "hidden"


class SemanticDriver(Protocol):
    """Browser operations used by broker policy.

    Input methods wait for actionability, call ``mark_visible_input`` exactly
    once immediately before input may begin, and then send input. They raise
    ``stale_ref`` for a detached target and never expose engine diagnostics in
    a ``ProtocolError`` detail.
    """

    def set_page_opened_handler(self, handler: PageOpenedHandler) -> None:
        """Register the broker callback for popups and unmatched pages."""
        ...

    async def start(self) -> None:
        """Launch one browser context without creating pages."""
        ...

    async def stop(self) -> None:
        """Close the browser context and all of its pages."""
        ...

    async def recover(self) -> None:
        """Replace a failed browser context while preserving its profile."""
        ...

    async def create_tab(self, url: str | None = None) -> DriverTab:
        """Create a browser tab, optionally navigating before returning."""
        ...

    async def navigate(
        self, tab_id: str, url: str, *, wait_until: LoadState
    ) -> DriverTab:
        """Navigate a tab and return after the requested load state."""
        ...

    async def traverse_history(
        self,
        tab_id: str,
        direction: HistoryDirection,
        *,
        wait_until: LoadState,
    ) -> DriverTab:
        """Move through navigation history and wait for the requested load state."""
        ...

    async def reload(self, tab_id: str, *, wait_until: LoadState) -> DriverTab:
        """Reload a tab and wait for the requested load state."""
        ...

    async def get_url(self, tab_id: str) -> str:
        """Return the current URL for a browser tab."""
        ...

    async def get_title(self, tab_id: str) -> str:
        """Return the current title for a browser tab."""
        ...

    async def wait_for_element(
        self,
        tab_id: str,
        *,
        target: object,
        state: ElementWaitState,
        timeout_ms: int,
    ) -> None:
        """Wait until an exact connected target reaches the requested state."""
        ...

    async def wait_for_url(
        self, tab_id: str, url_glob: str, *, timeout_ms: int
    ) -> None:
        """Wait until the complete current URL matches a case-sensitive glob."""
        ...

    async def wait_for_text(self, tab_id: str, text: str, *, timeout_ms: int) -> None:
        """Wait until rendered page text contains the literal substring."""
        ...

    async def read_rendered_text(
        self, tab_id: str, *, target: object | None = None
    ) -> DriverRenderedText:
        """Return rendered text for the page or exact connected target.

        A detached scoped target raises ``stale_ref``.
        """
        ...

    async def inspect_element(
        self,
        tab_id: str,
        *,
        target: object,
        kind: ElementInspectionKind,
        attribute_name: str | None = None,
    ) -> DriverElementInspection:
        """Read one element property and its input type as one operation.

        The result type must match ``kind``. A missing named attribute returns
        ``DriverElementAttributeMissing`` after reading the input type.
        """
        ...

    async def snapshot(
        self,
        tab_id: str,
        *,
        interactive_only: bool,
        target: object | None = None,
    ) -> DriverPageSnapshot:
        """Return accessibility data for the page or exact connected target.

        A detached scoped target raises ``stale_ref``.
        """
        ...

    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        """Wait, mark the visible-input boundary, then click the target once."""
        ...

    async def hover(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        """Wait, mark the visible-input boundary, then hover over the target."""
        ...

    async def check(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        """Wait, mark the visible-input boundary, then check the target."""
        ...

    async def uncheck(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        """Wait, mark the visible-input boundary, then uncheck the target."""
        ...

    async def fill(
        self,
        tab_id: str,
        text: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        """Wait, mark the visible-input boundary, then replace the value."""
        ...

    async def type_text(
        self,
        tab_id: str,
        text: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        """Wait, mark the visible-input boundary, then append text."""
        ...

    async def press(
        self,
        tab_id: str,
        key: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        """Wait, mark the visible-input boundary, then send one key."""
        ...

    async def select(
        self,
        tab_id: str,
        value: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        """Wait, mark the visible-input boundary, then select the value."""
        ...

    async def scroll(
        self,
        tab_id: str,
        direction: ScrollDirection,
        pixels: int,
        *,
        target: object | None = None,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        """Wait, mark the visible-input boundary, then scroll the target."""
        ...

    async def find_by_role(
        self, tab_id: str, role: str, *, name: str | None = None
    ) -> tuple[DriverElementMatch, ...]:
        """Return role matches in document order."""
        ...

    async def find_by_label(
        self, tab_id: str, label: str
    ) -> tuple[DriverElementMatch, ...]:
        """Return label matches in document order."""
        ...

    async def find_by_text(
        self, tab_id: str, text: str
    ) -> tuple[DriverElementMatch, ...]:
        """Return literal-text matches in document order."""
        ...

    async def close_tab(self, tab_id: str) -> None:
        """Close one browser tab."""
        ...

    async def dispose_workspace_tabs(
        self, workspace_id: str, tab_ids: tuple[str, ...], disposition: str
    ) -> None:
        """Close or release a workspace's browser tabs as one operation."""
        ...
