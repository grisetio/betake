from __future__ import annotations

import itertools
import math
import random
import statistics
import unittest

from benchmark.input.layout import Digraph, digraph
from benchmark.input.motor import (
    MJ_FAST,
    MJ_HUMAN,
    MJ_ULTRA,
    Box,
    fitted_key_plan,
    fitted_pointer_plan,
    human_fit,
    key_plan,
    lognormal_progress,
    minimum_jerk,
    new_persona,
    new_session,
    pointer_plan,
    sweep_speed,
    with_clock,
)


class SpeedTests(unittest.TestCase):
    def test_sweep_ends_match_the_named_extremes(self) -> None:
        slow, fast = sweep_speed(0.0), sweep_speed(1.0)

        self.assertAlmostEqual(slow.movement_scale, MJ_HUMAN.movement_scale)
        self.assertAlmostEqual(fast.movement_scale, MJ_ULTRA.movement_scale)
        self.assertAlmostEqual(fast.key_interval_ms, MJ_ULTRA.key_interval_ms)
        self.assertEqual(slow.clock_ms, fast.clock_ms)

    def test_sweep_is_monotonic(self) -> None:
        scales = [sweep_speed(f / 10).movement_scale for f in range(11)]

        self.assertEqual(scales, sorted(scales, reverse=True))

    def test_sweep_rejects_fractions_outside_the_unit_interval(self) -> None:
        with self.assertRaises(ValueError):
            sweep_speed(1.5)

    def test_clock_variant_is_named_for_its_clock(self) -> None:
        self.assertEqual(with_clock(MJ_FAST, 16.0).name, "mj-fast@16ms")


class PointerPlanTests(unittest.TestCase):
    box = Box(600, 400, 40, 30)

    def plans(self, count: int, start: tuple[float, float] = (100, 100)):
        rng = random.Random(4)
        session = new_session(rng)
        return [
            pointer_plan(start, self.box, MJ_FAST, session, rng) for _ in range(count)
        ]

    def test_minimum_jerk_runs_from_zero_to_one(self) -> None:
        self.assertEqual(minimum_jerk(0.0), 0.0)
        self.assertEqual(minimum_jerk(1.0), 1.0)
        self.assertAlmostEqual(minimum_jerk(0.5), 0.5)

    def test_every_plan_lands_inside_its_target(self) -> None:
        for plan in self.plans(200):
            last = plan.samples[-1]
            self.assertTrue(self.box.x <= last.x <= self.box.x + self.box.width)
            self.assertTrue(self.box.y <= last.y <= self.box.y + self.box.height)

    def test_samples_follow_the_clock(self) -> None:
        plan = self.plans(1)[0]
        gaps = [b.at_ms - a.at_ms for a, b in zip(plan.samples, plan.samples[1:])]

        self.assertTrue(all(gap > 0 for gap in gaps))
        self.assertAlmostEqual(statistics.median(gaps), MJ_FAST.clock_ms, delta=1.0)

    def test_aim_scatters_around_the_centre(self) -> None:
        offsets = [
            plan.samples[-1].x - (self.box.x + self.box.width / 2)
            for plan in self.plans(300)
        ]

        self.assertAlmostEqual(statistics.fmean(offsets), 0.0, delta=1.5)
        self.assertGreater(statistics.pstdev(offsets), self.box.width / 10)

    def test_longer_moves_take_longer(self) -> None:
        near = statistics.median(
            p.movement_ms for p in self.plans(100, start=(560, 410))
        )
        far = statistics.median(p.movement_ms for p in self.plans(100, start=(0, 0)))

        self.assertGreater(far, near)

    def test_point_count_grows_with_distance(self) -> None:
        near = statistics.median(
            len(p.samples) for p in self.plans(100, start=(560, 410))
        )
        far = statistics.median(len(p.samples) for p in self.plans(100, start=(0, 0)))

        self.assertGreater(far, near)

    def test_some_long_moves_correct_after_a_miss(self) -> None:
        overshoots = 0
        for plan in self.plans(200, start=(0, 0)):
            distances = [math.hypot(s.x, s.y) for s in plan.samples]
            overshoots += max(distances) > distances[-1] + 1
        self.assertGreater(overshoots, 10)


