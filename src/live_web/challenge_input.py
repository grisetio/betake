from __future__ import annotations

import asyncio
import math
import random
from collections.abc import Awaitable, Callable, Mapping
from dataclasses import dataclass
from typing import Any, Final

CHECKBOX_SELECTORS: Final[tuple[str, ...]] = (
    'input[type="checkbox"]',
    '[role="checkbox"]',
)
LOCATE_TIMEOUT_MS: Final[float] = 500
PATH_STEPS: Final[range] = range(14, 23)
STEP_DELAY_SECONDS: Final[tuple[float, float]] = (0.008, 0.024)
SETTLE_DELAY_SECONDS: Final[tuple[float, float]] = (0.08, 0.2)
PRESS_DELAY_SECONDS: Final[tuple[float, float]] = (0.04, 0.12)
APPROACH_DISTANCE: Final[tuple[float, float]] = (120.0, 320.0)
TARGET_MARGIN: Final[float] = 0.25
MIN_BOX_SIDE: Final[float] = 4.0

Sleep = Callable[[float], Awaitable[None]]


@dataclass(frozen=True, slots=True)
class Point:
    x: float
    y: float


def _bezier(start: Point, end: Point, bend: Point, fraction: float) -> Point:
    remaining = 1 - fraction
    return Point(
        remaining * remaining * start.x
        + 2 * remaining * fraction * bend.x
        + fraction * fraction * end.x,
        remaining * remaining * start.y
        + 2 * remaining * fraction * bend.y
        + fraction * fraction * end.y,
    )


def pointer_path(start: Point, end: Point, rng: random.Random) -> list[Point]:
    bend = Point(
        (start.x + end.x) / 2 + rng.uniform(-60, 60),
        (start.y + end.y) / 2 + rng.uniform(-60, 60),
    )
    steps = rng.choice(PATH_STEPS)
    points = [_bezier(start, end, bend, index / steps) for index in range(1, steps)]
    return [*points, end]


def approach_start(target: Point, rng: random.Random) -> Point:
    angle = rng.uniform(0, math.tau)
    distance = rng.uniform(*APPROACH_DISTANCE)
    return Point(
        max(1.0, target.x + distance * math.cos(angle)),
        max(1.0, target.y + distance * math.sin(angle)),
    )


async def glide(
    mouse: Any, start: Point, end: Point, rng: random.Random, sleep: Sleep
) -> None:
    for point in pointer_path(start, end, rng):
        await mouse.move(point.x, point.y)
        await sleep(rng.uniform(*STEP_DELAY_SECONDS))


def aim_inside(box: Mapping[str, float], rng: random.Random) -> Point:
    width, height = box["width"], box["height"]
    return Point(
        box["x"] + width * rng.uniform(TARGET_MARGIN, 1 - TARGET_MARGIN),
        box["y"] + height * rng.uniform(TARGET_MARGIN, 1 - TARGET_MARGIN),
    )


def _usable(box: Mapping[str, float] | None) -> bool:
    return (
        box is not None
        and box["width"] >= MIN_BOX_SIDE
        and box["height"] >= MIN_BOX_SIDE
    )


async def find_checkbox_box(page: Any) -> Mapping[str, float] | None:
    main = page.main_frame
    ordered = [frame for frame in page.frames if frame is not main] + [main]
    for frame in ordered:
        for selector in CHECKBOX_SELECTORS:
            for locator in await frame.locator(selector).all():
                element = await locator.element_handle(timeout=LOCATE_TIMEOUT_MS)
                if not _usable(await element.bounding_box()):
                    continue
                await element.scroll_into_view_if_needed(timeout=LOCATE_TIMEOUT_MS)
                box = await element.bounding_box()
                if box is not None and _usable(box):
                    return box
    return None


async def click_checkbox_with_pointer(
    page: Any,
    *,
    rng: random.Random | None = None,
    sleep: Sleep = asyncio.sleep,
) -> bool:
    chooser = random.Random() if rng is None else rng
    box = await find_checkbox_box(page)
    if box is None:
        return False
    target = aim_inside(box, chooser)
    start = approach_start(target, chooser)
    await page.mouse.move(start.x, start.y)
    await glide(page.mouse, start, target, chooser, sleep)
    await sleep(chooser.uniform(*SETTLE_DELAY_SECONDS))
    await page.mouse.down()
    await sleep(chooser.uniform(*PRESS_DELAY_SECONDS))
    await page.mouse.up()
    return True
