from __future__ import annotations

import asyncio
import itertools
import math
import random
import time
import unittest
from collections.abc import Mapping
from typing import cast

from live_web.challenge_input import PRESS_DELAY_SECONDS, TARGET_MARGIN, Point
from live_web.deadlines import (
    Deadline,
    DeadlineExpired,
    EventLoopClock,
    engine_deadline,
)
from live_web.driver import (
    FIXED_OUT_OF_VIEW_DETAIL,
    UNROUTED_SCROLL_DETAIL,
    DriverPoint,
    ScrollDirection,
    ScrollStop,
)
from live_web.firefox_input import (
    CHOICE_AVOID_MARGIN_PX,
    CROWDED_LABEL_DETAIL,
    DOUBLE_CLICK_SECONDS,
    GLIDE_LIMITS_SECONDS,
    NAMED_KEYS,
    POINTER_SPACING_MS,
    PRINTABLE_KEYS,
    SAME_POINT_PX,
    SCROLL_STEP_VIEW_SHARE,
    WHEEL_LEAD_SECONDS,
    WHEEL_TRANSACTION_SECONDS,
    Box,
    FirefoxInputOperations,
    InputState,
    LeadingSegment,
    Plan,
    View,
    WheelSpot,
    aim_clear,
    aim_inside,
    approach_from,
    chord_named,
    clear_areas,
    glide_path,
    glide_seconds,
    key_named,
    minimum_jerk,
    page_safe,
)
from live_web.firefox_page import FirefoxTarget
from live_web.protocol import ProtocolError
from live_web.protocol.errors import INVALID_TARGET, STALE_REF

GECKO_WHEEL_TRANSACTION_MOVE_DELAY_SECONDS = 0.1
SEEDS = range(40)


class Planner(FirefoxInputOperations):
    def __init__(self, seed: int) -> None:
        self._input = InputState(random.Random(seed))


class Sender(Planner):
    def __init__(
        self,
        seed: int,
        *,
        fails: bool | Exception = False,
        reads: Mapping[str, list[object]] | None = None,
    ) -> None:
        super().__init__(seed)
        self.calls: list[tuple[str, Mapping[str, object]]] = []
        self.fails = fails
        self.reads = {name: list(values) for name, values in (reads or {}).items()}

    def _handle(self, tab_id: str) -> str:
        return tab_id

    async def _call(
        self, method: str, params: Mapping[str, object] | None = None
    ) -> object:
        self.calls.append((method, dict(params or {})))
        if method == "input_pointer":
            return [7.0, 9.0]
        if method == "input_read":
            name = str((params or {})["name"])
            return {"value": self.reads[name].pop(0)}
        if isinstance(self.fails, Exception):
            raise self.fails
        if self.fails:
            raise RuntimeError("engine failed")
        return {}

    def sent(self) -> list[list[Mapping[str, object]]]:
        return [
            cast("list[Mapping[str, object]]", params["steps"])
            for method, params in self.calls
            if method == "input_run"
        ]


def unmarked() -> None:
    return None


def keys_of(steps: list[Mapping[str, object]]) -> list[tuple[object, object]]:
    return [(step["kind"], step["key"]) for step in steps if "key" in step]


def pressed_at(x: float, y: float) -> Plan:
    plan = Plan(random.Random(5))
    plan.press(Point(x, y))
    return plan


def number(step: Mapping[str, object], key: str) -> float:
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
        self.assertEqual(chord_named("+"), (NAMED_KEYS["Shift"], PRINTABLE_KEYS["+"]))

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
            gaps = [
                number(b, "at") - number(a, "at") for a, b in itertools.pairwise(moves)
            ]
            self.assertGreaterEqual(min(gaps), POINTER_SPACING_MS - 1e-6)
            self.assertLessEqual(max(gaps), 2 * POINTER_SPACING_MS + 1e-6)
            self.assertEqual(
                [],
                [
                    (a, b)
                    for a, b in itertools.pairwise(moves)
                    if math.dist(
                        (number(a, "x"), number(a, "y")),
                        (number(b, "x"), number(b, "y")),
                    )
                    < SAME_POINT_PX
                ],
            )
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
        plan.copy("secret", 0)
        plan.paste(0)
        self.assertEqual(
            [(step["kind"], step.get("key", step.get("text"))) for step in plan.steps],
            [
                ("copy", "secret"),
                ("keydown", "Meta"),
                ("keydown", "v"),
                ("keyup", "v"),
                ("keyup", "Meta"),
                ("clear", None),
            ],
        )
        self.assertEqual({0}, {plan.steps[0]["frame"], plan.steps[-1]["frame"]})
        self.assertEqual(plan.steps[-2]["at"], plan.steps[-1]["at"])


