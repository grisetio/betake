from __future__ import annotations

import asyncio
import sys
import tempfile
import unittest
import unittest.mock
from collections.abc import Sequence
from pathlib import Path
from typing import cast

from betake import camoufox_driver
from betake.camoufox_driver import CamoufoxDriver, CamoufoxDriverConfig
from betake.challenge_input import Point
from betake.deadlines import (
    Deadline,
    DeadlineExpired,
    EventLoopClock,
    engine_deadline,
)
from betake.driver import (
    COVERED_REF_DETAIL,
    UNREADY_DETAILS,
    UNREADY_GUIDANCE,
    DriverFailureError,
    FilledLogin,
    PastedText,
    TextEntry,
)
from betake.protocol import ProtocolError
from betake.protocol.errors import INVALID_TARGET
from betake.registry import TARGET_READY_GRACE_MS
from tests.playwright_fakes import (
    PlaywrightError,
    PlaywrightTargetClosedError,
    PlaywrightTimeoutError,
)

POINTER_READY = (
    ("wait", "visible"),
    ("wait", "enabled"),
    ("wait", "stable"),
    ("scroll",),
    ("hit",),
)


class FakeMouse:
    def __init__(self, events: list[tuple[object, ...]]) -> None:
        self.events = events

    async def move(self, x: float, y: float) -> None:
        self.events.append(("move", x, y))

    async def wheel(self, delta_x: float, delta_y: float) -> None:
        self.events.append(("wheel", delta_x, delta_y))


class FakePage:
    def __init__(self, events: list[tuple[object, ...]]) -> None:
        self.url = "https://example.test/"
        self.mouse = FakeMouse(events)

    def is_closed(self) -> bool:
        return False

    def on(self, event: str, handler: object) -> None:
        pass

    async def aria_snapshot(self, *, mode: str, timeout: float | None = None) -> str:
        raise AssertionError("an input action must not take a snapshot")

    async def evaluate(self, expression: str, arg: object | None = None) -> object:
        raise AssertionError("an element input must not evaluate on the page")


class SettlingPage(FakePage):
    def __init__(self, events: list[tuple[object, ...]]) -> None:
        super().__init__(events)
        self.events = events

    async def evaluate(self, expression: str, arg: object | None = None) -> object:
        self.events.append(("settle",))
        return None


class FakeFrame:
    def __init__(
        self, events: list[tuple[object, ...]], navigations: Sequence[object] = ()
    ) -> None:
        self.events = events
        self.url = "https://frame.test/"
        self.parent_frame = object()
        self.page: object = None
        self.navigations = list(navigations)

    async def evaluate(self, expression: str, arg: object | None = None) -> object:
        if expression == camoufox_driver._FRAME_NAVIGATION_WATCH_SCRIPT:
            self.events.append(("watch",))
            return None
        if expression == camoufox_driver._FRAME_NAVIGATIONS_SCRIPT:
            self.events.append(("navigations",))
            outcome = self.navigations.pop(0) if self.navigations else 0
            if isinstance(outcome, Exception):
                raise outcome
            return outcome
        raise AssertionError(expression)


class FakeRequest:
    def __init__(self, frame: FakeFrame, failure: str | None = None) -> None:
        self.frame = frame
        self.url = "https://frame.test/next"
        self.resource_type = "document"
        self.failure = failure

    def is_navigation_request(self) -> bool:
        return True


class FocusedHandle:
    def __init__(self, element: FakeElement | None) -> None:
        self.element = element

    def as_element(self) -> FakeElement | None:
        return self.element


