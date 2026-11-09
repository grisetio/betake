from __future__ import annotations

import json
import socket
import statistics
import time
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from dataclasses import dataclass
from typing import Final
from unittest import mock

from live_web.driver import DriverPoint, ForwardedInput, PointerPress, WheelTurn
from tests.broker_test_support import RunningBroker, receive_message, result_of
from tests.handoff_live_support import (
    EVENT_TIMEOUT,
    READY_PREFIX,
    HandoffLiveHarness,
)
from tests.handoff_viewer_support import ScriptedViewer, wait_until
from tests.live_engines import engine_neutral

SCROLL_PREFIX: Final = "scroll:"
SCROLLED: Final = (
    "<html><head><title>Scrolled</title><style>"
    "body{margin:0;height:20000px;background:linear-gradient(#eee,#9ad)}"
    "</style></head><body><script>"
    "const report=(value)=>fetch('/input-event?value='+encodeURIComponent(value));"
    "let batch=[];let sent=0;"
    "const now=()=>performance.timeOrigin+performance.now();"
    "addEventListener('wheel',(event)=>batch.push(['wheel',now(),"
    "event.deltaX,event.deltaY,event.deltaMode,event.isTrusted]),{passive:true});"
    "addEventListener('scroll',()=>batch.push(['scroll',now(),scrollX,scrollY]),"
    "{passive:true});"
    "addEventListener('click',(event)=>batch.push(['click',now(),scrollY,"
    "event.isTrusted]));"
    "setInterval(()=>{if(batch.length){"
    f"report('{SCROLL_PREFIX}'+(sent++)+':'+JSON.stringify(batch));batch=[];}}}},20);"
    f"setTimeout(()=>report('{READY_PREFIX}'),1000);"
    "</script></body></html>"
)
WHEEL_POINT: Final = DriverPoint(400, 300)
FLICK_HZ: Final = 120
FLICK_EVENTS: Final = 90
FLICK_PIXELS: Final = 688.0
FLICK_DECAY: Final = 0.965
DELTA_STEP: Final = 0.25
PROMPT_SECONDS: Final = 0.5
VIEWER_TICKS: Final = 5
VIEWER_TICK_PIXELS: Final = 40.0
VIEWER_TICK_SECONDS: Final = 0.05
SETTLE_SECONDS: Final = 0.5


def flick_deltas() -> list[float]:
    shape = [FLICK_DECAY**index for index in range(FLICK_EVENTS)]
    scale = FLICK_PIXELS / sum(shape)
    deltas = [round(scale * each / DELTA_STEP) * DELTA_STEP for each in shape]
    deltas[0] += FLICK_PIXELS - sum(deltas)
    assert sum(deltas) == FLICK_PIXELS and min(deltas) > 0, deltas
    return deltas


@dataclass(frozen=True)
class PageWheel:
    at_ms: float
    delta: DriverPoint
    mode: int
    trusted: bool


@dataclass(frozen=True)
class PageScroll:
    at_ms: float
    scroll: DriverPoint


@dataclass(frozen=True)
class PageClick:
    at_ms: float
    scroll_y: float
    trusted: bool


PageEntry = PageWheel | PageScroll | PageClick


def page_entry(entry: list[object]) -> PageEntry:
    kind, at_ms, *detail = entry
    assert isinstance(at_ms, (int, float)), entry
    match kind, detail:
        case "wheel", [
            float() | int() as dx,
            float() | int() as dy,
            int() as mode,
            bool() as trusted,
        ]:
            return PageWheel(float(at_ms), DriverPoint(dx, dy), mode, trusted)
        case "scroll", [float() | int() as x, float() | int() as y]:
            return PageScroll(float(at_ms), DriverPoint(x, y))
        case "click", [float() | int() as scroll_y, bool() as trusted]:
            return PageClick(float(at_ms), float(scroll_y), trusted)
    raise AssertionError(entry)


def page_entries(events: list[str]) -> list[PageEntry]:
    batches: dict[int, list[list[object]]] = {}
    for event in events:
        if event.startswith(SCROLL_PREFIX):
            number, batch = event.removeprefix(SCROLL_PREFIX).split(":", 1)
            batches[int(number)] = json.loads(batch)
    return [
        page_entry(entry) for number in sorted(batches) for entry in batches[number]
    ]


