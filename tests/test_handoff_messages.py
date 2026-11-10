from __future__ import annotations

import json
import unittest

from live_web.driver import (
    DriverPoint,
    KeyPress,
    PathPoint,
    PointerButton,
    PointerMove,
    PointerPath,
    PointerPress,
    TextEntry,
    WheelTurn,
)
from live_web.handoff import (
    FAST_POINTER_GAP_MS,
    MAX_PATH_POINTS,
    MAX_PATH_SPAN_MS,
    HandoffOutcome,
    joins_run,
    merged_run,
    motion_run,
    parse_viewer_message,
    wheel_run,
)
from live_web.registry import POINTER_COORDINATE_LIMIT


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
        self.assertIs(HandoffOutcome.DONE, parse_viewer_message('{"type": "done"}'))
        self.assertIs(
            HandoffOutcome.CANCELLED, parse_viewer_message('{"type": "cancel"}')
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
        ):
            with self.subTest(payload=payload[:60]):
                self.assertIsNone(parse_viewer_message(payload))


if __name__ == "__main__":
    unittest.main()