class PressChordTests(unittest.IsolatedAsyncioTestCase):
    async def pressed(self, combination: str) -> list[tuple[object, object]]:
        sender = Sender(1)
        await sender.press("tab", combination, target=None, mark_visible_input=unmarked)
        (steps,) = sender.sent()
        return keys_of(steps)

    async def test_a_shifted_printable_is_pressed_with_shift(self) -> None:
        for combination, key in (("A", "A"), ("?", "?"), ("!", "!")):
            with self.subTest(combination=combination):
                self.assertEqual(
                    [
                        ("keydown", "Shift"),
                        ("keydown", key),
                        ("keyup", key),
                        ("keyup", "Shift"),
                    ],
                    await self.pressed(combination),
                )

    async def test_shift_with_a_base_key_presses_the_shifted_key(self) -> None:
        for combination, key in (("Shift+a", "A"), ("Shift+/", "?"), ("Shift+1", "!")):
            with self.subTest(combination=combination):
                self.assertEqual(
                    [
                        ("keydown", "Shift"),
                        ("keydown", key),
                        ("keyup", key),
                        ("keyup", "Shift"),
                    ],
                    await self.pressed(combination),
                )
        self.assertEqual(
            [
                ("keydown", "Meta"),
                ("keydown", "Shift"),
                ("keydown", "Z"),
                ("keyup", "Z"),
                ("keyup", "Shift"),
                ("keyup", "Meta"),
            ],
            await self.pressed("Meta+Shift+z"),
        )

    async def test_a_plain_letter_is_pressed_without_shift(self) -> None:
        self.assertEqual(
            [("keydown", "Meta"), ("keydown", "a"), ("keyup", "a"), ("keyup", "Meta")],
            await self.pressed("Meta+a"),
        )

    async def test_a_shifted_key_with_command_or_option_needs_shift_named(
        self,
    ) -> None:
        for combination in ("Meta+A", "Alt+A", "Meta+?", "Meta+Z"):
            with self.subTest(combination=combination):
                sender = Sender(1)
                with self.assertRaises(ProtocolError):
                    await sender.press(
                        "tab", combination, target=None, mark_visible_input=unmarked
                    )
                self.assertEqual([], sender.calls)


class ChordTests(unittest.TestCase):
    def test_page_safe_chords_are_editing_and_caret_keys(self) -> None:
        for combination in (
            "a",
            "Shift+A",
            "?",
            "Enter",
            "Tab",
            "Shift+Tab",
            "Escape",
            "Space",
            "Meta+a",
            "Meta+z",
            "Meta+Shift+z",
            "Meta+c",
            "Meta+x",
            "Meta+ArrowDown",
            "Meta+Shift+ArrowUp",
            "Meta+Backspace",
            "Alt+ArrowLeft",
            "Alt+Shift+ArrowRight",
            "Alt+Delete",
            "Shift+End",
            "PageDown",
        ):
            with self.subTest(combination=combination):
                self.assertTrue(page_safe(chord_named(combination)))

    def test_chords_the_browser_binds_are_refused(self) -> None:
        for combination in (
            "Meta+q",
            "Meta+w",
            "Meta+t",
            "Meta+n",
            "Meta+l",
            "Meta+o",
            "Meta+s",
            "Meta+p",
            "Meta+v",
            "Meta+ArrowLeft",
            "Meta+ArrowRight",
            "Meta+Shift+Backspace",
            "Meta+Shift+Delete",
            "Meta+1",
            "Meta+=",
            "Meta+Enter",
            "Shift+Escape",
            "Alt+Home",
            "Control+Tab",
            "Control+Shift+Tab",
            "F5",
            "F6",
            "F11",
            "Insert",
            "Meta",
            "Shift",
        ):
            with self.subTest(combination=combination):
                self.assertFalse(page_safe(chord_named(combination)))


