from __future__ import annotations

import asyncio
import contextlib
import json
import math
from dataclasses import dataclass
from typing import Final

from .driver import SemanticDriver, WindowRoom, WindowSize

WINDOW_STEP: Final = 40
MIN_WINDOW_WIDTH: Final = 600
MIN_WINDOW_HEIGHT: Final = 600
VIEWER_GRACE_SECONDS: Final = 60.0
MIN_VIEWER_SIDE: Final = 120
MAX_VIEWER_SIDE: Final = 8192
AREA_REPORT: Final = "area"


@dataclass(frozen=True)
class ViewerArea:
    width: float
    height: float


def _side(value: object) -> float | None:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return None
    number = float(value)
    if not math.isfinite(number) or not MIN_VIEWER_SIDE <= number <= MAX_VIEWER_SIDE:
        return None
    return number


def parse_viewer_report(payload: str) -> ViewerArea | None:
    try:
        message = json.loads(payload)
    except ValueError:
        return None
    if not isinstance(message, dict) or message.get("type") != AREA_REPORT:
        return None
    width, height = _side(message.get("width")), _side(message.get("height"))
    if width is None or height is None:
        return None
    return ViewerArea(width, height)


def _nearest_step(value: float) -> int:
    return WINDOW_STEP * math.floor(value / WINDOW_STEP + 0.5)


def _step_up(value: float) -> int:
    return WINDOW_STEP * math.ceil(value / WINDOW_STEP)


def _step_down(value: float) -> int:
    return WINDOW_STEP * math.floor(value / WINDOW_STEP)


def window_size(area: ViewerArea, room: WindowRoom) -> WindowSize | None:
    normal = room.normal
    if area.width >= normal.width:
        return None
    lowest_width = min(MIN_WINDOW_WIDTH, normal.width)
    highest = room.available_height
    lowest_height = min(MIN_WINDOW_HEIGHT, highest)
    aspect = area.height / area.width

    def width_within(width: int) -> int:
        return min(max(width, lowest_width), normal.width)

    def height_for(width: int) -> float:
        return (width - room.chrome.width) * aspect + room.chrome.height

    def width_for(height: int) -> float:
        return (height - room.chrome.height) / aspect + room.chrome.width

    width = width_within(_nearest_step(area.width))
    height = _step_up(height_for(width))
    if height > highest:
        height = highest
        width = width_within(_step_down(width_for(height)))
    elif height < lowest_height:
        height = _step_up(lowest_height)
        width = width_within(_step_down(width_for(height)))
    if (width, height) == (normal.width, normal.height):
        return None
    return WindowSize(width, height)


class WindowFit:
    def __init__(
        self,
        driver: SemanticDriver,
        tab_id: str,
        grace_seconds: float = VIEWER_GRACE_SECONDS,
    ) -> None:
        self._driver = driver
        self._tab_id = tab_id
        self._grace_seconds = grace_seconds
        self._room: WindowRoom | None = None
        self._roomless = False
        self._area: ViewerArea | None = None
        self._wanted: WindowSize | None = None
        self._applied: WindowSize | None = None
        self._lapse: asyncio.TimerHandle | None = None
        self._worker: asyncio.Task[None] | None = None
        self._resized = False
        self._ended = False

    @property
    def applied(self) -> WindowSize | None:
        return self._applied

    def viewer_present(self) -> None:
        self._keep()

    def viewer_gone(self) -> None:
        if self._ended or self._lapse is not None:
            return
        self._lapse = asyncio.get_running_loop().call_later(
            self._grace_seconds, self._lapsed
        )

    def report(self, area: ViewerArea) -> None:
        if self._ended or self._roomless:
            return
        self._keep()
        self._area = area
        self._wake()

    async def restore(self) -> None:
        self._ended = True
        self._keep()
        self._area = None
        worker = self._worker
        if worker is not None:
            with contextlib.suppress(Exception):
                await asyncio.shield(worker)
        if self._resized:
            self._wanted = None
            await self._apply()

    def _keep(self) -> None:
        if self._lapse is not None:
            self._lapse.cancel()
            self._lapse = None

    def _lapsed(self) -> None:
        self._lapse = None
        self._area = None
        self._wake()

    def _wake(self) -> None:
        if self._worker is None or self._worker.done():
            self._worker = asyncio.ensure_future(self._follow())

    async def _follow(self) -> None:
        while not self._ended:
            wanted = await self._wanted_size()
            if wanted == self._applied:
                return
            self._wanted = wanted
            if not await self._apply():
                return

    async def _wanted_size(self) -> WindowSize | None:
        if self._area is not None and self._room is None and not self._roomless:
            with contextlib.suppress(Exception):
                room = await self._driver.window_room(self._tab_id)
                self._room = room
                self._roomless = room is None
            if self._room is None and not self._roomless:
                return self._applied
        if self._area is None or self._room is None:
            return None
        return window_size(self._area, self._room)

    async def _apply(self) -> bool:
        wanted = self._wanted
        self._resized = self._resized or wanted is not None
        with contextlib.suppress(Exception):
            await self._driver.size_window(self._tab_id, wanted)
            self._applied = wanted
            self._resized = wanted is not None
            return True
        return False
