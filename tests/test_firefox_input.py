from __future__ import annotations

import asyncio
import itertools
import math
import random
import time
import unittest
import unittest.mock
from collections.abc import Mapping
from typing import cast

from betake.challenge_input import (
    PRESS_DELAY_SECONDS,
    SETTLE_DELAY_SECONDS,
    TARGET_MARGIN,
    Point,
)
from betake.deadlines import (
    Deadline,
    DeadlineExpired,
    EventLoopClock,
    engine_deadline,
)
from betake.driver import (
    COVERED_REF_DETAIL,
    FIXED_OUT_OF_VIEW_DETAIL,
    UNREADY_DETAILS,
    UNREADY_GUIDANCE,
    UNROUTED_SCROLL_DETAIL,
    DriverBox,
    DriverPoint,
    ScrollDirection,
    ScrollStop,
)
from betake.firefox_input import (
    CHOICE_AVOID_MARGIN_PX,
    CROWDED_LABEL_DETAIL,
    DOUBLE_CLICK_SECONDS,
    DROPDOWN_KEY_BURST,
    DROPDOWN_MISSED_DETAIL,
    DROPDOWN_UNOPENED_DETAIL,
    EDITING,
    FOCUS_KEPT_DETAIL,
    GLIDE_LIMITS_SECONDS,
    LEAVES_VIEW_DETAIL,
    LINUX_EDITING,
    MACOS_EDITING,
    NAMED_KEYS,
    NOTHING_HELD_DETAIL,
    POINTER_SPACING_MS,
    POINTER_STATES,
    PRINTABLE_KEYS,
    SAME_POINT_PX,
    SCROLL_STEP_VIEW_SHARE,
    WAIT_POLL_SECONDS,
    WHEEL_LEAD_SECONDS,
    WHEEL_TRANSACTION_SECONDS,
    Box,
    EditingKeys,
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
    dropdown_keys,
    editing_keys,
    glide_path,
    glide_seconds,
    key_named,
    minimum_jerk,
    page_safe,
    typeahead_prefix,
)
from betake.firefox_install import LINUX, MACOS, firefox_platform
from betake.firefox_page import FirefoxTarget
from betake.input_pace import SHIFTED_CHARACTER_SECONDS
from betake.protocol import ProtocolError
from betake.protocol.errors import INVALID_TARGET, STALE_REF
from betake.registry import TARGET_READY_GRACE_MS
from tests.hang_guard import HANG_GUARD_SECONDS

GECKO_WHEEL_TRANSACTION_MOVE_DELAY_SECONDS = 0.1
SEEDS = range(40)
EDITING_MODULES = ("betake.firefox_input", "betake.firefox_handoff")


def on_editing[Case: type](case: Case, editing: EditingKeys) -> Case:
    for module in EDITING_MODULES:
        case = unittest.mock.patch(f"{module}.EDITING", editing)(case)
    return case


def on_macos[Case: type](case: Case) -> Case:
    return on_editing(case, MACOS_EDITING)


def on_linux[Case: type](case: Case) -> Case:
    return on_editing(case, LINUX_EDITING)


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


class EditingKeysTests(unittest.TestCase):
    def test_the_browsers_platform_chooses_its_editing_chords(self) -> None:
        self.assertIs(MACOS_EDITING, editing_keys(MACOS))
        self.assertIs(LINUX_EDITING, editing_keys(LINUX))
        self.assertIs(editing_keys(firefox_platform()), EDITING)

    def test_macos_edits_with_command_and_linux_with_control(self) -> None:
        for editing, command, to_end in (
            (MACOS_EDITING, "Meta", ("Meta", "ArrowDown")),
            (LINUX_EDITING, "Control", ("Control", "End")),
        ):
            with self.subTest(command=command):
                self.assertEqual(
                    (
                        (command, "a"),
                        (command, "v"),
                        to_end,
                        (command, "Backspace"),
                    ),
                    (
                        editing.select_all,
                        editing.paste,
                        editing.to_end,
                        editing.clear_segments,
                    ),
                )
                for chord in (
                    editing.select_all,
                    editing.to_end,
                    editing.clear_segments,
                ):
                    self.assertTrue(
                        editing.page_safe[frozenset({command})] >= {chord[1]}
                    )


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
        self.assertEqual(key_named("Esc"), NAMED_KEYS["Escape"])
        self.assertEqual(key_named("Option"), NAMED_KEYS["Alt"])
        self.assertEqual(key_named("Q"), PRINTABLE_KEYS["Q"])

    def test_command_aliases_name_the_browsers_command_key(self) -> None:
        for editing in (MACOS_EDITING, LINUX_EDITING):
            for name in ("Cmd", "Command", "ControlOrMeta"):
                with (
                    self.subTest(command=editing.command, name=name),
                    unittest.mock.patch("betake.firefox_input.EDITING", editing),
                ):
                    self.assertEqual(NAMED_KEYS[editing.command], key_named(name))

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

    def test_a_shifted_character_keys_at_the_pace_its_limit_assumes(self) -> None:
        characters = 20_000
        plan = Plan(random.Random(1))
        plan.type("A" * (characters + 1))
        self.assertAlmostEqual(
            SHIFTED_CHARACTER_SECONDS * 1000,
            plan.elapsed_ms / characters,
            delta=SHIFTED_CHARACTER_SECONDS * 10,
        )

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
        for editing in (MACOS_EDITING, LINUX_EDITING):
            command = editing.command
            with (
                self.subTest(command=command),
                unittest.mock.patch("betake.firefox_input.EDITING", editing),
            ):
                plan = Plan(random.Random(2))
                plan.copy("secret", 0)
                plan.paste(0)
                self.assertEqual(
                    [
                        (step["kind"], step.get("key", step.get("text")))
                        for step in plan.steps
                    ],
                    [
                        ("copy", "secret"),
                        ("keydown", command),
                        ("keydown", "v"),
                        ("keyup", "v"),
                        ("keyup", command),
                        ("clear", None),
                    ],
                )
                self.assertEqual({0}, {plan.steps[0]["frame"], plan.steps[-1]["frame"]})
                self.assertEqual(plan.steps[-2]["at"], plan.steps[-1]["at"])