class SendTests(unittest.IsolatedAsyncioTestCase):
    async def test_a_plan_longer_than_the_budget_is_refused_before_sending(
        self,
    ) -> None:
        sender = Sender(1)
        plan = Plan(random.Random(1))
        plan.wait(1)
        plan.key("keydown", NAMED_KEYS["Enter"])
        with (
            engine_deadline(Deadline(EventLoopClock(), 1300)),
            self.assertRaises(DeadlineExpired),
        ):
            await sender._send("tab", plan)
        self.assertEqual([], sender.calls)
        with engine_deadline(Deadline(EventLoopClock(), 1400)):
            await sender._send("tab", plan)
        self.assertEqual(1, len(sender.sent()))

    async def test_a_paste_needs_room_for_the_page_to_take_it(self) -> None:
        sender = Sender(1)
        plan = Plan(random.Random(1))
        plan.copy("secret", 0)
        plan.wait(0.2)
        plan.paste(0)
        needed = plan.elapsed_ms * 1.1 + 250 + 2000
        with (
            engine_deadline(Deadline(EventLoopClock(), round(needed - 50))),
            self.assertRaises(DeadlineExpired),
        ):
            await sender._send("tab", plan)
        self.assertEqual([], sender.calls)
        with engine_deadline(Deadline(EventLoopClock(), round(needed + 100))):
            await sender._send("tab", plan)
        self.assertEqual(1, len(sender.sent()))

    async def test_a_press_with_an_unknown_outcome_spaces_the_next_one(self) -> None:
        for failure, recorded in (
            (DeadlineExpired(), True),
            (RuntimeError("channel closed"), True),
            (ProtocolError(STALE_REF, "moved"), False),
        ):
            with self.subTest(failure=type(failure).__name__):
                sender = Sender(1, fails=failure)
                with self.assertRaises(type(failure)):
                    await sender._send("tab", pressed_at(100, 100))
                self.assertEqual(recorded, sender._input.pressed is not None)

    async def test_the_plan_carries_an_absolute_deadline_within_the_budget(
        self,
    ) -> None:
        sender = Sender(1)
        plan = Plan(random.Random(1))
        plan.key("keydown", NAMED_KEYS["Enter"])
        with engine_deadline(Deadline(EventLoopClock(), 5000)):
            await sender._send("tab", plan)
        ((method, params),) = sender.calls
        self.assertEqual("input_run", method)
        self.assertLessEqual(number(params, "deadline") / 1000 - time.time(), 5)

    async def test_no_other_plan_runs_inside_a_press_check_and_keys_sequence(
        self,
    ) -> None:
        sender = Sender(1)
        order: list[str] = []

        def enter() -> Plan:
            plan = Plan(random.Random(1))
            plan.key("keydown", NAMED_KEYS["Enter"])
            return plan

        async def sequence() -> None:
            async with sender._exclusive():
                await sender._send("first", enter())
                await asyncio.sleep(0.05)
                await sender._send("first", enter())
                order.append("sequence")

        async def other() -> None:
            await asyncio.sleep(0.01)
            await sender._send("second", enter())
            order.append("other")

        await asyncio.gather(sequence(), other())
        self.assertEqual(["sequence", "other"], order)
        self.assertEqual(
            ["first", "first", "second"], [params["tab"] for _, params in sender.calls]
        )

    async def test_the_pointer_moves_only_once_the_plan_was_sent(self) -> None:
        sender = Sender(1)
        plan = Plan(random.Random(1))
        plan.move(Point(40, 50))
        self.assertNotIn("tab", sender._input.pointers)
        await sender._send("tab", plan)
        self.assertEqual(Point(40, 50), sender._input.pointers["tab"])

    async def test_a_failed_plan_keeps_the_last_dispatched_pointer(self) -> None:
        sender = Sender(1, fails=True)
        plan = Plan(random.Random(1))
        plan.move(Point(40, 50))
        with self.assertRaises(RuntimeError):
            await sender._send("tab", plan)
        self.assertEqual(Point(7, 9), sender._input.pointers["tab"])

    async def test_a_press_near_the_last_press_waits_out_the_double_click_interval(
        self,
    ) -> None:
        for seed in SEEDS:
            sender = Sender(seed)
            await sender._send("tab", pressed_at(100, 100))
            following = pressed_at(104, 103)
            await sender._send("tab", following)
            ((_, _first), (_, second)) = sender.calls
            steps = cast("list[Mapping[str, object]]", second["steps"])
            self.assertGreaterEqual(
                number(steps[0], "at") / 1000, DOUBLE_CLICK_SECONDS - 0.01
            )

    async def test_a_press_elsewhere_is_not_delayed(self) -> None:
        sender = Sender(1)
        await sender._send("tab", pressed_at(100, 100))
        await sender._send("tab", pressed_at(300, 100))
        (_, second) = sender.calls[1]
        steps = cast("list[Mapping[str, object]]", second["steps"])
        self.assertEqual(0, number(steps[0], "at"))


