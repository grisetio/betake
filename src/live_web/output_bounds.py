"""Rendered-output normalization and presentation bounds."""

from __future__ import annotations

import json
from dataclasses import dataclass
from typing import Final

from .driver import DriverChildFrame, DriverRenderedText, DriverTextChunk

DEFAULT_CONTENT_BYTES: Final[int] = 16_384
DEFAULT_LIST_ITEMS: Final[int] = 100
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


def render_page_text(document: DriverRenderedText) -> str:
    """Render ordered frame content with explicit child-frame boundaries."""

    pieces: list[str] = []
    next_frame = 1
    at_line_start = True

    def append_text(text: str) -> None:
        nonlocal at_line_start
        pieces.append(text)
        normalized = normalize_rendered_text(text)
        if normalized:
            at_line_start = normalized.endswith("\n")

    def append_marker(marker: str) -> None:
        if not at_line_start:
            append_text("\n")
        append_text(marker)
        append_text("\n")

    def visit(rendered: DriverRenderedText) -> None:
        nonlocal next_frame
        for part in rendered.parts:
            if isinstance(part, DriverTextChunk):
                append_text(part.text)
                continue
            if not isinstance(part, DriverChildFrame):
                raise TypeError("driver returned an unknown rendered-text part")
            frame_number = next_frame
            next_frame += 1
            if part.document is None:
                append_marker(f"[frame {frame_number} unavailable]")
                continue
            append_marker(f"[frame {frame_number}]")
            visit(part.document)
            append_marker(f"[/frame {frame_number}]")

    visit(document)
    return "".join(pieces)


def normalize_rendered_text(text: str) -> str:
    """Apply the public rendered-text normalization rules."""

    return text.replace("\r\n", "\n").replace("\r", "\n").replace("\0", "")


def _items_bytes(items: tuple[object, ...]) -> int:
    return len(
        json.dumps(items, allow_nan=False, separators=(",", ":")).encode("utf-8")
    )


def bound_items(items: list[object], limit: int = DEFAULT_LIST_ITEMS) -> BoundedItems:
    """Bound a JSON list by complete items and report encoded byte counts."""

    all_items = tuple(items)
    returned = all_items[:limit]
    return BoundedItems(
        returned,
        returned_bytes=_items_bytes(returned),
        total_bytes=_items_bytes(all_items),
        total_items=len(all_items),
    )


def bound_text(text: str, limit: int = DEFAULT_CONTENT_BYTES) -> BoundedText:
    """Bound UTF-8 text, preferring the last complete line in the allowance."""

    encoded = text.encode("utf-8")
    total_bytes = len(encoded)
    if total_bytes <= limit:
        return BoundedText(text, total_bytes, total_bytes)

    prefix = encoded[:limit]
    line_end = prefix.rfind(b"\n")
    if line_end >= 0:
        prefix = prefix[: line_end + 1]
    content = prefix.decode("utf-8", errors="ignore")
    returned_bytes = len(content.encode("utf-8"))
    return BoundedText(content, returned_bytes, total_bytes)
