from __future__ import annotations

import asyncio
import json
import unittest
from typing import cast

from betake.driver import (
    NO_FOCUSED_FIELD,
    DriverBox,
    DriverPoint,
    DriverTab,
    FilledLogin,
    FocusedField,
    ForwardedInput,
    HistoryDirection,
    KeyPress,
    KeyStroke,
    LoginRole,
    PanGesture,
    PanPhase,
    PastedText,
    PathPoint,
    PointerAim,
    PointerButton,
    PointerMove,
    PointerPath,
    PointerPress,
    PointerTap,
    SemanticDriver,
    TextEntry,
    WheelTurn,
    focused_field_of,
)
from betake.handoff import (
    FAST_POINTER_GAP_MS,
    MAX_FILL_CHARS,
    MAX_KEY_STROKES,
    MAX_PASTE_CHARS,
    MAX_PATH_POINTS,
    MAX_PATH_SPAN_MS,
    Handoff,
    HandoffOutcome,
    HistoryStep,
    PasteMiss,
    ViewerEvent,
    field_message,
    forward_viewer_input,
    joins_run,
    merged_run,
    motion_run,
    moves_focus,
    parse_viewer_message,
    replaces_aim,
    wheel_run,
)
from betake.protocol.errors import INVALID_TARGET, ProtocolError
from betake.registry import POINTER_COORDINATE_LIMIT

FORWARD_SECONDS = 5.0


def moves(*points: tuple[float, float, float]) -> str:
    return json.dumps(
        {"type": "moves", "points": [{"x": x, "y": y, "t": t} for x, y, t in points]}
    )


def offsets(*motion: PointerMove | PointerPath) -> tuple[float, ...]:
    run = motion_run(motion)
    assert isinstance(run, PointerPath), run
    return tuple(sample.at_ms for sample in run.points)


def path(*stamps: float) -> PointerPath:
    return PointerPath(
        tuple(
            PathPoint(DriverPoint(index, 1), stamp)
            for index, stamp in enumerate(stamps)
        )
    )


def turn(dy: float, x: float = 5, dx: float = 0) -> WheelTurn:
    return WheelTurn(DriverPoint(x, 6), DriverPoint(dx, dy))


def pan_message(**fields: object) -> str:
    message = {"type": "pan", "phase": "update", "x": 1, "y": 2, "dx": 0, "dy": 0}
    message.update(fields)
    return json.dumps(
        {key: value for key, value in message.items() if value is not None}
    )


def pan(phase: PanPhase, dy: float = 0, x: float = 5) -> PanGesture:
    return PanGesture(DriverPoint(x, 6), phase, DriverPoint(0, dy))


