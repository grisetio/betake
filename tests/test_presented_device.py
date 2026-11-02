from __future__ import annotations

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
            "width": 1680,
            "height": 1050,
            "availLeft": 0,
            "availTop": 25,
            "availWidth": 1680,
            "availHeight": 974,
            "colorDepth": 30,
            "pixelDepth": 30,
        },
        "window": {
            "screenX": 0,
            "screenY": 25,
            "outerWidth": 1680,
            "outerHeight": 974,
            "innerWidth": 1680,
            "innerHeight": 889,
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
    def test_frames_at_the_claimed_rate_pass_and_slow_frames_fail(self) -> None:
        self.assertEqual([], frame_problems([10.0] * 30, 100))
        self.assertNotEqual([], frame_problems([16.7] * 30, 100))
        self.assertNotEqual([], frame_problems([10.0] * 3, 100))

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
        tall = {**report()["window"], "outerHeight": 1050}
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