class TabTests(unittest.IsolatedAsyncioTestCase):
    async def tabbed(
        self, distances: list[object]
    ) -> list[list[tuple[object, object]]]:
        sender = Sender(
            1,
            reads={
                "tabDistance": [2, *distances],
                "focused": [True] * len(distances),
            },
        )
        target = FirefoxTarget(frame=0, document="d1", handle="h1")
        try:
            await sender._focus_by_keyboard("tab", target, unmarked)
        finally:
            self.chords = [keys_of(steps) for steps in sender.sent()]
        return self.chords

    async def test_an_overshoot_turns_back_once(self) -> None:
        tab = [("keydown", "Tab"), ("keyup", "Tab")]
        back = [
            ("keydown", "Shift"),
            ("keydown", "Tab"),
            ("keyup", "Tab"),
            ("keyup", "Shift"),
        ]
        self.assertEqual([tab, tab, back], await self.tabbed([1, -1, 0]))

    async def test_a_second_overshoot_gives_up(self) -> None:
        with self.assertRaises(ProtocolError):
            await self.tabbed([-1, 1, 0])
        self.assertEqual(2, len(self.chords))


VIEW = {
    "clientWidth": 800,
    "clientHeight": 600,
    "scrollX": 0,
    "scrollY": 0,
    "screenX": 0,
    "screenY": 0,
}
DATE_BOX = [100.0, 100.0, 150.0, 24.0]
DATE_SEGMENTS = {
    "type": "date",
    "value": "",
    "min": None,
    "defaultValue": None,
    "step": None,
    "minutes": ["month", "literal", "day", "literal", "year"],
    "seconds": ["month", "literal", "day", "literal", "year"],
    "insets": [3.0, 2.0, 3.0, 2.0],
    "lead": 12.0,
    "rtl": False,
}


class SegmentedSender(Sender):
    async def _call(
        self, method: str, params: Mapping[str, object] | None = None
    ) -> object:
        if method == "input_covered":
            self.calls.append((method, dict(params or {})))
            return None
        if method == "input_segments":
            self.calls.append((method, dict(params or {})))
            return {"value": DATE_SEGMENTS}
        return await super()._call(method, params)


def segmented_sender(typable: object) -> SegmentedSender:
    ready = {"ready": True, "box": DATE_BOX, "view": VIEW}
    return SegmentedSender(
        3,
        reads={
            "typable": [typable],
            "actionable": [ready, ready],
            "revealRoute": [None],
            "viewport": [VIEW] * 4,
            "control": [{"focused": True, "documentFocused": True}],
        },
    )


class SegmentedTypingTests(unittest.IsolatedAsyncioTestCase):
    target = FirefoxTarget(frame=0, document="d1", handle="h1")

    async def test_a_target_that_takes_no_keys_is_refused_before_input(
        self,
    ) -> None:
        for operation in ("type_text", "fill"):
            sender = segmented_sender(None)
            with (
                self.subTest(operation=operation),
                self.assertRaises(ProtocolError) as refused,
            ):
                await getattr(sender, operation)(
                    "tab", "x", target=self.target, mark_visible_input=unmarked
                )
            self.assertEqual(INVALID_TARGET, refused.exception.code)
            self.assertEqual([], sender.sent())

    async def test_text_a_date_input_cannot_take_is_refused_before_input(
        self,
    ) -> None:
        sender = segmented_sender("segments")
        with self.assertRaises(ProtocolError) as refused:
            await sender.type_text(
                "tab", "11/02/2026", target=self.target, mark_visible_input=unmarked
            )
        self.assertEqual(INVALID_TARGET, refused.exception.code)
        self.assertEqual([], sender.sent())

    async def test_a_date_is_pressed_on_its_first_segment_then_keyed_in_order(
        self,
    ) -> None:
        for operation in ("type_text", "fill"):
            sender = segmented_sender("segments")
            with self.subTest(operation=operation):
                await getattr(sender, operation)(
                    "tab",
                    "2026-11-02",
                    target=self.target,
                    mark_visible_input=unmarked,
                )
                press, keys = sender.sent()
                down = next(step for step in press if step["kind"] == "down")
                self.assertTrue(103 <= number(down, "x") <= 115, down)
                self.assertTrue(102 <= number(down, "y") <= 122, down)
                self.assertEqual(
                    list("11022026"),
                    [key for kind, key in keys_of(keys) if kind == "keydown"],
                )

    async def test_filling_a_date_with_nothing_clears_every_segment(self) -> None:
        sender = segmented_sender("segments")
        await sender.fill("tab", "", target=self.target, mark_visible_input=unmarked)
        _, keys = sender.sent()
        self.assertEqual(
            [
                ("keydown", "Meta"),
                ("keydown", "Backspace"),
                ("keyup", "Backspace"),
                ("keyup", "Meta"),
            ],
            keys_of(keys),
        )


