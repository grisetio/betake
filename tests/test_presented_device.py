from __future__ import annotations

import itertools
import unittest
from typing import Any

from tests.machine_identity_fixtures import SYNTHETIC_CAPTURE
from tests.presented_device import (
    batching_problems,
    display_problems,
    frame_problems,
    idle_intervals,
    locale_problems,
    offset_problems,
    press_problems,
    window_problems,
)


def display_intervals(
    count: int = 1000,
    period: float = 10.0,
    offset_ms: float = -0.7,
    every: int = 8,
    skipped: frozenset[int] = frozenset(),
) -> list[float]:
    times = [
        frame * period + (offset_ms if frame % every == 0 else 0.0)
        for frame in range(count + 1)
        if frame not in skipped
    ]
    return [later - earlier for earlier, later in itertools.pairwise(times)]


def move(frame: int, coalesced: int = 1, phase: str = "moves") -> dict[str, Any]:
    return {
        "type": "pointermove",
        "frame": frame,
        "phase": phase,
        "offsetX": 0,
        "offsetY": 110,
        "buttons": 0,
        "pressure": 0,
        "coalesced": coalesced,
    }


def report(**changes: Any) -> dict[str, Any]:
    return {
        "frames": [],
        "events": [move(1)],
        "screen": {
            "width": 1440,
            "height": 900,
            "availLeft": 0,
            "availTop": 25,
            "availWidth": 1440,
            "availHeight": 824,
            "colorDepth": 30,
            "pixelDepth": 30,
        },
        "window": {
            "screenX": 0,
            "screenY": 25,
            "outerWidth": 1440,
            "outerHeight": 824,
            "innerWidth": 1440,
            "innerHeight": 739,
            "mozInnerScreenX": 0,
            "mozInnerScreenY": 110,
            "devicePixelRatio": 2,
        },
        "media": {
            "(dynamic-range: high)": False,
            "(video-dynamic-range: high)": True,
            "(resolution: 2dppx)": True,
            "(color: 10)": True,
        },
        "timeZone": "Pacific/Chatham",
        "languages": ["en-NZ", "mi"],
        **changes,
    }


class PresentedDeviceCheckTests(unittest.TestCase):
    def test_frames_on_the_grid_with_some_early_like_the_display_pass(self) -> None:
        self.assertEqual([], frame_problems(display_intervals(), 100))

    def test_a_missed_frame_keeps_the_grid(self) -> None:
        self.assertEqual(
            [], frame_problems(display_intervals(skipped=frozenset({501})), 100)
        )

    def test_a_strict_clock_fails_for_lacking_early_frames(self) -> None:
        self.assertIn(
            "0.0% of frames come over 0.4 ms early",
            frame_problems([10.0] * 1000, 100),
        )

    def test_late_frames_fail(self) -> None:
        problems = frame_problems(display_intervals(offset_ms=0.7), 100)

        self.assertIn("12.6% of frames come late or over 1.2 ms early", problems)

    def test_frames_that_drift_off_the_grid_fail(self) -> None:
        problems = frame_problems(display_intervals(period=10.002), 100)

        self.assertIn("frames drift +1.60 ms off the 10.00 ms grid", problems)

    def test_slow_or_too_few_frames_fail(self) -> None:
        self.assertIn(
            "idle rAF median 16.70 ms, not 10.00 ms",
            frame_problems([16.7] * 1000, 100),
        )
        self.assertEqual(
            ["100 idle rAF intervals"], frame_problems(display_intervals(100), 100)
        )

    def test_idle_intervals_stop_before_the_input(self) -> None:
        sample = report(frames=[0.0, 10.0, 20.0, 30.0])

        self.assertEqual([10.0, 10.0], idle_intervals(sample, 20.0))

    def test_two_moves_in_a_frame_or_lost_moves_fail(self) -> None:
        self.assertEqual([], batching_problems(report(events=[move(1, 2)]), 2))
        self.assertNotEqual([], batching_problems(report(events=[move(1), move(1)]), 2))
        self.assertNotEqual([], batching_problems(report(events=[move(1)]), 2))

    def test_offsets_must_match_the_inner_screen_and_the_window(self) -> None:
        self.assertEqual([], offset_problems(report()))
        shifted = {**move(1), "offsetX": 4}
        self.assertNotEqual([], offset_problems(report(events=[shifted])))
        moved = {**report()["window"], "screenX": 240}
        self.assertNotEqual([], offset_problems(report(window=moved)))

    def test_a_window_past_the_available_screen_fails(self) -> None:
        self.assertEqual([], window_problems(report()))
        tall = {**report()["window"], "outerHeight": 900}
        self.assertNotEqual([], window_problems(report(window=tall)))

    def test_presses_need_the_buttons_and_pressure_of_a_mouse(self) -> None:
        held = {**move(2, phase="presses"), "buttons": 1, "pressure": 0.5}
        down = {**held, "type": "pointerdown"}
        up = {**move(3, phase="presses"), "type": "pointerup"}

        self.assertEqual([], press_problems(report(events=[down, held, up])))
        light = {**held, "pressure": 0}
        self.assertNotEqual([], press_problems(report(events=[down, light, up])))

    def test_the_display_and_locale_must_match_the_capture(self) -> None:
        self.assertEqual([], display_problems(report(), SYNTHETIC_CAPTURE))
        self.assertEqual([], locale_problems(report(), SYNTHETIC_CAPTURE))
        flat = {**report()["screen"], "colorDepth": 24}
        self.assertNotEqual(
            [], display_problems(report(screen=flat), SYNTHETIC_CAPTURE)
        )
        self.assertNotEqual(
            [], locale_problems(report(timeZone="Europe/Paris"), SYNTHETIC_CAPTURE)
        )


if __name__ == "__main__":
    unittest.main()
