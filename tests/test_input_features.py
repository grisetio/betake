from __future__ import annotations

import math
import random
import unittest

from benchmark.input.features import (
    KEY_FEATURES,
    POINTER_FEATURES,
    grid,
    key_features,
    pointer_features,
    pointer_sequence,
    resample,
)
from benchmark.input.motor import minimum_jerk
from benchmark.input.traces import Hop, Keystroke, KeyWindow


def _hop(clock_ms: float, duration_ms: float = 480.0, overshoot: float = 0.0) -> Hop:
    times, xs, ys = [], [], []
    steps = int(duration_ms / clock_ms)
    for i in range(steps + 1):
        fraction = i / steps
        progress = minimum_jerk(fraction) * (
            1 + overshoot * math.sin(math.pi * fraction)
        )
        times.append(round(i * clock_ms))
        xs.append(100 + 400 * progress)
        ys.append(200 + 30 * math.sin(math.pi * fraction))
    return Hop(
        "test",
        "g",
        tuple(float(t) for t in times),
        tuple(xs),
        tuple(ys),
        times[-1] + 40.0,
        times[-1] + 130.0,
    )


class PointerFeatureTests(unittest.TestCase):
    def test_resamplening_removes_the_sampling_rate(self) -> None:
        slow = pointer_features(_hop(1000 / 60))
        fast = pointer_features(_hop(8.0))
        burst = pointer_features(_hop(2.0))
        for name in (
            "straightness",
            "peak_time_share",
            "submovements",
            "max_deviation",
            "movement_ms",
            "turning_mean",
        ):
            with self.subTest(name=name):
                self.assertAlmostEqual(
                    fast[name], slow[name], delta=0.05 * max(1.0, abs(slow[name]))
                )
                self.assertAlmostEqual(
                    burst[name], slow[name], delta=0.05 * max(1.0, abs(slow[name]))
                )

    def test_resamples_are_at_most_one_frame_apart(self) -> None:
        track = resample(_hop(2.0))
        gaps = [b - a for a, b in zip(track.times, track.times[1:])]

        self.assertTrue(all(gap <= 1000 / 60 + 1e-6 for gap in gaps))

    def test_overshoot_is_seen(self) -> None:
        self.assertEqual(pointer_features(_hop(8.0))["overshoot"], 0.0)
        self.assertGreater(
            pointer_features(_hop(8.0, overshoot=0.1))["overshoot"], 0.01
        )

    def test_every_named_feature_is_produced(self) -> None:
        self.assertEqual(
            set(POINTER_FEATURES) - set(pointer_features(_hop(8.0))), set()
        )
        self.assertLessEqual(len(pointer_sequence(_hop(2.0))), 48)

    def test_press_timing_is_measured_from_the_last_move(self) -> None:
        features = pointer_features(_hop(8.0))

        self.assertEqual(features["settle_ms"], 40.0)
        self.assertEqual(features["hold_ms"], 90.0)


def _window(jitter: float, seed: int) -> KeyWindow:
    rng = random.Random(seed)
    clock = 0.0
    strokes = []
    for char in "the quick brown fox jumps over th":
        hold = 80 + rng.uniform(-20, 20)
        strokes.append(Keystroke(char, clock + rng.uniform(0, jitter), clock + hold))
        clock += 150 + rng.uniform(-60, 60)
    return KeyWindow("test", "g", tuple(strokes))


class KeyFeatureTests(unittest.TestCase):
    def test_grid_snaps_to_one_step(self) -> None:
        snapped = grid(_window(0, 1).strokes, random.Random(3), 16.0)
        offsets = {round(stroke.down) % 16 for stroke in snapped}

        self.assertEqual(len(offsets), 1)

    def test_gridding_hides_timer_quantisation(self) -> None:
        window = _window(0, 1)
        quantised = KeyWindow(
            "test",
            "g",
            tuple(
                Keystroke(s.char, round(s.down / 8) * 8, round(s.up / 8) * 8)
                for s in window.strokes
            ),
        )
        plain = key_features(window, random.Random(5))
        snapped = key_features(quantised, random.Random(5))
        for name in ("hold_p50", "dd_p50", "dd_cv", "rollover_share"):
            with self.subTest(name=name):
                self.assertAlmostEqual(
                    plain[name], snapped[name], delta=0.1 * max(1.0, abs(plain[name]))
                )

    def test_every_named_feature_is_produced(self) -> None:
        self.assertEqual(set(KEY_FEATURES) - set(key_features(_window(0, 2))), set())
