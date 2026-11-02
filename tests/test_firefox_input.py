from __future__ import annotations

import itertools
import math
import random
import unittest

from live_web.challenge_input import PRESS_DELAY_SECONDS, TARGET_MARGIN, Point
from live_web.driver import DriverPoint
from live_web.firefox_input import (
    GLIDE_LIMITS_SECONDS,
    NAMED_KEYS,
    POINTER_SPACING_MS,
    PRINTABLE_KEYS,
    SCROLL_STEP_VIEW_SHARE,
    WHEEL_LEAD_SECONDS,
    Box,
    FirefoxInputOperations,
    InputState,
    Plan,
    View,
    aim_inside,
    approach_from,
    chord_named,
    glide_path,
    glide_seconds,
    key_named,
    minimum_jerk,
)
from live_web.protocol import ProtocolError

GECKO_WHEEL_TRANSACTION_MOVE_DELAY_SECONDS = 0.1
SEEDS = range(40)


class Planner(FirefoxInputOperations):
    def __init__(self, seed: int) -> None:
        self._input = InputState(random.Random(seed))


def number(step: dict[str, object], key: str) -> float:
    value = step[key]
    assert isinstance(value, (int, float))
    return float(value)


class KeyTableTests(unittest.TestCase):
    def test_keys_carry_firefox_key_codes(self) -> None:
        self.assertEqual(NAMED_KEYS["Meta"].key_code, 224)
        self.assertEqual(PRINTABLE_KEYS["-"].key_code, 173)
        self.assertEqual(PRINTABLE_KEYS["="].key_code, 61)
        self.assertEqual(PRINTABLE_KEYS[";"].key_code, 59)

    def test_shifted_characters_share_the_physical_key(self) -> None:
        for plain, shifted in (("a", "A"), ("1", "!"), ("/", "?")):
            with self.subTest(plain=plain):
                self.assertEqual(
                    PRINTABLE_KEYS[plain].code, PRINTABLE_KEYS[shifted].code
                )
                self.assertFalse(PRINTABLE_KEYS[plain].shift)
                self.assertTrue(PRINTABLE_KEYS[shifted].shift)

    def test_aliases_name_mac_keys(self) -> None:
        self.assertEqual(key_named("Cmd"), NAMED_KEYS["Meta"])
        self.assertEqual(key_named("ControlOrMeta"), NAMED_KEYS["Meta"])
        self.assertEqual(key_named("Esc"), NAMED_KEYS["Escape"])
        self.assertEqual(key_named("Q"), PRINTABLE_KEYS["Q"])

    def test_chords_split_on_plus_and_keep_a_literal_plus(self) -> None:
        self.assertEqual(
            chord_named("Meta+a"), (NAMED_KEYS["Meta"], PRINTABLE_KEYS["a"])
        )
        self.assertEqual(
            chord_named("Shift++"), (NAMED_KEYS["Shift"], PRINTABLE_KEYS["+"])
        )
        self.assertEqual(chord_named("+"), (PRINTABLE_KEYS["+"],))

    def test_unknown_or_empty_keys_are_invalid_targets(self) -> None:
        for name in ("", "Hyper", "Meta++a", "a+"):
            with self.subTest(name=name), self.assertRaises(ProtocolError):
                chord_named(name)


class GeometryTests(unittest.TestCase):
    def test_box_rejects_a_detached_reply(self) -> None:
        for value in (None, [1, 2, 3], [1, 2, "3", 4]):
            with self.subTest(value=value), self.assertRaises(ProtocolError):
                Box.of(value)

    def test_box_contains_its_pixels_only(self) -> None:
        box = Box(10, 20, 30, 40)
        self.assertEqual(box.center, Point(25, 40))
        self.assertTrue(box.contains(Point(39, 59)))
        self.assertFalse(box.contains(Point(40, 59)))

    def test_view_places_client_points_on_screen(self) -> None:
        view = View.of(
            {
                "clientWidth": 800,
                "clientHeight": 600,
                "scrollX": 0,
                "scrollY": 120,
                "screenX": 0,
                "screenY": 85.5,
            }
        )
        self.assertEqual(view.on_screen(DriverPoint(10, 20)), Point(10, 105.5))
        self.assertEqual(view.box, Box(0, 85.5, 800, 600))

    def test_aim_stays_off_the_edges(self) -> None:
        box = Box(100, 100, 80, 40)
        for seed in SEEDS:
            point = aim_inside(box, random.Random(seed))
            self.assertGreaterEqual(point.x, box.x + box.width * TARGET_MARGIN)
            self.assertLessEqual(point.x, box.x + box.width * (1 - TARGET_MARGIN))
            self.assertGreaterEqual(point.y, box.y + box.height * TARGET_MARGIN)
            self.assertLessEqual(point.y, box.y + box.height * (1 - TARGET_MARGIN))

    def test_approach_starts_inside_the_view(self) -> None:
        view = Box(0, 80, 400, 300)
        for seed in SEEDS:
            start = approach_from(Point(5, 85), view, random.Random(seed))
            self.assertTrue(view.contains(start))


