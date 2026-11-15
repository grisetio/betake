from __future__ import annotations

import importlib.util
import json
import os
import queue
import subprocess
import tempfile
import threading
import unittest
from contextlib import ExitStack
from pathlib import Path
from typing import IO, cast

from tests.handoff_viewer_support import wait_until
from tests.phone_viewer_support import (
    CONNECTED,
    CONTROLS_ENABLED,
    ENDED,
    ENDED_SECONDS,
    FIELD_WANTED,
    FITTED,
    INPUT_TIMEOUT,
    PhoneBrowser,
)

VIEW_PACKAGE = Path(__file__).resolve().parent.parent / "tailnet/internal/view"
FRAME_WIDTH = 1280
TEXT_FIELD = (400, 300, 300, 40)
MOVED_FIELD = (200, 150, 240, 50)
VIEW_HOST = "view.example.ts.net"
BUILD_TIMEOUT = 600


def _lines(stream: IO[str], into: queue.Queue[dict[str, object]]) -> None:
    for line in stream:
        if line.startswith("{"):
            into.put(json.loads(line))


@unittest.skipUnless(
    os.environ.get("BETAKE_CHROME_PHONE") == "1",
    "set BETAKE_CHROME_PHONE=1 to drive the tailnet view in Chrome as a Pixel 7",
)
@unittest.skipUnless(
    importlib.util.find_spec("playwright"), "playwright is not installed"
)
class TailnetPhoneViewerTests(PhoneBrowser, unittest.TestCase):
    def setUp(self) -> None:
        self._stack = ExitStack()
        self.addCleanup(self._stack.close)
        build = Path(self._stack.enter_context(tempfile.TemporaryDirectory()))
        binary = build / "view.test"
        subprocess.run(
            ["go", "test", "-c", "-o", str(binary), "."],
            cwd=VIEW_PACKAGE,
            check=True,
            timeout=BUILD_TIMEOUT,
        )
        self.server = subprocess.Popen(
            [str(binary), "-test.run", "^TestServeTheFramesViewToAPhoneBrowser$"],
            cwd=VIEW_PACKAGE,
            env={**os.environ, "BETAKE_VIEW_PHONE": "1"},
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        )
        assert self.server.stdin is not None and self.server.stdout is not None
        self._stack.callback(self.server.stdout.close)
        self._stack.callback(self.server.wait, timeout=INPUT_TIMEOUT)
        self._stack.callback(self.server.stdin.close)
        self.lines: queue.Queue[dict[str, object]] = queue.Queue()
        threading.Thread(
            target=_lines, args=(self.server.stdout, self.lines), daemon=True
        ).start()
        serving = self.lines.get(timeout=INPUT_TIMEOUT)
        self.assertEqual("serving", serving["type"])
        self.inputs: list[dict[str, object]] = []
        self.url = str(serving["url"])
        self.open_phone(
            self._stack,
            self.url,
            arguments=(
                f"--host-resolver-rules=MAP {VIEW_HOST}:443 127.0.0.1:{serving['port']}",
            ),
            ignore_https_errors=True,
        )

    def received(self) -> list[dict[str, object]]:
        while True:
            try:
                line = self.lines.get_nowait()
            except queue.Empty:
                return self.inputs
            message = line["message"]
            assert isinstance(message, dict)
            self.inputs.append(message)

    def wait_for(self, kind: str, count: int = 1) -> list[dict[str, object]]:
        wait_until(
            lambda: sum(entry["type"] == kind for entry in self.received()) >= count,
            INPUT_TIMEOUT,
        )
        return [entry for entry in self.received() if entry["type"] == kind]

    def close_handoff(self, outcome: str) -> None:
        assert self.server.stdin is not None
        self.server.stdin.write(json.dumps({"close": outcome}) + "\n")
        self.server.stdin.flush()

    def report(self, **field: object) -> None:
        assert self.server.stdin is not None
        self.server.stdin.write(json.dumps({"type": "field", **field}) + "\n")
        self.server.stdin.flush()

    def test_the_view_reconnects_by_itself_after_its_socket_drops(self) -> None:
        self.assertIn("Reconnecting…", self.drop_socket_and_reconnect())
        self.tap_at(self.surface_point(0.5, 0.5))
        self.wait_for("tap")

    def test_a_view_away_when_the_handoff_ends_says_it_ended(self) -> None:
        self.assertEqual(("Reconnecting…", False), self.lose_socket_and_stay_away())
        self.close_handoff("closed")
        wait_until(lambda: self.page.evaluate(ENDED), ENDED_SECONDS)
        self.assertFalse(self.page.evaluate(CONTROLS_ENABLED))

    def test_a_replaced_view_stops_until_it_is_reloaded(self) -> None:
        self.until(CONNECTED)
        second = self.new_page(self.url)
        self.until(CONNECTED, second)
        self.until(
            "document.getElementById('status').textContent.startsWith('Opened in another')"
        )
        self.assertFalse(self.page.evaluate(CONTROLS_ENABLED))
        sockets = self.page.evaluate("window.__sockets.length")
        self.page.wait_for_timeout(3000)
        self.assertEqual(sockets, self.page.evaluate("window.__sockets.length"))
        self.until(CONNECTED, second)
        self.page.reload()
        self.until(CONNECTED)
        self.until(FITTED)
        self.until(
            "document.getElementById('status').textContent.startsWith('Opened in another')",
            second,
        )
        self.tap_at(self.surface_point(0.5, 0.5))
        self.wait_for("tap")

    def test_gestures_reach_the_broker_through_the_frames_view(self) -> None:
        self.assertAlmostEqual(
            self.page.evaluate("innerWidth"), self.stage()["width"], delta=1
        )
        self.tap_at(self.surface_point(0.5, 0.5))
        tap = self.wait_for("tap")[0]
        self.assertEqual(["left", 1], [tap["button"], tap["clicks"]])
        self.assertAlmostEqual(FRAME_WIDTH / 2, cast("float", tap["x"]), delta=4)
        self.assertFalse(self.keyboard_focused())

        dragged = self.drag_up(self.surface_point(0.5, 0.8))
        wait_until(
            lambda: any(
                entry["type"] == "pan" and entry["phase"] == "end"
                for entry in self.received()
            ),
            INPUT_TIMEOUT,
        )
        pans = self.wait_for("pan")
        self.assertEqual(["begin", "end"], [pans[0]["phase"], pans[-1]["phase"]])
        travelled = sum(cast("float", pan["dy"]) for pan in pans)
        self.assertGreater(travelled, dragged * FRAME_WIDTH / self.stage()["width"])

    def test_a_tap_ripples_under_the_finger_without_taking_input(self) -> None:
        self.assert_taps_ripple_under_the_finger(self)
        self.wait_for("tap", 2)

    def test_one_finger_aims_on_touch_down_where_its_tap_lands(self) -> None:
        point = self.surface_point(0.25, 0.25)
        self.touch("touchStart", point)
        aim = self.wait_for("aim")[0]
        self.assertEqual([], self.wait_for("tap", 0))
        self.touch("touchEnd", None)
        self.tap_at(point)
        tap, double = self.wait_for("tap", 2)
        self.assertEqual((aim["x"], aim["y"]), (tap["x"], tap["y"]))
        self.assertEqual({"type", "x", "y"}, set(aim))
        self.assertEqual([1, 2], [tap["clicks"], double["clicks"]])
        self.page.wait_for_timeout(200)
        self.assertEqual(1, len(self.wait_for("aim")))

    def test_a_second_finger_does_not_aim(self) -> None:
        first = self.surface_point(0.3, 0.5)
        second = self.surface_point(0.7, 0.5)
        self.fingers("touchStart", (first,))
        aim = self.wait_for("aim")[0]
        self.fingers("touchStart", (first, second))
        self.fingers("touchMove", (first, (second[0] + 40, second[1])))
        self.fingers("touchEnd", ())
        self.page.wait_for_timeout(200)
        self.assertEqual([aim], self.wait_for("aim"))
        self.assertEqual([], self.wait_for("tap", 0))

    def test_the_area_is_reported_on_connect_and_rotation_but_not_for_the_keyboard(
        self,
    ) -> None:
        connected = self.wait_for("area")[0]
        self.assertEqual(self.page.evaluate("innerWidth"), connected["width"])
        self.assertEqual(
            round(self.surface()["height"]), cast("int", connected["height"])
        )
        portrait = self.open_keyboard_resizing_the_page()
        self.close_keyboard(portrait)
        self.assertEqual(1, len(self.wait_for("area")))
        self.rotate(portrait)
        rotated = self.wait_for("area", 2)[1]
        self.assertEqual(portrait["height"], rotated["width"])
        self.assertLess(
            cast("int", rotated["height"]), cast("int", connected["height"])
        )

    def test_a_paste_reaches_the_broker_as_one_paste_with_its_line_breaks(
        self,
    ) -> None:
        self.page.click("#keyboard")
        text = "first line\r\nsecond\tline\n"
        self.assertFalse(self.paste(text))
        self.assertEqual([text], [entry["text"] for entry in self.wait_for("paste")])
        self.page.wait_for_timeout(200)
        self.assertEqual(
            [{"type": "paste", "text": text}],
            [
                entry
                for entry in self.received()
                if entry["type"] in {"paste", "text", "key", "keydown"}
            ],
        )

    def report_field(self, box: tuple[float, float, float, float]) -> None:
        x, y, width, height = box
        self.report(
            editable=True,
            password=False,
            rect={"x": x, "y": y, "width": width, "height": height},
            caret={"x": x + 10, "y": y + 10, "width": 0, "height": height - 20},
        )

    def sent(self) -> list[dict[str, object]]:
        self.page.wait_for_timeout(300)
        return [
            entry for entry in self.received() if entry["type"] not in {"aim", "area"}
        ]

    def test_a_keyboard_the_browser_hands_back_unasked_waits_to_be_reopened(
        self,
    ) -> None:
        self.report_field(TEXT_FIELD)
        self.until(FIELD_WANTED)
        self.page.click("#keyboard")
        self.hand_focus_back_unasked()
        self.assert_the_keyboard_is_shown_closed_until_reopened(self)
        self.assertEqual("Backspace", self.wait_for("key")[0]["key"])

    def test_the_field_input_follows_reports_through_the_frames_view(self) -> None:
        self.assert_field_input_idle(self)
        self.report_field(TEXT_FIELD)
        self.assert_field_input_over(self, TEXT_FIELD, FRAME_WIDTH)
        self.report_field(MOVED_FIELD)
        self.assert_field_input_over(self, MOVED_FIELD, FRAME_WIDTH)
        self.pinch_out(self.field_point(0.5, 0.5))
        self.until(
            "document.getElementById('stage').getBoundingClientRect().width"
            " > innerWidth * 1.5"
        )
        self.assert_field_input_over(self, MOVED_FIELD, FRAME_WIDTH)
        self.report(editable=False, password=False, rect=None, caret=None)
        self.assert_field_input_idle(self)

    def test_a_long_press_on_the_field_leaves_paste_to_the_system_menu(
        self,
    ) -> None:
        self.report_field(TEXT_FIELD)
        self.assert_field_input_over(self, TEXT_FIELD, FRAME_WIDTH)
        self.hold_clipboard("not pasted")
        self.record_native_events()
        self.long_press(self.field_point(0.5, 0.5))
        self.assertEqual([], self.sent())
        self.assertEqual(["pointerdown", "keys", False], self.native_events()[0])
        self.assertFalse(self.paste("pasted"))
        self.assertEqual([{"type": "paste", "text": "pasted"}], self.sent())

    def test_a_tap_on_the_field_reaches_the_tab_there_and_opens_the_keyboard(
        self,
    ) -> None:
        self.report_field(TEXT_FIELD)
        self.assert_field_input_over(self, TEXT_FIELD, FRAME_WIDTH)
        point = self.field_point(0.1, 0.5)
        stage = self.stage()
        scale = stage["width"] / FRAME_WIDTH
        self.record_native_events()
        self.tap_at(point)
        tap = self.wait_for("tap")[0]
        self.assertAlmostEqual(
            (point[0] - stage["x"]) / scale, cast("float", tap["x"]), delta=2
        )
        self.assertAlmostEqual(
            (point[1] - stage["y"]) / scale, cast("float", tap["y"]), delta=2
        )
        self.until("document.activeElement.id === 'keys'")
        self.assertEqual(
            [["pointerdown", "keys", False], ["mousedown", "keys", False]],
            self.native_events(),
        )

    def test_typing_and_field_reports_work_through_the_frames_view(self) -> None:
        self.page.click("#keyboard")
        self.assertTrue(self.keyboard_focused())
        self.android_type("hello")
        self.assertEqual("hello", self.wait_for("text")[0]["text"])
        self.input_event("deleteContentBackward")
        self.input_event("insertLineBreak")
        keys = self.wait_for("key", 2)
        self.assertEqual(["Backspace", "Enter"], [key["key"] for key in keys])

        self.report(
            editable=True,
            password=True,
            rect={"x": 400, "y": 300, "width": 300, "height": 40},
            caret={"x": 410, "y": 310, "width": 0, "height": 20},
        )
        self.until("document.getElementById('keys').type === 'password'")
        self.until(
            "document.getElementById('stage').getBoundingClientRect().width"
            " > innerWidth + 1"
        )
        self.report(editable=False, password=False, rect=None, caret=None)
        self.until("document.activeElement.id !== 'keys'")
        self.until("document.getElementById('keys').type === 'text'")

    def test_a_login_report_shows_a_login_form_whose_fill_is_one_message(
        self,
    ) -> None:
        self.page.click("#keyboard")
        self.report(
            editable=True,
            password=True,
            rect={"x": 400, "y": 300, "width": 300, "height": 40},
            caret={"x": 410, "y": 310, "width": 0, "height": 20},
            login="current-password",
            paired=True,
        )
        self.until(
            "document.getElementById('keys').getAttribute('autocomplete')"
            " === 'current-password'"
        )
        surface = self.login_surface()
        self.assertEqual(("form", True), (surface["form"], surface["focused"]))
        self.assertEqual(
            [
                ("username", "text", "username", True),
                ("keys", "password", "current-password", True),
                ("password", "password", "current-password", False),
            ],
            [
                (f["name"], f["type"], f["autocomplete"], f["enabled"])
                for f in surface["fields"]
            ],
        )
        self.fill([("username", "ada@example.com"), ("keys", "c0rrect horse é")])
        self.assertEqual(
            [
                {
                    "type": "fill",
                    "username": "ada@example.com",
                    "password": "c0rrect horse é",
                }
            ],
            self.wait_for("fill"),
        )
        self.android_type("hello")
        self.assertEqual("hello", self.wait_for("text")[0]["text"])
        self.page.wait_for_timeout(200)
        self.assertEqual(
            ["fill", "text"],
            [
                entry["type"]
                for entry in self.received()
                if entry["type"] in {"fill", "paste", "text", "key", "keydown"}
            ],
        )
        self.assertEqual(
            ["", "", ""], [f["value"] for f in self.login_surface()["fields"]]
        )


if __name__ == "__main__":
    unittest.main()
