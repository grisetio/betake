from __future__ import annotations

import asyncio
import tempfile
import unittest
from collections.abc import Callable
from pathlib import Path
from typing import Any, cast
from unittest import mock

from live_web import camoufox_driver, challenge_input
from live_web.camoufox_driver import CamoufoxDriver, CamoufoxDriverConfig
from live_web.challenge_input import Point
from live_web.driver import (
    FIXED_OUT_OF_VIEW_DETAIL,
    UNROUTED_SCROLL_DETAIL,
    DriverScroll,
    ScrollDirection,
    ScrollStop,
)
from live_web.protocol import ProtocolError
from tests.camoufox_fakes import ElementStub, HandleStub, MouseStub, PageStub

FAST_TIMING = {
    "_SCROLL_EVENT_GAP_SECONDS": (0.0, 0.0),
    "_SCROLL_FLICK_PAUSE_SECONDS": (0.0, 0.0),
    "_SCROLL_POLL_SECONDS": 0.001,
    "_SCROLL_QUIET_SECONDS": 0.005,
    "_SCROLL_PATIENCE_SECONDS": 0.02,
    "SETTLE_DELAY_SECONDS": (0.0, 0.0),
}
TRANSACTION_SECONDS = 0.3
PAGE_SPOT = [320, 240]


class Scroller:
    def __init__(
        self,
        position: float = 0,
        limit: float = 10_000,
        size: float = 800,
        stops_after: float | None = None,
    ) -> None:
        self.position = position
        self.limit = limit
        self.size = size
        self.moved = 0.0
        self.stops_after = stops_after

    def wheel(self, delta: float) -> None:
        allowed = abs(delta)
        if self.stops_after is not None:
            allowed = min(allowed, max(0.0, self.stops_after - self.moved))
        step = allowed if delta > 0 else -allowed
        target = min(self.limit, max(0.0, self.position + step))
        self.moved += abs(target - self.position)
        self.position = target

    def state(self) -> list[float]:
        return [self.position, self.limit, self.size]


class LaggingScroller(Scroller):
    def __init__(self, lag: float, frozen_reads: int, **options: float) -> None:
        super().__init__(**options)
        self.lag = lag
        self.frozen_reads = frozen_reads
        self.reads = 0

    def state(self) -> list[float]:
        shown = self.position
        if self.moved:
            self.reads += 1
            if self.reads <= self.frozen_reads:
                shown -= self.lag
        return [shown, self.limit, self.size]


class FakeMouse(MouseStub):
    def __init__(self, events: list[tuple[object, ...]], scroller: Scroller) -> None:
        self.events = events
        self.scroller = scroller

    async def move(self, x: float, y: float) -> None:
        self.events.append(("move", x, y))

    async def wheel(self, delta_x: float, delta_y: float) -> None:
        self.events.append(("wheel", delta_x, delta_y))
        self.scroller.wheel(delta_x or delta_y)


class FakePage(PageStub):
    def __init__(
        self, events: list[tuple[object, ...]], scroller: Scroller, *, routed: bool
    ) -> None:
        self.url = "https://example.test/"
        self.events = events
        self.mouse = FakeMouse(events, scroller)
        self.scroller = scroller
        self.routed = routed
        self.aimed: list[object] = []

    def is_closed(self) -> bool:
        return False

    def on(self, event: str, handler: Callable[[Any], object]) -> None:
        pass

    async def evaluate(self, expression: str, arg: object | None = None) -> object:
        if expression == camoufox_driver._PAGE_SCROLL_POINT_SCRIPT:
            self.events.append(("page-scroll-point",))
            if not self.routed:
                raise RuntimeError(
                    "page has no visible point routed to the document scroller"
                )
            pointer = cast("dict[str, object]", arg)["pointer"]
            self.aimed.append(pointer)
            if pointer is not None:
                return {"point": pointer, "still": True}
            return {"point": PAGE_SPOT, "still": False}
        if expression == camoufox_driver._PAGE_SCROLL_STATE_SCRIPT:
            return self.scroller.state()
        raise AssertionError(f"unexpected page script {expression[:40]!r}")


