from __future__ import annotations

import asyncio
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

from live_web.camoufox_driver import CamoufoxDriver, CamoufoxDriverConfig
from live_web.driver import DriverDialog
from live_web.page_activity import MAX_PENDING_DIALOGS_PER_TAB, PageActivityTracker
from live_web.protocol import ProtocolError
from live_web.protocol.errors import INVALID_TARGET, NOT_FOUND
from tests.test_camoufox_driver import (
    FakeContext,
    FakePage,
    FakeTransport,
    make_browser_dir,
    seed_identity,
)


class ScriptedPage(FakePage):
    def __init__(self) -> None:
        super().__init__("https://example.test/", "Example")
        self.evaluations: list[object] = []
        self.evaluation_failures = 0

    async def evaluate(self, expression: str, arg: object | None = None) -> object:
        self.evaluations.append(arg)
        if self.evaluation_failures:
            self.evaluation_failures -= 1
            raise RuntimeError("Execution context was destroyed")
        return None


class ScriptedDialog:
    def __init__(
        self, page: object, kind: str, message: str, default_value: str = ""
    ) -> None:
        self.page = page
        self.type = kind
        self.message = message
        self.default_value = default_value
        self.dismissed = 0
        self.accepted: list[str | None] = []

    async def dismiss(self) -> None:
        self.dismissed += 1

    async def accept(self, prompt_text: str | None = None) -> None:
        self.accepted.append(prompt_text)


class ScriptedRequest:
    def __init__(self, resource_type: str, page: object | None) -> None:
        self.resource_type = resource_type
        self.frame = SimpleNamespace(page=page)


def request(resource_type: str, page: object | None = None) -> ScriptedRequest:
    return ScriptedRequest(resource_type, page)


class PageActivityTrackerTests(unittest.TestCase):
    def test_only_script_driven_resource_types_count_as_pending(self) -> None:
        tracker = PageActivityTracker()
        page = object()
        fetch, image = request("fetch"), request("image")

        tracker.request_started(page, fetch)
        tracker.request_started(page, image)

        self.assertEqual(1, tracker.pending_requests(page))
        tracker.request_ended(page, fetch)
        self.assertEqual(0, tracker.pending_requests(page))

    def test_dialogs_are_taken_once_and_bounded(self) -> None:
        tracker = PageActivityTracker()
        for index in range(MAX_PENDING_DIALOGS_PER_TAB + 3):
            tracker.dialog_opened("tab-1", "alert", f"message {index}")

        taken = tracker.take_dialogs("tab-1")

        self.assertEqual(MAX_PENDING_DIALOGS_PER_TAB, len(taken))
        self.assertEqual(DriverDialog("alert", "message 3"), taken[0])
        self.assertEqual((), tracker.take_dialogs("tab-1"))

    def test_closing_a_page_forgets_its_activity(self) -> None:
        tracker = PageActivityTracker()
        page = object()
        tracker.request_started(page, request("xhr"))
        tracker.dialog_opened("tab-1", "confirm", "Sure?")

        tracker.forget(page, "tab-1")

        self.assertEqual(0, tracker.pending_requests(page))
        self.assertEqual((), tracker.take_dialogs("tab-1"))


