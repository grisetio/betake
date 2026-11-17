from __future__ import annotations

from dataclasses import dataclass
from typing import Final, cast

from .driver import DriverBox, DriverPoint
from .page_scripts import scroll_point, viewport_box
from .protocol import ProtocolError
from .protocol.errors import (
    BROWSER_STATE_CHANGED,
    OBSERVATION_FAILED,
    OUTPUT_TOO_LARGE,
)

VIEWER_LEFT_DETAIL: Final = "the tab stopped showing the PDF while it was read"
VIEWER_TEXT_CUT_DETAIL: Final = (
    "the PDF holds more text than betake reads at once; use betake save to keep "
    "the file"
)


@dataclass(frozen=True)
class ViewerFrame:
    viewport: DriverBox
    scale: float
    scroll: DriverPoint


def _fields(reply: object) -> dict[str, object]:
    if not isinstance(reply, dict):
        raise ProtocolError(BROWSER_STATE_CHANGED, VIEWER_LEFT_DETAIL)
    fields = cast("dict[str, object]", reply)
    if fields.get("gone") is True:
        raise ProtocolError(BROWSER_STATE_CHANGED, VIEWER_LEFT_DETAIL)
    return fields


def viewer_text(reply: object) -> str | None:
    fields = _fields(reply)
    if fields.get("loading") is True:
        return None
    text = fields.get("text")
    if not isinstance(text, str):
        raise ProtocolError(OBSERVATION_FAILED, "the PDF viewer returned no text")
    if fields.get("whole") is not True:
        raise ProtocolError(OUTPUT_TOO_LARGE, VIEWER_TEXT_CUT_DETAIL)
    return text


def viewer_frame(reply: object) -> ViewerFrame:
    fields = _fields(reply)
    scale = fields.get("scale")
    if type(scale) not in (int, float) or cast("float", scale) <= 0:
        raise ProtocolError(OBSERVATION_FAILED, "the PDF viewer returned no scale")
    return ViewerFrame(
        viewport_box(fields.get("viewport")),
        float(cast("float", scale)),
        scroll_point(fields.get("scroll")),
    )