class FakeElement:
    def __init__(self, events: list[tuple[object, ...]]) -> None:
        self.events = events
        self.choice: str | None = None
        self.checked = False
        self.toggles = True
        self.hits: list[bool] = []
        self.segments: dict[str, object] | None = None
        self.focus_verdict = "target"
        self.focused: FakeElement | None = None
        self.box: dict[str, float] | None = {
            "x": 40.0,
            "y": 300.5,
            "width": 101.0,
            "height": 30.0,
        }

    async def evaluate(self, expression: str, arg: object | None = None) -> object:
        if expression == camoufox_driver._HIDDEN_CHOICE_SCRIPT:
            self.events.append(("choice",))
            return self.choice
        if expression == "e => e.checked":
            return self.checked
        if expression == camoufox_driver._SEGMENTS_SCRIPT:
            return self.segments
        if expression == camoufox_driver._UNCOVERED_SCRIPT:
            self.events.append(("hit",))
            return self.hits.pop(0) if self.hits else True
        if expression == camoufox_driver._FIELD_CENTRE_SCRIPT:
            return [90.5, 315.5]
        if expression == camoufox_driver._TYPING_FOCUS_SCRIPT:
            return self.focus_verdict
        self.events.append(("evaluate",))
        return True

    async def evaluate_handle(
        self, expression: str, arg: object | None = None
    ) -> FocusedHandle:
        assert expression == camoufox_driver._FOCUSED_ELEMENT_SCRIPT
        return FocusedHandle(self.focused)

    async def focus(self) -> None:
        self.events.append(("focus",))

    async def click(self, *, timeout: float | None = None) -> None:
        self.events.append(("click",))

    async def hover(self, *, timeout: float | None = None) -> None:
        self.events.append(("hover",))

    async def check(self, *, timeout: float | None = None) -> None:
        self.events.append(("check",))

    async def uncheck(self, *, timeout: float | None = None) -> None:
        self.events.append(("uncheck",))

    async def is_checked(self) -> bool:
        self.events.append(("checked",))
        return self.checked

    async def scroll_into_view_if_needed(self, *, timeout: float | None = None) -> None:
        self.events.append(("scroll",))

    async def bounding_box(self) -> dict[str, float] | None:
        return self.box

    async def wait_for_element_state(
        self, state: str, *, timeout: float | None = None
    ) -> None:
        self.events.append(("wait", state))

    async def fill(self, value: str, *, timeout: float | None = None) -> None:
        self.events.append(("fill", value))

    async def type(self, text: str, *, timeout: float | None = None) -> None:
        self.events.append(("type", text))

    async def press(self, key: str, *, timeout: float | None = None) -> None:
        self.events.append(("press", key))
        if key == "Space" and self.toggles:
            self.checked = self.choice == "radio" or not self.checked

    async def select_option(
        self, value: str, *, timeout: float | None = None
    ) -> list[str]:
        self.events.append(("select", value))
        return [value]


class DriverTargetFixture(unittest.IsolatedAsyncioTestCase):
    def driver_with_target(
        self,
        element: FakeElement,
        *,
        page: FakePage | None = None,
        scope: FakeFrame | None = None,
    ) -> tuple[CamoufoxDriver, str, object]:
        root = Path(tempfile.gettempdir()) / "betake-camoufox-input-tests"
        driver = CamoufoxDriver(
            CamoufoxDriverConfig(
                profile_dir=root / "profile",
                browser_dir=root / "browser",
                identity_path=root / "identity.json",
                profile_authority_path=root / "profile-authority.json",
            )
        )
        tab_id = driver._register(
            cast(
                "camoufox_driver.CamoufoxPage",
                FakePage(element.events) if page is None else page,
            )
        )
        target = camoufox_driver._CamoufoxTarget(
            cast("camoufox_driver.CamoufoxElement", element),
            "target",
            cast("camoufox_driver.CamoufoxFrame | None", scope),
        )
        return driver, tab_id, target