class ViewerMessageTests(unittest.TestCase):
    def test_pointer_wheel_key_and_text_messages_become_forwarded_input(self) -> None:
        self.assertEqual(
            PointerMove(DriverPoint(10.5, 20)),
            parse_viewer_message('{"type": "move", "x": 10.5, "y": 20}'),
        )
        self.assertEqual(
            PointerPress(DriverPoint(1, 2), PointerButton.RIGHT, True, 2),
            parse_viewer_message(
                '{"type": "down", "x": 1, "y": 2, "button": "right", "clicks": 2}'
            ),
        )
        self.assertEqual(
            PointerPress(DriverPoint(1, 2), PointerButton.LEFT, False, 1),
            parse_viewer_message('{"type": "up", "x": 1, "y": 2}'),
        )
        self.assertEqual(
            WheelTurn(DriverPoint(5, 6), DriverPoint(0, -120)),
            parse_viewer_message(
                '{"type": "wheel", "x": 5, "y": 6, "dx": 0, "dy": -120}'
            ),
        )
        self.assertEqual(
            KeyPress("Enter", True),
            parse_viewer_message('{"type": "keydown", "key": "Enter"}'),
        )
        self.assertEqual(
            KeyPress("a", False),
            parse_viewer_message('{"type": "keyup", "key": "a"}'),
        )
        self.assertEqual(
            TextEntry("code 1234 é"),
            parse_viewer_message('{"type": "text", "text": "code 1234 é"}'),
        )
        for ending in ("done", "cancel", "cancelled", "ended", "close"):
            with self.subTest(ending=ending):
                self.assertIsNone(parse_viewer_message(f'{{"type": "{ending}"}}'))
        self.assertEqual(
            {"taken_back", "timed_out", "closed"},
            {outcome.value for outcome in HandoffOutcome},
        )

    def test_coalesced_points_keep_the_viewers_timestamps(self) -> None:
        self.assertEqual(
            PointerPath(
                (
                    PathPoint(DriverPoint(1, 2), 1000.0),
                    PathPoint(DriverPoint(3, 4), 1004.25),
                    PathPoint(DriverPoint(5, 6), 1008.0),
                )
            ),
            parse_viewer_message(moves((1, 2, 1000), (3, 4, 1004.25), (5, 6, 1008))),
        )

    def test_one_frame_of_points_keeps_the_persons_gaps_from_the_first_point(
        self,
    ) -> None:
        self.assertEqual((0.0, 4.25, 8.0), offsets(path(1000, 1004.25, 1008)))
        self.assertEqual((0.0, 6.0, 6.0, 9.0), offsets(path(50, 56, 52, 59)))
        self.assertEqual(
            (0.0, round(MAX_PATH_SPAN_MS, 3)), offsets(path(0, MAX_PATH_SPAN_MS))
        )

    def test_a_stalled_frame_is_squeezed_but_not_below_a_fast_pointers_gap(
        self,
    ) -> None:
        scale = MAX_PATH_SPAN_MS / 200
        self.assertEqual(
            (
                0.0,
                0.5,
                round(0.5 + 99.5 * scale, 3),
                round(0.5 + 99.5 * scale + 100 * scale, 3),
            ),
            offsets(path(0, 0.5, 100, 200)),
        )

    def test_a_backlog_runs_in_order_with_untimed_moves_a_fast_pointers_gap_apart(
        self,
    ) -> None:
        lone = PointerMove(DriverPoint(1, 1))
        self.assertIs(lone, motion_run([lone]))
        gap = FAST_POINTER_GAP_MS
        run = motion_run([lone, path(100, 108), lone, path(200, 200.4)])
        assert isinstance(run, PointerPath)
        self.assertEqual(
            [1, 0, 1, 1, 0, 1],
            [sample.point.x for sample in run.points],
        )
        self.assertEqual(
            (0.0, gap, gap + 8, 2 * gap + 8, 3 * gap + 8, 3 * gap + 8.4),
            tuple(sample.at_ms for sample in run.points),
        )

    def test_queued_frames_of_points_keep_the_persons_gaps_across_frames(
        self,
    ) -> None:
        self.assertEqual(
            (0.0, 2.0, 5.0, 7.0, 9.0), offsets(path(961, 963), path(966, 968, 970))
        )

    def test_queued_frames_past_the_span_are_squeezed_as_one_stalled_frame(
        self,
    ) -> None:
        self.assertEqual(
            offsets(path(0, 0.5, 100, 200)), offsets(path(0, 0.5), path(100, 200))
        )

    def test_queued_wheel_turns_at_one_point_sum_to_the_exact_total(self) -> None:
        turns = [turn(0.1, dx=-0.7)] * 10
        self.assertEqual(turn(1.0, dx=-7.0), wheel_run(turns))
        self.assertEqual(turn(1.0, dx=-7.0), merged_run(turns))
        lone = turn(-120)
        self.assertEqual(lone, merged_run([lone]))
        self.assertTrue(joins_run([lone, lone], turn(48)))

    def test_a_wheel_run_ends_at_another_point_or_any_other_input(self) -> None:
        point = DriverPoint(5, 6)
        run = [turn(40)]
        self.assertFalse(joins_run(run, turn(40, x=7)))
        for barrier in (
            PointerMove(point),
            path(1, 2),
            PointerPress(point, PointerButton.LEFT, True),
            PointerPress(point, PointerButton.LEFT, False),
            KeyPress("a", True),
            KeyPress("a", False),
            TextEntry("a"),
        ):
            with self.subTest(barrier=barrier):
                self.assertFalse(joins_run(run, barrier))
                self.assertFalse(joins_run([barrier], turn(40)))
        self.assertFalse(joins_run([PointerMove(point)], turn(40)))
        press = PointerPress(point, PointerButton.LEFT, True)
        self.assertFalse(joins_run([press], press))
        self.assertIs(press, merged_run([press]))

    def test_a_wheel_run_carries_no_more_than_one_message_may(self) -> None:
        full = turn(POINTER_COORDINATE_LIMIT - 1)
        self.assertTrue(joins_run([full], turn(1)))
        self.assertFalse(joins_run([full], turn(2)))
        self.assertFalse(
            joins_run([turn(0, dx=-POINTER_COORDINATE_LIMIT)], turn(0, dx=-1))
        )
        self.assertTrue(joins_run([full], turn(-POINTER_COORDINATE_LIMIT)))

    def test_touch_gesture_and_key_stroke_messages_become_forwarded_input(
        self,
    ) -> None:
        self.assertEqual(
            PointerTap(DriverPoint(10, 20)),
            parse_viewer_message('{"type": "tap", "x": 10, "y": 20}'),
        )
        self.assertEqual(
            PointerTap(DriverPoint(10, 20), PointerButton.RIGHT, 2),
            parse_viewer_message(
                '{"type": "tap", "x": 10, "y": 20, "button": "right", "clicks": 2}'
            ),
        )
        self.assertEqual(
            PanGesture(DriverPoint(1, 2), PanPhase.UPDATE, DriverPoint(-3.5, 40)),
            parse_viewer_message(
                '{"type": "pan", "phase": "update", "x": 1, "y": 2,'
                ' "dx": -3.5, "dy": 40}'
            ),
        )
        self.assertEqual(
            KeyStroke("Backspace", 3),
            parse_viewer_message('{"type": "key", "key": "Backspace", "count": 3}'),
        )
        self.assertEqual(
            KeyStroke("Enter"), parse_viewer_message('{"type": "key", "key": "Enter"}')
        )

    def test_a_history_message_becomes_a_step_back_or_forward(self) -> None:
        self.assertEqual(
            HistoryStep(HistoryDirection.BACK),
            parse_viewer_message('{"type": "history", "direction": "back"}'),
        )
        self.assertEqual(
            HistoryStep(HistoryDirection.FORWARD),
            parse_viewer_message('{"type": "history", "direction": "forward"}'),
        )

    def test_an_aim_message_becomes_a_pointer_aim(self) -> None:
        self.assertEqual(
            PointerAim(DriverPoint(10.5, 20)),
            parse_viewer_message('{"type": "aim", "x": 10.5, "y": 20}'),
        )

    def test_an_aim_gives_way_to_the_touch_that_follows_it_in_the_queue(
        self,
    ) -> None:
        point = DriverPoint(5, 6)
        aim = PointerAim(point)
        for queued in (
            PointerAim(DriverPoint(7, 8)),
            PointerTap(point),
            PointerTap(point, PointerButton.RIGHT, 2),
            PointerPress(point, PointerButton.LEFT, True),
            pan(PanPhase.BEGIN),
        ):
            with self.subTest(queued=queued):
                self.assertTrue(replaces_aim(aim, queued))
        for queued in (
            PointerMove(point),
            path(1, 2),
            PointerPress(point, PointerButton.LEFT, False),
            pan(PanPhase.UPDATE, 4),
            pan(PanPhase.END),
            turn(4),
            KeyPress("a", True),
            KeyStroke("Enter"),
            TextEntry("a"),
        ):
            with self.subTest(queued=queued):
                self.assertFalse(replaces_aim(aim, queued))
        for head in (PointerTap(point), PointerMove(point), pan(PanPhase.BEGIN)):
            with self.subTest(head=head):
                self.assertFalse(replaces_aim(head, PointerTap(point)))
        self.assertFalse(joins_run([aim], aim))
        self.assertIs(aim, merged_run([aim]))

    def test_queued_pan_updates_at_one_point_sum_but_begin_and_end_stay_apart(
        self,
    ) -> None:
        updates = [pan(PanPhase.UPDATE, 0.25)] * 8
        self.assertTrue(joins_run(updates[:1], updates[1]))
        self.assertEqual(pan(PanPhase.UPDATE, 2.0), merged_run(updates))
        begin = pan(PanPhase.BEGIN)
        end = pan(PanPhase.END)
        self.assertFalse(joins_run([begin], updates[0]))
        self.assertFalse(joins_run(updates, end))
        self.assertFalse(joins_run(updates, pan(PanPhase.UPDATE, 1, x=7)))
        self.assertFalse(joins_run(updates, turn(1)))
        self.assertFalse(joins_run([turn(1)], updates[0]))
        self.assertIs(begin, merged_run([begin]))
        full = pan(PanPhase.UPDATE, POINTER_COORDINATE_LIMIT - 1)
        self.assertTrue(joins_run([full], pan(PanPhase.UPDATE, 1)))
        self.assertFalse(joins_run([full], pan(PanPhase.UPDATE, 2)))

    def test_inputs_that_can_move_focus_are_the_ones_that_end_a_gesture(
        self,
    ) -> None:
        point = DriverPoint(1, 2)
        for event in (
            PointerTap(point),
            PointerPress(point, PointerButton.LEFT, False),
            pan(PanPhase.END),
            TextEntry("a"),
            KeyStroke("Enter"),
            KeyPress("Tab", True),
        ):
            with self.subTest(event=event):
                self.assertTrue(moves_focus(event))
        for event in (
            PointerMove(point),
            path(1, 2),
            PointerPress(point, PointerButton.LEFT, True),
            PointerAim(point),
            pan(PanPhase.BEGIN),
            pan(PanPhase.UPDATE, 4),
            turn(4),
        ):
            with self.subTest(event=event):
                self.assertFalse(moves_focus(event))

    def test_a_focused_field_report_carries_only_its_kind_and_boxes(self) -> None:
        field = focused_field_of(
            {"password": True, "rect": [1, 2, 300, 40], "caret": [5, 6, 0, 20]}
        )
        self.assertEqual(
            FocusedField(True, True, DriverBox(1, 2, 300, 40), DriverBox(5, 6, 0, 20)),
            field,
        )
        self.assertEqual(
            {
                "type": "field",
                "editable": True,
                "password": True,
                "rect": {"x": 1, "y": 2, "width": 300, "height": 40},
                "caret": {"x": 5, "y": 6, "width": 0, "height": 20},
                "login": "none",
                "paired": False,
            },
            field_message(field),
        )
        self.assertEqual(
            {
                "type": "field",
                "editable": False,
                "password": False,
                "rect": None,
                "caret": None,
                "login": "none",
                "paired": False,
            },
            field_message(NO_FOCUSED_FIELD),
        )
        self.assertEqual(NO_FOCUSED_FIELD, focused_field_of(None))
        self.assertEqual(
            FocusedField(True, False, DriverBox(0, 0, 1, 1), None),
            focused_field_of({"password": False, "rect": [0, 0, 1, 1], "caret": None}),
        )

    def test_a_focused_field_report_carries_its_login_role_and_pairing(
        self,
    ) -> None:
        for role in LoginRole:
            for paired in (True, False):
                with self.subTest(role=role, paired=paired):
                    field = focused_field_of(
                        {
                            "password": False,
                            "rect": [1, 2, 3, 4],
                            "caret": None,
                            "login": role.value,
                            "paired": paired,
                        }
                    )
                    shown = paired and role is not LoginRole.NONE
                    self.assertEqual((role, shown), (field.login, field.paired))
                    message = field_message(field)
                    self.assertEqual(
                        (role.value, shown), (message["login"], message["paired"])
                    )

    def test_an_unknown_login_role_reports_a_field_outside_any_login(self) -> None:
        for login in ("password", "", None, 1, ["username"], {"role": "username"}):
            with self.subTest(login=login):
                field = focused_field_of(
                    {"rect": [1, 2, 3, 4], "login": login, "paired": True}
                )
                self.assertEqual(
                    FocusedField(True, False, DriverBox(1, 2, 3, 4), None), field
                )
        self.assertFalse(
            focused_field_of(
                {"rect": [1, 2, 3, 4], "login": "username", "paired": "yes"}
            ).paired
        )

    def test_malformed_focused_field_reads_report_no_field_or_no_caret(
        self,
    ) -> None:
        for found in (
            [],
            "field",
            {"password": False, "caret": None},
            {"password": False, "rect": [0, 0, 1], "caret": None},
            {"password": False, "rect": [0, 0, -1, 1], "caret": None},
            {"password": False, "rect": [0, 0, float("nan"), 1], "caret": None},
            {"password": False, "rect": [0, 0, 1, True], "caret": None},
            {"password": False, "rect": "0 0 1 1", "caret": None},
        ):
            with self.subTest(found=found):
                self.assertEqual(NO_FOCUSED_FIELD, focused_field_of(found))
        box = [0, 0, 1, 1]
        for caret in ([0, 0, 1], [0, 0, 1, -1], [0, float("inf"), 1, 1], "caret"):
            with self.subTest(caret=caret):
                read = focused_field_of(
                    {"password": False, "rect": box, "caret": caret}
                )
                self.assertIsNone(read.caret)
                self.assertTrue(read.editable)
        self.assertFalse(
            focused_field_of({"password": "yes", "rect": box, "caret": None}).password
        )

    def test_malformed_or_unbounded_messages_are_dropped(self) -> None:
        for payload in (
            "not json",
            "[]",
            '{"type": "move", "x": -1, "y": 2}',
            '{"type": "move", "x": true, "y": 2}',
            '{"type": "move", "x": "1", "y": 2}',
            '{"type": "move", "x": 1e309, "y": 2}',
            '{"type": "move", "x": 100001, "y": 2}',
            '{"type": "down", "x": 1, "y": 2, "button": "back"}',
            '{"type": "down", "x": 1, "y": 2, "clicks": 4}',
            '{"type": "wheel", "x": 1, "y": 2, "dx": 0}',
            '{"type": "keydown", "key": "Unidentified"}',
            '{"type": "keydown", "key": "é"}',
            '{"type": "keydown", "key": "ab"}',
            '{"type": "text", "text": ""}',
            '{"type": "text", "text": "line\\nbreak"}',
            '{"type": "text", "text": "' + "x" * 2049 + '"}',
            '{"type": "evaluate", "script": "1"}',
            '{"type": "moves", "points": []}',
            '{"type": "moves", "points": {"x": 1, "y": 2, "t": 0}}',
            '{"type": "moves", "points": [[1, 2, 0]]}',
            '{"type": "moves", "points": [{"x": 1, "y": 2}]}',
            '{"type": "moves", "points": [{"x": 1, "y": 2, "t": "0"}]}',
            '{"type": "moves", "points": [{"x": 1, "y": 2, "t": 1e309}]}',
            '{"type": "moves", "points": [{"x": -1, "y": 2, "t": 0}]}',
            moves(*[(1, 1, index) for index in range(MAX_PATH_POINTS + 1)]),
            '{"type": "tap", "x": -1, "y": 2}',
            '{"type": "tap", "x": 1, "y": 100001}',
            '{"type": "tap", "x": 1, "y": 2, "button": "back"}',
            '{"type": "tap", "x": 1, "y": 2, "clicks": 0}',
            '{"type": "tap", "x": 1, "y": 2, "clicks": 4}',
            '{"type": "tap", "x": 1, "y": 2, "clicks": 1.5}',
            '{"type": "tap", "x": 1, "y": 2, "clicks": true}',
            '{"type": "aim"}',
            '{"type": "aim", "x": 1}',
            '{"type": "aim", "x": -1, "y": 2}',
            '{"type": "aim", "x": 1, "y": 100001}',
            '{"type": "aim", "x": "1", "y": 2}',
            '{"type": "aim", "x": 1, "y": 1e309}',
            '{"type": "aim", "x": false, "y": 2}',
            pan_message(phase=None),
            pan_message(phase="fling"),
            pan_message(dy=None),
            pan_message(dy="4"),
            pan_message(dy=1e309),
            pan_message(dy=POINTER_COORDINATE_LIMIT + 1),
            pan_message(dx=-POINTER_COORDINATE_LIMIT - 1),
            pan_message(phase="begin", x=-1),
            '{"type": "key", "key": "Unidentified"}',
            '{"type": "key", "key": "é"}',
            '{"type": "key"}',
            '{"type": "key", "key": "Backspace", "count": 0}',
            json.dumps(
                {"type": "key", "key": "Backspace", "count": MAX_KEY_STROKES + 1}
            ),
            '{"type": "key", "key": "Backspace", "count": "2"}',
            '{"type": "key", "key": "Backspace", "count": 2.5}',
            '{"type": "history"}',
            '{"type": "history", "direction": "up"}',
            '{"type": "history", "direction": "BACK"}',
            '{"type": "history", "direction": -1}',
            '{"type": "history", "direction": ["back"]}',
            '{"type": "back"}',
        ):
            with self.subTest(payload=payload[:60]):
                self.assertIsNone(parse_viewer_message(payload))


