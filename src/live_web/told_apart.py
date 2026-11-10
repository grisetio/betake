from __future__ import annotations

from collections import Counter
from collections.abc import Mapping, Sequence
from typing import Final

from .deadlines import DeadlineExpired
from .driver import PAGE_ORIGIN, DriverPlacement, DriverPoint, SemanticDriver
from .registry import LOOK_MAX_EDGE

ROW_TEXT_CHARS: Final = 40
ELLIPSIS: Final = "…"

type Line = tuple[object, ...]


def _line(row: Mapping[str, object]) -> Line:
    return tuple(row.get(key) for key in ("role", "name", "text", "url"))


def clip_words(text: str, limit: int = ROW_TEXT_CHARS) -> str:
    words = " ".join(text.split())
    if len(words) <= limit:
        return words
    cut = words[: limit - 1]
    space = cut.rfind(" ")
    return (cut[:space] if space > 0 else cut).rstrip() + ELLIPSIS


def page_look_scale(viewport: DriverPoint | None) -> float:
    if viewport is None:
        return 1.0
    return max(1.0, max(viewport.x, viewport.y) / LOOK_MAX_EDGE)


def _box(placement: DriverPlacement, scale: float, origin: DriverPoint) -> list[int]:
    return [
        round((placement.view.x - origin.x) / scale),
        round((placement.view.y - origin.y) / scale),
        round(placement.box.width / scale),
        round(placement.box.height / scale),
    ]


async def tell_apart(
    driver: SemanticDriver,
    tab_id: str,
    matches: Sequence[Mapping[str, object]],
    refs: Mapping[str, object],
    look_scale: float | None,
    look_origin: DriverPoint = PAGE_ORIGIN,
) -> tuple[Mapping[str, object], ...]:
    lines = Counter(_line(row) for row in matches)
    repeated = [
        index
        for index, row in enumerate(matches)
        if lines[_line(row)] > 1 and str(row.get("ref")) in refs
    ]
    if not repeated:
        return tuple(matches)
    targets = [refs[str(matches[index]["ref"])] for index in repeated]
    try:
        texts = await driver.row_texts(tab_id, targets)
    except DeadlineExpired:
        raise
    except Exception:  # noqa: BLE001
        texts = (None,) * len(targets)
    within = {
        index: clip_words(text)
        for index, text in zip(repeated, texts, strict=False)
        if text
    }
    shared = Counter((_line(matches[index]), text) for index, text in within.items())
    within = {
        index: text
        for index, text in within.items()
        if shared[(_line(matches[index]), text)] == 1
    }
    unplaced = [index for index in repeated if index not in within]
    boxes: dict[int, list[int]] = {}
    if unplaced:
        try:
            geometry = await driver.geometry(
                tab_id, [refs[str(matches[index]["ref"])] for index in unplaced]
            )
        except DeadlineExpired:
            raise
        except Exception:  # noqa: BLE001
            geometry = None
        if geometry is not None:
            scale = look_scale or page_look_scale(geometry.viewport)
            boxes = {
                index: _box(placement, scale, look_origin)
                for index, placement in zip(unplaced, geometry.placements, strict=False)
                if placement is not None
            }
    return tuple(
        {**row, "within": within[index]}
        if index in within
        else {**row, "box": boxes[index]}
        if index in boxes
        else row
        for index, row in enumerate(matches)
    )