class CamoufoxInputDriverTests(DriverTargetFixture):
    async def test_click_waits_for_actionability_before_marking_input(self) -> None:
        events: list[tuple[object, ...]] = []
        element = FakeElement(events)
        driver, tab_id, target = self.driver_with_target(element)

        await driver.click(
            tab_id,
            target=target,
            mark_visible_input=lambda: events.append(("mark",)),
        )

        self.assertEqual(
            [("choice",), *POINTER_READY, ("mark",), ("click",)],
            events,
        )

    async def test_click_waits_until_the_target_receives_the_pointer(self) -> None:
        events: list[tuple[object, ...]] = []
        element = FakeElement(events)
        element.hits = [False, False]
        driver, tab_id, target = self.driver_with_target(element)

        await driver.click(
            tab_id,
            target=target,
            mark_visible_input=lambda: events.append(("mark",)),
        )

        self.assertEqual(
            [("choice",), *POINTER_READY, ("hit",), ("hit",), ("mark",), ("click",)],
            events,
        )

    async def test_a_target_that_stays_covered_fails_with_the_reason_before_input(
        self,
    ) -> None:
        events: list[tuple[object, ...]] = []
        element = FakeElement(events)
        element.hits = [False] * 1000
        driver, tab_id, target = self.driver_with_target(element)

        with (
            unittest.mock.patch("betake.camoufox_driver.TARGET_READY_GRACE_MS", 200),
            engine_deadline(Deadline(EventLoopClock(), 20_000)),
            self.assertRaises(ProtocolError) as refused,
        ):
            await driver.click(
                tab_id,
                target=target,
                mark_visible_input=lambda: events.append(("mark",)),
            )

        self.assertEqual(INVALID_TARGET, refused.exception.code)
        self.assertEqual(
            f"{COVERED_REF_DETAIL}; {UNREADY_GUIDANCE}", refused.exception.detail
        )
        self.assertIn(("hit",), events)
        self.assertNotIn(("mark",), events)
        self.assertNotIn(("click",), events)

    async def test_hover_waits_for_actionability_before_marking_input(self) -> None:
        events: list[tuple[object, ...]] = []
        element = FakeElement(events)
        driver, tab_id, target = self.driver_with_target(element)

        await driver.hover(
            tab_id,
            target=target,
            mark_visible_input=lambda: events.append(("mark",)),
        )

        self.assertEqual(
            [
                ("wait", "visible"),
                ("wait", "stable"),
                ("scroll",),
                ("hit",),
                ("mark",),
                ("hover",),
            ],
            events,
        )

    async def test_checking_waits_for_actionability_before_marking_input(self) -> None:
        for method_name in ("check", "uncheck"):
            with self.subTest(method=method_name):
                events: list[tuple[object, ...]] = []
                element = FakeElement(events)
                element.checked = method_name == "uncheck"
                driver, tab_id, target = self.driver_with_target(element)

                method = getattr(driver, method_name)
                await method(
                    tab_id,
                    target=target,
                    mark_visible_input=lambda events=events: events.append(("mark",)),
                )

                self.assertEqual(
                    [
                        ("choice",),
                        ("checked",),
                        *POINTER_READY,
                        ("mark",),
                        (method_name,),
                    ],
                    events,
                )

    async def test_pointer_presses_leave_the_pointer_where_playwright_put_it(
        self,
    ) -> None:
        for method_name in ("click", "check", "uncheck", "hover"):
            with self.subTest(method=method_name):
                element = FakeElement([])
                element.checked = method_name == "uncheck"
                driver, tab_id, target = self.driver_with_target(element)
                driver._pointers[tab_id] = Point(5, 5)

                await getattr(driver, method_name)(
                    tab_id, target=target, mark_visible_input=lambda: None
                )

                self.assertEqual(Point(90, 315), driver._pointers[tab_id])

    async def test_a_press_on_a_boxless_target_forgets_the_pointer(self) -> None:
        element = FakeElement([])
        element.box = None
        driver, tab_id, target = self.driver_with_target(element)
        driver._pointers[tab_id] = Point(5, 5)

        await driver.click(tab_id, target=target, mark_visible_input=lambda: None)

        self.assertNotIn(tab_id, driver._pointers)

    async def test_a_choice_already_in_the_wanted_state_keeps_the_pointer(
        self,
    ) -> None:
        element = FakeElement([])
        element.checked = True
        driver, tab_id, target = self.driver_with_target(element)
        driver._pointers[tab_id] = Point(5, 5)

        await driver.check(tab_id, target=target, mark_visible_input=lambda: None)

        self.assertEqual(Point(5, 5), driver._pointers[tab_id])

    async def test_a_choice_already_in_the_wanted_state_needs_no_pointer(
        self,
    ) -> None:
        for method_name in ("check", "uncheck"):
            with self.subTest(method=method_name):
                events: list[tuple[object, ...]] = []
                element = FakeElement(events)
                element.checked = method_name == "check"
                element.hits = [False] * 100
                driver, tab_id, target = self.driver_with_target(element)

                await getattr(driver, method_name)(
                    tab_id,
                    target=target,
                    mark_visible_input=lambda events=events: events.append(("mark",)),
                )

                self.assertEqual(
                    [("choice",), ("checked",), ("mark",), (method_name,)], events
                )

    async def test_hidden_native_choices_toggle_with_space_on_the_control(
        self,
    ) -> None:
        for choice, method_name, checked in (
            ("checkbox", "check", False),
            ("checkbox", "uncheck", True),
            ("radio", "check", False),
            ("radio", "click", False),
            ("checkbox", "click", True),
        ):
            with self.subTest(choice=choice, method=method_name, checked=checked):
                events: list[tuple[object, ...]] = []
                element = FakeElement(events)
                element.choice = choice
                element.checked = checked
                driver, tab_id, target = self.driver_with_target(element)

                await getattr(driver, method_name)(
                    tab_id,
                    target=target,
                    mark_visible_input=lambda events=events: events.append(("mark",)),
                )

                self.assertEqual(
                    [("choice",), ("wait", "enabled"), ("mark",), ("press", "Space")],
                    events,
                )
                self.assertIs(choice == "radio" or not checked, element.checked)

    async def test_hidden_choice_already_in_the_wanted_state_is_left_alone(
        self,
    ) -> None:
        events: list[tuple[object, ...]] = []
        element = FakeElement(events)
        element.choice = "radio"
        element.checked = True
        driver, tab_id, target = self.driver_with_target(element)

        await driver.check(
            tab_id,
            target=target,
            mark_visible_input=lambda: events.append(("mark",)),
        )

        self.assertEqual([("choice",), ("wait", "enabled"), ("mark",)], events)

    async def test_hidden_radio_cannot_be_unchecked(self) -> None:
        events: list[tuple[object, ...]] = []
        element = FakeElement(events)
        element.choice = "radio"
        element.checked = True
        driver, tab_id, target = self.driver_with_target(element)

        with self.assertRaises(DriverFailureError) as caught:
            await driver.uncheck(
                tab_id,
                target=target,
                mark_visible_input=lambda: events.append(("mark",)),
            )

        self.assertEqual("invalid_target", caught.exception.code)
        self.assertEqual(
            camoufox_driver._INVALID_CHECK_TARGET_DETAIL, caught.exception.detail
        )
        self.assertEqual([("choice",)], events)

    async def test_hidden_choice_that_ignores_space_reports_the_unchanged_state(
        self,
    ) -> None:
        events: list[tuple[object, ...]] = []
        element = FakeElement(events)
        element.choice = "checkbox"
        element.toggles = False
        driver, tab_id, target = self.driver_with_target(element)

        with self.assertRaises(DriverFailureError) as caught:
            await driver.check(
                tab_id,
                target=target,
                mark_visible_input=lambda: events.append(("mark",)),
            )

        self.assertEqual("invalid_target", caught.exception.code)
        self.assertEqual(
            camoufox_driver._UNCHANGED_CHOICE_DETAIL, caught.exception.detail
        )
        self.assertEqual(
            [("choice",), ("wait", "enabled"), ("mark",), ("press", "Space")], events
        )

    async def test_fill_waits_until_editable_before_replacing_the_value(self) -> None:
        events: list[tuple[object, ...]] = []
        element = FakeElement(events)
        driver, tab_id, target = self.driver_with_target(element)

        await driver.fill(
            tab_id,
            "replacement",
            target=target,
            mark_visible_input=lambda: events.append(("mark",)),
        )

        self.assertEqual(
            [
                ("wait", "visible"),
                ("wait", "enabled"),
                ("wait", "editable"),
                ("mark",),
                ("focus",),
                ("fill", "replacement"),
            ],
            events,
        )

    async def test_type_moves_to_the_end_before_appending_text(self) -> None:
        events: list[tuple[object, ...]] = []
        element = FakeElement(events)
        driver, tab_id, target = self.driver_with_target(element)

        await driver.type_text(
            tab_id,
            " appended",
            target=target,
            mark_visible_input=lambda: events.append(("mark",)),
        )

        self.assertEqual(
            [
                ("wait", "visible"),
                ("wait", "enabled"),
                ("wait", "editable"),
                ("mark",),
                ("focus",),
                (
                    "press",
                    "Meta+ArrowDown" if sys.platform == "darwin" else "Control+End",
                ),
                ("type", " appended"),
            ],
            events,
        )

    async def test_type_and_fill_go_to_the_field_that_took_focus_in_its_place(
        self,
    ) -> None:
        for operation in ("type_text", "fill"):
            with self.subTest(operation=operation):
                events: list[tuple[object, ...]] = []
                taken: list[tuple[object, ...]] = []
                element = FakeElement(events)
                element.focus_verdict = "replacement"
                element.focused = FakeElement(taken)
                driver, tab_id, target = self.driver_with_target(element)

                replacement = await getattr(driver, operation)(
                    tab_id,
                    "Psychiatre",
                    target=target,
                    mark_visible_input=lambda sink=events: sink.append(("mark",)),
                )

                self.assertEqual(("focus",), events[-1])
                self.assertIn(
                    ("fill" if operation == "fill" else "type", "Psychiatre"), taken
                )
                self.assertIsInstance(replacement, camoufox_driver._CamoufoxTarget)
                assert isinstance(replacement, camoufox_driver._CamoufoxTarget)
                self.assertIs(element.focused, replacement.element)

    async def test_typing_sends_no_keys_when_focus_goes_elsewhere(self) -> None:
        for verdict, code in (("missed", "invalid_target"), ("detached", "stale_ref")):
            for operation in ("type_text", "fill"):
                with self.subTest(verdict=verdict, operation=operation):
                    events: list[tuple[object, ...]] = []
                    element = FakeElement(events)
                    element.focus_verdict = verdict
                    driver, tab_id, target = self.driver_with_target(element)

                    with self.assertRaises(ProtocolError) as refused:
                        await getattr(driver, operation)(
                            tab_id,
                            "Psychiatre",
                            target=target,
                            mark_visible_input=lambda sink=events: sink.append(
                                ("mark",)
                            ),
                        )

                    self.assertEqual(code, refused.exception.code)
                    self.assertEqual(("focus",), events[-1])

    async def test_type_keys_each_date_segment_in_the_page_locale_order(
        self,
    ) -> None:
        events: list[tuple[object, ...]] = []
        element = FakeElement(events)
        order = ["day", "literal", "month", "literal", "year"]
        element.segments = {
            "type": "date",
            "value": "",
            "min": None,
            "defaultValue": None,
            "step": None,
            "minutes": order,
            "seconds": order,
        }
        driver, tab_id, target = self.driver_with_target(element)

        await driver.type_text(
            tab_id,
            "2026-11-02",
            target=target,
            mark_visible_input=lambda: events.append(("mark",)),
        )

        self.assertEqual(
            [
                ("wait", "visible"),
                ("wait", "enabled"),
                ("wait", "editable"),
                ("mark",),
                ("focus",),
                ("type", "02112026"),
            ],
            events,
        )

    async def test_type_refuses_text_a_date_input_cannot_take_before_input(
        self,
    ) -> None:
        events: list[tuple[object, ...]] = []
        element = FakeElement(events)
        element.segments = {
            "type": "date",
            "value": "",
            "min": None,
            "defaultValue": None,
            "step": None,
            "minutes": ["month", "day", "year"],
            "seconds": ["month", "day", "year"],
        }
        driver, tab_id, target = self.driver_with_target(element)

        with self.assertRaises(DriverFailureError):
            await driver.type_text(
                tab_id,
                "11/02/2026",
                target=target,
                mark_visible_input=lambda: events.append(("mark",)),
            )
        self.assertEqual([], events)

    async def test_press_waits_until_enabled_before_sending_the_key(self) -> None:
        events: list[tuple[object, ...]] = []
        element = FakeElement(events)
        driver, tab_id, target = self.driver_with_target(element)

        await driver.press(
            tab_id,
            "Enter",
            target=target,
            mark_visible_input=lambda: events.append(("mark",)),
        )

        self.assertEqual(
            [
                ("wait", "visible"),
                ("wait", "enabled"),
                ("mark",),
                ("press", "Enter"),
            ],
            events,
        )

    async def test_select_waits_until_enabled_before_choosing_the_value(self) -> None:
        events: list[tuple[object, ...]] = []
        element = FakeElement(events)
        driver, tab_id, target = self.driver_with_target(element)

        await driver.select(
            tab_id,
            "option-2",
            target=target,
            mark_visible_input=lambda: events.append(("mark",)),
        )

        self.assertEqual(
            [
                ("evaluate",),
                ("wait", "visible"),
                ("wait", "enabled"),
                ("mark",),
                ("select", "option-2"),
            ],
            events,
        )

    async def test_detached_actionability_failure_is_stale_before_input(self) -> None:
        class DetachedElement(FakeElement):
            async def wait_for_element_state(
                self, state: str, *, timeout: float | None = None
            ) -> None:
                self.events.append(("wait", state))
                raise RuntimeError("private engine diagnostic")

            async def evaluate(
                self, expression: str, arg: object | None = None
            ) -> object:
                if expression == camoufox_driver._HIDDEN_CHOICE_SCRIPT:
                    return None
                self.events.append(("connected",))
                return False

        events: list[tuple[object, ...]] = []
        driver, tab_id, target = self.driver_with_target(DetachedElement(events))

        with self.assertRaises(ProtocolError) as caught:
            await driver.click(
                tab_id,
                target=target,
                mark_visible_input=lambda: events.append(("mark",)),
            )

        self.assertEqual("stale_ref", caught.exception.code)
        self.assertNotIn("private engine diagnostic", caught.exception.detail)
        self.assertEqual([("wait", "visible"), ("connected",)], events)

    async def test_started_engine_failure_remains_untyped_for_broker_translation(
        self,
    ) -> None:
        class FailingElement(FakeElement):
            async def click(self, *, timeout: float | None = None) -> None:
                self.events.append(("click",))
                raise RuntimeError("private engine diagnostic")

        events: list[tuple[object, ...]] = []
        driver, tab_id, target = self.driver_with_target(FailingElement(events))

        with self.assertRaisesRegex(RuntimeError, "private engine diagnostic"):
            await driver.click(
                tab_id,
                target=target,
                mark_visible_input=lambda: events.append(("mark",)),
            )

        self.assertEqual(
            [("choice",), *POINTER_READY, ("mark",), ("click",), ("evaluate",)],
            events,
        )


