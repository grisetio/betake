from __future__ import annotations

import asyncio
import importlib.util
import io
import os
import tempfile
import time
import unittest
from contextlib import ExitStack
from pathlib import Path
from typing import cast

from PIL import Image

from betake.broker import Broker
from betake.driver import (
    NO_FOCUSED_FIELD,
    DriverBox,
    DriverFrame,
    FilledLogin,
    FocusedField,
    KeyPress,
    KeyStroke,
    LoginRole,
    PanGesture,
    PanPhase,
    PastedText,
    PointerAim,
    PointerButton,
    PointerPath,
    PointerPress,
    PointerTap,
    TextEntry,
    WindowRoom,
    WindowSize,
)
from betake.firefox_handoff import NOT_PASTED_DETAIL
from betake.journal import SQLiteJournal
from betake.protocol.errors import INVALID_TARGET, ProtocolError
from tests.broker_client import (
    open_command_request,
    receive_message,
    result_of,
)
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
    open_initial_tab,
)
from tests.handoff_viewer_support import wait_until
from tests.phone_viewer_support import (
    CONNECTED,
    ENDED,
    ENDED_SECONDS,
    ENDING_CONTROLS,
    FIELD_WANTED,
    FITTED,
    HISTORY_ENTRIES,
    INPUT_TIMEOUT,
    QUIET_SECONDS,
    TAKEN_BACK,
    Box,
    PhoneBrowser,
)

TOO_LONG = "Not pasted: a paste can hold at most 2,048 characters."
UNPASTABLE = "Not pasted: the copied text holds characters a page cannot take."
EMPTY = "Not pasted: only text can be pasted here."
NOT_TAKEN = (
    "The paste did not reach the page. Click or tap the field, then paste again."
)
FRAME_WIDTH = 1280
FRAME_HEIGHT = 720
TEXT_FIELD = (400, 300, 300, 40)
MOVED_FIELD = (200, 150, 240, 50)
ROOM = WindowRoom(WindowSize(1440, 900), WindowSize(0, 86), 1004)
USERNAME = "ada@example.com"
PASSWORD = "c0rrect horse é"
ENTERED = (TextEntry, PastedText, KeyStroke, KeyPress, FilledLogin)
SUBMITS_SCRIPT = """
() => {
  window.__submits = 0;
  addEventListener("submit", () => { window.__submits += 1; }, true);
}
"""
SUBMITTED_SCRIPT = """
() => ({ submits: window.__submits, stayed: window.__submits !== undefined })
"""
UNFINISHED_COMPOSITION_SCRIPT = """
() => {
  const keys = document.getElementById("keys");
  keys.dispatchEvent(new CompositionEvent("compositionstart", { data: "" }));
  keys.dispatchEvent(new InputEvent("beforeinput", {
    inputType: "insertCompositionText", data: "", bubbles: true, cancelable: true
  }));
  keys.dispatchEvent(new CompositionEvent("compositionend", { data: "" }));
}
"""
LOGIN_SHOWN_SCRIPT = """
([autocomplete, partners]) => {
  const keys = document.getElementById("keys");
  const enabled = [...keys.form.elements]
    .filter((input) => input !== keys && !input.disabled)
    .map((input) => input.name);
  return keys.getAttribute("autocomplete") === autocomplete
    && JSON.stringify(enabled) === JSON.stringify(partners);
}
"""


def _jpeg() -> bytes:
    output = io.BytesIO()
    Image.new("RGB", (FRAME_WIDTH, FRAME_HEIGHT), (40, 90, 160)).save(output, "JPEG")
    return output.getvalue()