class GlideTests(unittest.TestCase):
    def test_minimum_jerk_runs_monotonically_from_zero_to_one(self) -> None:
        values = [minimum_jerk(index / 100) for index in range(101)]
        self.assertEqual((values[0], values[-1]), (0, 1))
        self.assertTrue(all(a <= b for a, b in itertools.pairwise(values)))

    def test_glide_time_stays_within_human_limits(self) -> None:
        low, high = GLIDE_LIMITS_SECONDS
        for distance in (1, 50, 400, 5000):
            for seed in SEEDS:
                seconds = glide_seconds(distance, 20, random.Random(seed))
                self.assertGreaterEqual(seconds, low)
                self.assertLessEqual(seconds, high)

    def test_glide_ends_on_target_at_the_pointer_spacing(self) -> None:
        start, end = Point(150, 150), Point(380, 230)
        for seed in SEEDS:
            plan = Plan(random.Random(seed))
            plan.glide(start, end)
            moves = plan.steps
            self.assertEqual(Point(number(moves[-1], "x"), number(moves[-1], "y")), end)
            gaps = {
                round(number(b, "at") - number(a, "at"), 3)
                for a, b in itertools.pairwise(moves)
            }
            self.assertEqual(gaps, {POINTER_SPACING_MS})
            jumps = [
                math.dist(
                    (number(a, "x"), number(a, "y")), (number(b, "x"), number(b, "y"))
                )
                for a, b in itertools.pairwise(moves)
            ]
            self.assertLess(
                max(jumps), math.hypot(end.x - start.x, end.y - start.y) / 4
            )

    def test_a_glide_in_place_is_one_move(self) -> None:
        self.assertEqual(
            glide_path(Point(5, 5), Point(5.2, 5), random.Random(0)), [Point(5.2, 5)]
        )


class PlanTests(unittest.TestCase):
    def test_press_holds_for_a_human_interval(self) -> None:
        for seed in SEEDS:
            plan = Plan(random.Random(seed))
            plan.press(Point(10, 10))
            down, up = plan.steps
            hold = (number(up, "at") - number(down, "at")) / 1000
            self.assertGreaterEqual(hold, PRESS_DELAY_SECONDS[0] - 1e-6)
            self.assertLessEqual(hold, PRESS_DELAY_SECONDS[1] + 1e-6)

    def test_typing_sends_one_key_per_character_with_shift_for_capitals(self) -> None:
        plan = Plan(random.Random(1))
        plan.type("aB é")
        self.assertEqual(
            [(step["kind"], step.get("key", step.get("text"))) for step in plan.steps],
            [
                ("keydown", "a"),
                ("keyup", "a"),
                ("keydown", "Shift"),
                ("keydown", "B"),
                ("keyup", "B"),
                ("keyup", "Shift"),
                ("keydown", " "),
                ("keyup", " "),
                ("compose", "é"),
            ],
        )
        times = [number(step, "at") for step in plan.steps]
        self.assertTrue(all(a < b for a, b in itertools.pairwise(times)))

    def test_paste_copies_to_the_browser_clipboard_then_presses_command_v(
        self,
    ) -> None:
        plan = Plan(random.Random(2))
        plan.paste("secret")
        self.assertEqual(
            [(step["kind"], step.get("key", step.get("text"))) for step in plan.steps],
            [
                ("copy", "secret"),
                ("keydown", "Meta"),
                ("keydown", "v"),
                ("keyup", "v"),
                ("keyup", "Meta"),
            ],
        )
        self.assertEqual(plan.steps[0]["at"], plan.steps[1]["at"])


class WheelBurstTests(unittest.TestCase):
    def test_burst_delivers_the_distance_in_capped_steps(self) -> None:
        for seed in SEEDS:
            for sign, distance, view in ((1, 900, 600.0), (-1, 37, 200.0)):
                plan = Planner(seed)._wheel_burst(
                    Point(10, 10), False, sign, distance, view
                )
                deltas = [number(step, "dy") for step in plan.steps]
                self.assertEqual(sum(deltas), sign * distance)
                self.assertTrue(all(delta * sign > 0 for delta in deltas))
                self.assertLessEqual(
                    max(abs(delta) for delta in deltas),
                    view * SCROLL_STEP_VIEW_SHARE + 1,
                )

    def test_horizontal_bursts_move_only_dx(self) -> None:
        plan = Planner(3)._wheel_burst(Point(10, 10), True, 1, 300, 500.0)
        self.assertEqual({step["dy"] for step in plan.steps}, {0})

    def test_first_wheel_outlasts_the_wheel_transaction_move_delay(self) -> None:
        self.assertGreater(
            WHEEL_LEAD_SECONDS[0], GECKO_WHEEL_TRANSACTION_MOVE_DELAY_SECONDS
        )
        for seed in SEEDS:
            led = Planner(seed)._wheel_burst(
                Point(1, 1), False, 1, 50, 500.0, lead=True
            )
            self.assertGreaterEqual(
                number(led.steps[0], "at") / 1000,
                WHEEL_LEAD_SECONDS[0] - 1e-6,
            )
            unled = Planner(seed)._wheel_burst(Point(1, 1), False, 1, 50, 500.0)
            self.assertEqual(unled.steps[0]["at"], 0)


if __name__ == "__main__":
    unittest.main()