class FrameNavigationWatchTests(DriverTargetFixture):
    async def test_an_input_into_a_child_frame_first_watches_it_for_a_navigation(
        self,
    ) -> None:
        events: list[tuple[object, ...]] = []
        element = FakeElement(events)
        frame = FakeFrame(events)
        driver, tab_id, target = self.driver_with_target(element, scope=frame)

        await driver.click(
            tab_id,
            target=target,
            mark_visible_input=lambda: events.append(("mark",)),
        )

        self.assertEqual(
            [("choice",), *POINTER_READY, ("watch",), ("mark",), ("click",)],
            events,
        )

    async def test_settle_waits_until_a_navigation_the_input_started_commits(
        self,
    ) -> None:
        events: list[tuple[object, ...]] = []
        element = FakeElement(events)
        frame = FakeFrame(
            events, [1, 1, PlaywrightError("Execution context was destroyed")]
        )
        driver, tab_id, target = self.driver_with_target(
            element, page=SettlingPage(events), scope=frame
        )
        await driver.click(tab_id, target=target, mark_visible_input=lambda: None)
        del events[:]

        await driver.settle(tab_id, quiet_ms=50, timeout_ms=5_000)
        await driver.settle(tab_id, quiet_ms=50, timeout_ms=5_000)

        self.assertEqual(
            [("navigations",)] * 3 + [("settle",), ("settle",)],
            events,
        )

    async def test_settle_goes_on_when_the_input_started_no_frame_navigation(
        self,
    ) -> None:
        events: list[tuple[object, ...]] = []
        element = FakeElement(events)
        frame = FakeFrame(events, [0])
        driver, tab_id, target = self.driver_with_target(
            element, page=SettlingPage(events), scope=frame
        )
        await driver.click(tab_id, target=target, mark_visible_input=lambda: None)
        del events[:]

        await driver.settle(tab_id, quiet_ms=50, timeout_ms=5_000)

        self.assertEqual([("navigations",), ("settle",)], events)

    async def test_settle_gives_up_on_a_frame_navigation_at_its_timeout(
        self,
    ) -> None:
        events: list[tuple[object, ...]] = []
        element = FakeElement(events)
        frame = FakeFrame(events, [1] * 100)
        driver, tab_id, target = self.driver_with_target(
            element, page=SettlingPage(events), scope=frame
        )
        await driver.click(tab_id, target=target, mark_visible_input=lambda: None)

        started = asyncio.get_running_loop().time()
        await driver.settle(tab_id, quiet_ms=50, timeout_ms=300)

        self.assertLess(asyncio.get_running_loop().time() - started, 2.0)
        self.assertIn(("navigations",), events)

    async def test_settle_goes_on_once_the_frame_abandons_its_navigation_request(
        self,
    ) -> None:
        events, driver, tab_id, frame = await self.clicked_into_frame([1] * 100)
        request = FakeRequest(frame, "NS_BINDING_ABORTED")
        driver._track_request(request, True)
        driver._track_request(request, False)
        driver._note_failed_navigation(request)

        await driver.settle(tab_id, quiet_ms=50, timeout_ms=5_000)

        self.assertEqual([("navigations",), ("settle",)], events)

    async def test_settle_waits_on_a_failed_navigation_that_shows_an_error_page(
        self,
    ) -> None:
        events, driver, tab_id, frame = await self.clicked_into_frame(
            [1, 1, PlaywrightError("Execution context was destroyed")]
        )
        request = FakeRequest(frame, "NS_ERROR_CONNECTION_REFUSED")
        driver._track_request(request, True)
        driver._track_request(request, False)
        driver._note_failed_navigation(request)

        await driver.settle(tab_id, quiet_ms=50, timeout_ms=5_000)

        self.assertEqual([("navigations",)] * 3 + [("settle",)], events)

    async def test_settle_waits_for_a_navigation_that_replaced_an_abandoned_one(
        self,
    ) -> None:
        events, driver, tab_id, frame = await self.clicked_into_frame(
            [2, 2, PlaywrightError("Execution context was destroyed")]
        )
        request = FakeRequest(frame, "NS_BINDING_ABORTED")
        driver._track_request(request, True)
        driver._track_request(request, False)
        driver._note_failed_navigation(request)

        await driver.settle(tab_id, quiet_ms=50, timeout_ms=5_000)

        self.assertEqual([("navigations",)] * 3 + [("settle",)], events)

    async def test_an_abandoned_request_of_another_frame_does_not_end_the_wait(
        self,
    ) -> None:
        events, driver, tab_id, frame = await self.clicked_into_frame(
            [1, 1, PlaywrightError("Execution context was destroyed")]
        )
        other = FakeFrame(events)
        other.page = frame.page
        request = FakeRequest(other, "NS_BINDING_ABORTED")
        driver._track_request(request, True)
        driver._track_request(request, False)
        driver._note_failed_navigation(request)

        await driver.settle(tab_id, quiet_ms=50, timeout_ms=5_000)

        self.assertEqual([("navigations",)] * 3 + [("settle",)], events)

    async def clicked_into_frame(
        self, navigations: Sequence[object]
    ) -> tuple[list[tuple[object, ...]], CamoufoxDriver, str, FakeFrame]:
        events: list[tuple[object, ...]] = []
        page = SettlingPage(events)
        frame = FakeFrame(events, navigations)
        frame.page = page
        driver, tab_id, target = self.driver_with_target(
            FakeElement(events), page=page, scope=frame
        )
        await driver.click(tab_id, target=target, mark_visible_input=lambda: None)
        del events[:]
        return events, driver, tab_id, frame


