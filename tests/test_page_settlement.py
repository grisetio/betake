from __future__ import annotations

import asyncio
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

from live_web.camoufox_driver import CamoufoxDriver, CamoufoxDriverConfig
from live_web.driver import DriverDialog
from live_web.page_activity import MAX_PENDING_DIALOGS_PER_TAB, PageActivityTracker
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
    def __init__(self, page: object, kind: str, message: str) -> None:
        self.page = page
        self.type = kind
        self.message = message
        self.dismissed = 0

    async def dismiss(self) -> None:
        self.dismissed += 1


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