class LeadingSegmentTests(unittest.TestCase):
    def test_the_first_segment_sits_at_the_inline_start_of_the_content(self) -> None:
        box = Box(100, 100, 150, 24)
        reply = {"insets": [3, 2, 5, 2], "lead": 12, "rtl": False}
        self.assertEqual(Box(103, 102, 12, 20), LeadingSegment.of(reply).within(box))
        self.assertEqual(
            Box(233, 102, 12, 20),
            LeadingSegment.of({**reply, "rtl": True}).within(box),
        )

    def test_the_segment_never_outgrows_the_content(self) -> None:
        reply = {"insets": [3, 2, 3, 2], "lead": 40, "rtl": False}
        self.assertEqual(
            Box(103, 102, 14, 20),
            LeadingSegment.of(reply).within(Box(100, 100, 20, 24)),
        )


class InPlaceTests(unittest.TestCase):
    def test_a_glide_to_the_current_point_moves_nothing(self) -> None:
        plan = Plan(random.Random(1))
        plan.glide(Point(10, 10), Point(10, 10))
        plan.move(Point(10, 10))
        self.assertEqual([], plan.steps)

    def test_a_settle_move_onto_the_glide_end_adds_no_event(self) -> None:
        plan = Plan(random.Random(1))
        plan.glide(Point(10, 10), Point(200, 90))
        count = len(plan.steps)
        plan.wait(0.1)
        plan.move(Point(200, 90))
        self.assertEqual(count, len(plan.steps))
        self.assertGreaterEqual(
            min(
                math.dist(
                    (number(a, "x"), number(a, "y")), (number(b, "x"), number(b, "y"))
                )
                for a, b in itertools.pairwise(plan.steps)
            ),
            SAME_POINT_PX,
        )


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

    def test_a_burst_waits_its_lead_then_wheels_where_it_was_planned(self) -> None:
        led = Planner(3)._wheel_burst(Point(1.25, 2.5), False, 1, 50, 500.0, lead=0.2)
        self.assertEqual(200, led.steps[0]["at"])
        self.assertEqual({"wheel"}, {step["kind"] for step in led.steps})
        self.assertEqual({(1.25, 2.5)}, {(s["x"], s["y"]) for s in led.steps})
        unled = Planner(3)._wheel_burst(Point(1, 1), False, 1, 50, 500.0)
        self.assertEqual(0, unled.steps[0]["at"])