class HistoryDriver:
    def __init__(self, error: Exception | None = None, *, hangs: bool = False):
        self.calls: list[tuple[str, object]] = []
        self.error = error
        self.hangs = hangs
        self.cancelled = asyncio.Event()
        self.gate = asyncio.Event()
        self.gate.set()
        self.active = 0

    async def traverse_history(
        self, tab_id: str, direction: HistoryDirection, *, wait_until: object
    ) -> DriverTab:
        self.calls.append((tab_id, direction))
        self.active += 1
        try:
            return await self._traversed(tab_id)
        finally:
            self.active -= 1

    async def _traversed(self, tab_id: str) -> DriverTab:
        await self.gate.wait()
        if self.error is not None:
            raise self.error
        if self.hangs:
            try:
                await asyncio.Event().wait()
            except asyncio.CancelledError:
                self.cancelled.set()
                raise
        return DriverTab(tab_id, "https://example.com/", "Example")

    async def forward_input(self, tab_id: str, event: ForwardedInput) -> None:
        self.calls.append((tab_id, event))

    async def focused_field(self, tab_id: str) -> FocusedField:
        return NO_FOCUSED_FIELD


class ViewerHistoryTests(unittest.IsolatedAsyncioTestCase):
    async def forwarded(
        self, driver: HistoryDriver, *events: ViewerEvent
    ) -> tuple[Handoff, list[dict[str, object]]]:
        handoff = Handoff("tab-1", "example.com", "Sign in")
        pending: asyncio.Queue[ViewerEvent] = asyncio.Queue()
        for event in events:
            pending.put_nowait(event)
        reports: list[dict[str, object]] = []

        async def report(message: dict[str, object]) -> None:
            reports.append(message)

        await asyncio.wait_for(
            forward_viewer_input(
                cast("SemanticDriver", driver), handoff, pending, report
            ),
            FORWARD_SECONDS,
        )
        return handoff, reports

    async def test_steps_traverse_the_handed_over_tab_between_other_input(
        self,
    ) -> None:
        driver = HistoryDriver()
        back = HistoryStep(HistoryDirection.BACK)
        forward = HistoryStep(HistoryDirection.FORWARD)
        handoff, _ = await self.forwarded(
            driver, turn(10), back, turn(20), forward, None
        )
        self.assertEqual(
            [
                ("tab-1", turn(10)),
                ("tab-1", HistoryDirection.BACK),
                ("tab-1", turn(20)),
                ("tab-1", HistoryDirection.FORWARD),
            ],
            driver.calls,
        )
        self.assertFalse(handoff.ending.done())

    async def test_a_step_reaches_the_tab_while_the_one_before_is_still_loading(
        self,
    ) -> None:
        driver = HistoryDriver()
        driver.gate.clear()
        handoff = Handoff("tab-1", "example.com", "Sign in")
        pending: asyncio.Queue[ViewerEvent] = asyncio.Queue()
        directions = [
            HistoryDirection.BACK,
            HistoryDirection.BACK,
            HistoryDirection.FORWARD,
        ]
        for direction in directions:
            pending.put_nowait(HistoryStep(direction))
        forwarding = asyncio.create_task(
            forward_viewer_input(cast("SemanticDriver", driver), handoff, pending)
        )

        async def all_called() -> None:
            while len(driver.calls) < len(directions):
                await asyncio.sleep(0)

        await asyncio.wait_for(all_called(), FORWARD_SECONDS)
        self.assertEqual(
            [("tab-1", direction) for direction in directions], driver.calls
        )
        self.assertEqual(len(directions), driver.active)
        driver.gate.set()
        while driver.active:
            await asyncio.sleep(0)
        pending.put_nowait(None)
        await asyncio.wait_for(forwarding, FORWARD_SECONDS)

    async def test_a_step_the_browser_refuses_leaves_the_handoff_open_and_silent(
        self,
    ) -> None:
        driver = HistoryDriver(ProtocolError(INVALID_TARGET, "no history"))
        tap = PointerTap(DriverPoint(5, 6))
        handoff, reports = await self.forwarded(
            driver, HistoryStep(HistoryDirection.BACK), tap, None
        )
        self.assertEqual(
            [("tab-1", HistoryDirection.BACK), ("tab-1", tap)], driver.calls
        )
        self.assertFalse(handoff.ending.done())
        self.assertEqual([], reports)

    async def test_a_slow_step_does_not_hold_back_the_end_and_stops_with_the_view(
        self,
    ) -> None:
        driver = HistoryDriver(hangs=True)
        handoff, _ = await self.forwarded(
            driver, HistoryStep(HistoryDirection.FORWARD), None
        )
        self.assertFalse(handoff.ending.done())
        self.assertTrue(driver.cancelled.is_set())


