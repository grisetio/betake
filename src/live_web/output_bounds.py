from __future__ import annotations

import json
import re
from collections.abc import Callable
from dataclasses import dataclass
from itertools import takewhile
from typing import Final, cast

from .driver import (
    DriverChildFrame,
    DriverControlMark,
    DriverRenderedText,
    DriverTextChunk,
)
from .frames import FrameMarkers

DEFAULT_CONTENT_BYTES: Final[int] = 16_384
DEFAULT_LIST_ITEMS: Final[int] = 100
FIND_TEXT_CONTEXT_CHARS: Final[int] = 40
TEXT_CUT: Final[str] = "…"
HARD_OUTPUT_BYTES: Final[int] = 16 * 1024 * 1024


@dataclass(frozen=True)
class BoundedText:
    content: str
    returned_bytes: int
    total_bytes: int

    @property
    def truncated(self) -> bool:
        return self.returned_bytes < self.total_bytes


@dataclass(frozen=True)
class BoundedItems:
    items: tuple[object, ...]
    returned_bytes: int
    total_bytes: int
    total_items: int

    @property
    def returned_items(self) -> int:
        return len(self.items)

    @property
    def truncated(self) -> bool:
        return self.returned_items < self.total_items


def rendered_controls(document: DriverRenderedText) -> list[object]:
    controls: list[object] = []
    for part in document.parts:
        if isinstance(part, DriverControlMark):
            controls.append(part.target)
        elif isinstance(part, DriverChildFrame) and part.document is not None:
            controls.extend(rendered_controls(part.document))
    return controls


def render_page_text(
    document: DriverRenderedText,
    mark: Callable[[DriverControlMark, str, str], str | None] | None = None,
) -> str:
    pieces: list[str] = []
    before: list[str] = []
    frames = FrameMarkers()
    at_line_start = True
    after_space = True
    after_marker = False

    def append_text(text: str) -> None:
        nonlocal at_line_start, after_space, after_marker
        if after_marker and text[:1].isalnum():
            text = f" {text}"
        after_marker = False
        pieces.append(text)
        before.append(text)
        normalized = normalize_rendered_text(text)
        if normalized:
            at_line_start = normalized.endswith("\n")
            after_space = normalized[-1].isspace()

    def append_control(control: DriverControlMark, after: str) -> None:
        nonlocal after_marker
        marker = None if mark is None else mark(control, "".join(before), after)
        if marker is None:
            return
        append_text(marker if after_space else f" {marker}")
        before.clear()
        after_marker = True

    def append_marker(marker: str) -> None:
        if not at_line_start:
            append_text("\n")
        append_text(marker)
        append_text("\n")
        before.clear()

    def visit(rendered: DriverRenderedText) -> None:
        for index, part in enumerate(rendered.parts):
            if isinstance(part, DriverTextChunk):
                append_text(part.text)
                continue
            if isinstance(part, DriverControlMark):
                append_control(part, _text_after(rendered.parts, index))
                continue
            if not isinstance(part, DriverChildFrame):
                raise TypeError("driver returned an unknown rendered-text part")
            if part.document is None:
                append_marker(frames.unavailable())
                continue
            boundary = frames.attached()
            append_marker(boundary.opening)
            visit(part.document)
            append_marker(boundary.closing)

    visit(document)
    return "".join(pieces)


def _text_after(
    parts: tuple[DriverTextChunk | DriverControlMark | DriverChildFrame, ...],
    index: int,
) -> str:
    following = takewhile(
        lambda part: isinstance(part, DriverTextChunk), parts[index + 1 :]
    )
    return "".join(cast(DriverTextChunk, part).text for part in following)


def normalize_rendered_text(text: str) -> str:

    return text.replace("\r\n", "\n").replace("\r", "\n").replace("\0", "")


def text_excerpt(text: str, query: str, context: int = FIND_TEXT_CONTEXT_CHARS) -> str:
    flat = " ".join(text.split())
    needle = re.escape(" ".join(query.split()))
    found = re.search(needle, flat) or re.search(needle, flat, re.IGNORECASE)
    at, end = (0, 0) if found is None else found.span()
    start = max(0, at - context)
    stop = min(len(flat), end + context)
    if start > 0:
        space = flat.find(" ", start, at)
        start = start if space < 0 else space + 1
    if stop < len(flat):
        space = flat.rfind(" ", end, stop)
        stop = stop if space < 0 else space
    prefix = TEXT_CUT if start > 0 else ""
    suffix = TEXT_CUT if stop < len(flat) else ""
    return f"{prefix}{flat[start:stop]}{suffix}"


def _items_bytes(items: tuple[object, ...]) -> int:
    return len(
        json.dumps(items, allow_nan=False, separators=(",", ":")).encode("utf-8")
    )


def bound_items(items: list[object], limit: int = DEFAULT_LIST_ITEMS) -> BoundedItems:

    all_items = tuple(items)
    returned = all_items[:limit]
    return BoundedItems(
        returned,
        returned_bytes=_items_bytes(returned),
        total_bytes=_items_bytes(all_items),
        total_items=len(all_items),
    )


def bound_text(
    text: str,
    limit: int = DEFAULT_CONTENT_BYTES,
    *,
    complete_lines: bool = False,
) -> BoundedText:

    encoded = text.encode("utf-8")
    total_bytes = len(encoded)
    if total_bytes <= limit:
        return BoundedText(text, total_bytes, total_bytes)

    prefix = encoded[:limit]
    line_end = prefix.rfind(b"\n")
    if line_end >= 0:
        prefix = prefix[: line_end + 1]
    elif complete_lines:
        prefix = b""
    content = prefix.decode("utf-8", errors="ignore")
    returned_bytes = len(content.encode("utf-8"))
    return BoundedText(content, returned_bytes, total_bytes)
