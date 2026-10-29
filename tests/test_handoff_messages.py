from __future__ import annotations

import unittest

from live_web.driver import (
    DriverPoint,
    KeyPress,
    PointerButton,
    PointerMove,
    PointerPress,
    TextEntry,
    WheelTurn,
)
from live_web.handoff import HandoffOutcome, parse_viewer_message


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
        ):
            with self.subTest(payload=payload[:60]):
                self.assertIsNone(parse_viewer_message(payload))


if __name__ == "__main__":
    unittest.main()