async def pressed(combination: str) -> list[tuple[object, object]]:
    sender = Sender(1)
    await sender.press("tab", combination, target=None, mark_visible_input=unmarked)
    (steps,) = sender.sent()
    return keys_of(steps)


@on_macos
class PressChordTests(unittest.IsolatedAsyncioTestCase):
    async def pressed(self, combination: str) -> list[tuple[object, object]]:
        return await pressed(combination)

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


@on_linux
class LinuxPressChordTests(unittest.IsolatedAsyncioTestCase):
    async def test_editing_chords_press_control(self) -> None:
        self.assertEqual(
            [
                ("keydown", "Control"),
                ("keydown", "a"),
                ("keyup", "a"),
                ("keyup", "Control"),
            ],
            await pressed("Control+a"),
        )
        self.assertEqual(
            [
                ("keydown", "Control"),
                ("keydown", "Shift"),
                ("keydown", "Z"),
                ("keyup", "Z"),
                ("keyup", "Shift"),
                ("keyup", "Control"),
            ],
            await pressed("Control+Shift+z"),
        )

    async def test_a_shifted_key_with_control_needs_shift_named(self) -> None:
        for combination in ("Control+A", "Control+Z", "Alt+A"):
            with self.subTest(combination=combination):
                sender = Sender(1)
                with self.assertRaises(ProtocolError) as refused:
                    await sender.press(
                        "tab", combination, target=None, mark_visible_input=unmarked
                    )
                self.assertIn("Control+Shift+z", str(refused.exception))
                self.assertEqual([], sender.calls)


@on_linux
class LinuxChordTests(unittest.TestCase):
    def test_page_safe_chords_are_linux_editing_and_caret_keys(self) -> None:
        for combination in (
            "a",
            "Shift+A",
            "Enter",
            "Control+a",
            "Control+z",
            "Control+Shift+z",
            "Control+c",
            "Control+x",
            "Control+ArrowLeft",
            "Control+Shift+ArrowRight",
            "Control+End",
            "Control+Shift+Home",
            "Control+Backspace",
            "Control+Delete",
            "Cmd+a",
            "ControlOrMeta+z",
        ):
            with self.subTest(combination=combination):
                self.assertTrue(page_safe(chord_named(combination)))

    def test_chords_linux_firefox_binds_are_refused(self) -> None:
        for combination in (
            "Control+q",
            "Control+w",
            "Control+t",
            "Control+n",
            "Control+l",
            "Control+o",
            "Control+s",
            "Control+p",
            "Control+v",
            "Control+PageDown",
            "Control+Tab",
            "Control+Shift+Delete",
            "Control+1",
            "Control+=",
            "Alt+ArrowLeft",
            "Alt+ArrowRight",
            "Alt+Home",
            "Meta+a",
            "Meta+z",
            "Control",
        ):
            with self.subTest(combination=combination):
                self.assertFalse(page_safe(chord_named(combination)))


@on_macos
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
            engine_deadline(Deadline(SteppingClock(), 1300)),
            self.assertRaises(DeadlineExpired),
        ):
            await sender._send("tab", plan)
        self.assertEqual([], sender.calls)
        with engine_deadline(Deadline(SteppingClock(), 1400)):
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
            engine_deadline(Deadline(SteppingClock(), round(needed - 50))),
            self.assertRaises(DeadlineExpired),
        ):
            await sender._send("tab", plan)
        self.assertEqual([], sender.calls)
        with engine_deadline(Deadline(SteppingClock(), round(needed + 100))):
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

    async def test_waiting_behind_another_sessions_plan_keeps_the_deadline(
        self,
    ) -> None:
        sender = Sender(1)
        plan = Plan(random.Random(1))
        plan.key("keydown", NAMED_KEYS["Enter"])
        holding = asyncio.Event()
        clock = SteppingClock()

        async def other_session() -> None:
            async with sender._exclusive():
                holding.set()
                await asyncio.sleep(0)
                clock.now += 0.6

        async def this_session() -> None:
            await holding.wait()
            with engine_deadline(Deadline(clock, 400)):
                await sender._send("tab", plan)

        await asyncio.gather(other_session(), this_session())
        self.assertEqual(1, len(sender.sent()))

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
BEFORE = {"$element": "h0", "$document": "d1"}
REPLACEMENT = {"$element": "h9", "$document": "d1"}
UNNOTED = object()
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
    before: object = BEFORE

    async def _call(
        self, method: str, params: Mapping[str, object] | None = None
    ) -> object:
        if method == "input_run" and (params or {}).get("noteFocus") is not None:
            self.calls.append((method, dict(params or {})))
            return {} if self.before is UNNOTED else {"focusBefore": self.before}
        if method == "input_covered":
            self.calls.append((method, dict(params or {})))
            return None
        if method == "input_segments":
            self.calls.append((method, dict(params or {})))
            return {"value": DATE_SEGMENTS}
        return await super()._call(method, params)