@dataclass(frozen=True)
class Forward:
    event: ForwardedInput
    began_ms: float
    took_ms: float


@dataclass(frozen=True)
class Flick:
    sent: int
    last_sent_ms: float
    forwards: list[Forward]
    page: list[PageEntry]

    @property
    def turns(self) -> list[WheelTurn]:
        return [
            each.event for each in self.forwards if isinstance(each.event, WheelTurn)
        ]

    @property
    def wheels(self) -> list[PageWheel]:
        return [each for each in self.page if isinstance(each, PageWheel)]

    @property
    def clicks(self) -> list[PageClick]:
        return [each for each in self.page if isinstance(each, PageClick)]

    @property
    def final_scroll_y(self) -> float:
        return [each for each in self.page if isinstance(each, PageScroll)][-1].scroll.y

    @property
    def scrolled_after_ms(self) -> float:
        final = self.final_scroll_y
        reached = next(
            each.at_ms
            for each in self.page
            if isinstance(each, PageScroll) and each.scroll.y == final
        )
        return reached - self.last_sent_ms

    @property
    def wheel_forward_ms(self) -> list[float]:
        return [
            each.took_ms for each in self.forwards if isinstance(each.event, WheelTurn)
        ]

    def summary(self) -> str:
        took = self.wheel_forward_ms
        return (
            f"sent {self.sent} wheels; forwarded {len(self.turns)} turns, "
            f"p50 {statistics.median(took):.1f} ms, max {max(took):.1f} ms; "
            f"page got {len(self.wheels)} wheels, "
            f"{sum(each.delta.y for each in self.wheels):g} px, "
            f"scrolled {self.final_scroll_y:g} px "
            f"{self.scrolled_after_ms:.0f} ms after the last send; "
            f"click at scrollY {[each.scroll_y for each in self.clicks]} "
            f"{[round(each.at_ms - self.last_sent_ms) for each in self.clicks]} ms "
            "after the last send"
        )