class NonSelectElement(FakeElement):
    async def evaluate(self, expression: str, arg: object | None = None) -> object:
        self.events.append(("evaluate",))
        return expression != camoufox_driver._NATIVE_SELECT_SCRIPT


class InputFailureClassificationTests(DriverTargetFixture):
    async def test_select_on_a_custom_combobox_is_invalid_before_visible_input(
        self,
    ) -> None:
        events: list[tuple[object, ...]] = []
        driver, tab_id, target = self.driver_with_target(NonSelectElement(events))

        with self.assertRaises(DriverFailureError) as caught:
            await driver.select(
                tab_id,
                "option-2",
                target=target,
                mark_visible_input=lambda: events.append(("mark",)),
            )

        self.assertEqual("invalid_target", caught.exception.code)
        self.assertEqual(
            "select requires a native <select> element", caught.exception.detail
        )
        self.assertEqual([("evaluate",)], events)

    async def test_check_and_uncheck_reject_non_checkable_targets_before_input(
        self,
    ) -> None:
        for name in ("check", "uncheck"):

            class NotCheckable(FakeElement):
                async def is_checked(self) -> bool:
                    raise PlaywrightError("Error: Not a checkbox or radio button")

            with self.subTest(operation=name):
                events: list[tuple[object, ...]] = []
                driver, tab_id, target = self.driver_with_target(NotCheckable(events))

                with self.assertRaises(DriverFailureError) as caught:
                    await getattr(driver, name)(
                        tab_id,
                        target=target,
                        mark_visible_input=lambda sink=events: sink.append(("mark",)),
                    )

                self.assertEqual("invalid_target", caught.exception.code)
                self.assertNotIn("Not a checkbox", caught.exception.detail)
                self.assertNotIn(("mark",), events)

    async def test_native_select_failures_after_input_started_stay_untyped(
        self,
    ) -> None:
        class FailingSelect(FakeElement):
            async def select_option(
                self, value: str, *, timeout: float | None = None
            ) -> list[str]:
                raise PlaywrightError("private engine diagnostic")

        events: list[tuple[object, ...]] = []
        driver, tab_id, target = self.driver_with_target(FailingSelect(events))

        with self.assertRaises(PlaywrightError):
            await driver.select(
                tab_id,
                "option-2",
                target=target,
                mark_visible_input=lambda: events.append(("mark",)),
            )

        self.assertIn(("mark",), events)

    async def test_a_target_that_stays_unready_fails_fast_with_the_reason(
        self,
    ) -> None:
        class Unready(FakeElement):
            unready = ""
            seen: list[float | None]

            async def wait_for_element_state(
                self, state: str, *, timeout: float | None = None
            ) -> None:
                self.events.append(("wait", state))
                if state == self.unready:
                    self.seen.append(timeout)
                    raise PlaywrightTimeoutError(f"Timeout {timeout}ms exceeded")

        for unready in ("visible", "enabled"):
            with self.subTest(state=unready):
                events: list[tuple[object, ...]] = []
                element = Unready(events)
                element.unready = unready
                element.seen = []
                driver, tab_id, target = self.driver_with_target(element)

                with (
                    engine_deadline(Deadline(EventLoopClock(), 20_000)),
                    self.assertRaises(ProtocolError) as refused,
                ):
                    await driver.click(
                        tab_id,
                        target=target,
                        mark_visible_input=lambda sink=events: sink.append(("mark",)),
                    )

                self.assertEqual(INVALID_TARGET, refused.exception.code)
                self.assertEqual(
                    f"{UNREADY_DETAILS[unready]}; {UNREADY_GUIDANCE}",
                    refused.exception.detail,
                )
                [timeout] = element.seen
                assert timeout is not None
                self.assertLessEqual(timeout, TARGET_READY_GRACE_MS)
                self.assertNotIn(("mark",), events)

    async def test_engine_timeouts_after_input_are_deadline_expiry(
        self,
    ) -> None:
        class TimingOut(FakeElement):
            async def click(self, *, timeout: float | None = None) -> None:
                raise PlaywrightTimeoutError("Timeout 30000ms exceeded")

        events: list[tuple[object, ...]] = []
        driver, tab_id, target = self.driver_with_target(TimingOut(events))

        with self.assertRaises(DeadlineExpired):
            await driver.click(
                tab_id,
                target=target,
                mark_visible_input=lambda: events.append(("mark",)),
            )

        self.assertIn(("mark",), events)

    async def test_target_closed_during_input_is_left_for_the_health_probe(
        self,
    ) -> None:
        class Closed(FakeElement):
            async def click(self, *, timeout: float | None = None) -> None:
                raise PlaywrightTargetClosedError("Target closed")

        events: list[tuple[object, ...]] = []
        driver, tab_id, target = self.driver_with_target(Closed(events))

        with self.assertRaises(PlaywrightTargetClosedError):
            await driver.click(
                tab_id,
                target=target,
                mark_visible_input=lambda: events.append(("mark",)),
            )

    async def test_every_element_call_carries_an_engine_timeout(self) -> None:
        seen: list[float | None] = []

        class Recording(FakeElement):
            async def click(self, *, timeout: float | None = None) -> None:
                seen.append(timeout)

            async def scroll_into_view_if_needed(
                self, *, timeout: float | None = None
            ) -> None:
                seen.append(timeout)

            async def fill(self, value: str, *, timeout: float | None = None) -> None:
                seen.append(timeout)

            async def select_option(
                self, value: str, *, timeout: float | None = None
            ) -> list[str]:
                seen.append(timeout)
                return [value]

            async def wait_for_element_state(
                self, state: str, *, timeout: float | None = None
            ) -> None:
                seen.append(timeout)

        events: list[tuple[object, ...]] = []
        driver, tab_id, target = self.driver_with_target(Recording(events))
        mark = lambda: events.append(("mark",))

        await driver.click(tab_id, target=target, mark_visible_input=mark)
        await driver.fill(tab_id, "x", target=target, mark_visible_input=mark)
        await driver.select(tab_id, "v", target=target, mark_visible_input=mark)

        self.assertTrue(seen)
        self.assertTrue(
            all(isinstance(timeout, int) and timeout > 0 for timeout in seen)
        )


