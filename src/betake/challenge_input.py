from __future__ import annotations

import re
from collections.abc import Mapping
from dataclasses import dataclass
from typing import Final

WIDGET_FRAME_URL: Final[re.Pattern[str]] = re.compile(
    r"^https?://[^/?#]+/cdn-cgi/challenge-platform/[^?#]*/turnstile/if/"
)
WIDGET_READY_DELAY_SECONDS: Final[tuple[float, float]] = (1.0, 2.0)
WIDGET_CHECKBOX_INSET: Final[float] = 17.0
WIDGET_CHECKBOX_SIDE: Final[float] = 24.0
SETTLE_DELAY_SECONDS: Final[tuple[float, float]] = (0.08, 0.2)
PRESS_DELAY_SECONDS: Final[tuple[float, float]] = (0.04, 0.12)
APPROACH_DISTANCE: Final[tuple[float, float]] = (120.0, 320.0)
TARGET_MARGIN: Final[float] = 0.25


@dataclass(frozen=True, slots=True)
class Point:
    x: float
    y: float


def widget_checkbox_box(frame_box: Mapping[str, float]) -> Mapping[str, float] | None:
    if (
        frame_box["width"] < WIDGET_CHECKBOX_INSET + WIDGET_CHECKBOX_SIDE
        or frame_box["height"] < WIDGET_CHECKBOX_SIDE
    ):
        return None
    return {
        "x": frame_box["x"] + WIDGET_CHECKBOX_INSET,
        "y": frame_box["y"] + (frame_box["height"] - WIDGET_CHECKBOX_SIDE) / 2,
        "width": WIDGET_CHECKBOX_SIDE,
        "height": WIDGET_CHECKBOX_SIDE,
    }
