from __future__ import annotations

import asyncio
import signal
import unittest

from tests.browser_process_fakes import (
    BROWSER_TREE,
    browser_tree,
    fake_processes,
)
from tests.hang_guard import HANG_GUARD_SECONDS


class BrowserExitTests(unittest.IsolatedAsyncioTestCase):
    async def test_hung_close_escalates_to_terminate_and_is_not_awaited_forever(
        self,
    ) -> None:
        table = browser_tree()
        processes = fake_processes(table)
        cancelled = asyncio.Event()

        async def shutdown() -> None:
            try:
                await asyncio.Event().wait()
            except asyncio.CancelledError:
                cancelled.set()
                raise

        outcome = await asyncio.wait_for(processes.close(shutdown), HANG_GUARD_SECONDS)

        self.assertTrue(outcome.exited)
        self.assertIsNone(outcome.shutdown_error)
        self.assertEqual(
            {(pid, signal.SIGTERM) for pid in BROWSER_TREE}, set(table.sent)
        )
        self.assertTrue(cancelled.is_set())

    async def test_shutdown_error_within_the_graceful_window_is_reported(self) -> None:
        table = browser_tree()
        processes = fake_processes(table)
        failure = RuntimeError("pipe closed")

        async def shutdown() -> None:
            table.exit_all(*BROWSER_TREE)
            raise failure

        outcome = await processes.close(shutdown)

        self.assertTrue(outcome.exited)
        self.assertIs(failure, outcome.shutdown_error)


if __name__ == "__main__":
    unittest.main()
