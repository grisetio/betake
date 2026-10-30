from __future__ import annotations

import math
import random
import unittest
from dataclasses import asdict

from benchmark.input.experiment import Example
from benchmark.input.motor import Box, HumanFit, fitted_pointer_plan, new_persona
from benchmark.input.rescore import (
    HOP_ENGINE_FEATURES,
    Timeline,
    arm_from_dict,
    device_profile,
    distance_matched,
    hanley_mcneil_se,
    hop_engine_features,
    humans_to_settle,
    scaled,
    synthetic_windows,
    verdict,
)
from benchmark.input.traces import SHIFT, Hop, Keystroke, windows


def _row(kind: str, at: float, coalesced: int = 1, buttons: int = 0) -> list[object]:
    return [
        kind,
        at,
        10.5,
        20.0,
        buttons,
        coalesced,
        0.5 if kind == "pointerdown" else 0,
        1,
        1,
        "mouse",
        1,
        1,
        0,
        40,
        3,
        "targets",
        0,
        0,
    ]


def _record() -> dict[str, object]:
    pointer: list[list[object]] = []
    for step in range(10):
        at = 100 + step * 8
        pointer.append(_row("pointerrawupdate", at))
        pointer.append(_row("pointermove", at, coalesced=2 if step % 5 == 0 else 1))
    pointer.append(_row("pointerdown", 180, buttons=1))
    pointer.append(_row("pointerup", 255))
    return {
        "schema": 1,
        "pointer": pointer,
        "frames": [96 + index * 8 for index in range(25)],
        "keys": [["down", 300, 0, 0, "char", 0, 1], ["up", 388, 0, 0, "key", 0, 1]],
        "wheel": [[400, 0, 3.5, 0, 0, 10, 10, 1, "scroll", None]],
        "coalesced": [[1, [[100, 10, 20], [104, 11, 20]]]],
    }


class EngineFeatureTests(unittest.TestCase):
    def test_hop_engine_features_read_the_rows_inside_the_hop(self) -> None:
        record = _record()
        hop = Hop(
            "reference",
            "g",
            tuple(float(100 + step * 8) for step in range(10)),
            tuple(10.0 + step for step in range(10)),
            (20.0,) * 10,
            180.0,
            255.0,
        )

        found = hop_engine_features(Timeline.of(record), hop)

        self.assertEqual(set(found), set(HOP_ENGINE_FEATURES))
        self.assertAlmostEqual(found["coalesced_share"], 0.2)
        self.assertAlmostEqual(found["raw_per_move"], 1.0)
        self.assertAlmostEqual(found["frame_ms"], 8.0)
        self.assertAlmostEqual(found["move_phase_ms"], 4.0)

    def test_device_profile_reports_press_values_and_timestamp_grain(self) -> None:
        profile = device_profile([_record()])

        self.assertEqual(profile["press_buttons_pressure"], [[1, 0.5, 1]])
        self.assertEqual(profile["release_buttons_pressure"], [[0, 0.0, 1]])
        self.assertEqual(profile["rawupdate_per_move"], 1.0)
        self.assertEqual(profile["coalesced_gt1_share"], 0.2)
        grain = profile["fractional_timestamp_share"]
        assert isinstance(grain, dict)
        self.assertEqual(grain["keys"], 0.0)
        self.assertEqual(grain["wheel"], 1.0)
        self.assertEqual(profile["screen_offsets_per_record"], [1])


class MatchingTests(unittest.TestCase):
    def test_distance_matching_caps_agents_per_human_and_stays_in_range(self) -> None:
        rng = random.Random(1)
        agents = [Example(1, f"a{i % 3}", {}, []) for i in range(400)]
        distances = [math.exp(rng.uniform(3, 8)) for _ in agents]
        humans = [math.exp(rng.uniform(5, 6)) for _ in range(20)]

        chosen = distance_matched(agents, distances, humans, rng, per_human=3)

        self.assertLessEqual(len(chosen), 60)
        self.assertGreater(len(chosen), 30)
        by_identity = {id(e): d for e, d in zip(agents, distances)}
        for example in chosen:
            self.assertTrue(4.9 <= math.log(by_identity[id(example)]) <= 6.1)