class KeyPlanTests(unittest.TestCase):
    def test_every_key_goes_down_and_up_once_in_order(self) -> None:
        text = "Hello, all well? OK."
        events = key_plan(text, MJ_FAST, random.Random(2))
        held: set[str] = set()

        for event in events:
            if event.down:
                self.assertNotIn(event.key, held)
                held.add(event.key)
            else:
                self.assertIn(event.key, held)
                held.discard(event.key)
        self.assertEqual(held, set())
        self.assertEqual([e.at_ms for e in events], sorted(e.at_ms for e in events))
        positions = sorted({e.position for e in events if e.key != "Shift"})
        self.assertEqual(positions, list(range(len(text))))

    def test_shift_precedes_capitals(self) -> None:
        events = key_plan("aB", MJ_FAST, random.Random(1))
        order = [(e.key, e.down) for e in events]

        self.assertLess(order.index(("Shift", True)), order.index(("B", True)))
        self.assertLess(order.index(("B", False)), order.index(("Shift", False)))

    def test_typing_pace_follows_the_speed(self) -> None:
        text = "the quick brown fox jumps over the lazy dog"

        def span(speed) -> float:
            return statistics.median(
                key_plan(text, speed, random.Random(seed))[-1].at_ms
                for seed in range(20)
            )

        self.assertGreater(span(MJ_HUMAN), span(MJ_FAST))


class LayoutTests(unittest.TestCase):
    def test_digraph_classes(self) -> None:
        self.assertIs(digraph("t", "h"), Digraph.ALTERNATE)
        self.assertIs(digraph("e", "d"), Digraph.SAME_FINGER)
        self.assertIs(digraph("a", "s"), Digraph.SAME_HAND)
        self.assertIs(digraph("a", " "), Digraph.SPACE)
        self.assertIs(digraph("E", "d"), Digraph.SAME_FINGER)


class HumanFitTests(unittest.TestCase):
    def test_lognormal_progress_runs_from_zero_to_one_and_peaks_early(self) -> None:
        values = [lognormal_progress(i / 100, 0.3) for i in range(101)]
        steps = [b - a for a, b in itertools.pairwise(values)]

        self.assertEqual(values[0], 0.0)
        self.assertAlmostEqual(values[-1], 1.0)
        self.assertEqual(values, sorted(values))
        self.assertLess(steps.index(max(steps)), 50)

    def test_fitted_pointer_lands_inside_on_whole_pixels(self) -> None:
        rng = random.Random(4)
        fit = human_fit(1.0)
        persona = new_persona(fit, rng)
        box = Box(600, 400, 40, 30)
        for _ in range(50):
            plan = fitted_pointer_plan((10.0, 10.0), box, fit, persona, rng)
            end = plan.samples[-1]

            self.assertTrue(box.x <= end.x <= box.x + box.width)
            self.assertTrue(box.y <= end.y <= box.y + box.height)
            self.assertTrue(
                all(s.x == round(s.x) and s.y == round(s.y) for s in plan.samples)
            )
            moves = list(zip(plan.samples, plan.samples[1:]))
            self.assertTrue(all((a.x, a.y) != (b.x, b.y) for a, b in moves[:-1]))
            self.assertEqual(
                [s.at_ms for s in plan.samples], sorted(s.at_ms for s in plan.samples)
            )

    def test_scale_shortens_fitted_movements_and_typing(self) -> None:
        def durations(scale: float) -> tuple[float, float]:
            rng = random.Random(8)
            fit = human_fit(scale)
            moves, typing = [], []
            for _ in range(30):
                persona = new_persona(fit, rng)
                plan = fitted_pointer_plan(
                    (0.0, 0.0), Box(800, 300, 30, 30), fit, persona, rng
                )
                moves.append(plan.samples[-1].at_ms)
                typing.append(
                    fitted_key_plan("the lazy dog", fit, persona, rng)[-1].at_ms
                )
            return statistics.median(moves), statistics.median(typing)

        slow, fast = durations(1.0), durations(0.5)

        self.assertLess(fast[0], slow[0] * 0.7)
        self.assertLess(fast[1], slow[1] * 0.7)

    def test_fitted_keys_pair_every_press_and_lead_capitals_with_shift(self) -> None:
        rng = random.Random(2)
        fit = human_fit(1.0)
        events = fitted_key_plan("Pack my box.", fit, new_persona(fit, rng), rng)
        open_keys: dict[str, float] = {}
        for event in events:
            if event.down:
                self.assertNotIn(event.key, open_keys)
                open_keys[event.key] = event.at_ms
            else:
                self.assertGreater(event.at_ms, open_keys.pop(event.key))

        self.assertEqual(open_keys, {})
        self.assertEqual(events[0].key, "Shift")