def segmented_sender(
    typable: object, focus: Mapping[str, object] | None = None
) -> SegmentedSender:
    ready = {"ready": True, "box": DATE_BOX, "view": VIEW}
    return SegmentedSender(
        3,
        reads={
            "typable": [typable],
            "actionable": [ready, ready],
            "revealRoute": [None],
            "viewport": [VIEW] * 4,
            "typingFocus": [{"focused": True} if focus is None else focus],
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
        sender = segmented_sender("date")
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
            sender = segmented_sender("date")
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
        for editing in (MACOS_EDITING, LINUX_EDITING):
            command = editing.command
            sender = segmented_sender("date")
            with (
                self.subTest(command=command),
                unittest.mock.patch("betake.firefox_input.EDITING", editing),
            ):
                await sender.fill(
                    "tab", "", target=self.target, mark_visible_input=unmarked
                )
                _, keys = sender.sent()
                self.assertEqual(
                    [
                        ("keydown", command),
                        ("keydown", "Backspace"),
                        ("keyup", "Backspace"),
                        ("keyup", command),
                    ],
                    keys_of(keys),
                )


class FieldEditingTests(unittest.IsolatedAsyncioTestCase):
    target = FirefoxTarget(frame=0, document="d1", handle="h1")

    async def keyed(self, operation: str) -> list[Mapping[str, object]]:
        sender = segmented_sender("line")
        await getattr(sender, operation)(
            "tab", "xy", target=self.target, mark_visible_input=unmarked
        )
        _, keys = sender.sent()
        return keys

    async def test_fill_selects_all_then_pastes_with_the_platform_command(
        self,
    ) -> None:
        for editing in (MACOS_EDITING, LINUX_EDITING):
            command = editing.command
            with (
                self.subTest(command=command),
                unittest.mock.patch("betake.firefox_input.EDITING", editing),
            ):
                steps = await self.keyed("fill")
                self.assertEqual(
                    [
                        ("copy", "xy"),
                        ("keydown", command),
                        ("keydown", "a"),
                        ("keyup", "a"),
                        ("keyup", command),
                        ("keydown", command),
                        ("keydown", "v"),
                        ("keyup", "v"),
                        ("keyup", command),
                        ("clear", None),
                    ],
                    [
                        (step["kind"], step.get("key", step.get("text")))
                        for step in steps
                        if step["kind"] != "wait"
                    ],
                )

    async def test_type_moves_to_the_end_with_the_platform_chord(self) -> None:
        for editing in (MACOS_EDITING, LINUX_EDITING):
            command, end = editing.to_end
            with (
                self.subTest(command=command),
                unittest.mock.patch("betake.firefox_input.EDITING", editing),
            ):
                steps = await self.keyed("type_text")
                self.assertEqual(
                    [
                        ("keydown", command),
                        ("keydown", end),
                        ("keyup", end),
                        ("keyup", command),
                    ],
                    keys_of(steps)[:4],
                )


def asked_focus(sender: Sender) -> Mapping[str, object]:
    (asked,) = [
        params["args"]
        for method, params in sender.calls
        if method == "input_read" and params["name"] == "typingFocus"
    ]
    return cast("Mapping[str, object]", asked)


def press_sender(focus: Mapping[str, object]) -> SegmentedSender:
    ready = {"ready": True, "box": DATE_BOX, "view": VIEW}
    return SegmentedSender(
        3,
        reads={
            "actionable": [ready] * 4,
            "control": [{"focused": False, "documentFocused": True}],
            "revealRoute": [None],
            "viewport": [VIEW] * 4,
            "typingFocus": [focus],
        },
    )


class TypingFocusTests(unittest.IsolatedAsyncioTestCase):
    target = FirefoxTarget(frame=2, document="d1", handle="h1")

    async def test_keys_go_to_the_field_that_took_focus_in_its_place(self) -> None:
        for operation in ("type_text", "fill"):
            sender = segmented_sender(
                "line", {"focused": True, "replacement": REPLACEMENT}
            )
            with self.subTest(operation=operation):
                replacement = await getattr(sender, operation)(
                    "tab", "Psychiatre", target=self.target, mark_visible_input=unmarked
                )
                self.assertEqual(FirefoxTarget(2, "d1", "h9"), replacement)
                press, keys = runs(sender)
                self.assertTrue(
                    keys_of(cast("list[Mapping[str, object]]", keys["steps"]))
                )
                self.assertEqual(
                    {"kind": "line", "before": BEFORE}, asked_focus(sender)["standIn"]
                )
                self.assertEqual(2, press["noteFocus"])
                self.assertEqual({"frame": 2, "target": REPLACEMENT}, keys["focus"])

    async def test_a_stand_in_must_match_the_ref_kind_exactly(self) -> None:
        for kind in ("line", "lines", "password", "number", "date", "time"):
            sender = segmented_sender(kind)
            with self.subTest(kind=kind):
                await sender.fill(
                    "tab", "", target=self.target, mark_visible_input=unmarked
                )
                standing = cast("Mapping[str, object]", asked_focus(sender)["standIn"])
                self.assertEqual(kind, standing["kind"])

    async def test_keys_to_the_ref_go_only_while_it_still_has_focus(self) -> None:
        sender = segmented_sender("line")
        self.assertIsNone(
            await sender.type_text(
                "tab", "x", target=self.target, mark_visible_input=unmarked
            )
        )
        _, keys = runs(sender)
        self.assertEqual({"frame": 2, "target": self.target.marker()}, keys["focus"])

    async def test_focus_that_went_elsewhere_or_stayed_sends_no_keys(self) -> None:
        for focus, code in (
            ({"focused": False, "detached": False}, INVALID_TARGET),
            ({"focused": False, "detached": True}, STALE_REF),
            ({"focused": False, "detached": True, "kept": True}, STALE_REF),
            ({"focused": False, "detached": False, "kept": True}, INVALID_TARGET),
        ):
            for operation in ("type_text", "fill"):
                sender = segmented_sender("line", focus)
                with (
                    self.subTest(focus=focus, operation=operation),
                    self.assertRaises(ProtocolError) as refused,
                ):
                    await getattr(sender, operation)(
                        "tab", "x", target=self.target, mark_visible_input=unmarked
                    )
                self.assertEqual(code, refused.exception.code)
                (press,) = sender.sent()
                self.assertEqual([], keys_of(press))

    async def test_a_field_that_already_had_focus_is_named_in_the_refusal(
        self,
    ) -> None:
        sender = segmented_sender(
            "line", {"focused": False, "detached": False, "kept": True}
        )
        with self.assertRaises(ProtocolError) as refused:
            await sender.type_text(
                "tab", "x", target=self.target, mark_visible_input=unmarked
            )
        self.assertEqual(FOCUS_KEPT_DETAIL, refused.exception.detail)

    async def test_without_a_record_of_focus_before_the_press_nothing_stands_in(
        self,
    ) -> None:
        sender = segmented_sender("line", {"focused": True, "replacement": REPLACEMENT})
        sender.before = UNNOTED
        with self.assertRaises(ProtocolError) as refused:
            await sender.type_text(
                "tab", "x", target=self.target, mark_visible_input=unmarked
            )
        self.assertEqual(INVALID_TARGET, refused.exception.code)
        self.assertIsNone(asked_focus(sender)["standIn"])
        (press,) = sender.sent()
        self.assertEqual([], keys_of(press))

    async def test_press_toward_a_field_that_took_focus_is_refused(self) -> None:
        sender = press_sender({"focused": True, "replacement": REPLACEMENT})
        with self.assertRaises(ProtocolError) as refused:
            await sender.press(
                "tab", "Enter", target=self.target, mark_visible_input=unmarked
            )
        self.assertEqual(INVALID_TARGET, refused.exception.code)
        self.assertIsNone(asked_focus(sender)["standIn"])
        (press,) = runs(sender)
        self.assertIsNone(press["noteFocus"])
        self.assertEqual(
            [], keys_of(cast("list[Mapping[str, object]]", press["steps"]))
        )

    async def test_press_on_the_focused_ref_sends_its_key_while_it_keeps_focus(
        self,
    ) -> None:
        sender = press_sender({"focused": True})
        await sender.press(
            "tab", "Enter", target=self.target, mark_visible_input=unmarked
        )
        _, keys = runs(sender)
        self.assertEqual({"frame": 2, "target": self.target.marker()}, keys["focus"])
        self.assertIn(
            ("keydown", "Enter"),
            keys_of(cast("list[Mapping[str, object]]", keys["steps"])),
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


PRESS_READY = {"ready": True, "box": [100.0, 100.0, 200.0, 40.0], "view": VIEW}


class GuardedSender(ChoiceSender):
    def __init__(self, guard: Exception | None = None) -> None:
        super().__init__(
            1,
            reads={
                "actionable": [PRESS_READY, PRESS_READY],
                "revealRoute": [None],
                "viewport": [VIEW, VIEW],
            },
        )
        self.guard = guard
        self.resolved = asyncio.Event()
        self.allowed: list[object] = []

    async def _call(
        self, method: str, params: Mapping[str, object] | None = None
    ) -> object:
        name = (params or {}).get("name")
        if method == "input_run":
            self.calls.append((method, dict(params or {})))
            return {}
        if method != "input_read" or name not in ("inputAllowed", "viewport"):
            return await super()._call(method, params)
        if name == "viewport":
            self.resolved.set()
            return await super()._call(method, params)
        self.calls.append((method, dict(params or {})))
        await self.resolved.wait()
        if self.guard is not None:
            raise self.guard
        self.allowed.append((params or {})["frame"])
        return {"value": True}


class PressGuardTests(unittest.IsolatedAsyncioTestCase):
    async def test_the_input_guard_runs_while_the_target_is_resolved(self) -> None:
        sender = GuardedSender()
        target = FirefoxTarget(frame=7, document="d1", handle="h1")

        await asyncio.wait_for(
            sender._press_target("tab", target, unmarked), HANG_GUARD_SECONDS
        )

        self.assertEqual([0, 7], sorted(cast("list[int]", sender.allowed)))
        self.assertEqual(1, len(sender.sent()))

    async def test_a_failed_input_guard_leaves_the_press_to_input_run(self) -> None:
        sender = GuardedSender(ProtocolError(STALE_REF, "element is detached"))
        target = FirefoxTarget(frame=0, document="d1", handle="h1")

        await asyncio.wait_for(
            sender._press_target("tab", target, unmarked), HANG_GUARD_SECONDS
        )

        self.assertEqual(1, len(sender.sent()))

    async def test_an_unresolved_target_stops_the_input_guard(self) -> None:
        sender = GuardedSender()
        sender.reads["actionable"] = [{"ready": False, "state": "visible"}]
        sender.reads["viewport"] = []
        target = FirefoxTarget(frame=0, document="d1", handle="h1")

        with (
            unittest.mock.patch(
                "betake.firefox_input.engine_timeout_ms", return_value=0
            ),
            self.assertRaises(DeadlineExpired),
        ):
            await sender._press_target("tab", target, unmarked)

        sender.resolved.set()
        for _ in range(3):
            await asyncio.sleep(0)
        self.assertEqual([], sender.allowed)
        self.assertEqual([], sender.sent())


class BringForwardTests(unittest.IsolatedAsyncioTestCase):
    target = FirefoxTarget(frame=0, document="d1", handle="h1")

    async def test_a_tab_comes_forward_before_its_target_must_hold_still(
        self,
    ) -> None:
        sender = Sender(1, reads={"actionable": [PRESS_READY]})

        await sender._ready("tab", self.target, POINTER_STATES)

        self.assertEqual(
            ["input_activate", "input_read"], [method for method, _ in sender.calls]
        )

    async def test_a_tab_stays_where_it_is_while_its_target_need_only_show(
        self,
    ) -> None:
        sender = Sender(1, reads={"actionable": [PRESS_READY]})

        await sender._ready("tab", self.target, ("visible",))

        self.assertEqual(["input_read"], [method for method, _ in sender.calls])

    async def test_a_tab_comes_forward_before_its_input_guard_runs(self) -> None:
        sender = Sender(1, reads={"inputAllowed": [True]})

        await sender._input_allowed("tab", ())

        self.assertEqual(
            ["input_activate", "input_read"], [method for method, _ in sender.calls]
        )

    async def test_a_concurrent_tab_activation_waits_for_an_exclusive_turn(
        self,
    ) -> None:
        sender = Sender(1)

        async with sender._exclusive():
            activating = asyncio.create_task(sender._bring_forward("other"))
            await asyncio.sleep(0)
            await asyncio.sleep(0)
            self.assertEqual([], sender.calls)

        await activating
        self.assertEqual(["input_activate"], [method for method, _ in sender.calls])


class ReadinessSender(GuardedSender):
    def __init__(
        self, states: list[Mapping[str, object]], covered: list[object] | None = None
    ) -> None:
        super().__init__()
        self.resolved.set()
        self.states = states
        self.covered = covered or [None]

    async def _call(
        self, method: str, params: Mapping[str, object] | None = None
    ) -> object:
        if method == "input_read" and (params or {}).get("name") == "actionable":
            self.calls.append((method, dict(params or {})))
            state = self.states.pop(0) if len(self.states) > 1 else self.states[0]
            return {"value": state}
        if method == "input_covered":
            self.calls.append((method, dict(params or {})))
            return self.covered.pop(0) if len(self.covered) > 1 else self.covered[0]
        return await super()._call(method, params)


DISABLED = {"ready": False, "state": "enabled"}
HIDDEN = {"ready": False, "state": "visible"}
MOVING = {"ready": False, "state": "stable"}
GRACE_SECONDS = TARGET_READY_GRACE_MS / 1000


class SteppingClock:
    def __init__(self) -> None:
        self.now = 0.0

    def time(self) -> float:
        return self.now

    async def sleep_until(self, deadline: float) -> None:
        self.now = max(self.now, deadline)
        await asyncio.sleep(0)


def polls(seconds: float) -> int:
    return round(seconds / WAIT_POLL_SECONDS)


class ReadinessTests(unittest.IsolatedAsyncioTestCase):
    target = FirefoxTarget(frame=0, document="d1", handle="h1")

    def clocked(self, sender: ReadinessSender) -> SteppingClock:
        clock = SteppingClock()
        sender._input.clock = clock
        return clock

    async def refused(
        self, sender: ReadinessSender, budget_ms: int = 20_000
    ) -> tuple[ProtocolError, float]:
        clock = self.clocked(sender)
        with (
            engine_deadline(Deadline(clock, budget_ms)),
            self.assertRaises(ProtocolError) as refused,
        ):
            await sender._press_target("tab", self.target, unmarked)
        self.assertEqual([], sender.sent())
        return refused.exception, clock.now

    async def pressed(self, sender: ReadinessSender) -> float:
        clock = self.clocked(sender)
        with engine_deadline(Deadline(clock, 20_000)):
            await sender._press_target("tab", self.target, unmarked)
        self.assertEqual(1, len(sender.sent()))
        return clock.now

    async def test_a_target_that_stays_disabled_fails_after_the_grace_with_the_reason(
        self,
    ) -> None:
        error, elapsed = await self.refused(ReadinessSender([DISABLED]))

        self.assertEqual(INVALID_TARGET, error.code)
        self.assertEqual(
            f"{UNREADY_DETAILS['enabled']}; {UNREADY_GUIDANCE}", error.detail
        )
        self.assertGreaterEqual(elapsed, GRACE_SECONDS)
        self.assertLess(elapsed, GRACE_SECONDS + 0.5)

    async def test_a_target_that_stays_hidden_or_covered_names_the_reason(
        self,
    ) -> None:
        for sender, reason in (
            (ReadinessSender([HIDDEN]), UNREADY_DETAILS["visible"]),
            (ReadinessSender([PRESS_READY], ["div"]), f"{COVERED_REF_DETAIL}: div"),
        ):
            with self.subTest(reason=reason):
                error, _ = await self.refused(sender)
                self.assertEqual(INVALID_TARGET, error.code)
                self.assertEqual(f"{reason}; {UNREADY_GUIDANCE}", error.detail)

    async def test_one_grace_covers_both_readiness_checks_of_a_click(self) -> None:
        sender = ReadinessSender(
            [*[MOVING] * polls(GRACE_SECONDS * 0.8), PRESS_READY, MOVING]
        )

        error, elapsed = await self.refused(sender)

        self.assertEqual(
            f"{UNREADY_DETAILS['stable']}; {UNREADY_GUIDANCE}", error.detail
        )
        self.assertLess(elapsed, GRACE_SECONDS + 0.5)

    async def test_a_target_enabled_inside_the_grace_is_pressed(self) -> None:
        sender = ReadinessSender([*[DISABLED] * polls(1.5), PRESS_READY])

        elapsed = await self.pressed(sender)

        self.assertGreaterEqual(elapsed, 1.5)

    async def test_a_target_moving_to_a_new_unready_state_gets_a_new_grace(
        self,
    ) -> None:
        late = GRACE_SECONDS * 0.8
        sender = ReadinessSender(
            [*[HIDDEN] * polls(late), *[DISABLED] * polls(late), PRESS_READY]
        )

        elapsed = await self.pressed(sender)

        self.assertGreater(elapsed, GRACE_SECONDS)

    async def test_a_request_deadline_inside_the_grace_is_reported_as_a_deadline(
        self,
    ) -> None:
        sender = ReadinessSender([DISABLED])
        clock = self.clocked(sender)

        with (
            engine_deadline(Deadline(clock, TARGET_READY_GRACE_MS // 2)),
            self.assertRaises(DeadlineExpired),
        ):
            await sender._press_target("tab", self.target, unmarked)

        self.assertEqual([], sender.sent())


ROOMS = (1, 2, 4, 5)
PLACEHOLDER = 0
HARBOR_DOUBLE = 2
GARDEN_DOUBLE = 5


class DropdownKeyTests(unittest.TestCase):
    def test_arrows_count_only_options_the_dropdown_lets_a_person_reach(self) -> None:
        self.assertEqual(
            ("ArrowDown",) * 4, dropdown_keys(ROOMS, PLACEHOLDER, GARDEN_DOUBLE)
        )
        self.assertEqual(("ArrowDown",) * 2, dropdown_keys(ROOMS, 2, GARDEN_DOUBLE))
        self.assertEqual(("ArrowUp",) * 2, dropdown_keys(ROOMS, 5, HARBOR_DOUBLE))
        self.assertEqual(("ArrowDown",), dropdown_keys(ROOMS, 3, 4))
        self.assertEqual((), dropdown_keys(ROOMS, 5, GARDEN_DOUBLE))

    def test_each_duplicated_label_is_reached_from_every_starting_choice(
        self,
    ) -> None:
        moves = {"ArrowDown": 1, "ArrowUp": -1}
        for start, goal in itertools.product((PLACEHOLDER, *ROOMS), ROOMS):
            with self.subTest(start=start, goal=goal):
                keys = dropdown_keys(ROOMS, start, goal)
                if keys[:1] == ("Home",):
                    at = 0
                elif keys[:1] == ("End",):
                    at = len(ROOMS) - 1
                else:
                    at = sum(1 for index in ROOMS if index <= start) - 1
                    if start not in ROOMS and keys[:1] == ("ArrowUp",):
                        at += 1
                for key in keys:
                    if key in moves:
                        at = min(len(ROOMS) - 1, max(0, at + moves[key]))
                self.assertEqual(goal, ROOMS[at])

    def test_a_long_list_starts_from_its_nearer_end(self) -> None:
        order = tuple(range(200))
        self.assertEqual(("Home", *("ArrowDown",) * 3), dropdown_keys(order, 150, 3))
        self.assertEqual(("End", *("ArrowUp",) * 2), dropdown_keys(order, 10, 197))
        self.assertEqual(("ArrowDown",) * 7, dropdown_keys(order, 190, 197))
        self.assertEqual(("End", *("ArrowUp",) * 2), dropdown_keys(order, 185, 197))
        self.assertEqual(("End",), dropdown_keys(order, None, 199))
        self.assertEqual(("Home",), dropdown_keys(order, None, 0))

    def test_typeahead_needs_a_prefix_no_other_choice_shares(self) -> None:
        floors = [(index, f"Floor {index}") for index in range(1, 121)]
        self.assertEqual("Floor 60", typeahead_prefix(floors, 60))
        self.assertEqual("Floor 120", typeahead_prefix(floors, 120))
        self.assertIsNone(typeahead_prefix(floors, 12))
        rooms = [(1, "Single"), (2, "Double"), (4, "Single"), (5, "Double")]
        self.assertIsNone(typeahead_prefix(rooms, 5))
        self.assertEqual("g", typeahead_prefix([(1, "Single"), (2, "garden")], 2))
        self.assertIsNone(typeahead_prefix([(1, "Caf\u00e9"), (2, "Bar")], 1))


class DropdownSender(Sender):
    def __init__(
        self,
        dropdowns: list[object],
        selected: list[int],
        goal: int,
        choices: list[tuple[int, str]] | None = None,
    ) -> None:
        listed = [
            {"index": index, "label": label}
            for index, label in choices or [(index, "Double") for index in ROOMS]
        ]
        option = {"select": True, "listbox": False, "index": goal}
        ready = {"ready": True, "box": DATE_BOX, "view": VIEW}
        super().__init__(
            2,
            reads={
                "option": [
                    {**option, "selectedIndex": selected[0], "choices": listed},
                    *({**option, "selectedIndex": index} for index in selected[1:]),
                ],
                "actionable": [ready],
                "tabDistance": [0],
            },
        )
        self.dropdowns = list(dropdowns)

    async def _call(
        self, method: str, params: Mapping[str, object] | None = None
    ) -> object:
        if method == "input_dropdown":
            self.calls.append((method, dict(params or {})))
            return self.dropdowns.pop(0)
        return await super()._call(method, params)

    def runs(self) -> list[tuple[bool, list[tuple[object, object]]]]:
        return [
            (
                params["dropdown"] is True,
                [
                    (step["kind"], step["key"])
                    for step in cast("list[Mapping[str, object]]", params["steps"])
                    if step["kind"] == "keydown"
                ],
            )
            for method, params in self.calls
            if method == "input_run"
        ]


class DropdownSelectTests(unittest.IsolatedAsyncioTestCase):
    target = FirefoxTarget(frame=0, document="d1", handle="h1")

    async def chose(self, sender: DropdownSender) -> None:
        await sender.select(
            "tab", "garden-double", target=self.target, mark_visible_input=unmarked
        )

    async def test_the_dropdown_opens_then_arrows_reach_the_named_option(
        self,
    ) -> None:
        sender = DropdownSender(
            [
                {"open": True, "active": PLACEHOLDER},
                {"open": True, "active": GARDEN_DOUBLE},
            ],
            [PLACEHOLDER, GARDEN_DOUBLE],
            GARDEN_DOUBLE,
        )
        await self.chose(sender)
        self.assertEqual(
            [
                (False, [("keydown", "ArrowDown")]),
                (True, [("keydown", "ArrowDown")] * 4),
                (True, [("keydown", "Enter")]),
            ],
            sender.runs(),
        )

    async def test_arrows_start_from_the_option_the_open_dropdown_highlights(
        self,
    ) -> None:
        sender = DropdownSender(
            [{"open": True, "active": 4}, {"open": True, "active": GARDEN_DOUBLE}],
            [HARBOR_DOUBLE, GARDEN_DOUBLE],
            GARDEN_DOUBLE,
        )
        await self.chose(sender)
        self.assertEqual((True, [("keydown", "ArrowDown")]), sender.runs()[1])

    async def test_a_different_highlight_closes_the_dropdown_without_choosing(
        self,
    ) -> None:
        sender = DropdownSender(
            [
                {"open": True, "active": PLACEHOLDER},
                {"open": True, "active": HARBOR_DOUBLE},
            ],
            [PLACEHOLDER],
            GARDEN_DOUBLE,
        )
        with self.assertRaises(ProtocolError) as refused:
            await self.chose(sender)
        self.assertEqual(DROPDOWN_MISSED_DETAIL, refused.exception.detail)
        self.assertEqual((True, [("keydown", "Escape")]), sender.runs()[-1])
        self.assertNotIn(
            ("keydown", "Enter"), [key for _, keys in sender.runs() for key in keys]
        )

    async def test_a_dropdown_that_never_opens_gets_no_more_keys(self) -> None:
        sender = DropdownSender(
            [{"open": False, "active": None}] * 100, [PLACEHOLDER], GARDEN_DOUBLE
        )
        with self.assertRaises(ProtocolError) as refused:
            await self.chose(sender)
        self.assertEqual(DROPDOWN_UNOPENED_DETAIL, refused.exception.detail)
        self.assertEqual([(False, [("keydown", "ArrowDown")])], sender.runs())

    async def test_long_routes_are_sent_in_bursts_to_the_open_dropdown(
        self,
    ) -> None:
        order = tuple(range(0, 400, 2))
        goal = order[len(order) // 2]
        sender = DropdownSender(
            [{"open": True, "active": order[0]}, {"open": True, "active": goal}],
            [order[0], goal],
            goal,
            [(index, "Double") for index in order],
        )
        await self.chose(sender)
        bursts = sender.runs()[1:-1]
        self.assertTrue(all(dropdown for dropdown, _ in bursts))
        self.assertTrue(all(len(keys) <= DROPDOWN_KEY_BURST for _, keys in bursts))
        self.assertEqual(len(order) // 2, sum(len(keys) for _, keys in bursts))

    async def test_a_unique_label_is_typed_then_corrected_by_arrows(self) -> None:
        sender = DropdownSender(
            [
                {"open": True, "active": 1},
                {"open": True, "active": 61},
                {"open": True, "active": 60},
            ],
            [1, 60],
            60,
            [(index, f"Floor {index}") for index in range(1, 121)],
        )
        await self.chose(sender)
        typed, arrows, commit = sender.runs()[1:]
        self.assertEqual(
            list("Floor 60"),
            [key for _, key in typed[1] if key != "Shift"],
        )
        self.assertEqual((True, [("keydown", "ArrowUp")]), arrows)
        self.assertEqual((True, [("keydown", "Enter")]), commit)


if __name__ == "__main__":
    unittest.main()


SHIFTED_VIEW = {**VIEW, "screenY": 85}


class WatchingSender(Sender):
    async def capture_pixels(self, tab_id: str, box: DriverBox) -> bytes | None:
        self.calls.append(("capture_pixels", {"tab": tab_id, "box": box}))
        return b"before"


def kinds(steps: list[Mapping[str, object]]) -> list[object]:
    return [step["kind"] for step in steps]


def runs(sender: Sender) -> list[Mapping[str, object]]:
    return [params for method, params in sender.calls if method == "input_run"]


class HeldDragTests(unittest.IsolatedAsyncioTestCase):
    async def test_a_held_drag_keeps_the_button_down_until_a_later_drag_lets_go(
        self,
    ) -> None:
        sender = Sender(4, reads={"viewport": [SHIFTED_VIEW] * 3})

        await sender.drag_at(
            "tab",
            DriverPoint(100, 100),
            DriverPoint(220, 100),
            scroll=DriverPoint(0, 0),
            mark_visible_input=unmarked,
            hold=True,
        )
        held = sender.held_pointer("tab")
        await sender.drag_held(
            "tab", DriverPoint(180, 100), scroll=None, mark_visible_input=unmarked
        )

        first, second = runs(sender)
        first_steps = cast("list[Mapping[str, object]]", first["steps"])
        second_steps = cast("list[Mapping[str, object]]", second["steps"])
        self.assertEqual(DriverPoint(220, 100), held)
        self.assertEqual([True, True], [first["hold"], second["hold"]])
        self.assertEqual(1, kinds(first_steps).count("down"))
        self.assertNotIn("up", kinds(first_steps))
        self.assertEqual((220, 185), (first_steps[-1]["x"], first_steps[-1]["y"]))
        self.assertNotIn("down", kinds(second_steps))
        self.assertEqual("up", second_steps[-1]["kind"])
        self.assertEqual((180, 185), (second_steps[-1]["x"], second_steps[-1]["y"]))
        self.assertIsNone(sender.held_pointer("tab"))

    async def test_a_plain_drag_lets_go_in_the_same_run(self) -> None:
        sender = Sender(4, reads={"viewport": [VIEW] * 2})

        await sender.drag_at(
            "tab",
            DriverPoint(100, 100),
            DriverPoint(220, 100),
            scroll=DriverPoint(0, 0),
            mark_visible_input=unmarked,
        )

        (run,) = runs(sender)
        self.assertIs(False, run["hold"])
        self.assertEqual(
            "up", kinds(cast("list[Mapping[str, object]]", run["steps"]))[-1]
        )
        self.assertIsNone(sender.held_pointer("tab"))

    async def test_a_release_lets_go_where_the_drag_stopped(self) -> None:
        sender = WatchingSender(4, reads={"viewport": [SHIFTED_VIEW]})
        sender._input.held["tab"] = DriverPoint(150, 90)
        watched = DriverBox(0, 0, 800, 600)

        before = await sender.release_drag(
            "tab", mark_visible_input=unmarked, watch=watched
        )

        self.assertEqual(b"before", before)
        self.assertEqual(
            ["input_read", "capture_pixels", "input_run"],
            [method for method, _ in sender.calls],
        )
        (run,) = runs(sender)
        steps = cast("list[Mapping[str, object]]", run["steps"])
        self.assertEqual(["up"], kinds(steps))
        self.assertEqual((150, 175), (steps[0]["x"], steps[0]["y"]))
        self.assertIs(True, run["hold"])
        self.assertIsNone(sender.held_pointer("tab"))

    async def test_continuing_or_releasing_without_a_held_button_is_refused(
        self,
    ) -> None:
        sender = Sender(4)
        with self.assertRaises(ProtocolError) as released:
            await sender.release_drag("tab", mark_visible_input=unmarked)
        with self.assertRaises(ProtocolError) as continued:
            await sender.drag_held(
                "tab", DriverPoint(1, 1), scroll=None, mark_visible_input=unmarked
            )
        for refused in (released.exception, continued.exception):
            self.assertEqual(INVALID_TARGET, refused.code)
            self.assertEqual(NOTHING_HELD_DETAIL, refused.detail)
        self.assertEqual([], sender.calls)

    async def test_a_held_step_that_would_leave_the_view_is_refused(self) -> None:
        sender = Sender(4, reads={"viewport": [VIEW]})
        sender._input.held["tab"] = DriverPoint(780, 90)

        with self.assertRaises(ProtocolError) as refused:
            await sender.drag_held(
                "tab", DriverPoint(820, 90), scroll=None, mark_visible_input=unmarked
            )

        self.assertEqual(LEAVES_VIEW_DETAIL, refused.exception.detail)
        self.assertEqual(DriverPoint(780, 90), sender.held_pointer("tab"))
        self.assertEqual([], runs(sender))

    async def test_a_failed_held_step_lets_go_of_everything_it_held(self) -> None:
        sender = Sender(4, fails=True, reads={"viewport": [VIEW]})
        sender._input.held["tab"] = DriverPoint(100, 90)

        with self.assertRaises(RuntimeError):
            await sender.drag_held(
                "tab",
                DriverPoint(140, 90),
                scroll=None,
                mark_visible_input=unmarked,
                hold=True,
            )

        self.assertIn("input_release", [method for method, _ in sender.calls])
        self.assertIsNone(sender.held_pointer("tab"))


class WatchedClickTests(unittest.IsolatedAsyncioTestCase):
    async def test_a_watched_click_reads_the_pixels_after_the_glide_and_before_the_press(
        self,
    ) -> None:
        for seed in SEEDS:
            with self.subTest(seed=seed):
                sender = WatchingSender(seed, reads={"viewport": [VIEW]})
                watched = DriverBox(90, 90, 20, 20)

                before = await sender.click_at(
                    "tab",
                    DriverPoint(100, 100),
                    scroll=DriverPoint(0, 0),
                    mark_visible_input=unmarked,
                    watch=watched,
                )

                self.assertEqual(b"before", before)
                self.assertEqual(
                    ["input_read", "input_run", "capture_pixels", "input_run"],
                    [method for method, _ in sender.calls],
                )
                glide, press = (
                    cast("list[Mapping[str, object]]", run["steps"])
                    for run in runs(sender)
                )
                self.assertEqual({"move"}, set(kinds(glide)))
                self.assertEqual(["down", "up"], kinds(press))
                self.assertLessEqual(
                    number(press[0], "at") / 1000, SETTLE_DELAY_SECONDS[1]
                )

    async def test_an_unwatched_click_glides_and_presses_in_one_run(self) -> None:
        sender = WatchingSender(4, reads={"viewport": [VIEW]})

        before = await sender.click_at(
            "tab",
            DriverPoint(100, 100),
            scroll=DriverPoint(0, 0),
            mark_visible_input=unmarked,
        )

        self.assertIsNone(before)
        (run,) = runs(sender)
        self.assertEqual(
            ["down", "up"],
            [
                kind
                for kind in kinds(cast("list[Mapping[str, object]]", run["steps"]))
                if kind != "move"
            ],
        )