@engine_neutral
class HandoffWheelTests(HandoffLiveHarness, unittest.TestCase):
    @contextmanager
    def scrolled_handoff(
        self, forwards: list[Forward]
    ) -> Iterator[tuple[socket.socket, str]]:
        broker = self.counted_broker()
        forward = broker._driver.forward_input

        async def timed(tab_id: str, event: ForwardedInput) -> None:
            began = time.time() * 1000
            try:
                await forward(tab_id, event)
            finally:
                forwards.append(Forward(event, began, time.time() * 1000 - began))

        with (
            mock.patch.object(broker._driver, "forward_input", timed),
            RunningBroker(broker, start_browser=False),
        ):
            session, _tab_id = self.opened("scrolled.html", SCROLLED, READY_PREFIX)
            yield self.begin_handoff(session)

    def page_since(self, start: int) -> list[PageEntry]:
        return page_entries(self.pages.input_events())[start:]

    def cancel(self, connection: socket.socket, viewer: ScriptedViewer) -> None:
        viewer.send({"type": "cancel"})
        viewer.receive_message("ended")
        self.assertEqual("cancelled", result_of(receive_message(connection))["outcome"])

    def flick_then_click(self) -> Flick:
        forwards: list[Forward] = []
        with self.scrolled_handoff(forwards) as (connection, url):
            return self.flicked(forwards, connection, url)

    def flicked(
        self, forwards: list[Forward], connection: socket.socket, url: str
    ) -> Flick:
        viewer = self.viewer(url)
        viewer.receive_message("handoff")
        viewer.receive_frame()
        point = {"x": WHEEL_POINT.x, "y": WHEEL_POINT.y}
        viewer.send({"type": "move", **point})
        wait_until(lambda: bool(forwards), EVENT_TIMEOUT)
        time.sleep(SETTLE_SECONDS)
        start = len(page_entries(self.pages.input_events()))
        ran = len(forwards)
        deltas = flick_deltas()
        began = time.monotonic()
        last_sent_ms = 0.0
        for index, dy in enumerate(deltas):
            while (left := began + index / FLICK_HZ - time.monotonic()) > 0:
                time.sleep(min(0.001, left))
            viewer.send({"type": "wheel", **point, "dx": 0, "dy": dy})
            last_sent_ms = time.time() * 1000
        for kind in ("down", "up"):
            viewer.send({"type": kind, **point, "button": "left", "clicks": 1})
        wait_until(
            lambda: any(isinstance(each, PageClick) for each in self.page_since(start)),
            EVENT_TIMEOUT,
        )
        time.sleep(SETTLE_SECONDS)
        flick = Flick(len(deltas), last_sent_ms, forwards[ran:], self.page_since(start))
        self.cancel(connection, viewer)
        return flick

    def test_a_trackpad_flick_scrolls_promptly_and_a_click_after_it_lands_after(
        self,
    ) -> None:
        flick = self.flick_then_click()
        summary = flick.summary()
        self.assertEqual(
            FLICK_PIXELS, sum(turn.delta.y for turn in flick.turns), summary
        )
        self.assertEqual({WHEEL_POINT}, {turn.point for turn in flick.turns}, summary)
        presses = [
            index
            for index, each in enumerate(flick.forwards)
            if isinstance(each.event, PointerPress)
        ]
        self.assertEqual(2, len(presses), summary)
        self.assertTrue(
            all(
                isinstance(each.event, WheelTurn)
                for each in flick.forwards[: presses[0]]
            ),
            summary,
        )
        self.assertTrue(
            all(each.trusted and each.mode == 0 for each in flick.wheels), summary
        )
        self.assertEqual(
            FLICK_PIXELS, sum(each.delta.y for each in flick.wheels), summary
        )
        self.assertEqual(FLICK_PIXELS, flick.final_scroll_y, summary)
        self.assertLess(flick.scrolled_after_ms, PROMPT_SECONDS * 1000, summary)
        [click] = flick.clicks
        self.assertTrue(click.trusted, summary)
        self.assertLess(
            click.at_ms - flick.last_sent_ms, PROMPT_SECONDS * 1000, summary
        )
        last_wheel = max(
            index
            for index, each in enumerate(flick.page)
            if isinstance(each, PageWheel)
        )
        self.assertLess(last_wheel, flick.page.index(click), summary)

    def test_wheel_ticks_from_the_viewer_page_scroll_the_tab_by_their_total(
        self,
    ) -> None:
        forwards: list[Forward] = []
        with self.scrolled_handoff(forwards) as (connection, url):
            page, turns = self.ticked(forwards, connection, url)
        total = VIEWER_TICKS * VIEWER_TICK_PIXELS
        self.assertEqual(total, sum(turn.delta.y for turn in turns), turns)
        self.assertEqual(0, sum(turn.delta.x for turn in turns), turns)
        wheels = [each for each in page if isinstance(each, PageWheel)]
        self.assertEqual(total, sum(each.delta.y for each in wheels), page)
        self.assertTrue(all(each.trusted for each in wheels), page)
        scrolls = [each for each in page if isinstance(each, PageScroll)]
        self.assertEqual(total, scrolls[-1].scroll.y, page)

    def ticked(
        self, forwards: list[Forward], connection: socket.socket, url: str
    ) -> tuple[list[PageEntry], list[WheelTurn]]:
        with self.viewer_browser(url) as viewer:
            wait_until(lambda: bool(self.frames), EVENT_TIMEOUT)
            time.sleep(SETTLE_SECONDS)
            start = len(page_entries(self.pages.input_events()))
            ran = len(forwards)
            for _ in range(VIEWER_TICKS):
                viewer.run(
                    viewer.driver.forward_input(
                        viewer.tab_id,
                        WheelTurn(WHEEL_POINT, DriverPoint(0, VIEWER_TICK_PIXELS)),
                    )
                )
                time.sleep(VIEWER_TICK_SECONDS)
            total = VIEWER_TICKS * VIEWER_TICK_PIXELS
            wait_until(
                lambda: any(
                    isinstance(each, PageScroll) and each.scroll.y >= total
                    for each in self.page_since(start)
                ),
                EVENT_TIMEOUT,
            )
            time.sleep(SETTLE_SECONDS)
            page = self.page_since(start)
            turns = [
                each.event
                for each in forwards[ran:]
                if isinstance(each.event, WheelTurn)
            ]
        wait_until(lambda: not self.viewing())
        self.cancel(connection, self.viewer(url))
        return page, turns