class WheelLeadTests(unittest.IsolatedAsyncioTestCase):
    def planner(self, wheeled_ago: float | None) -> Planner:
        planner = Planner(5)
        if wheeled_ago is not None:
            now = asyncio.get_running_loop().time()
            planner._input.wheeled["tab"] = now - wheeled_ago
        return planner

    async def test_a_wheel_after_a_glide_outlasts_the_transaction_move_delay(
        self,
    ) -> None:
        self.assertGreater(
            WHEEL_LEAD_SECONDS[0], GECKO_WHEEL_TRANSACTION_MOVE_DELAY_SECONDS
        )
        lead = self.planner(0.0)._wheel_lead(
            "tab", WheelSpot(Point(1, 1), still=False, same=False)
        )
        self.assertGreaterEqual(lead, WHEEL_LEAD_SECONDS[0])
        self.assertLessEqual(lead, WHEEL_LEAD_SECONDS[1])

    async def test_a_wheel_in_place_on_the_same_scroller_keeps_its_transaction(
        self,
    ) -> None:
        lead = self.planner(0.0)._wheel_lead(
            "tab", WheelSpot(Point(1, 1), still=True, same=True)
        )
        self.assertLessEqual(lead, WHEEL_LEAD_SECONDS[1])

    async def test_a_wheel_in_place_on_another_scroller_outlasts_the_transaction(
        self,
    ) -> None:
        spot = WheelSpot(Point(1, 1), still=True, same=False)
        recent = self.planner(0.4)._wheel_lead("tab", spot)
        self.assertGreaterEqual(recent, WHEEL_TRANSACTION_SECONDS - 0.4)
        stale = self.planner(WHEEL_TRANSACTION_SECONDS + 1)._wheel_lead("tab", spot)
        self.assertLessEqual(stale, WHEEL_LEAD_SECONDS[1])
        fresh = self.planner(None)._wheel_lead("tab", spot)
        self.assertLessEqual(fresh, WHEEL_LEAD_SECONDS[1])


SCROLLER_READY = {"ready": True, "box": [10.0, 500.0, 300.0, 200.0], "view": VIEW}


class TargetScrollTests(unittest.IsolatedAsyncioTestCase):
    target = FirefoxTarget(frame=0, document="d1", handle="h1")

    def scroller(self, **reads: list[object]) -> Sender:
        return Sender(3, reads={"actionable": [SCROLLER_READY], **reads})

    def read_names(self, sender: Sender) -> list[object]:
        return [
            params["name"] for method, params in sender.calls if method == "input_read"
        ]

    async def test_a_visible_part_routed_to_the_scroller_is_wheeled_unrevealed(
        self,
    ) -> None:
        sender = self.scroller(
            scrollRoute=[
                {"token": 1, "wheel": {"point": [80, 590], "still": True, "same": True}}
            ],
            scrollerState=[[0, 0, 100]],
            forgetScroller=[True],
        )
        scrolled = await sender.scroll(
            "tab",
            ScrollDirection.DOWN,
            300,
            target=self.target,
            mark_visible_input=unmarked,
        )
        self.assertEqual(ScrollStop.EDGE, scrolled.stop if scrolled else None)
        self.assertEqual(
            ["actionable", "scrollRoute", "scrollerState", "forgetScroller"],
            self.read_names(sender),
        )

    async def test_a_ref_fixed_outside_the_viewport_is_refused_without_input(
        self,
    ) -> None:
        sender = self.scroller(
            scrollRoute=[{"token": 1, "wheel": None}],
            forgetScroller=[True],
            revealRoute=[{"stranded": True}],
        )
        with self.assertRaises(ProtocolError) as refused:
            await sender.scroll(
                "tab",
                ScrollDirection.DOWN,
                300,
                target=self.target,
                mark_visible_input=unmarked,
            )
        self.assertEqual(INVALID_TARGET, refused.exception.code)
        self.assertEqual(FIXED_OUT_OF_VIEW_DETAIL, refused.exception.detail)
        self.assertEqual([], sender.sent())

    async def test_a_scroller_still_unrouted_after_its_reveal_is_refused(
        self,
    ) -> None:
        sender = self.scroller(
            scrollRoute=[{"token": 1, "wheel": None}, {"token": 2, "wheel": None}],
            forgetScroller=[True, True],
            revealRoute=[None],
        )
        with self.assertRaises(ProtocolError) as refused:
            await sender.scroll(
                "tab",
                ScrollDirection.DOWN,
                300,
                target=self.target,
                mark_visible_input=unmarked,
            )
        self.assertEqual(UNROUTED_SCROLL_DETAIL, refused.exception.detail)
        self.assertEqual([], sender.sent())
        self.assertEqual(
            [1, 2],
            [
                cast("Mapping[str, object]", params["args"])["token"]
                for method, params in sender.calls
                if method == "input_read" and params["name"] == "forgetScroller"
            ],
        )


class WheelSpotTests(unittest.TestCase):
    def test_a_spot_keeps_the_pointer_precision(self) -> None:
        spot = WheelSpot.of({"point": [10.25, 7.5], "still": True, "same": False})
        self.assertEqual(WheelSpot(Point(10.25, 7.5), True, False), spot)
        self.assertIsNone(WheelSpot.of(None))
        with self.assertRaises(ProtocolError):
            WheelSpot.of([1, 2])