class DriverSettlementTests(unittest.IsolatedAsyncioTestCase):
    async def scripted(
        self, root: Path
    ) -> tuple[CamoufoxDriver, ScriptedPage, str, FakeContext]:
        seed_identity(root)
        transport = FakeTransport()
        driver = CamoufoxDriver(
            CamoufoxDriverConfig(
                profile_dir=root / "profile",
                browser_dir=make_browser_dir(root),
                identity_path=root / "state" / "identity.json",
                profile_authority_path=root / "runtime" / "profile-authority.json",
            ),
            transport=transport,
        )
        await driver.start()
        assert transport.context is not None
        page = ScriptedPage()
        transport.context.pages.append(page)
        driver._register(page)
        return driver, page, driver._tab_ids[page], transport.context

    async def test_dialogs_are_dismissed_and_reported_once(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, page, tab_id, context = await self.scripted(Path(directory))
            dialog = ScriptedDialog(page, "confirm", "Delete everything?")

            await context.event_handlers["dialog"][0](dialog)  # type: ignore[operator]

            self.assertEqual(1, dialog.dismissed)
            self.assertEqual(
                (DriverDialog("confirm", "Delete everything?"),),
                driver.take_dialogs(tab_id),
            )
            self.assertEqual((), driver.take_dialogs(tab_id))

    async def test_a_dialog_opened_while_held_stays_open_until_answered(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, page, tab_id, context = await self.scripted(Path(directory))
            confirm = ScriptedDialog(page, "confirm", "Delete everything?")

            with driver.holding_dialogs(tab_id):
                await context.event_handlers["dialog"][0](confirm)  # type: ignore[operator]

            self.assertEqual(0, confirm.dismissed)
            self.assertEqual(
                DriverDialog("confirm", "Delete everything?"),
                driver.open_dialog(tab_id),
            )
            self.assertEqual((), driver.take_dialogs(tab_id))
            await driver.answer_dialog(tab_id, accept=True)
            self.assertEqual([None], confirm.accepted)
            self.assertIsNone(driver.open_dialog(tab_id))

    async def test_a_prompt_takes_its_default_unless_given_text(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, page, tab_id, context = await self.scripted(Path(directory))
            handler = context.event_handlers["dialog"][0]
            first = ScriptedDialog(page, "prompt", "Name", "Untitled")
            second = ScriptedDialog(page, "prompt", "Name", "Untitled")

            with driver.holding_dialogs(tab_id):
                await handler(first)  # type: ignore[operator]
                await driver.answer_dialog(tab_id, accept=True)
                await handler(second)  # type: ignore[operator]
                await driver.answer_dialog(tab_id, accept=True, text="Atlas")

            self.assertEqual(["Untitled"], first.accepted)
            self.assertEqual(["Atlas"], second.accepted)

    async def test_text_is_refused_for_a_dialog_that_is_not_a_prompt(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, page, tab_id, context = await self.scripted(Path(directory))
            confirm = ScriptedDialog(page, "confirm", "Sure?")
            with driver.holding_dialogs(tab_id):
                await context.event_handlers["dialog"][0](confirm)  # type: ignore[operator]

            with self.assertRaises(ProtocolError) as raised:
                await driver.answer_dialog(tab_id, accept=True, text="yes")

            self.assertEqual(INVALID_TARGET, raised.exception.code)
            self.assertIsNotNone(driver.open_dialog(tab_id))
            await driver.answer_dialog(tab_id, accept=False)
            self.assertEqual(1, confirm.dismissed)
            with self.assertRaises(ProtocolError) as missing:
                await driver.answer_dialog(tab_id, accept=False)
            self.assertEqual(NOT_FOUND, missing.exception.code)

    async def test_alerts_are_dismissed_even_while_held(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, page, tab_id, context = await self.scripted(Path(directory))
            alert = ScriptedDialog(page, "alert", "Saved")

            with driver.holding_dialogs(tab_id):
                await context.event_handlers["dialog"][0](alert)  # type: ignore[operator]

            self.assertEqual(1, alert.dismissed)
            self.assertIsNone(driver.open_dialog(tab_id))
            self.assertEqual(
                (DriverDialog("alert", "Saved"),), driver.take_dialogs(tab_id)
            )

    async def test_settle_returns_while_a_held_dialog_blocks_the_page(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, page, tab_id, context = await self.scripted(Path(directory))
            confirm = ScriptedDialog(page, "confirm", "Sure?")
            blocked = asyncio.get_running_loop().create_future()

            async def evaluate(expression: str, arg: object | None = None) -> object:
                await context.event_handlers["dialog"][0](confirm)  # type: ignore[operator]
                return await blocked

            page.evaluate = evaluate  # type: ignore[method-assign]
            with driver.holding_dialogs(tab_id):
                await asyncio.wait_for(
                    driver.settle(tab_id, quiet_ms=50, timeout_ms=5_000), 2
                )

            self.assertIsNotNone(driver.open_dialog(tab_id))

    async def test_settle_waits_for_pending_requests_before_watching_the_dom(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, page, tab_id, context = await self.scripted(Path(directory))
            pending = request("fetch", page)
            context.event_handlers["request"][0](pending)  # type: ignore[operator]

            settling = asyncio.ensure_future(
                driver.settle(tab_id, quiet_ms=50, timeout_ms=5_000)
            )
            await asyncio.sleep(0.25)
            self.assertEqual([], page.evaluations)
            context.event_handlers["requestfinished"][0](pending)  # type: ignore[operator]
            await settling

            self.assertEqual(1, len(page.evaluations))
            self.assertEqual(50, page.evaluations[0]["quietMs"])  # type: ignore[index]

    async def test_settle_gives_up_at_its_timeout_while_requests_stay_pending(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, page, tab_id, context = await self.scripted(Path(directory))
            context.event_handlers["request"][0](request("xhr", page))  # type: ignore[operator]

            started = asyncio.get_running_loop().time()
            await driver.settle(tab_id, quiet_ms=50, timeout_ms=300)

            self.assertLess(asyncio.get_running_loop().time() - started, 2.0)
            self.assertEqual([], page.evaluations)

    async def test_settle_retries_after_a_navigation_destroys_the_context(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, page, tab_id, _ = await self.scripted(Path(directory))
            page.evaluation_failures = 1

            await driver.settle(tab_id, quiet_ms=50, timeout_ms=5_000)

            self.assertEqual(2, len(page.evaluations))


if __name__ == "__main__":
    unittest.main()
