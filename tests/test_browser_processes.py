from __future__ import annotations

import asyncio
import os
import signal
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from live_web.browser_processes import (
    BrowserProcesses,
    PsProcessTable,
    ShutdownPolicy,
)
from tests.browser_process_fakes import (
    BROWSER_TREE,
    BYSTANDERS,
    FAST,
    OWNER,
    FakeProcessTable,
    browser_command,
    browser_tree,
    fake_processes,
    record,
)


class BrowserExitTests(unittest.IsolatedAsyncioTestCase):
    async def test_graceful_close_that_exits_the_tree_sends_no_signal(self) -> None:
        table = browser_tree()
        processes = fake_processes(table)
        await processes.adopt()

        async def shutdown() -> None:
            table.exit_all(*BROWSER_TREE)

        outcome = await processes.close(shutdown)

        self.assertTrue(outcome.exited)
        self.assertIsNone(outcome.shutdown_error)
        self.assertEqual([], table.sent)
        self.assertFalse(processes.tracking)

    async def test_slow_exit_after_a_completed_close_is_awaited_not_signalled(
        self,
    ) -> None:
        table = browser_tree()
        processes = fake_processes(table)
        await processes.adopt()

        async def shutdown() -> None:
            for offset, pid in enumerate(BROWSER_TREE):
                table.exits_after_snapshots[pid] = table.snapshots + 3 + offset

        outcome = await processes.close(shutdown)

        self.assertTrue(outcome.exited)
        self.assertEqual([], table.sent)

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

        outcome = await asyncio.wait_for(processes.close(shutdown), 5)

        self.assertTrue(outcome.exited)
        self.assertIsNone(outcome.shutdown_error)
        self.assertEqual(
            {(pid, signal.SIGTERM) for pid in BROWSER_TREE}, set(table.sent)
        )
        self.assertTrue(cancelled.is_set())

    async def test_terminate_ignored_escalates_to_kill(self) -> None:
        table = browser_tree()
        table.immune = {(300, signal.SIGTERM), (301, signal.SIGTERM)}
        processes = fake_processes(table)

        async def shutdown() -> None:
            await asyncio.Event().wait()

        outcome = await asyncio.wait_for(processes.close(shutdown), 5)

        self.assertTrue(outcome.exited)
        self.assertIn((300, signal.SIGKILL), table.sent)
        self.assertIn((301, signal.SIGKILL), table.sent)
        self.assertNotIn((302, signal.SIGKILL), table.sent)

    async def test_survivor_of_kill_is_reported_as_not_exited(self) -> None:
        table = browser_tree()
        table.immune = {(300, signal.SIGTERM), (300, signal.SIGKILL)}
        processes = fake_processes(table)

        async def shutdown() -> None:
            await asyncio.Event().wait()

        outcome = await asyncio.wait_for(processes.close(shutdown), 5)

        self.assertFalse(outcome.exited)
        self.assertTrue(processes.tracking)
        self.assertIn(300, table.records)

    async def test_a_later_close_finishes_the_job_for_the_tracked_survivor(
        self,
    ) -> None:
        table = browser_tree()
        table.immune = {(300, signal.SIGTERM), (300, signal.SIGKILL)}
        processes = fake_processes(table)
        await processes.close(None)
        table.immune.clear()

        outcome = await processes.close(None)

        self.assertTrue(outcome.exited)
        self.assertNotIn(300, table.records)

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

    async def test_an_unavailable_process_table_cannot_confirm_exit(self) -> None:
        table = browser_tree()
        table.failing = True
        processes = fake_processes(table)

        outcome = await processes.close(None)

        self.assertFalse(outcome.exited)
        self.assertEqual([], table.sent)

    async def test_a_defunct_process_counts_as_exited(self) -> None:
        table = browser_tree()
        for pid in BROWSER_TREE:
            table.records[pid] = record(
                pid, table.records[pid].parent_pid, defunct=True
            )

        outcome = await fake_processes(table).close(None)

        self.assertTrue(outcome.exited)
        self.assertEqual([], table.sent)


