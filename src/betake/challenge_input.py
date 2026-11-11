from __future__ import annotations

import asyncio
import math
import random
import re
from collections.abc import Awaitable, Callable, Mapping
from dataclasses import dataclass
from typing import Any, Final

CHECKBOX_SELECTORS: Final[tuple[str, ...]] = (
    'input[type="checkbox"]',
    '[role="checkbox"]',
)
LOCATE_TIMEOUT_MS: Final[float] = 500
WIDGET_FRAME_URL: Final[re.Pattern[str]] = re.compile(
    r"^https?://[^/?#]+/cdn-cgi/challenge-platform/[^?#]*/turnstile/if/"
)
WIDGET_LOAD_TIMEOUT_MS: Final[float] = 5_000
WIDGET_READY_DELAY_SECONDS: Final[tuple[float, float]] = (1.0, 2.0)
WIDGET_CHECKBOX_INSET: Final[float] = 17.0
WIDGET_CHECKBOX_SIDE: Final[float] = 24.0
PATH_STEPS: Final[range] = range(14, 23)
PATH_STEP_MIN_PX: Final[float] = 2.0
PATH_BEND_PX: Final[float] = 60.0
PATH_BEND_SHARE: Final[float] = 0.25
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
    distance = math.hypot(end.x - start.x, end.y - start.y)
    reach = min(PATH_BEND_PX, distance * PATH_BEND_SHARE)
    bend = Point(
        (start.x + end.x) / 2 + rng.uniform(-reach, reach),
        (start.y + end.y) / 2 + rng.uniform(-reach, reach),
    )
    steps = max(1, min(rng.choice(PATH_STEPS), math.ceil(distance / PATH_STEP_MIN_PX)))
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


async def find_widget_checkbox_box(
    page: Any, rng: random.Random, sleep: Sleep
) -> Mapping[str, float] | None:
    for frame in page.frames:
        if WIDGET_FRAME_URL.search(str(frame.url)) is None:
            continue
        element = await frame.frame_element()
        if not _usable(await element.bounding_box()):
            continue
        await frame.wait_for_load_state("load", timeout=WIDGET_LOAD_TIMEOUT_MS)
        await sleep(rng.uniform(*WIDGET_READY_DELAY_SECONDS))
        await element.scroll_into_view_if_needed(timeout=LOCATE_TIMEOUT_MS)
        frame_box = await element.bounding_box()
        box = None if frame_box is None else widget_checkbox_box(frame_box)
        if box is not None:
            return box
    return None


async def click_checkbox_with_pointer(
    page: Any,
    *,
    rng: random.Random | None = None,
    sleep: Sleep = asyncio.sleep,
) -> bool:
    chooser = random.Random() if rng is None else rng
    box = await find_checkbox_box(page) or await find_widget_checkbox_box(
        page, chooser, sleep
    )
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