class ReportedFieldDriver:
    def __init__(self) -> None:
        self.field = FocusedField(True, False, DriverBox(10, 20, 300, 40), None)
        self.queries = 0

    async def forward_input(self, tab_id: str, event: ForwardedInput) -> None:
        return

    async def focused_field(self, tab_id: str) -> FocusedField:
        self.queries += 1
        return self.field


class FieldReportTests(unittest.IsolatedAsyncioTestCase):
    async def test_a_press_is_always_answered_and_other_input_only_on_a_change(
        self,
    ) -> None:
        driver = ReportedFieldDriver()
        handoff = Handoff("tab-1", "example.com", "Sign in")
        pending: asyncio.Queue[ViewerEvent] = asyncio.Queue()
        reports: list[dict[str, object]] = []

        async def report(message: dict[str, object]) -> None:
            reports.append(message)

        forwarder = asyncio.ensure_future(
            forward_viewer_input(
                cast("SemanticDriver", driver), handoff, pending, report
            )
        )
        point = DriverPoint(5, 6)
        steps: list[tuple[ForwardedInput, FocusedField | None]] = [
            (PointerTap(point), None),
            (PointerTap(point), None),
            (PanGesture(point, PanPhase.END, DriverPoint(0, 0)), None),
            (KeyStroke("Backspace", 1), None),
            (PointerPress(point, PointerButton.LEFT, pressed=False), None),
            (
                PanGesture(point, PanPhase.END, DriverPoint(0, 0)),
                FocusedField(True, False, DriverBox(10, 80, 300, 40), None),
            ),
        ]
        for query, (event, moved) in enumerate(steps, start=1):
            if moved is not None:
                driver.field = moved
            pending.put_nowait(event)
            async with asyncio.timeout(FORWARD_SECONDS):
                while driver.queries < query:
                    await asyncio.sleep(0)
            await asyncio.sleep(0)
        pending.put_nowait(None)
        await asyncio.wait_for(forwarder, FORWARD_SECONDS)
        self.assertEqual(
            [(True, 20), (True, 20), (True, 20), (False, 80)],
            [
                (message["pressed"], cast("dict[str, float]", message["rect"])["y"])
                for message in reports
            ],
        )