class BrowserIdentificationTests(unittest.IsolatedAsyncioTestCase):
    async def test_only_the_driver_browser_tree_is_ever_signalled(self) -> None:
        table = browser_tree()
        processes = fake_processes(table)

        async def shutdown() -> None:
            await asyncio.Event().wait()

        outcome = await asyncio.wait_for(processes.close(shutdown), 5)

        self.assertTrue(outcome.exited)
        signalled = {pid for pid, _ in table.sent}
        self.assertEqual(set(BROWSER_TREE), signalled)
        for pid in BYSTANDERS:
            self.assertIn(pid, table.records)

    async def test_a_same_profile_process_outside_the_owner_is_not_signalled_and_blocks_exit(
        self,
    ) -> None:
        table = browser_tree()
        table.records[960] = record(960, 1, browser_command())
        table.records[961] = record(961, 960, "plugin-container -contentproc")
        processes = fake_processes(table)

        outcome = await processes.close(None)

        self.assertFalse(outcome.exited)
        self.assertEqual(set(BROWSER_TREE), {pid for pid, _ in table.sent})
        self.assertIn(960, table.records)
        self.assertIn(961, table.records)

    async def test_a_different_profile_in_the_same_parent_is_ignored(self) -> None:
        table = browser_tree()
        processes = fake_processes(table, Path("/profiles/unrelated"))

        outcome = await processes.close(None)

        self.assertTrue(outcome.exited)
        self.assertEqual([], table.sent)

    async def test_a_profile_that_only_shares_a_prefix_is_not_matched(self) -> None:
        table = FakeProcessTable(
            record(300, OWNER, browser_command(Path("/profiles/live-web-2")))
        )

        outcome = await fake_processes(table).close(None)

        self.assertTrue(outcome.exited)
        self.assertEqual([], table.sent)

    async def test_a_reused_pid_is_never_signalled(self) -> None:
        table = browser_tree()
        processes = fake_processes(table)
        await processes.adopt()
        table.exit_all(*BROWSER_TREE)
        table.records[301] = record(301, 1, "unrelated", started="t9")

        outcome = await processes.close(None)

        self.assertTrue(outcome.exited)
        self.assertEqual([], table.sent)
        self.assertIn(301, table.records)

    async def test_orphaned_helpers_stay_tracked_after_their_parent_exits(self) -> None:
        table = browser_tree()
        processes = fake_processes(table)
        await processes.adopt()
        table.exit_all(200, 300)
        table.records[301] = record(301, 1, "plugin-container -contentproc")

        outcome = await asyncio.wait_for(processes.close(None), 5)

        self.assertTrue(outcome.exited)
        self.assertIn((301, signal.SIGTERM), table.sent)
        self.assertEqual({301, 302}, {pid for pid, _ in table.sent})


class RealProcessTests(unittest.IsolatedAsyncioTestCase):
    def spawn(self, profile: Path, program: str) -> subprocess.Popen[bytes]:
        process = subprocess.Popen(
            [sys.executable, "-c", program, "-profile", str(profile)],
            stdout=subprocess.PIPE,
        )
        assert process.stdout is not None
        self.addCleanup(process.stdout.close)
        self.addCleanup(process.wait)
        self.addCleanup(process.kill)
        self.assertEqual(b"ready\n", process.stdout.readline())
        return process

    async def test_terminates_a_real_child_launched_with_the_profile(self) -> None:
        sleeper = "import time; print('ready', flush=True); time.sleep(60)"
        with tempfile.TemporaryDirectory() as directory:
            profile = Path(directory) / "profile"
            other = Path(directory) / "other"
            browser = self.spawn(profile, sleeper)
            bystander = self.spawn(other, sleeper)
            processes = BrowserProcesses(profile, policy=FAST)

            outcome = await asyncio.wait_for(processes.close(None), 10)

            self.assertTrue(outcome.exited)
            self.assertEqual(-signal.SIGTERM, browser.wait(timeout=5))
            self.assertIsNone(bystander.poll())

    async def test_kills_a_real_child_that_ignores_terminate(self) -> None:
        stubborn = (
            "import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); "
            "print('ready', flush=True); time.sleep(60)"
        )
        with tempfile.TemporaryDirectory() as directory:
            profile = Path(directory) / "profile"
            browser = self.spawn(profile, stubborn)
            processes = BrowserProcesses(profile, policy=FAST)

            outcome = await asyncio.wait_for(processes.close(None), 10)

            self.assertTrue(outcome.exited)
            self.assertEqual(-signal.SIGKILL, browser.wait(timeout=5))

    async def test_process_table_lists_this_process_with_a_stable_identity(
        self,
    ) -> None:
        table = PsProcessTable()

        first = {item.pid: item for item in table.snapshot()}[os.getpid()]
        second = {item.pid: item for item in table.snapshot()}[os.getpid()]

        self.assertEqual(first.started, second.started)
        self.assertEqual(os.getppid(), first.parent_pid)
        self.assertFalse(first.defunct)


class ShutdownPolicyTests(unittest.TestCase):
    def test_rejects_negative_and_non_finite_timeouts(self) -> None:
        for field in ("graceful_timeout", "terminate_timeout", "kill_timeout"):
            for value in (-1.0, float("inf"), float("nan")):
                with (
                    self.subTest(field=field, value=value),
                    self.assertRaises(ValueError),
                ):
                    ShutdownPolicy(**{field: value})

    def test_rejects_a_zero_poll_interval(self) -> None:
        with self.assertRaises(ValueError):
            ShutdownPolicy(poll_interval=0)


if __name__ == "__main__":
    unittest.main()
