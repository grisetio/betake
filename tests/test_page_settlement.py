from __future__ import annotations

import asyncio
import tempfile
import unittest
from collections.abc import Awaitable, Callable
from pathlib import Path
from types import SimpleNamespace
from typing import cast

from betake.camoufox_driver import CamoufoxDriver, CamoufoxDriverConfig
from betake.driver import DriverDialog
from betake.page_activity import (
    MAX_PENDING_DIALOGS_PER_TAB,
    SETTLE_REQUEST_HOLD_SECONDS,
    PageActivityTracker,
    RequestsInFlight,
)
from betake.protocol import ProtocolError
from betake.protocol.errors import INVALID_TARGET, NOT_FOUND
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


def dialog_handler(
    context: FakeContext,
) -> Callable[[ScriptedDialog], Awaitable[object]]:
    return cast(
        "Callable[[ScriptedDialog], Awaitable[object]]",
        context.event_handlers["dialog"][0],
    )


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

    def test_a_request_older_than_the_hold_is_no_longer_pending(self) -> None:
        now = [0.0]
        tracker = PageActivityTracker(RequestsInFlight(lambda: now[0]))
        page = object()

        tracker.request_started(page, request("xhr"))
        now[0] += SETTLE_REQUEST_HOLD_SECONDS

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


class RequestsInFlightTests(unittest.TestCase):
    def setUp(self) -> None:
        self.now = 100.0
        self.requests = RequestsInFlight(lambda: self.now)

    def test_a_request_holds_until_it_ends(self) -> None:
        self.requests.started("tab-1", "1")
        self.requests.started("tab-1", "2")
        self.requests.ended("tab-1", "1")

        self.assertEqual(1, self.requests.holding("tab-1"))
        self.assertEqual(0, self.requests.holding("tab-2"))

    def test_a_request_older_than_the_hold_no_longer_holds(self) -> None:
        self.requests.started("tab-1", "long poll")
        self.now += SETTLE_REQUEST_HOLD_SECONDS / 2
        self.requests.started("tab-1", "fresh")
        self.now += SETTLE_REQUEST_HOLD_SECONDS / 2

        self.assertEqual(1, self.requests.holding("tab-1"))
        self.now += SETTLE_REQUEST_HOLD_SECONDS / 2
        self.assertEqual(0, self.requests.holding("tab-1"))

    def test_a_request_past_the_hold_stays_in_flight_until_it_ends(self) -> None:
        self.requests.started("tab-1", "slow")
        self.now += SETTLE_REQUEST_HOLD_SECONDS * 2

        self.assertEqual(0, self.requests.holding("tab-1"))
        self.assertEqual(
            1,
            self.requests.started_within("tab-1", SETTLE_REQUEST_HOLD_SECONDS * 3),
        )
        self.assertEqual(
            0, self.requests.started_within("tab-1", SETTLE_REQUEST_HOLD_SECONDS)
        )
        self.requests.ended("tab-1", "slow")
        self.assertEqual(
            0,
            self.requests.started_within("tab-1", SETTLE_REQUEST_HOLD_SECONDS * 3),
        )

    def test_a_repeated_start_keeps_the_first_start(self) -> None:
        self.requests.started("tab-1", "1")
        self.now += SETTLE_REQUEST_HOLD_SECONDS
        self.requests.started("tab-1", "1")

        self.assertEqual(0, self.requests.holding("tab-1"))

    def test_forgetting_an_owner_drops_its_requests(self) -> None:
        self.requests.started("tab-1", "1")
        self.requests.started("tab-2", "1")
        self.requests.forget("tab-1")

        self.assertEqual(0, self.requests.holding("tab-1"))
        self.assertEqual(1, self.requests.holding("tab-2"))
        self.requests.reset()
        self.assertEqual(0, self.requests.holding("tab-2"))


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
        transport.context.page_list.append(page)
        driver._register(page)
        return driver, page, driver._tab_ids[page], transport.context

    async def test_dialogs_are_dismissed_and_reported_once(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, page, tab_id, context = await self.scripted(Path(directory))
            dialog = ScriptedDialog(page, "confirm", "Delete everything?")

            await dialog_handler(context)(dialog)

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
                await dialog_handler(context)(confirm)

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
            handler = dialog_handler(context)
            first = ScriptedDialog(page, "prompt", "Name", "Untitled")
            second = ScriptedDialog(page, "prompt", "Name", "Untitled")

            with driver.holding_dialogs(tab_id):
                await handler(first)
                await driver.answer_dialog(tab_id, accept=True)
                await handler(second)
                await driver.answer_dialog(tab_id, accept=True, text="Atlas")

            self.assertEqual(["Untitled"], first.accepted)
            self.assertEqual(["Atlas"], second.accepted)

    async def test_text_is_refused_for_a_dialog_that_is_not_a_prompt(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, page, tab_id, context = await self.scripted(Path(directory))
            confirm = ScriptedDialog(page, "confirm", "Sure?")
            with driver.holding_dialogs(tab_id):
                await dialog_handler(context)(confirm)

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
                await dialog_handler(context)(alert)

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
                await dialog_handler(context)(confirm)
                return await blocked

            page.evaluate = evaluate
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
            context.event_handlers["request"][0](pending)

            settling = asyncio.ensure_future(
                driver.settle(tab_id, quiet_ms=50, timeout_ms=5_000)
            )
            await asyncio.sleep(0.25)
            self.assertEqual([], page.evaluations)
            context.event_handlers["requestfinished"][0](pending)
            await settling

            self.assertEqual(1, len(page.evaluations))
            self.assertEqual(
                50, cast("dict[str, object]", page.evaluations[0])["quietMs"]
            )

    async def test_settle_gives_up_at_its_timeout_while_requests_stay_pending(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, page, tab_id, context = await self.scripted(Path(directory))
            context.event_handlers["request"][0](request("xhr", page))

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