LABEL_BOX = Box(100.0, 100.0, 300.0, 24.0)
LINK_BOX = Box(220.0, 104.0, 170.0, 16.0)


def near_link(point: Point) -> bool:
    margin = CHOICE_AVOID_MARGIN_PX
    return (
        LINK_BOX.x - margin < point.x < LINK_BOX.x + LINK_BOX.width + margin
        and LINK_BOX.y - margin < point.y < LINK_BOX.y + LINK_BOX.height + margin
    )


class ClearAimTests(unittest.TestCase):
    def test_aims_vary_across_the_label_and_keep_off_its_link(self) -> None:
        rng = random.Random(7)
        areas = clear_areas(LABEL_BOX, (LINK_BOX,))
        points = [aim_clear(areas, rng) for _ in range(2000)]

        self.assertEqual([], [point for point in points if near_link(point)])
        self.assertTrue(
            all(
                LABEL_BOX.x < point.x < LABEL_BOX.x + LABEL_BOX.width
                and LABEL_BOX.y < point.y < LABEL_BOX.y + LABEL_BOX.height
                for point in points
            )
        )
        self.assertGreater(len({(round(p.x), round(p.y)) for p in points}), 500)
        self.assertTrue(any(point.x < LINK_BOX.x for point in points))
        self.assertTrue(any(point.x > LINK_BOX.x + LINK_BOX.width for point in points))

    def test_a_label_its_links_fill_leaves_nothing_to_aim_at(self) -> None:
        self.assertEqual([], clear_areas(LABEL_BOX, (Box(101.0, 99.0, 298.0, 26.0),)))

    def test_a_label_without_links_is_aimed_whole(self) -> None:
        self.assertEqual([LABEL_BOX], clear_areas(LABEL_BOX, ()))


class ChoiceSender(Sender):
    async def _call(
        self, method: str, params: Mapping[str, object] | None = None
    ) -> object:
        if method == "input_covered":
            self.calls.append((method, dict(params or {})))
            return None
        return await super()._call(method, params)


def as_list(box: Box) -> list[float]:
    return [box.x, box.y, box.width, box.height]


class ChoicePointTests(unittest.IsolatedAsyncioTestCase):
    target = FirefoxTarget(frame=0, document="d1", handle="h1")

    async def test_a_label_press_lands_beside_the_link_inside_it(self) -> None:
        for seed in SEEDS:
            sender = ChoiceSender(
                seed,
                reads={
                    "choiceTargets": [
                        [{"box": as_list(LABEL_BOX), "avoid": [as_list(LINK_BOX)]}]
                    ],
                    "viewport": [VIEW],
                },
            )
            self.assertTrue(
                await sender._press_choice_point("tab", self.target, unmarked)
            )
            [steps] = sender.sent()
            down = next(step for step in steps if step["kind"] == "down")
            with self.subTest(seed=seed):
                self.assertFalse(near_link(Point(number(down, "x"), number(down, "y"))))

    async def test_a_label_its_link_fills_fails_without_pressing(self) -> None:
        sender = ChoiceSender(
            1,
            reads={
                "choiceTargets": [
                    [{"box": as_list(LABEL_BOX), "avoid": [as_list(LABEL_BOX)]}]
                ],
                "viewport": [VIEW],
            },
        )
        with self.assertRaises(ProtocolError) as refused:
            await sender._press_choice_point("tab", self.target, unmarked)
        self.assertEqual(INVALID_TARGET, refused.exception.code)
        self.assertEqual(CROWDED_LABEL_DETAIL, refused.exception.detail)
        self.assertEqual([], sender.sent())

    async def test_a_label_out_of_view_falls_back_without_failing(self) -> None:
        offscreen = Box(100.0, 900.0, 300.0, 24.0)
        sender = ChoiceSender(
            1,
            reads={
                "choiceTargets": [[{"box": as_list(offscreen), "avoid": []}]],
                "viewport": [VIEW],
            },
        )
        self.assertFalse(await sender._press_choice_point("tab", self.target, unmarked))
        self.assertEqual([], sender.sent())


if __name__ == "__main__":
    unittest.main()