@unittest.skipUnless(
    os.environ.get("BETAKE_CHROME_PHONE") == "1",
    "set BETAKE_CHROME_PHONE=1 to drive the viewer in Chrome as a Pixel 7",
)
@unittest.skipUnless(
    importlib.util.find_spec("playwright"), "playwright is not installed"
)
class PhoneViewerTests(PhoneBrowser, unittest.TestCase):
    frame_width = FRAME_WIDTH

    def setUp(self) -> None:
        self._stack = ExitStack()
        self.addCleanup(self._stack.close)
        root = Path(self._stack.enter_context(tempfile.TemporaryDirectory()))
        self.driver = FakeDriver(url="https://accounts.example.com/login")
        self.driver.streamed_frame = DriverFrame(_jpeg(), FRAME_WIDTH, FRAME_HEIGHT)
        self.driver.room = ROOM
        broker = Broker(
            root / "broker.sock",
            driver=self.driver,
            journal_factory=lambda: SQLiteJournal.open(root / "journal"),
            person_active_seconds=0.0,
            serve_view_on_loopback=True,
        )
        self.running = self._stack.enter_context(RunningBroker(broker))
        self.tab = open_initial_tab(broker.socket_path, session="agent")
        connection = open_command_request(
            broker.socket_path,
            session="agent",
            request_id="phone-handoff",
            operation="tab.handoff",
            arguments={"reason": "Sign in with your password"},
            timeout=30,
        )
        self._stack.callback(connection.close)
        self.assertEqual("accepted", receive_message(connection)["type"])
        self.url = cast("str", result_of(receive_message(connection))["link"])

        self.open_phone(self._stack, self.url)

    def place_field(self, box: Box, caret: Box) -> None:
        self.driver.focused = FocusedField(
            editable=True, password=False, box=DriverBox(*box), caret=DriverBox(*caret)
        )

    def answer(self, kind: str) -> None:
        return

    def take_back(self) -> None:
        connection = open_command_request(
            self.running.broker.socket_path,
            session="agent",
            request_id="phone-take-back",
            operation="tab.take_back",
            arguments={},
            timeout=30,
        )
        with connection:
            self.assertEqual("accepted", receive_message(connection)["type"])
            self.assertEqual(
                "taken_back", result_of(receive_message(connection))["outcome"]
            )

    def close_tab(self) -> None:
        asyncio.run_coroutine_threadsafe(
            self.driver.emit_page_closed(self.tab), self.running.loop
        ).result(INPUT_TIMEOUT)

    def forwarded(self) -> list[object]:
        return [event for _, event in self.driver.forwarded_inputs]

    def wait_for(self, kind: type, count: int = 1) -> list[object]:
        wait_until(
            lambda: sum(isinstance(event, kind) for event in self.forwarded()) >= count,
            INPUT_TIMEOUT,
        )
        return [event for event in self.forwarded() if isinstance(event, kind)]

    def test_the_view_reconnects_by_itself_after_its_socket_drops(self) -> None:
        self.assertIn("Reconnecting…", self.drop_socket_and_reconnect())
        self.tap_at(self.surface_point(0.5, 0.5))
        self.wait_for(PointerTap)

    def test_an_open_view_without_ending_controls_says_the_agent_took_the_tab(
        self,
    ) -> None:
        self.until(CONNECTED)
        self.assertFalse(self.page.evaluate(ENDING_CONTROLS))
        self.take_back()
        wait_until(lambda: self.page.evaluate(TAKEN_BACK), ENDED_SECONDS)

    def test_a_view_away_when_the_handoff_ends_says_it_ended(self) -> None:
        self.assertEqual(("Reconnecting…", True), self.lose_socket_and_stay_away())
        self.close_tab()
        wait_until(lambda: self.page.evaluate(ENDED), ENDED_SECONDS)
        self.assertFalse(self.page.evaluate(ENDING_CONTROLS))

    def test_a_replaced_view_stops_until_it_is_reloaded(self) -> None:
        self.until(CONNECTED)
        second = self.new_page(self.url)
        self.until(CONNECTED, second)
        self.until(
            "document.getElementById('status').textContent.startsWith('Opened in another')"
        )
        self.assertFalse(self.page.evaluate(ENDING_CONTROLS))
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
        self.wait_for(PointerTap)

    def test_the_picture_fills_the_phone_width_under_a_compact_toolbar(self) -> None:
        surface = self.surface()
        stage = self.stage()
        width = self.page.evaluate("innerWidth")
        self.assertAlmostEqual(width, stage["width"], delta=1)
        self.assertAlmostEqual(surface["y"], stage["y"], delta=1)
        self.assertLess(surface["y"], 120)
        for control in ("keyboard", "right", "fit", "dismiss"):
            self.assertTrue(self.page.is_visible(f"#{control}"), control)
        self.page.click("#dismiss")
        self.assertFalse(self.page.is_visible(".limits"))

    def directions(self) -> list[str]:
        return [direction.value for _, direction, _ in self.driver.history_calls]

    def taps(self) -> int:
        return sum(isinstance(event, PointerTap) for event in self.forwarded())

    def test_the_browsers_back_and_forward_step_the_tab_and_keep_the_view(
        self,
    ) -> None:
        self.arm_history_with_a_tap()
        self.assert_browser_history_steps_the_tab(self, self.directions)

    def test_before_the_first_touch_a_phones_back_steps_the_tab_and_keeps_the_view(
        self,
    ) -> None:
        self.assert_close_requests_step_the_tab_until_the_first_touch(
            self, self.directions
        )

    def test_before_the_first_touch_a_jump_over_the_views_entries_is_one_step(
        self,
    ) -> None:
        self.assert_a_jump_before_the_first_touch_is_one_step(self, self.directions)

    def test_a_desktop_close_request_before_the_first_click_steps_nothing(
        self,
    ) -> None:
        self.assert_a_desktop_close_request_steps_nothing(self, self.directions)

    def test_bursts_of_steps_stay_in_the_view_and_never_overstep(self) -> None:
        self.assert_bursts_stay_in_the_view_and_never_overstep(self, self.directions)

    def test_once_the_handoff_ends_back_leaves_the_view(self) -> None:
        self.assert_back_leaves_the_view_once_the_handoff_ends(self, self.take_back)

    def test_a_replaced_desktop_view_lets_back_leave_it(self) -> None:
        self.assert_back_leaves_a_replaced_desktop_view(self)

    def test_a_view_that_cannot_add_history_entries_still_starts(self) -> None:
        self.assert_a_view_whose_history_fails_still_works(self, 0, self.taps)

    def test_a_view_that_cannot_arm_its_history_entries_lets_back_leave(
        self,
    ) -> None:
        self.assert_a_view_whose_history_fails_still_works(
            self, HISTORY_ENTRIES, self.taps
        )

    def test_a_desktop_browsers_history_steps_the_tab_and_its_chord_is_not_typed(
        self,
    ) -> None:
        page = self.open_desktop()
        self.assertEqual([False], self.press_history_chord(page))
        time.sleep(QUIET_SECONDS)
        self.assertFalse(
            any(
                isinstance(event, KeyPress) and event.key in {"[", "ArrowLeft"}
                for event in self.forwarded()
            )
        )
        chorded = len(self.directions())
        self.assert_browser_history_steps_the_tab(
            self, lambda: self.directions()[chorded:], page
        )

    def test_the_fitted_page_ends_inside_the_phone_screen(self) -> None:
        wait_until(lambda: len(self.driver.window_sizes) == 1, INPUT_TIMEOUT)
        _, fitted = self.driver.window_sizes[0]
        assert fitted is not None
        surface = self.surface()
        page_width = fitted.width - ROOM.chrome.width
        page_height = fitted.height - ROOM.chrome.height
        shown_height = page_height * surface["width"] / page_width
        self.assertLessEqual(shown_height, surface["height"])
        self.assertGreater(shown_height, surface["height"] / 2)

    def test_the_window_follows_the_phone_on_rotation_but_not_its_keyboard(
        self,
    ) -> None:
        wait_until(lambda: len(self.driver.window_sizes) == 1, INPUT_TIMEOUT)
        portrait = self.open_keyboard_resizing_the_page()
        self.close_keyboard(portrait)
        self.assertEqual(1, len(self.driver.window_sizes))
        self.rotate(portrait)
        wait_until(lambda: len(self.driver.window_sizes) == 2, INPUT_TIMEOUT)
        upright, turned = (size for _, size in self.driver.window_sizes)
        assert upright is not None and turned is not None
        self.assertGreater(upright.height, upright.width)
        self.assertGreater(turned.width, turned.height)

    def test_a_tap_clicks_without_raising_the_keyboard(self) -> None:
        self.tap_at(self.surface_point(0.5, 0.5))
        tap = cast("PointerTap", self.wait_for(PointerTap)[0])
        self.assertEqual(PointerButton.LEFT, tap.button)
        self.assertEqual(1, tap.clicks)
        self.assertAlmostEqual(FRAME_WIDTH / 2, tap.point.x, delta=4)
        self.assertAlmostEqual(FRAME_HEIGHT / 2, tap.point.y, delta=4)
        self.assertFalse(
            self.keyboard_focused(),
        )

    def test_a_tap_ripples_under_the_finger_without_taking_input(self) -> None:
        self.assert_taps_ripple_under_the_finger(self)
        self.wait_for(PointerTap, 2)

    def test_one_finger_aims_on_touch_down_where_its_tap_lands(self) -> None:
        self.touch("touchStart", self.surface_point(0.25, 0.25))
        aim = cast("PointerAim", self.wait_for(PointerAim)[0])
        self.touch("touchEnd", None)
        tap = cast("PointerTap", self.wait_for(PointerTap)[0])
        self.assertEqual(aim.point, tap.point)

    def test_a_double_tap_double_clicks_and_the_toggle_right_clicks(self) -> None:
        point = self.surface_point(0.25, 0.25)
        self.tap_at(point)
        self.tap_at(point)
        taps = cast("list[PointerTap]", self.wait_for(PointerTap, 2))
        self.assertEqual([1, 2], [tap.clicks for tap in taps])
        self.assertEqual(taps[0].point, taps[1].point)
        self.page.click("#right")
        self.page.wait_for_timeout(400)
        self.tap_at(self.surface_point(0.75, 0.75))
        right = cast("PointerTap", self.wait_for(PointerTap, 3)[2])
        self.assertEqual(PointerButton.RIGHT, right.button)

    def test_mouse_events_a_browser_derives_from_a_tap_are_not_sent_again(
        self,
    ) -> None:
        point = self.surface_point(0.5, 0.5)
        self.tap_at(point)
        self.touch_mouse(point)
        self.wait_for(PointerTap)
        self.page.wait_for_timeout(300)
        self.assertEqual(
            [PointerTap],
            [
                type(event)
                for event in self.forwarded()
                if not isinstance(event, PointerAim)
            ],
        )
        self.assertFalse(self.keyboard_focused())

    def test_a_mouse_click_right_after_a_tap_is_sent(self) -> None:
        self.tap_at(self.surface_point(0.3, 0.3))
        self.wait_for(PointerTap)
        self.page.mouse.click(*self.surface_point(0.6, 0.6))
        presses = self.wait_for(PointerPress, 2)
        self.assertEqual(
            [True, False], [cast("PointerPress", press).pressed for press in presses]
        )

    def test_a_one_finger_drag_pans_the_page_with_momentum(self) -> None:
        dragged = self.drag_up(self.surface_point(0.5, 0.8))
        wait_until(
            lambda: any(
                isinstance(event, PanGesture) and event.phase is PanPhase.END
                for event in self.forwarded()
            ),
            INPUT_TIMEOUT,
        )
        pans = [event for event in self.forwarded() if isinstance(event, PanGesture)]
        self.assertIs(PanPhase.BEGIN, pans[0].phase)
        self.assertIs(PanPhase.END, pans[-1].phase)
        dragged *= FRAME_WIDTH / self.stage()["width"]
        travelled = sum(pan.delta.y for pan in pans)
        self.assertGreater(travelled, dragged)
        self.assertTrue(all(pan.point == pans[0].point for pan in pans))
        self.assertFalse(
            any(isinstance(event, PointerTap) for event in self.forwarded())
        )

    def mouse(self, kind: str, point: tuple[float, float], buttons: int) -> None:
        self.cdp.send(
            "Input.dispatchMouseEvent",
            {
                "type": kind,
                "x": point[0],
                "y": point[1],
                "button": "left",
                "buttons": buttons,
                "clickCount": 1,
            },
        )

    def test_a_mouse_presses_where_its_path_ends_between_whole_pixels(self) -> None:
        x, y = self.surface_point(0.4, 0.4)
        self.mouse("mouseMoved", (x + 0.3, y + 0.3), 0)
        self.mouse("mouseMoved", (x + 2.7, y + 2.6), 0)
        self.mouse("mousePressed", (x + 2.7, y + 2.6), 1)
        self.mouse("mouseReleased", (x + 2.7, y + 2.6), 0)
        presses = cast("list[PointerPress]", self.wait_for(PointerPress, 2))
        paths = [event for event in self.forwarded() if isinstance(event, PointerPath)]
        end = paths[-1].points[-1].point
        self.assertNotEqual(round(end.x), end.x)
        self.assertEqual([True, False], [press.pressed for press in presses])
        self.assertEqual([end, end], [press.point for press in presses])

    def test_android_typing_reaches_the_broker_as_text_and_keys(self) -> None:
        self.page.click("#keyboard")
        self.assertTrue(self.keyboard_focused())
        self.android_type("hello")
        text = cast("TextEntry", self.wait_for(TextEntry)[0])
        self.assertEqual("hello", text.text)
        self.input_event("deleteContentBackward")
        self.input_event("insertLineBreak")
        strokes = cast("list[KeyStroke]", self.wait_for(KeyStroke, 2))
        self.assertEqual(["Backspace", "Enter"], [stroke.key for stroke in strokes])
        self.assertFalse(any(isinstance(event, KeyPress) for event in self.forwarded()))
        self.assertEqual(
            "", self.page.evaluate("document.getElementById('keys').value")
        )

    def test_a_paste_reaches_the_broker_as_one_paste_with_its_line_breaks(
        self,
    ) -> None:
        self.page.click("#keyboard")
        text = "first line\r\nsecond\tline\n"
        self.assertFalse(self.paste(text))
        self.assertFalse(self.paste("hunter2", "insertFromPaste"))
        self.assertEqual(
            [PastedText(text), PastedText("hunter2")], self.wait_for(PastedText, 2)
        )
        self.page.wait_for_timeout(200)
        self.assertEqual([PastedText(text), PastedText("hunter2")], self.forwarded())
        self.assertEqual(
            "", self.page.evaluate("document.getElementById('keys').value")
        )
        self.assertIsNone(self.notice())

    def test_a_paste_the_tab_cannot_take_is_refused_with_its_reason_alone(
        self,
    ) -> None:
        self.page.click("#keyboard")
        for text, shown in (
            ("x" * 2049, TOO_LONG),
            ("🔑" * 2049, TOO_LONG),
            ("lone\ud800", UNPASTABLE),
            ("\udc00reversed\ud83d", UNPASTABLE),
            ("", EMPTY),
        ):
            with self.subTest(shown=shown, length=len(text)):
                self.assertFalse(self.paste(text))
                self.assertEqual(shown, self.notice())
        self.assertFalse(self.paste("🔑" * 2048))
        self.assertEqual([PastedText("🔑" * 2048)], self.wait_for(PastedText))
        self.page.wait_for_timeout(200)
        self.assertEqual([PastedText("🔑" * 2048)], self.forwarded())

    def test_control_characters_in_a_paste_become_spaces_as_typed_text_does(
        self,
    ) -> None:
        self.page.click("#keyboard")
        self.assertFalse(self.paste("page\x0c\x1b[2Jnext\x7f\tend\r\n"))
        self.assertEqual(
            [PastedText("page [2Jnext \tend\r\n")], self.wait_for(PastedText)
        )
        self.assertIsNone(self.notice())

    def test_a_paste_the_tab_did_not_take_tells_the_person(self) -> None:
        self.page.click("#keyboard")
        self.driver.forward_error = ProtocolError(INVALID_TARGET, NOT_PASTED_DETAIL)
        self.assertFalse(self.paste("hunter2"))
        self.until("!document.getElementById('notice').hidden")
        self.assertEqual(NOT_TAKEN, self.notice())
        self.assertEqual([PastedText("hunter2")], self.forwarded())

    def test_a_modifier_reaches_the_tab_when_it_is_pressed(self) -> None:
        self.page.click("#keyboard")
        for modifier, flag in (("Meta", "metaKey"), ("Control", "ctrlKey")):
            with self.subTest(modifier=modifier):
                self.assertFalse(self.key_event("keydown", modifier, **{flag: True}))
                self.assertEqual(
                    KeyPress(modifier, True), self.wait_for(KeyPress, 1)[-1]
                )
                self.assertFalse(self.key_event("keyup", modifier))
                self.assertEqual(
                    KeyPress(modifier, False), self.wait_for(KeyPress, 2)[-1]
                )
                self.driver.forwarded_inputs.clear()

    def test_the_paste_chord_brings_its_paste_marked_as_the_chord_without_its_v(
        self,
    ) -> None:
        self.page.click("#keyboard")
        for modifier, flag in (("Meta", "metaKey"), ("Control", "ctrlKey")):
            with self.subTest(modifier=modifier):
                self.key_event("keydown", modifier, **{flag: True})
                self.assertTrue(self.key_event("keydown", "v", **{flag: True}))
                self.assertFalse(self.paste(f"chord {modifier}"))
                self.key_event("keyup", "v", **{flag: True})
                self.key_event("keyup", modifier)
        self.assertFalse(self.paste("menu"))
        self.assertEqual(
            [
                KeyPress("Meta", True),
                PastedText("chord Meta", chord=True),
                KeyPress("Meta", False),
                KeyPress("Control", True),
                PastedText("chord Control", chord=True),
                KeyPress("Control", False),
                PastedText("menu"),
            ],
            self.wait_for(object, 7),
        )
        self.page.wait_for_timeout(200)
        self.assertEqual(7, len(self.forwarded()))

    def test_a_paste_chord_that_brings_no_text_sends_no_paste(self) -> None:
        self.page.click("#keyboard")
        self.key_event("keydown", "Meta", metaKey=True)
        self.key_event("keydown", "v", metaKey=True)
        self.assertFalse(self.paste(""))
        self.assertEqual(EMPTY, self.notice())
        self.key_event("keydown", "v", metaKey=True)
        self.key_event("keyup", "Meta")
        self.assertFalse(self.paste("menu"))
        self.assertEqual(
            [KeyPress("Meta", True), KeyPress("Meta", False), PastedText("menu")],
            self.wait_for(object, 3),
        )
        self.page.wait_for_timeout(200)
        self.assertEqual(3, len(self.forwarded()))

    def test_the_paste_chord_is_left_to_the_viewer_and_never_reaches_the_tab(
        self,
    ) -> None:
        self.page.click("#keyboard")
        for modifier in ("metaKey", "ctrlKey"):
            with self.subTest(modifier=modifier):
                self.assertTrue(self.paste_shortcut(modifier))
        self.assertFalse(self.paste("after"))
        self.assertEqual([PastedText("after", chord=True)], self.wait_for(PastedText))
        self.assertFalse(any(isinstance(event, KeyPress) for event in self.forwarded()))

    def focus_text_field(self) -> int:
        self.driver.focused = FocusedField(
            editable=True,
            password=False,
            box=DriverBox(*TEXT_FIELD),
            caret=DriverBox(410, 310, 0, 20),
        )
        self.tap_at(self.surface_point(0.4, 0.45))
        self.until(FIELD_WANTED)
        return len(self.forwarded())

    def report_field(self, box: tuple[float, float, float, float]) -> None:
        x, y, width, height = box
        self.driver.focused = FocusedField(
            editable=True,
            password=False,
            box=DriverBox(*box),
            caret=DriverBox(x + 10, y + 10, 0, height - 20),
        )
        middle = (x + width / 2, y + height / 2, 0, 0)
        left, top, _, _ = self.field_on_screen(middle, FRAME_WIDTH)
        self.tap_at((left, top))

    def sent_since(self, start: int) -> list[object]:
        self.page.wait_for_timeout(300)
        return [
            event
            for event in self.forwarded()[start:]
            if not isinstance(event, PointerAim)
        ]

    def test_a_text_field_puts_the_input_over_it_where_the_view_shows_it(
        self,
    ) -> None:
        self.assert_field_input_idle(self)
        self.focus_text_field()
        self.assert_field_input_over(self, TEXT_FIELD, FRAME_WIDTH)
        self.report_field(MOVED_FIELD)
        self.assert_field_input_over(self, MOVED_FIELD, FRAME_WIDTH)
        self.pinch_out(self.field_point(0.5, 0.5))
        self.until(
            "document.getElementById('stage').getBoundingClientRect().width"
            " > innerWidth * 1.5"
        )
        self.assert_field_input_over(self, MOVED_FIELD, FRAME_WIDTH)
        self.page.click("#keyboard")
        self.until(
            f"Math.abs(document.getElementById('stage').getBoundingClientRect().width"
            f" - {FRAME_WIDTH * 28 / (MOVED_FIELD[3] - 20)}) < 2"
        )
        self.assert_field_input_over(self, MOVED_FIELD, FRAME_WIDTH)

    def test_a_login_report_puts_its_partner_field_under_the_input(self) -> None:
        self.report_login(LoginRole.USERNAME, paired=True)
        shown = self.assert_field_input_over(self, TEXT_FIELD, FRAME_WIDTH)
        self.assertEqual([shown["rect"]], shown["partners"])

    def test_a_report_without_an_editable_field_puts_the_input_back(self) -> None:
        self.focus_text_field()
        self.assert_field_input_over(self, TEXT_FIELD, FRAME_WIDTH)
        self.driver.focused = NO_FOCUSED_FIELD
        self.tap_at(self.surface_point(0.8, 0.8))
        self.assert_field_input_idle(self)

    def test_a_long_press_on_the_field_leaves_paste_to_the_system_menu(
        self,
    ) -> None:
        start = self.focus_text_field()
        self.assert_field_input_over(self, TEXT_FIELD, FRAME_WIDTH)
        self.hold_clipboard("not pasted")
        self.record_native_events()
        self.long_press(self.field_point(0.5, 0.5))
        self.assertEqual([], self.sent_since(start))
        self.assertEqual(["pointerdown", "keys", False], self.native_events()[0])
        self.assertFalse(self.paste("pasted"))
        self.wait_for(PastedText)
        self.assertEqual([PastedText("pasted")], self.sent_since(start))

    def test_a_tap_on_the_field_reaches_the_tab_there_and_opens_the_keyboard(
        self,
    ) -> None:
        self.focus_text_field()
        self.assert_field_input_over(self, TEXT_FIELD, FRAME_WIDTH)
        self.assertFalse(self.keyboard_focused())
        self.page.wait_for_timeout(400)
        point = self.field_point(0.1, 0.5)
        stage = self.stage()
        scale = stage["width"] / FRAME_WIDTH
        self.record_native_events()
        self.tap_at(point)
        tap = cast("PointerTap", self.wait_for(PointerTap, 2)[1])
        self.assertEqual(1, tap.clicks)
        self.assertAlmostEqual((point[0] - stage["x"]) / scale, tap.point.x, delta=2)
        self.assertAlmostEqual((point[1] - stage["y"]) / scale, tap.point.y, delta=2)
        self.until("document.activeElement.id === 'keys'")
        self.assertEqual(
            [["pointerdown", "keys", False], ["mousedown", "keys", False]],
            self.native_events(),
        )

    def test_a_drag_or_pinch_on_the_field_moves_the_page_not_the_field(
        self,
    ) -> None:
        start = self.focus_text_field()
        self.assert_field_input_over(self, TEXT_FIELD, FRAME_WIDTH)
        self.drag_up(self.field_point(0.5, 0.5))
        wait_until(
            lambda: any(
                isinstance(event, PanGesture) and event.phase is PanPhase.END
                for event in self.forwarded()[start:]
            ),
            INPUT_TIMEOUT,
        )
        sent = self.sent_since(start)
        self.assertTrue(all(isinstance(event, PanGesture) for event in sent))
        self.assertFalse(self.keyboard_focused())
        self.pinch_out(self.field_point(0.5, 0.5))
        self.until(
            "document.getElementById('stage').getBoundingClientRect().width"
            " > innerWidth * 1.5"
        )
        self.assertFalse(self.keyboard_focused())

    def test_a_long_press_that_drags_on_the_field_drags_without_pasting(
        self,
    ) -> None:
        start = self.focus_text_field()
        self.hold_clipboard("not pasted")
        self.long_press(self.field_point(0.5, 0.5), dragged=120)
        wait_until(
            lambda: (
                sum(
                    isinstance(event, PointerPress)
                    for event in self.forwarded()[start:]
                )
                == 2
            ),
            INPUT_TIMEOUT,
        )
        sent = self.sent_since(start)
        presses = [event for event in sent if isinstance(event, PointerPress)]
        self.assertEqual([True, False], [press.pressed for press in presses])
        self.assertIs(presses[0], sent[0])
        self.assertIs(presses[1], sent[-1])
        self.assertTrue(all(isinstance(event, PointerPath) for event in sent[1:-1]))
        self.assertGreater(presses[0].point.y - presses[1].point.y, 100)

    def test_a_long_press_beside_the_field_clicks_without_pasting(self) -> None:
        start = self.focus_text_field()
        self.hold_clipboard("not pasted")
        self.long_press(self.surface_point(0.5, 0.6))
        self.wait_for(PointerPress, 2)
        sent = self.sent_since(start)
        presses = [event for event in sent if isinstance(event, PointerPress)]
        self.assertEqual([True, False], [press.pressed for press in presses])
        self.assertFalse(any(isinstance(event, PastedText) for event in sent))

    def test_a_keyboard_the_browser_hands_back_unasked_waits_to_be_reopened(
        self,
    ) -> None:
        start = self.focus_text_field()
        self.page.click("#keyboard")
        self.hand_focus_back_unasked()
        self.assert_the_keyboard_is_shown_closed_until_reopened(self)
        self.wait_for(KeyStroke)
        self.assertEqual([KeyStroke("Backspace")], self.sent_since(start))

    def test_a_mousedown_a_browser_derives_from_a_tap_keeps_the_keyboard_open(
        self,
    ) -> None:
        self.page.click("#keyboard")
        point = self.surface_point(0.5, 0.8)
        self.tap_at(point)
        self.wait_for(PointerTap)
        self.assertEqual([False, True, True], self.touch_mouse(point))
        self.assertTrue(self.keyboard_focused())

    desktop = False

    def report_login(self, login: LoginRole, *, paired: bool) -> None:
        self.driver.focused = FocusedField(
            editable=True,
            password=login in {LoginRole.CURRENT_PASSWORD, LoginRole.NEW_PASSWORD},
            box=DriverBox(400, 300, 300, 40),
            caret=DriverBox(410, 310, 0, 20),
            login=login,
            paired=paired,
        )
        point = self.surface_point(0.4, 0.45)
        if self.desktop:
            self.page.mouse.click(*point)
        else:
            self.tap_at(point)
        autocomplete = "off" if login is LoginRole.NONE else login.value
        partner = {
            LoginRole.USERNAME: "password",
            LoginRole.CURRENT_PASSWORD: "username",
            LoginRole.NEW_PASSWORD: "username",
        }.get(login)
        partners = [partner] if paired and partner is not None else []
        wait_until(
            lambda: self.page.evaluate(LOGIN_SHOWN_SCRIPT, [autocomplete, partners]),
            INPUT_TIMEOUT,
        )

    def entered(self) -> list[object]:
        return [event for event in self.forwarded() if isinstance(event, ENTERED)]

    def assert_login_surfaces(self) -> None:
        def field(
            name: str, kind: str, autocomplete: str, *, enabled: bool = True
        ) -> dict[str, object]:
            return {
                "name": name,
                "type": kind,
                "autocomplete": autocomplete,
                "enabled": enabled,
                "hidden": name != "keys" and not enabled,
                "value": "",
            }

        idle_username = field("username", "text", "username", enabled=False)
        idle_password = field("password", "password", "current-password", enabled=False)
        for login, paired, fields in (
            (
                LoginRole.CURRENT_PASSWORD,
                True,
                [
                    field("username", "text", "username"),
                    field("keys", "password", "current-password"),
                    idle_password,
                ],
            ),
            (
                LoginRole.USERNAME,
                True,
                [
                    idle_username,
                    field("keys", "text", "username"),
                    field("password", "password", "current-password"),
                ],
            ),
            (
                LoginRole.USERNAME,
                False,
                [idle_username, field("keys", "text", "username"), idle_password],
            ),
            (
                LoginRole.NEW_PASSWORD,
                True,
                [
                    field("username", "text", "username"),
                    field("keys", "password", "new-password"),
                    idle_password,
                ],
            ),
            (
                LoginRole.CURRENT_PASSWORD,
                False,
                [
                    idle_username,
                    field("keys", "password", "current-password"),
                    idle_password,
                ],
            ),
            (
                LoginRole.ONE_TIME_CODE,
                True,
                [idle_username, field("keys", "text", "one-time-code"), idle_password],
            ),
            (
                LoginRole.NONE,
                False,
                [idle_username, field("keys", "text", "off"), idle_password],
            ),
        ):
            with self.subTest(login=login, paired=paired):
                self.report_login(login, paired=paired)
                self.assertEqual(
                    {"form": "form", "focused": True, "fields": fields},
                    self.login_surface(),
                )

    def assert_fills_send_one_message_each(self) -> None:
        empty = ["", "", ""]
        for login, values, input_type, filled in (
            (
                LoginRole.CURRENT_PASSWORD,
                [("username", USERNAME), ("keys", PASSWORD)],
                None,
                FilledLogin(USERNAME, PASSWORD),
            ),
            (
                LoginRole.CURRENT_PASSWORD,
                [("keys", PASSWORD)],
                None,
                FilledLogin(password=PASSWORD),
            ),
            (
                LoginRole.USERNAME,
                [("keys", USERNAME), ("password", PASSWORD)],
                None,
                FilledLogin(USERNAME, PASSWORD),
            ),
            (
                LoginRole.USERNAME,
                [("keys", USERNAME)],
                "insertReplacementText",
                FilledLogin(username=USERNAME),
            ),
            (
                LoginRole.ONE_TIME_CODE,
                [("keys", "482193")],
                None,
                FilledLogin(code="482193"),
            ),
        ):
            with self.subTest(login=login, values=[name for name, _ in values]):
                self.report_login(login, paired=True)
                before = len(self.entered())
                self.fill(values, input_type)
                wait_until(
                    lambda before=before: len(self.entered()) > before,
                    INPUT_TIMEOUT,
                )
                self.page.wait_for_timeout(200)
                self.assertEqual([filled], self.entered()[before:])
                self.assertEqual(
                    empty,
                    [field["value"] for field in self.login_surface()["fields"]],
                )
        self.report_login(LoginRole.NONE, paired=False)
        before = len(self.entered())
        self.fill([("keys", USERNAME)])
        self.page.wait_for_timeout(300)
        self.assertEqual([], self.entered()[before:])
        self.assertEqual(
            empty, [field["value"] for field in self.login_surface()["fields"]]
        )

    def test_a_login_report_presents_a_login_form_focused_on_the_matching_field(
        self,
    ) -> None:
        self.page.click("#keyboard")
        self.assert_login_surfaces()

    def test_a_managers_fill_sends_one_fill_and_leaves_the_fields_empty(
        self,
    ) -> None:
        self.page.click("#keyboard")
        self.assert_fills_send_one_message_each()

    def test_a_fill_after_a_composition_that_ended_without_input_is_sent(
        self,
    ) -> None:
        self.page.click("#keyboard")
        self.report_login(LoginRole.USERNAME, paired=False)
        self.page.evaluate(UNFINISHED_COMPOSITION_SCRIPT)
        before = len(self.entered())
        self.fill([("keys", USERNAME)])
        wait_until(lambda: len(self.entered()) > before, INPUT_TIMEOUT)
        self.assertEqual([FilledLogin(username=USERNAME)], self.entered()[before:])

    def test_typing_on_a_login_form_sends_what_it_sends_elsewhere(self) -> None:
        self.page.click("#keyboard")
        sent = []
        for login in (LoginRole.NONE, LoginRole.CURRENT_PASSWORD, LoginRole.USERNAME):
            with self.subTest(login=login):
                self.report_login(login, paired=True)
                before = len(self.entered())
                self.android_type("hello")
                self.input_event("deleteContentBackward")
                self.input_event("insertLineBreak")
                self.paste("pasted")
                self.compose(("w", "wo", "word"))
                wait_until(
                    lambda before=before: len(self.entered()) >= before + 6,
                    INPUT_TIMEOUT,
                )
                self.page.wait_for_timeout(300)
                sent.append(self.entered()[before:])
                self.assertEqual(
                    "", self.page.evaluate("document.getElementById('keys').value")
                )
        self.assertEqual([sent[0]] * 3, sent)
        self.assertFalse(any(isinstance(event, FilledLogin) for event in sent[0]))

    def test_a_desktop_view_presents_the_login_form_and_sends_its_fill(
        self,
    ) -> None:
        self.switch_to_desktop(self.url)
        self.desktop = True
        self.assert_login_surfaces()
        self.assert_fills_send_one_message_each()
        self.report_login(LoginRole.CURRENT_PASSWORD, paired=True)
        self.page.evaluate(SUBMITS_SCRIPT)
        before = len(self.entered())
        self.page.keyboard.type("ab")
        self.page.keyboard.press("Enter")
        wait_until(lambda: len(self.entered()) >= before + 6, INPUT_TIMEOUT)
        self.assertEqual(
            [
                KeyPress("a", True),
                KeyPress("a", False),
                KeyPress("b", True),
                KeyPress("b", False),
                KeyPress("Enter", True),
                KeyPress("Enter", False),
            ],
            self.entered()[before:],
        )
        self.page.evaluate("document.getElementById('keys').form.requestSubmit()")
        self.assertEqual(
            {"submits": 1, "stayed": True}, self.page.evaluate(SUBMITTED_SCRIPT)
        )

    def test_a_password_report_masks_the_field_and_zooms_to_it(self) -> None:
        self.driver.focused = FocusedField(
            editable=True,
            password=True,
            box=DriverBox(400, 300, 300, 40),
            caret=DriverBox(410, 310, 0, 20),
        )
        self.page.click("#keyboard")
        self.tap_at(self.surface_point(0.4, 0.45))
        self.until("document.getElementById('keys').type === 'password'")
        self.until(
            "document.getElementById('stage').getBoundingClientRect().width"
            " > innerWidth + 1"
        )
        stage = self.stage()
        surface = self.surface()
        scale = stage["width"] / FRAME_WIDTH
        self.assertAlmostEqual(28 / 20, scale, delta=0.01)
        top = stage["y"] + 300 * scale
        left = stage["x"] + 400 * scale
        self.assertGreaterEqual(top, surface["y"])
        self.assertLessEqual(top + 40 * scale, surface["y"] + surface["height"])
        self.assertGreaterEqual(left, surface["x"])
        self.page.click("#fit")
        self.assertAlmostEqual(
            self.page.evaluate("innerWidth"),
            self.stage()["width"],
            delta=1,
        )

    def test_a_scroll_with_the_keyboard_open_leaves_the_zoom_alone(self) -> None:
        self.assert_a_scroll_leaves_the_zoom_alone(self)

    def test_a_tap_after_a_scroll_zooms_to_the_tapped_field(self) -> None:
        self.assert_a_tap_after_a_scroll_zooms_to_the_field(self)

    def test_typing_follows_the_caret_at_the_zoom_the_person_chose(self) -> None:
        self.assert_typing_follows_the_caret_at_the_chosen_zoom(self)

    def test_the_keyboard_a_tap_on_the_field_opens_zooms_to_it(self) -> None:
        self.assert_the_keyboard_a_tap_on_the_field_opens_zooms_to_it(self)

    def test_a_resize_keeps_the_zoom_the_person_chose(self) -> None:
        self.assert_a_resize_keeps_the_zoom_the_person_chose(self)

    def test_typing_after_a_tap_that_changed_nothing_follows_the_caret(
        self,
    ) -> None:
        self.assert_typing_after_a_tap_that_changed_nothing_follows_the_caret(self)


if __name__ == "__main__":
    unittest.main()