class PastedTextMessageTests(unittest.TestCase):
    def test_a_paste_keeps_its_line_breaks_and_tabs_up_to_its_bound(self) -> None:
        for text in (
            "hunter2",
            " spaced code ",
            "first line\nsecond\tcolumn\r\nthird é 🔑",
            "x" * MAX_PASTE_CHARS,
        ):
            with self.subTest(text=text[:20]):
                self.assertEqual(
                    PastedText(text),
                    parse_viewer_message(json.dumps({"type": "paste", "text": text})),
                )

    def test_a_paste_over_its_bound_or_with_other_controls_is_refused_whole(
        self,
    ) -> None:
        for text, miss in (
            ("x" * (MAX_PASTE_CHARS + 1), PasteMiss.TOO_LONG),
            ("🔑" * (MAX_PASTE_CHARS + 1), PasteMiss.TOO_LONG),
            ("code\x00", PasteMiss.CHARACTERS),
            ("\x1b[2J", PasteMiss.CHARACTERS),
            ("form\x0cfeed", PasteMiss.CHARACTERS),
            ("rub\x7fout", PasteMiss.CHARACTERS),
            ("lone\ud800", PasteMiss.CHARACTERS),
            ("\udfffreversed\ud83d", PasteMiss.CHARACTERS),
        ):
            with self.subTest(text=repr(text)[:20]):
                self.assertIs(
                    miss,
                    parse_viewer_message(json.dumps({"type": "paste", "text": text})),
                )

    def test_a_paste_of_paired_surrogates_is_one_character_each(self) -> None:
        payload = json.dumps({"type": "paste", "text": "🔑" * MAX_PASTE_CHARS})
        self.assertIn("\\ud83d\\udd11", payload)
        self.assertEqual(
            PastedText("🔑" * MAX_PASTE_CHARS), parse_viewer_message(payload)
        )

    def test_a_paste_says_whether_the_paste_chord_brought_it(self) -> None:
        for chord in (True, False):
            with self.subTest(chord=chord):
                self.assertEqual(
                    PastedText("hunter2", chord=chord),
                    parse_viewer_message(
                        json.dumps({"type": "paste", "text": "hunter2", "chord": chord})
                    ),
                )
        self.assertFalse(
            cast(
                "PastedText",
                parse_viewer_message('{"type": "paste", "text": "hunter2"}'),
            ).chord
        )
        for chord in (None, 1, "true", ["v"]):
            with self.subTest(chord=chord):
                self.assertIsNone(
                    parse_viewer_message(
                        json.dumps({"type": "paste", "text": "hunter2", "chord": chord})
                    )
                )
        self.assertIs(
            PasteMiss.TOO_LONG,
            parse_viewer_message(
                json.dumps(
                    {
                        "type": "paste",
                        "text": "x" * (MAX_PASTE_CHARS + 1),
                        "chord": True,
                    }
                )
            ),
        )

    def test_a_malformed_paste_message_is_dropped(self) -> None:
        for text in ("", None, 12345, ["hunter2"], {"text": "hunter2"}):
            with self.subTest(text=repr(text)[:20]):
                self.assertIsNone(
                    parse_viewer_message(json.dumps({"type": "paste", "text": text}))
                )
        self.assertIsNone(parse_viewer_message('{"type": "paste"}'))

    def test_a_paste_is_one_input_never_merged_or_replaced(self) -> None:
        point = DriverPoint(5, 6)
        pasted = PastedText("a\nb")
        for neighbour in (
            pasted,
            PastedText("c"),
            TextEntry("a"),
            KeyStroke("Enter"),
            KeyPress("Enter", True),
            PointerTap(point),
            PointerMove(point),
            path(1, 2),
            turn(4),
            pan(PanPhase.UPDATE, 4),
        ):
            with self.subTest(neighbour=neighbour):
                self.assertFalse(joins_run([pasted], neighbour))
                self.assertFalse(joins_run([neighbour], pasted))
                self.assertFalse(replaces_aim(pasted, neighbour))
        self.assertFalse(replaces_aim(PointerAim(point), pasted))
        self.assertIs(pasted, merged_run([pasted]))
        self.assertTrue(moves_focus(pasted))

    def test_a_paste_keeps_its_text_out_of_its_repr(self) -> None:
        self.assertNotIn("hunter2", repr(PastedText("hunter2")))


