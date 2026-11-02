from __future__ import annotations

import asyncio
import unittest

from live_web.driver import DriverDialog
from live_web.held_dialogs import HeldDialogs

CONFIRM = DriverDialog("confirm", "Sure?")


class HeldDialogsTests(unittest.IsolatedAsyncioTestCase):
    async def test_dialogs_are_held_only_while_a_tab_is_holding(self) -> None:
        dialogs = HeldDialogs()

        self.assertFalse(dialogs.hold("tab-1", object(), CONFIRM))
        with dialogs.holding("tab-1"):
            self.assertFalse(dialogs.hold("tab-2", object(), CONFIRM))
            self.assertTrue(dialogs.hold("tab-1", object(), CONFIRM))
            self.assertFalse(dialogs.hold("tab-1", object(), CONFIRM))

        self.assertEqual(CONFIRM, dialogs.open("tab-1"))
        self.assertIsNone(dialogs.open("tab-2"))

    async def test_work_finishing_first_returns_its_result(self) -> None:
        dialogs = HeldDialogs()

        async def work() -> str:
            return "done"

        with dialogs.holding("tab-1"):
            self.assertEqual("done", await dialogs.until_dialog("tab-1", work()))

    async def test_a_dialog_interrupts_work_it_blocks(self) -> None:
        dialogs = HeldDialogs()
        blocked = asyncio.get_running_loop().create_future()

        async def work() -> str:
            dialogs.hold("tab-1", object(), CONFIRM)
            return await blocked

        with dialogs.holding("tab-1"):
            self.assertIsNone(await dialogs.until_dialog("tab-1", work()))
            self.assertIsNone(await dialogs.until_dialog("tab-1", work()))

        dialogs.reset()
        await asyncio.sleep(0)
        self.assertIsNone(dialogs.open("tab-1"))

    async def test_failures_surface_when_no_dialog_interrupts(self) -> None:
        dialogs = HeldDialogs()

        async def work() -> None:
            raise RuntimeError("detached")

        with dialogs.holding("tab-1"), self.assertRaises(RuntimeError):
            await dialogs.until_dialog("tab-1", work())

    async def test_releasing_and_forgetting_close_the_held_dialog(self) -> None:
        dialogs = HeldDialogs()
        handle = object()
        with dialogs.holding("tab-1"):
            dialogs.hold("tab-1", handle, CONFIRM)
            held = dialogs.release("tab-1")
            assert held is not None
            self.assertIs(handle, held.handle)
            self.assertIsNone(dialogs.release("tab-1"))
            dialogs.hold("tab-1", handle, CONFIRM)

        dialogs.forget("tab-1")

        self.assertIsNone(dialogs.open("tab-1"))

    async def test_a_closed_dialog_is_released_only_by_its_own_handle(self) -> None:
        dialogs = HeldDialogs()
        with dialogs.holding("tab-1"):
            dialogs.hold("tab-1", "2", CONFIRM)

        dialogs.closed("tab-1", "1")
        self.assertEqual(CONFIRM, dialogs.open("tab-1"))
        dialogs.closed("tab-1", "2")
        self.assertIsNone(dialogs.open("tab-1"))


if __name__ == "__main__":
    unittest.main()
