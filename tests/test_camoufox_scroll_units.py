from __future__ import annotations

import tempfile
import unittest
from pathlib import Path
from typing import cast
from unittest import mock

from live_web import camoufox_driver
from live_web.camoufox_driver import CamoufoxDriver, CamoufoxDriverConfig
from live_web.driver import DriverScroll, ScrollDirection, ScrollStop
from live_web.protocol import ProtocolError

FAST_TIMING = {
    "_SCROLL_EVENT_GAP_SECONDS": (0.0, 0.0),
    "_SCROLL_FLICK_PAUSE_SECONDS": (0.0, 0.0),
    "_SCROLL_POLL_SECONDS": 0.001,
    "_SCROLL_QUIET_SECONDS": 0.005,
    "_SCROLL_PATIENCE_SECONDS": 0.02,
}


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


class FakeMouse:
    def __init__(self, events: list[tuple[object, ...]], scroller: Scroller) -> None:
        self.events = events
        self.scroller = scroller

    async def move(self, x: float, y: float) -> None:
        self.events.append(("move", x, y))

    async def wheel(self, delta_x: float, delta_y: float) -> None:
        self.events.append(("wheel", delta_x, delta_y))
        self.scroller.wheel(delta_x or delta_y)


class FakePage:
    def __init__(
        self, events: list[tuple[object, ...]], scroller: Scroller, *, routed: bool
    ) -> None:
        self.url = "https://example.test/"
        self.mouse = FakeMouse(events, scroller)
        self.scroller = scroller
        self.routed = routed

    def is_closed(self) -> bool:
        return False

    def on(self, event: str, handler: object) -> None:
        pass

    async def evaluate(self, expression: str, arg: object | None = None) -> object:
        if expression == camoufox_driver._PAGE_SCROLL_POINT_SCRIPT:
            self.mouse.events.append(("page-scroll-point",))
            if not self.routed:
                raise RuntimeError(
                    "page has no visible point routed to the document scroller"
                )
            return [320, 240]
        if expression == camoufox_driver._PAGE_SCROLL_STATE_SCRIPT:
            return self.scroller.state()
        raise AssertionError(f"unexpected page script {expression[:40]!r}")


class FakeScrollerElement:
    def __init__(self, scroller: Scroller) -> None:
        self.scroller = scroller

    async def evaluate(self, expression: str, arg: object | None = None) -> object:
        if expression == camoufox_driver._SCROLL_ROUTE_SCRIPT:
            return [30, 40, 10, 20]
        if expression == camoufox_driver._SCROLL_STATE_SCRIPT:
            return self.scroller.state()
        raise AssertionError(f"unexpected scroller script {expression[:40]!r}")


class FakeHandle:
    def __init__(
        self, events: list[tuple[object, ...]], element: FakeScrollerElement | None
    ) -> None:
        self.events = events
        self.element = element

    def as_element(self) -> FakeScrollerElement | None:
        return self.element

    async def dispose(self) -> None:
        self.events.append(("dispose",))


class FakeElement:
    def __init__(
        self, events: list[tuple[object, ...]], scroller: Scroller | None
    ) -> None:
        self.events = events
        self.scroller = scroller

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


class ScrollDriverTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        for name, value in FAST_TIMING.items():
            patcher = mock.patch.object(camoufox_driver, name, value)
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
        tab_id = driver._register(
            cast(
                "camoufox_driver.CamoufoxPage",
                FakePage(events, scroller, routed=routed),
            )
        )
        result = await driver.scroll(
            tab_id,
            direction,
            pixels,
            mark_visible_input=lambda: events.append(("mark",)),
        )
        return result, events

    def wheels(self, events: list[tuple[object, ...]]) -> list[tuple[object, ...]]:
        return [event[1:] for event in events if event[0] == "wheel"]

    async def test_a_long_page_scroll_moves_the_whole_distance_in_paced_steps(
        self,
    ) -> None:
        result, events = await self.scroll_page(
            ScrollDirection.UP, 3000, Scroller(position=5000)
        )

        self.assertEqual(DriverScroll(3000), result)
        self.assertEqual(
            [("page-scroll-point",), ("mark",), ("move", 320, 240)], events[:3]
        )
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

    async def scroll_element(
        self, scroller: Scroller | None, pixels: int = 400
    ) -> tuple[DriverScroll | None, list[tuple[object, ...]]]:
        events: list[tuple[object, ...]] = []
        driver = new_driver()
        page_scroller = Scroller() if scroller is None else scroller
        tab_id = driver._register(
            cast(
                "camoufox_driver.CamoufoxPage",
                FakePage(events, page_scroller, routed=True),
            )
        )
        target = camoufox_driver._CamoufoxTarget(
            cast("camoufox_driver.CamoufoxElement", FakeElement(events, scroller)),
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
            [
                ("wait", "visible"),
                ("wait", "stable"),
                ("into-view",),
                ("mark",),
                ("move", 130.0, 240.0),
            ],
            events[:5],
        )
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

    async def test_an_unrouted_scroll_area_is_an_invalid_target(self) -> None:
        class Unrouted(FakeScrollerElement):
            async def evaluate(
                self, expression: str, arg: object | None = None
            ) -> object:
                if expression == camoufox_driver._SCROLL_ROUTE_SCRIPT:
                    return None
                return await super().evaluate(expression, arg)

        events: list[tuple[object, ...]] = []
        element = FakeElement(events, Scroller())

        async def unrouted_handle(
            expression: str, arg: object | None = None
        ) -> FakeHandle:
            return FakeHandle(events, Unrouted(Scroller()))

        element.evaluate_handle = unrouted_handle  # type: ignore[method-assign]
        driver = new_driver()
        tab_id = driver._register(
            cast(
                "camoufox_driver.CamoufoxPage",
                FakePage(events, Scroller(), routed=True),
            )
        )
        target = camoufox_driver._CamoufoxTarget(
            cast("camoufox_driver.CamoufoxElement", element), "target"
        )

        with self.assertRaises(ProtocolError) as raised:
            await driver.scroll(
                tab_id,
                ScrollDirection.DOWN,
                100,
                target=target,
                mark_visible_input=lambda: events.append(("mark",)),
            )

        self.assertEqual("invalid_target", raised.exception.code)
        self.assertNotIn(("mark",), events)
        self.assertIn(("dispose",), events)


if __name__ == "__main__":
    unittest.main()