class FakeScrollerElement(ElementStub):
    def __init__(self, scroller: Scroller) -> None:
        self.scroller = scroller

    async def evaluate(self, expression: str, arg: object | None = None) -> object:
        if expression == camoufox_driver._SCROLL_ROUTE_SCRIPT:
            return {"point": [130, 240], "still": False}
        if expression == camoufox_driver._SCROLL_STATE_SCRIPT:
            return self.scroller.state()
        raise AssertionError(f"unexpected scroller script {expression[:40]!r}")


class FakeHandle(HandleStub):
    def __init__(
        self, events: list[tuple[object, ...]], element: FakeScrollerElement | None
    ) -> None:
        self.events = events
        self.element = element

    def as_element(self) -> FakeScrollerElement | None:
        return self.element

    async def dispose(self) -> None:
        self.events.append(("dispose",))


class FakeElement(ElementStub):
    def __init__(
        self,
        events: list[tuple[object, ...]],
        scroller: Scroller | None,
        *,
        stranded: bool = False,
    ) -> None:
        self.events = events
        self.scroller = scroller
        self.stranded = stranded

    async def evaluate(self, expression: str, arg: object | None = None) -> object:
        assert expression == camoufox_driver._STRANDED_SCRIPT
        return self.stranded

    async def wait_for_element_state(
        self, state: str, *, timeout: float | None = None
    ) -> None:
        self.events.append(("wait", state))

    async def scroll_into_view_if_needed(self, *, timeout: float | None = None) -> None:
        self.events.append(("into-view",))

    async def evaluate_handle(
        self, expression: str, arg: object | None = None
    ) -> FakeHandle:
        assert expression == camoufox_driver._SCROLLER_SCRIPT
        return FakeHandle(
            self.events,
            None if self.scroller is None else FakeScrollerElement(self.scroller),
        )

    async def bounding_box(self) -> dict[str, float]:
        return {"x": 110, "y": 220, "width": 200, "height": 100}


def new_driver() -> CamoufoxDriver:
    root = Path(tempfile.gettempdir()) / "live-web-camoufox-scroll-tests"
    return CamoufoxDriver(
        CamoufoxDriverConfig(
            profile_dir=root / "profile",
            browser_dir=root / "browser",
            identity_path=root / "identity.json",
            profile_authority_path=root / "profile-authority.json",
        )
    )


def moved_to(events: list[tuple[object, ...]], point: list[int]) -> bool:
    moves = [event for event in events if event[0] == "move"]
    first_wheel = next(i for i, event in enumerate(events) if event[0] == "wheel")
    return (
        bool(moves)
        and moves[-1] == ("move", *point)
        and all(events.index(move) < first_wheel for move in moves)
    )


class ScrollDriverTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        for name, value in FAST_TIMING.items():
            patcher = mock.patch.object(camoufox_driver, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)
        patcher = mock.patch.object(challenge_input, "STEP_DELAY_SECONDS", (0.0, 0.0))
        patcher.start()
        self.addCleanup(patcher.stop)

    async def scroll_page(
        self,
        direction: ScrollDirection,
        pixels: int,
        scroller: Scroller,
        *,
        routed: bool = True,
    ) -> tuple[DriverScroll | None, list[tuple[object, ...]]]:
        events: list[tuple[object, ...]] = []
        driver = new_driver()
        tab_id = driver._register(FakePage(events, scroller, routed=routed))
        result = await driver.scroll(
            tab_id,
            direction,
            pixels,
            mark_visible_input=lambda: events.append(("mark",)),
        )
        return result, events

    def wheels(self, events: list[tuple[object, ...]]) -> list[tuple[float, float]]:
        return [
            cast("tuple[float, float]", event[1:])
            for event in events
            if event[0] == "wheel"
        ]

    async def test_a_long_page_scroll_moves_the_whole_distance_in_paced_steps(
        self,
    ) -> None:
        result, events = await self.scroll_page(
            ScrollDirection.UP, 3000, Scroller(position=5000)
        )

        self.assertEqual(DriverScroll(3000), result)
        self.assertEqual([("page-scroll-point",), ("mark",)], events[:2])
        self.assertTrue(moved_to(events, PAGE_SPOT), events)
        steps = [dy for dx, dy in self.wheels(events) if dx == 0]
        self.assertEqual(len(steps), len(self.wheels(events)))
        self.assertEqual(-3000, sum(steps))
        self.assertGreater(len(steps), 10)
        self.assertTrue(all(-640 <= step < 0 for step in steps), steps)

    async def test_a_scroll_still_landing_is_awaited_and_never_sent_twice(
        self,
    ) -> None:
        scroller = LaggingScroller(45, 12, position=0)

        result, events = await self.scroll_page(ScrollDirection.DOWN, 3000, scroller)

        self.assertEqual(DriverScroll(3000), result)
        self.assertEqual(3000, sum(dy for _dx, dy in self.wheels(events)))

    async def test_every_direction_wheels_along_its_own_axis(self) -> None:
        cases = (
            (ScrollDirection.UP, 1, -1),
            (ScrollDirection.DOWN, 1, 1),
            (ScrollDirection.LEFT, 0, -1),
            (ScrollDirection.RIGHT, 0, 1),
        )
        for direction, axis, sign in cases:
            with self.subTest(direction=direction):
                result, events = await self.scroll_page(
                    direction, 125, Scroller(position=500)
                )

                self.assertEqual(DriverScroll(125), result)
                wheels = self.wheels(events)
                self.assertEqual(sign * 125, sum(wheel[axis] for wheel in wheels))
                self.assertTrue(all(wheel[1 - axis] == 0 for wheel in wheels))

    async def test_a_scroll_past_the_top_stops_there_and_says_so(self) -> None:
        result, events = await self.scroll_page(
            ScrollDirection.UP, 3000, Scroller(position=1200)
        )

        self.assertEqual(DriverScroll(1200, ScrollStop.EDGE), result)
        self.assertEqual(-1200, sum(dy for _dx, dy in self.wheels(events)))

    async def test_a_page_already_at_its_end_gets_one_notch(self) -> None:
        result, events = await self.scroll_page(
            ScrollDirection.DOWN, 500, Scroller(position=2000, limit=2000)
        )

        self.assertEqual(DriverScroll(0, ScrollStop.EDGE), result)
        self.assertEqual(100, sum(dy for _dx, dy in self.wheels(events)))

    async def test_a_page_that_stops_scrolling_early_says_so(self) -> None:
        result, _events = await self.scroll_page(
            ScrollDirection.DOWN, 3000, Scroller(stops_after=776)
        )

        self.assertEqual(DriverScroll(776, ScrollStop.STALLED), result)

    async def test_a_wheel_the_document_never_receives_is_a_misroute(self) -> None:
        with self.assertRaisesRegex(
            RuntimeError, "page wheel did not reach the document scroller"
        ):
            await self.scroll_page(ScrollDirection.DOWN, 125, Scroller(stops_after=0))

    async def test_page_route_exhaustion_fails_before_visible_input(self) -> None:
        with self.assertRaisesRegex(RuntimeError, "page has no visible point routed"):
            await self.scroll_page(ScrollDirection.DOWN, 125, Scroller(), routed=False)

    async def test_a_resting_pointer_that_routes_wheels_where_it_is(self) -> None:
        events: list[tuple[object, ...]] = []
        driver = new_driver()
        page = FakePage(events, Scroller(position=500), routed=True)
        tab_id = driver._register(page)
        driver._pointers[tab_id] = Point(87.75, 61.5)

        result = await driver.scroll(
            tab_id, ScrollDirection.DOWN, 200, mark_visible_input=lambda: None
        )

        self.assertEqual(DriverScroll(200), result)
        self.assertEqual([[87, 61]], page.aimed)
        self.assertEqual([], [event for event in events if event[0] == "move"])

    async def wheel_in_place_seconds(self, last: str | None) -> float:
        events: list[tuple[object, ...]] = []
        driver = new_driver()
        tab_id = driver._register(FakePage(events, Scroller(position=500), routed=True))
        driver._pointers[tab_id] = Point(87, 61)
        loop = asyncio.get_running_loop()
        driver._wheeled[tab_id] = (loop.time(), last)
        begun = loop.time()
        with mock.patch.object(
            camoufox_driver, "_WHEEL_TRANSACTION_SECONDS", TRANSACTION_SECONDS
        ):
            await driver.scroll(
                tab_id, ScrollDirection.DOWN, 100, mark_visible_input=lambda: None
            )
        return loop.time() - begun

    async def test_a_wheel_in_place_outlasts_another_scrollers_transaction(
        self,
    ) -> None:
        self.assertGreaterEqual(
            await self.wheel_in_place_seconds(None), TRANSACTION_SECONDS
        )
        self.assertLess(
            await self.wheel_in_place_seconds(camoufox_driver._PAGE_WHEEL),
            TRANSACTION_SECONDS,
        )

    async def scroll_element(
        self, scroller: Scroller | None, pixels: int = 400
    ) -> tuple[DriverScroll | None, list[tuple[object, ...]]]:
        events: list[tuple[object, ...]] = []
        driver = new_driver()
        page_scroller = Scroller() if scroller is None else scroller
        tab_id = driver._register(FakePage(events, page_scroller, routed=True))
        target = camoufox_driver._CamoufoxTarget(
            FakeElement(events, scroller),
            "target",
        )
        result = await driver.scroll(
            tab_id,
            ScrollDirection.DOWN,
            pixels,
            target=target,
            mark_visible_input=lambda: events.append(("mark",)),
        )
        return result, events

    async def test_a_ref_scroll_wheels_over_a_point_routed_to_its_scroll_area(
        self,
    ) -> None:
        result, events = await self.scroll_element(Scroller(limit=264, size=300))

        self.assertEqual(DriverScroll(264, ScrollStop.EDGE), result)
        self.assertEqual(
            [("wait", "visible"), ("wait", "stable"), ("mark",)],
            events[:3],
        )
        self.assertNotIn(("into-view",), events)
        self.assertTrue(moved_to(events, [130, 240]), events)
        self.assertEqual(264, sum(dy for _dx, dy in self.wheels(events)))
        self.assertEqual(("dispose",), events[-1])

    async def test_a_ref_with_nothing_to_scroll_sends_no_wheel(self) -> None:
        result, events = await self.scroll_element(None)

        self.assertEqual(DriverScroll(0, ScrollStop.UNSCROLLABLE), result)
        self.assertEqual([], self.wheels(events))

    async def test_a_ref_scroll_area_at_its_end_is_not_nudged(self) -> None:
        result, events = await self.scroll_element(Scroller(position=264, limit=264))

        self.assertEqual(DriverScroll(0, ScrollStop.EDGE), result)
        self.assertEqual([], self.wheels(events))

    async def unrouted_scroll(
        self, *, stranded: bool
    ) -> tuple[ProtocolError, list[tuple[object, ...]]]:
        class Unrouted(FakeScrollerElement):
            async def evaluate(
                self, expression: str, arg: object | None = None
            ) -> object:
                if expression == camoufox_driver._SCROLL_ROUTE_SCRIPT:
                    return None
                return await super().evaluate(expression, arg)

        events: list[tuple[object, ...]] = []
        element = FakeElement(events, Scroller(), stranded=stranded)

        async def unrouted_handle(
            expression: str, arg: object | None = None
        ) -> FakeHandle:
            return FakeHandle(events, Unrouted(Scroller()))

        element.evaluate_handle = unrouted_handle
        driver = new_driver()
        tab_id = driver._register(FakePage(events, Scroller(), routed=True))
        target = camoufox_driver._CamoufoxTarget(element, "target")

        with self.assertRaises(ProtocolError) as raised:
            await driver.scroll(
                tab_id,
                ScrollDirection.DOWN,
                100,
                target=target,
                mark_visible_input=lambda: events.append(("mark",)),
            )

        return raised.exception, events

    async def test_an_unrouted_scroll_area_is_revealed_then_refused(self) -> None:
        refused, events = await self.unrouted_scroll(stranded=False)

        self.assertEqual("invalid_target", refused.code)
        self.assertEqual(UNROUTED_SCROLL_DETAIL, refused.detail)
        self.assertNotIn(("mark",), events)
        self.assertEqual(
            [("dispose",), ("into-view",), ("dispose",)],
            [event for event in events if event[0] in {"dispose", "into-view"}],
        )

    async def test_a_ref_fixed_outside_the_viewport_is_refused_unrevealed(
        self,
    ) -> None:
        refused, events = await self.unrouted_scroll(stranded=True)

        self.assertEqual("invalid_target", refused.code)
        self.assertEqual(FIXED_OUT_OF_VIEW_DETAIL, refused.detail)
        self.assertNotIn(("mark",), events)
        self.assertNotIn(("into-view",), events)
        self.assertEqual([("dispose",)], [e for e in events if e[0] == "dispose"])


if __name__ == "__main__":
    unittest.main()
