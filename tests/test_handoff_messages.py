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
    motion_run,
    parse_viewer_message,
)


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

    def test_a_backlog_runs_in_order_at_no_more_than_a_fast_pointers_gap(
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
            (0.0, gap, 2 * gap, 3 * gap, 4 * gap, 4 * gap + 0.4),
            tuple(sample.at_ms for sample in run.points),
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
        ):
            with self.subTest(payload=payload[:60]):
                self.assertIsNone(parse_viewer_message(payload))


if __name__ == "__main__":
    unittest.main()