class FilledLoginMessageTests(unittest.TestCase):
    def test_a_fill_carries_any_of_its_values_up_to_their_bound(self) -> None:
        for message, login in (
            (
                {"username": "ada@example.com", "password": "c0rrect horse é"},
                FilledLogin("ada@example.com", "c0rrect horse é"),
            ),
            ({"username": "ada"}, FilledLogin(username="ada")),
            ({"password": " spaced 🔑 "}, FilledLogin(password=" spaced 🔑 ")),
            ({"code": "482193"}, FilledLogin(code="482193")),
            (
                {"password": "x" * MAX_FILL_CHARS, "selector": "#password"},
                FilledLogin(password="x" * MAX_FILL_CHARS),
            ),
        ):
            with self.subTest(message=sorted(message)):
                self.assertEqual(
                    login, parse_viewer_message(json.dumps({"type": "fill", **message}))
                )

    def test_a_fill_with_a_bad_or_no_value_is_refused_whole(self) -> None:
        for message in (
            {},
            {"selector": "#password", "x": 1, "y": 2},
            {"username": "ada", "password": ""},
            {"username": "ada", "password": "x" * (MAX_FILL_CHARS + 1)},
            {"username": "ada", "password": "tab\tbed"},
            {"username": "line\nbreak"},
            {"password": "nul\x00"},
            {"password": "rub\x7fout"},
            {"password": "next\x85line"},
            {"code": "\x1b[2J"},
            {"username": None},
            {"username": "ada", "password": 12345},
            {"password": ["hunter2"]},
            {"password": {"value": "hunter2"}},
        ):
            with self.subTest(message=sorted(message)):
                self.assertIsNone(
                    parse_viewer_message(json.dumps({"type": "fill", **message}))
                )

    def test_a_fill_is_one_input_never_merged_or_replaced(self) -> None:
        point = DriverPoint(5, 6)
        login = FilledLogin("ada", "hunter2")
        for neighbour in (
            login,
            FilledLogin(password="hunter3"),
            PastedText("a"),
            TextEntry("a"),
            KeyStroke("Enter"),
            KeyPress("Enter", True),
            PointerTap(point),
            PointerMove(point),
            path(1, 2),
            turn(4),
            pan(PanPhase.UPDATE, 4),
        ):
            with self.subTest(neighbour=neighbour):
                self.assertFalse(joins_run([login], neighbour))
                self.assertFalse(joins_run([neighbour], login))
                self.assertFalse(replaces_aim(login, neighbour))
        self.assertFalse(replaces_aim(PointerAim(point), login))
        self.assertIs(login, merged_run([login]))
        self.assertTrue(moves_focus(login))

    def test_a_fill_keeps_its_values_out_of_its_repr(self) -> None:
        shown = repr(FilledLogin("ada@example.com", "hunter2", "482193"))
        for secret in ("ada@example.com", "hunter2", "482193"):
            self.assertNotIn(secret, shown)


if __name__ == "__main__":
    unittest.main()