class PowerTests(unittest.TestCase):
    def test_hanley_mcneil_matches_the_null_closed_form(self) -> None:
        positives, negatives = 30, 200
        expected = math.sqrt((positives + negatives + 1) / (12 * positives * negatives))

        self.assertAlmostEqual(
            hanley_mcneil_se(0.5, positives, negatives), expected, places=6
        )

    def test_larger_effects_need_fewer_humans(self) -> None:
        small = humans_to_settle(0.65, (0.5, 0.8), 20, 120, 0.5)
        large = humans_to_settle(0.95, (0.9, 1.0), 20, 120, 0.5)

        assert small is not None and large is not None
        self.assertLess(large, small)
        self.assertIsNone(humans_to_settle(0.5, (0.3, 0.7), 20, 120, 0.5))

    def test_perfect_separation_needs_few_humans(self) -> None:
        needed = humans_to_settle(1.0, (0.998, 1.0), 23, 138, 0.5)

        assert needed is not None
        self.assertLess(needed, 5)

    def test_verdict_is_settled_only_when_the_interval_clears_the_threshold(
        self,
    ) -> None:
        result = {"linear": {"auc": 0.9, "ci_low": 0.85, "ci_high": 0.95}}
        unsettled = {"linear": {"auc": 0.7, "ci_low": 0.5, "ci_high": 0.85}}

        separated = verdict(result, 0.77, 23, 138, 0.01)
        overlapping = verdict(unsettled, 0.77, 23, 138, 0.2)

        self.assertTrue(separated.settled)
        self.assertFalse(separated.within_split_half)
        self.assertTrue(separated.detected)
        self.assertTrue(overlapping.within_split_half)
        self.assertFalse(overlapping.settled)
        self.assertFalse(overlapping.detected)


class FitTests(unittest.TestCase):
    def test_composite_scaling_scales_every_part(self) -> None:
        fit = HumanFit("fit", 1.0)

        fast = scaled(fit, "click", 0.5)

        self.assertAlmostEqual(fast.ms_per_bit, fit.ms_per_bit / 2)
        self.assertAlmostEqual(fast.settle_ms, fit.settle_ms / 2)
        self.assertAlmostEqual(fast.hold_ms, fit.hold_ms / 2)
        self.assertEqual(fast.key_hold_ms, fit.key_hold_ms)

    def test_arm_round_trips_through_json_shapes(self) -> None:
        fit = HumanFit("fit", 1.0, correction_dwell_ms=(10.0, 20.0))
        raw = {
            key: list(value) if isinstance(value, tuple) else value
            for key, value in asdict(fit).items()
        }

        self.assertEqual(arm_from_dict(raw), fit)

    def test_dwell_leaves_a_gap_before_the_correction(self) -> None:
        fit = HumanFit(
            "fit",
            1.0,
            dwell_probability=1.0,
            correction_dwell_ms=(200.0, 200.0),
            correction_probability=1.0,
        )
        rng = random.Random(3)
        plan = fitted_pointer_plan(
            (0.0, 0.0), Box(400, 300, 40, 40), fit, new_persona(fit, rng), rng
        )
        gaps = [b.at_ms - a.at_ms for a, b in zip(plan.samples, plan.samples[1:])]

        self.assertGreaterEqual(max(gaps), 200.0)

    def test_synthetic_windows_carry_phrase_characters(self) -> None:
        phrase = "The quick brown fox jumps over"
        found = list(synthetic_windows([phrase], HumanFit("fit", 1.0), 2, 1, 5))

        self.assertTrue(found)
        for window, group in found:
            self.assertTrue(group.startswith("agent:run"))
            letters = [s.char for s in window.strokes if s.char != SHIFT]
            self.assertTrue(set(letters) <= set(phrase))
            self.assertLessEqual(len(window.strokes), 10)


class WindowTests(unittest.TestCase):
    def test_short_windows_follow_size_and_minimum(self) -> None:
        strokes = [Keystroke("a", i * 100, i * 100 + 50) for i in range(25)]

        found = list(windows("s", "g", strokes, size=10, minimum=5))

        self.assertEqual([len(w.strokes) for w in found], [10, 10, 5])


if __name__ == "__main__":
    unittest.main()