class FakeKeyboard:
    def __init__(self, events: list[tuple[object, ...]]) -> None:
        self.events = events

    async def insert_text(self, text: str) -> None:
        self.events.append(("insert_text", text))


class TypingPage(FakePage):
    def __init__(self, events: list[tuple[object, ...]]) -> None:
        super().__init__(events)
        self.keyboard = FakeKeyboard(events)


class CamoufoxForwardedTextTests(DriverTargetFixture):
    async def test_a_paste_stays_on_the_typed_path(self) -> None:
        element = FakeElement([])
        driver, tab_id, _ = self.driver_with_target(
            element, page=TypingPage(element.events)
        )

        await driver.forward_input(tab_id, TextEntry("typed"))
        await driver.forward_input(tab_id, PastedText("first\nsecond"))

        self.assertEqual(
            [("insert_text", "typed"), ("insert_text", "first\nsecond")],
            element.events,
        )

    async def test_a_login_fill_does_nothing_and_raises_nothing(self) -> None:
        element = FakeElement([])
        driver, tab_id, _ = self.driver_with_target(
            element, page=TypingPage(element.events)
        )

        await driver.forward_input(tab_id, FilledLogin("ada", "c0rrect horse"))
        await driver.forward_input(tab_id, TextEntry("typed"))

        self.assertEqual([("insert_text", "typed")], element.events)


if __name__ == "__main__":
    unittest.main()
