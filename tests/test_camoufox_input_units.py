from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path
from typing import cast

from live_web import camoufox_driver
from live_web.camoufox_driver import CamoufoxDriver, CamoufoxDriverConfig
from live_web.deadlines import DeadlineExpired
from live_web.driver import DriverFailureError
from live_web.protocol import ProtocolError
from tests.playwright_fakes import (
    PlaywrightError,
    PlaywrightTargetClosedError,
    PlaywrightTimeoutError,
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


class FakeElement:
    def __init__(self, events: list[tuple[object, ...]]) -> None:
        self.events = events
        self.choice: str | None = None
        self.checked = False
        self.toggles = True

    async def evaluate(self, expression: str, arg: object | None = None) -> object:
        if expression == camoufox_driver._HIDDEN_CHOICE_SCRIPT:
            self.events.append(("choice",))
            return self.choice
        if expression == "e => e.checked":
            return self.checked
        self.events.append(("evaluate",))
        return True

    async def click(
        self, *, timeout: float | None = None, trial: bool | None = None
    ) -> None:
        self.events.append(("click", trial))

    async def hover(
        self, *, timeout: float | None = None, trial: bool | None = None
    ) -> None:
        self.events.append(("hover", trial))

    async def check(
        self, *, timeout: float | None = None, trial: bool | None = None
    ) -> None:
        self.events.append(("check", trial))

    async def uncheck(
        self, *, timeout: float | None = None, trial: bool | None = None
    ) -> None:
        self.events.append(("uncheck", trial))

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
        self, element: FakeElement
    ) -> tuple[CamoufoxDriver, str, object]:
        root = Path(tempfile.gettempdir()) / "live-web-camoufox-input-tests"
        driver = CamoufoxDriver(
            CamoufoxDriverConfig(
                profile_dir=root / "profile",
                browser_dir=root / "browser",
                identity_path=root / "identity.json",
                profile_authority_path=root / "profile-authority.json",
            )
        )
        tab_id = driver._register(
            cast("camoufox_driver.CamoufoxPage", FakePage(element.events))
        )
        target = camoufox_driver._CamoufoxTarget(
            cast("camoufox_driver.CamoufoxElement", element), "target"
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
            [("choice",), ("click", True), ("mark",), ("click", None)],
            events,
        )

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
            [("hover", True), ("mark",), ("hover", None)],
            events,
        )

    async def test_checking_waits_for_actionability_before_marking_input(self) -> None:
        for method_name in ("check", "uncheck"):
            with self.subTest(method=method_name):
                events: list[tuple[object, ...]] = []
                element = FakeElement(events)
                driver, tab_id, target = self.driver_with_target(element)

                method = getattr(driver, method_name)
                await method(
                    tab_id,
                    target=target,
                    mark_visible_input=lambda events=events: events.append(("mark",)),
                )

                self.assertEqual(
                    [("choice",), (method_name, True), ("mark",), (method_name, None)],
                    events,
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
                (
                    "press",
                    "Meta+ArrowDown" if sys.platform == "darwin" else "Control+End",
                ),
                ("type", " appended"),
            ],
            events,
        )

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
            async def click(
                self, *, timeout: float | None = None, trial: bool | None = None
            ) -> None:
                self.events.append(("click", trial))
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
        self.assertEqual([("click", True), ("connected",)], events)

    async def test_started_engine_failure_remains_untyped_for_broker_translation(
        self,
    ) -> None:
        class FailingElement(FakeElement):
            async def click(
                self, *, timeout: float | None = None, trial: bool | None = None
            ) -> None:
                self.events.append(("click", trial))
                if not trial:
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
            [("choice",), ("click", True), ("mark",), ("click", None), ("evaluate",)],
            events,
        )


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
                async def check(
                    self, *, timeout: float | None = None, trial: bool | None = None
                ) -> None:
                    raise PlaywrightError("Error: Not a checkbox or radio button")

                async def uncheck(
                    self, *, timeout: float | None = None, trial: bool | None = None
                ) -> None:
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

    async def test_engine_timeouts_are_deadline_expiry_on_both_sides_of_input(
        self,
    ) -> None:
        class TimingOut(FakeElement):
            fail_trial = True

            async def click(
                self, *, timeout: float | None = None, trial: bool | None = None
            ) -> None:
                if bool(trial) is self.fail_trial:
                    raise PlaywrightTimeoutError("Timeout 30000ms exceeded")

        for fail_trial in (True, False):
            with self.subTest(trial=fail_trial):
                events: list[tuple[object, ...]] = []
                element = TimingOut(events)
                element.fail_trial = fail_trial
                driver, tab_id, target = self.driver_with_target(element)

                with self.assertRaises(DeadlineExpired):
                    await driver.click(
                        tab_id,
                        target=target,
                        mark_visible_input=lambda sink=events: sink.append(("mark",)),
                    )

    async def test_target_closed_during_input_is_left_for_the_health_probe(
        self,
    ) -> None:
        class Closed(FakeElement):
            async def click(
                self, *, timeout: float | None = None, trial: bool | None = None
            ) -> None:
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
            async def click(
                self, *, timeout: float | None = None, trial: bool | None = None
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


if __name__ == "__main__":
    unittest.main()
