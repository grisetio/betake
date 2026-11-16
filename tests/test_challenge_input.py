from __future__ import annotations

import unittest

from betake.challenge_input import (
    WIDGET_CHECKBOX_INSET,
    WIDGET_CHECKBOX_SIDE,
    WIDGET_FRAME_URL,
    widget_checkbox_box,
)

TURNSTILE_URL = (
    "https://challenges.cloudflare.com/cdn-cgi/challenge-platform/h/b/turnstile/if/"
    "ov2/av0/rcv0/0/abc12/3x00000000000000000000FF/light/fbE/normal/auto/"
)
WIDGET_BOX = {"x": 8.0, "y": 100.0, "width": 300.0, "height": 65.0}


class WidgetCheckboxBoxTests(unittest.TestCase):
    def test_the_checkbox_sits_at_the_widgets_inset_centred_vertically(self) -> None:
        self.assertEqual(
            {
                "x": WIDGET_BOX["x"] + WIDGET_CHECKBOX_INSET,
                "y": WIDGET_BOX["y"]
                + (WIDGET_BOX["height"] - WIDGET_CHECKBOX_SIDE) / 2,
                "width": WIDGET_CHECKBOX_SIDE,
                "height": WIDGET_CHECKBOX_SIDE,
            },
            widget_checkbox_box(WIDGET_BOX),
        )

    def test_a_widget_too_small_to_hold_the_checkbox_has_none(self) -> None:
        narrow = {
            **WIDGET_BOX,
            "width": WIDGET_CHECKBOX_INSET + WIDGET_CHECKBOX_SIDE - 1,
        }
        short = {**WIDGET_BOX, "height": WIDGET_CHECKBOX_SIDE - 1}

        self.assertIsNone(widget_checkbox_box(narrow))
        self.assertIsNone(widget_checkbox_box(short))

    def test_only_the_challenge_platforms_turnstile_frame_is_a_widget(self) -> None:
        self.assertIsNotNone(WIDGET_FRAME_URL.match(TURNSTILE_URL))
        self.assertIsNone(
            WIDGET_FRAME_URL.match("https://ads.example/turnstile/if/frame")
        )


if __name__ == "__main__":
    unittest.main()
