from __future__ import annotations

import unittest
from typing import Final

from live_web.firefox_driver import FirefoxDriver
from live_web.firefox_handoff import (
    COMPOSITOR_SOURCE,
    FRAME_CAPTURE_GATE,
    stream_source,
)
from live_web.private_browsing import PrivateBrowsing
from tests.broker_test_support import RunningBroker, receive_message, result_of
from tests.firefox_build_support import read_displays_asleep
from tests.firefox_live_support import FIREFOX_ENGINES
from tests.handoff_live_support import (
    ANIMATING,
    DENSE,
    GAP_TIMER_MS,
    LONG_GAP_MS,
    READY_PREFIX,
    SEEN_PREFIX,
    HandoffLiveHarness,
    Tick,
    frame_rate,
    jpeg_files,
    long_gaps_per_minute,
    tick_of,
)
from tests.handoff_viewer_support import StreamedFrame
from tests.live_engines import engine_specific

CAMOUFOX_HANDOFF_TESTS: Final = "tests.test_camoufox_handoff.CamoufoxHandoffTests"
DISPLAY_ASLEEP: Final = (
    "the host display is asleep; E6 (#267) saw the frame rate move with "
    "streaming only then, so it is compared only while the display is awake"
)
STREAM_SECONDS: Final = 5.0
SETTLE_SECONDS: Final = 1.0
STREAMED_FRAMES_AT_LEAST: Final = 10
LONG_TASK: Final = f"{SEEN_PREFIX}long-task"
FRAME_RATE_TOLERANCE: Final = 0.05
DENSE_IDLE_SECONDS: Final = 10.0
DENSE_STREAM_SECONDS: Final = 20.0
DENSE_FRAMES_AT_LEAST: Final = 2
AGREED_SNAPSHOT_SPACING: Final = 10
ADDED_LONG_GAPS_PER_MINUTE: Final = 60_000 / (
    AGREED_SNAPSHOT_SPACING * (LONG_GAP_MS - GAP_TIMER_MS)
)


def signals(events: list[str], *, besides: str | None = None) -> list[str]:
    return [
        event for event in events if event.startswith(SEEN_PREFIX) and event != besides
    ]


def ticks_of(events: list[str]) -> list[Tick]:
    return [tick for event in events if (tick := tick_of(event)) is not None]


@engine_specific(*FIREFOX_ENGINES, covered_by=CAMOUFOX_HANDOFF_TESTS)
class FirefoxHandoffStreamTests(HandoffLiveHarness, unittest.TestCase):
    def streamed_after_idle(
        self,
    ) -> tuple[str, list[str], list[str], list[str], list[StreamedFrame]]:
        with RunningBroker(self.counted_broker(), start_browser=False):
            session, _ = self.opened("animating.html", ANIMATING, READY_PREFIX)
            ready = next(
                event.removeprefix(READY_PREFIX)
                for event in self.pages.input_events()
                if event.startswith(READY_PREFIX)
            )
            idle = self.idle_for(STREAM_SECONDS)
            connection, url = self.begin_handoff(session)
            viewer = self.viewer(url)
            viewer.receive_message("handoff")
            streamed, frames = self.watch_stream(viewer, STREAM_SECONDS)
            self.end_stream(viewer)
            after = self.idle_for(SETTLE_SECONDS)
            viewer = self.viewer(url)
            viewer.send({"type": "cancel"})
            viewer.receive_message("ended")
            self.assertEqual(
                "cancelled", result_of(receive_message(connection))["outcome"]
            )
        return ready, idle, streamed, after, frames

    def test_streaming_shows_the_page_nothing_it_would_not_see_idle(self) -> None:
        ready, idle, streamed, after, frames = self.streamed_after_idle()
        streamed = streamed + after

        for window, events in (("idle", idle), ("streaming", streamed)):
            with self.subTest(window=window):
                self.assertEqual([], signals(events, besides=LONG_TASK))
                ticks = ticks_of(events)
                self.assertTrue(ticks, events)
                self.assertEqual({ready}, {tick.state for tick in ticks})
        if not signals(idle):
            self.assertEqual([], signals(streamed))
        self.assertGreaterEqual(len(frames), STREAMED_FRAMES_AT_LEAST)
        self.assertEqual(
            {(frames[0].width, frames[0].height)},
            {(frame.width, frame.height) for frame in frames},
        )
        self.assertEqual([], jpeg_files(self.root))

    def test_the_page_draws_as_often_while_streamed(self) -> None:
        if read_displays_asleep():
            self.skipTest(DISPLAY_ASLEEP)
        _, idle, streamed, _, _ = self.streamed_after_idle()
        if read_displays_asleep():
            self.skipTest(DISPLAY_ASLEEP)

        idle_rate = frame_rate(ticks_of(idle))
        streamed_rate = frame_rate(ticks_of(streamed))
        self.assertLessEqual(
            abs(streamed_rate - idle_rate),
            idle_rate * FRAME_RATE_TOLERANCE,
            (idle_rate, streamed_rate),
        )

    def test_a_dense_page_sees_few_long_gaps_while_streamed(self) -> None:
        with RunningBroker(self.counted_broker(), start_browser=False):
            session, _ = self.opened("dense.html", DENSE, READY_PREFIX)
            idle = self.idle_for(DENSE_IDLE_SECONDS)
            connection, url = self.begin_handoff(session)
            viewer = self.viewer(url)
            viewer.receive_message("handoff")
            streamed, frames = self.watch_stream(viewer, DENSE_STREAM_SECONDS)
            viewer.send({"type": "cancel"})
            viewer.receive_message("ended")
            self.assertEqual(
                "cancelled", result_of(receive_message(connection))["outcome"]
            )

        self.assertGreaterEqual(len(frames), DENSE_FRAMES_AT_LEAST)
        idle_rate = long_gaps_per_minute(idle)
        streamed_rate = long_gaps_per_minute(streamed)
        self.assertLessEqual(
            streamed_rate,
            idle_rate + ADDED_LONG_GAPS_PER_MINUTE,
            (idle_rate, streamed_rate),
        )

    def test_the_stream_takes_composited_frames_when_the_build_carries_them(
        self,
    ) -> None:
        with RunningBroker(self.counted_broker(), start_browser=False):
            session, tab_id = self.opened("animating.html", ANIMATING, READY_PREFIX)
            browsing = self.running._driver
            driver = (
                browsing._driver(tab_id)
                if isinstance(browsing, PrivateBrowsing)
                else browsing
            )
            if not isinstance(driver, FirefoxDriver) or driver._running is None:
                self.fail(f"no running Firefox driver: {driver!r}")
            patches = driver._running.patches
            expected = driver._stream_source()
            connection, url = self.begin_handoff(session)
            viewer = self.viewer(url)
            viewer.receive_message("handoff")
            viewer.receive_frame()
            running = dict(driver._streams.sources)
            viewer.send({"type": "cancel"})
            viewer.receive_message("ended")
            self.assertEqual(
                "cancelled", result_of(receive_message(connection))["outcome"]
            )

        self.assertEqual({tab_id: expected}, running)
        carried = stream_source(patches, {FRAME_CAPTURE_GATE: "1"})
        if carried == COMPOSITOR_SOURCE:
            self.assertEqual(COMPOSITOR_SOURCE, expected)
