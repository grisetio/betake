from __future__ import annotations

import asyncio
import unittest
from collections.abc import Mapping

from betake.driver import DriverDialog
from betake.firefox_dialogs import FirefoxDialogs
from betake.held_dialogs import HeldDialogs
from betake.page_activity import (
    MAX_PENDING_DIALOGS_PER_TAB,
    SETTLE_REQUEST_HOLD_SECONDS,
    PageActivityTracker,
    RequestsInFlight,
)
from betake.protocol import ProtocolError
from betake.protocol.errors import INVALID_TARGET, NOT_FOUND
from tests.hang_guard import HANG_GUARD_SECONDS

TAB = "tab-1"


class Dialogs(FirefoxDialogs):
    def __init__(self) -> None:
        self._activity = PageActivityTracker()
        self._dialogs = HeldDialogs()
        self._dismissals = set()
        self.answers: list[Mapping[str, object]] = []

    async def _call(
        self, method: str, params: Mapping[str, object] | None = None
    ) -> object:
        assert method == "dialog_answer" and params is not None
        self.answers.append(params)
        return None

    def _handle(self, tab_id: str) -> str:
        return f"handle-{tab_id}"

    async def opened(
        self, handle: str, kind: str, message: str, default: str = ""
    ) -> None:
        self._on_dialog_opened(
            TAB,
            {"dialog": handle, "kind": kind, "message": message, "default": default},
        )
        await asyncio.gather(*self._dismissals)


class PageActivityTrackerTests(unittest.TestCase):
    def test_dialogs_are_taken_once_and_bounded(self) -> None:
        tracker = PageActivityTracker()
        for index in range(MAX_PENDING_DIALOGS_PER_TAB + 3):
            tracker.dialog_opened(TAB, "alert", f"message {index}")

        taken = tracker.take_dialogs(TAB)

        self.assertEqual(MAX_PENDING_DIALOGS_PER_TAB, len(taken))
        self.assertEqual(DriverDialog("alert", "message 3"), taken[0])
        self.assertEqual((), tracker.take_dialogs(TAB))

    def test_closing_a_tab_forgets_its_activity(self) -> None:
        tracker = PageActivityTracker()
        tracker.dialog_opened(TAB, "confirm", "Sure?")
        tracker.file_chooser_opened(TAB)
        tracker.external_app_requested(TAB, "mailto")
        tracker.print_requested(TAB)

        tracker.forget(TAB)

        self.assertEqual((), tracker.take_dialogs(TAB))
        self.assertFalse(tracker.take_unanswered_file_chooser(TAB))
        self.assertEqual((), tracker.take_external_app_requests(TAB))
        self.assertFalse(tracker.take_print_request(TAB))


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


class DialogTests(unittest.IsolatedAsyncioTestCase):
    async def test_dialogs_are_dismissed_and_reported_once(self) -> None:
        dialogs = Dialogs()

        await dialogs.opened("d1", "confirm", "Delete everything?")

        self.assertEqual([{"dialog": "d1", "accept": False}], dialogs.answers)
        self.assertEqual(
            (DriverDialog("confirm", "Delete everything?"),),
            dialogs.take_dialogs(TAB),
        )
        self.assertEqual((), dialogs.take_dialogs(TAB))

    async def test_a_dialog_opened_while_held_stays_open_until_answered(
        self,
    ) -> None:
        dialogs = Dialogs()

        with dialogs.holding_dialogs(TAB):
            await dialogs.opened("d1", "confirm", "Delete everything?")

        self.assertEqual([], dialogs.answers)
        self.assertEqual(
            DriverDialog("confirm", "Delete everything?"), dialogs.open_dialog(TAB)
        )
        self.assertEqual((), dialogs.take_dialogs(TAB))
        await dialogs.answer_dialog(TAB, accept=True)
        self.assertEqual([{"dialog": "d1", "accept": True}], dialogs.answers)
        self.assertIsNone(dialogs.open_dialog(TAB))

    async def test_a_prompt_takes_its_default_unless_given_text(self) -> None:
        dialogs = Dialogs()

        with dialogs.holding_dialogs(TAB):
            await dialogs.opened("d1", "prompt", "Name", "Untitled")
            await dialogs.answer_dialog(TAB, accept=True)
            await dialogs.opened("d2", "prompt", "Name", "Untitled")
            await dialogs.answer_dialog(TAB, accept=True, text="Atlas")

        self.assertEqual(
            [
                {"dialog": "d1", "accept": True, "text": "Untitled"},
                {"dialog": "d2", "accept": True, "text": "Atlas"},
            ],
            dialogs.answers,
        )

    async def test_text_is_refused_for_a_dialog_that_is_not_a_prompt(self) -> None:
        dialogs = Dialogs()
        with dialogs.holding_dialogs(TAB):
            await dialogs.opened("d1", "confirm", "Sure?")

        with self.assertRaises(ProtocolError) as raised:
            await dialogs.answer_dialog(TAB, accept=True, text="yes")

        self.assertEqual(INVALID_TARGET, raised.exception.code)
        self.assertIsNotNone(dialogs.open_dialog(TAB))
        await dialogs.answer_dialog(TAB, accept=False)
        self.assertEqual([{"dialog": "d1", "accept": False}], dialogs.answers)
        with self.assertRaises(ProtocolError) as missing:
            await dialogs.answer_dialog(TAB, accept=False)
        self.assertEqual(NOT_FOUND, missing.exception.code)

    async def test_alerts_are_dismissed_even_while_held(self) -> None:
        dialogs = Dialogs()

        with dialogs.holding_dialogs(TAB):
            await dialogs.opened("d1", "alert", "Saved")

        self.assertEqual([{"dialog": "d1", "accept": False}], dialogs.answers)
        self.assertIsNone(dialogs.open_dialog(TAB))
        self.assertEqual((DriverDialog("alert", "Saved"),), dialogs.take_dialogs(TAB))

    async def test_a_dialog_the_browser_closed_is_no_longer_open(self) -> None:
        dialogs = Dialogs()
        with dialogs.holding_dialogs(TAB):
            await dialogs.opened("d1", "confirm", "Sure?")

        dialogs._on_dialog_closed(TAB, {"dialog": "d1"})

        self.assertIsNone(dialogs.open_dialog(TAB))

    async def test_work_runs_to_its_result_when_no_dialog_is_held(self) -> None:
        dialogs = Dialogs()

        async def settle() -> str:
            return "settled"

        self.assertEqual("settled", await dialogs._dialogs.until_dialog(TAB, settle()))

    async def test_work_returns_while_a_held_dialog_blocks_the_page(self) -> None:
        dialogs = Dialogs()
        blocked: asyncio.Future[None] = asyncio.get_running_loop().create_future()

        async def settle() -> None:
            await dialogs.opened("d1", "confirm", "Sure?")
            await blocked

        with dialogs.holding_dialogs(TAB):
            result = await asyncio.wait_for(
                dialogs._dialogs.until_dialog(TAB, settle()), HANG_GUARD_SECONDS
            )

        self.assertIsNone(result)
        self.assertIsNotNone(dialogs.open_dialog(TAB))


if __name__ == "__main__":
    unittest.main()
