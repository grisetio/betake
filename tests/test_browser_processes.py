from __future__ import annotations

import asyncio
import os
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from collections.abc import Sequence
from pathlib import Path
from unittest import mock

from betake.browser_processes import (
    BrowserProcesses,
    ProcessRecord,
    PsProcessTable,
    ShutdownPolicy,
    parse_process_table,
)
from tests.browser_process_fakes import (
    BROWSER_TREE,
    BYSTANDERS,
    FAST,
    LEFTOVER_TREE,
    OWNER,
    PATIENT,
    PINNED_EXECUTABLE,
    PROFILE,
    FakeProcessTable,
    browser_command,
    browser_tree,
    fake_processes,
    leftover_command,
    leftover_records,
    record,
)
from tests.hang_guard import HANG_GUARD_SECONDS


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
        processes = fake_processes(table, policy=PATIENT)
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

        outcome = await asyncio.wait_for(processes.close(shutdown), HANG_GUARD_SECONDS)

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

        outcome = await asyncio.wait_for(processes.close(shutdown), HANG_GUARD_SECONDS)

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

        outcome = await asyncio.wait_for(processes.close(shutdown), HANG_GUARD_SECONDS)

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

        outcome = await asyncio.wait_for(processes.close(shutdown), HANG_GUARD_SECONDS)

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
            record(300, OWNER, browser_command(Path("/profiles/betake-2")))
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

        outcome = await asyncio.wait_for(processes.close(None), HANG_GUARD_SECONDS)

        self.assertTrue(outcome.exited)
        self.assertIn((301, signal.SIGTERM), table.sent)
        self.assertEqual({301, 302}, {pid for pid, _ in table.sent})


def leftover_table(*extra: ProcessRecord) -> FakeProcessTable:
    table = browser_tree()
    for item in leftover_records():
        table.records[item.pid] = item
    for item in extra:
        table.records[item.pid] = item
    return table


class LeftoverBrowserTests(unittest.IsolatedAsyncioTestCase):
    async def reap(
        self,
        table: FakeProcessTable,
        *,
        lock_held: bool = True,
        profile: Path = PROFILE,
        executable: str = PINNED_EXECUTABLE,
    ) -> tuple[bool, BrowserProcesses]:
        processes = fake_processes(table, profile)
        cleared = await asyncio.wait_for(
            processes.reap_leftovers(executable, profile_lock_held=lock_held),
            HANG_GUARD_SECONDS,
        )
        return cleared, processes

    async def test_an_orphaned_pinned_browser_on_this_profile_is_terminated(
        self,
    ) -> None:
        table = leftover_table()

        cleared, processes = await self.reap(table)

        self.assertTrue(cleared)
        self.assertEqual(
            {(pid, signal.SIGTERM) for pid in LEFTOVER_TREE}, set(table.sent)
        )
        for pid in LEFTOVER_TREE:
            self.assertNotIn(pid, table.records)
        for pid in (*BROWSER_TREE, *BYSTANDERS):
            self.assertIn(pid, table.records)
        self.assertFalse(processes.tracking)

    async def test_a_leftover_that_ignores_terminate_is_killed(self) -> None:
        table = leftover_table()
        table.immune = {(400, signal.SIGTERM)}

        cleared, _ = await self.reap(table)

        self.assertTrue(cleared)
        self.assertIn((400, signal.SIGKILL), table.sent)
        self.assertNotIn((401, signal.SIGKILL), table.sent)
        self.assertNotIn(400, table.records)

    async def test_a_leftover_that_survives_kill_fails_the_reap_and_is_not_tracked(
        self,
    ) -> None:
        table = leftover_table()
        table.immune = {(400, signal.SIGTERM), (400, signal.SIGKILL)}

        cleared, processes = await self.reap(table)

        self.assertFalse(cleared)
        self.assertIn(400, table.records)
        self.assertFalse(processes.tracking)

    async def test_orphaned_helpers_of_a_dead_leftover_root_are_terminated(
        self,
    ) -> None:
        table = leftover_table()
        table.exits_after_snapshots[400] = 2

        cleared, _ = await self.reap(table)

        self.assertTrue(cleared)
        self.assertEqual({401, 402}, {pid for pid, _ in table.sent} - {400})
        self.assertNotIn(401, table.records)

    async def test_nothing_is_signalled_without_the_profile_lock(self) -> None:
        table = leftover_table()

        cleared, _ = await self.reap(table, lock_held=False)

        self.assertFalse(cleared)
        self.assertEqual([], table.sent)

    async def test_a_leftover_with_a_live_non_lock_holding_parent_is_not_signalled(
        self,
    ) -> None:
        table = browser_tree()
        table.records[700] = record(700, 1, "/bin/zsh")
        for item in leftover_records(parent_pid=700):
            table.records[item.pid] = item
        for item in leftover_records(base=500):
            table.records[item.pid] = item

        cleared, _ = await self.reap(table)

        self.assertFalse(cleared)
        self.assertEqual([], table.sent)
        for pid in (*LEFTOVER_TREE, 500, 501, 502):
            self.assertIn(pid, table.records)

    async def test_a_same_profile_process_with_another_executable_is_not_signalled(
        self,
    ) -> None:
        table = leftover_table()
        for pid in LEFTOVER_TREE:
            table.records.pop(pid)
        for item in leftover_records(executable="/other/firefox"):
            table.records[item.pid] = item
        table.records[420] = record(
            420, 1, f"{PINNED_EXECUTABLE}-evil -profile {PROFILE}"
        )

        cleared, _ = await self.reap(table)

        self.assertTrue(cleared)
        self.assertEqual([], table.sent)
        self.assertIn(400, table.records)
        self.assertIn(420, table.records)

    async def test_profiles_that_only_share_a_prefix_are_not_signalled(self) -> None:
        table = browser_tree()
        for profile in (Path("/profiles/betake-2"), Path("/profiles/betake/sub")):
            base = 400 + 10 * len(table.records)
            for item in leftover_records(profile, base=base):
                table.records[item.pid] = item

        cleared, _ = await self.reap(table)

        self.assertTrue(cleared)
        self.assertEqual([], table.sent)

    async def test_the_profile_must_be_the_argument_not_a_substring_of_another(
        self,
    ) -> None:
        table = browser_tree()
        table.records[400] = record(
            400, 1, f"{PINNED_EXECUTABLE} --note -profile={PROFILE} {PROFILE}/x"
        )
        table.records[401] = record(
            401, 1, f"{PINNED_EXECUTABLE} -no-remote {PROFILE} -profile /elsewhere"
        )

        cleared, _ = await self.reap(table)

        self.assertTrue(cleared)
        self.assertEqual([], table.sent)

    async def test_the_owners_own_browser_tree_is_left_to_the_normal_teardown(
        self,
    ) -> None:
        table = browser_tree()
        table.records[450] = record(450, OWNER, leftover_command())

        cleared, _ = await self.reap(table)

        self.assertTrue(cleared)
        self.assertEqual([], table.sent)
        self.assertIn(450, table.records)

    async def test_an_unavailable_process_table_signals_nothing_and_fails(self) -> None:
        table = leftover_table()
        table.failing = True

        cleared, _ = await self.reap(table)

        self.assertFalse(cleared)
        self.assertEqual([], table.sent)

    async def test_an_unbounded_ancestry_is_uncertain_and_signals_nothing(self) -> None:
        table = browser_tree()
        for depth in range(100):
            table.records[1000 + depth] = record(1000 + depth, 1001 + depth, "wrapper")
        table.records[1100] = record(1100, 1099, "wrapper")
        table.records[400] = record(400, 1000, leftover_command())

        cleared, _ = await self.reap(table)

        self.assertFalse(cleared)
        self.assertEqual([], table.sent)

    async def test_a_profile_path_with_whitespace_is_ambiguous_and_signals_nothing(
        self,
    ) -> None:
        profile = Path("/profiles/betake profile")
        table = browser_tree()
        for item in leftover_records(profile):
            table.records[item.pid] = item

        cleared, _ = await self.reap(table, profile=profile)

        self.assertFalse(cleared)
        self.assertEqual([], table.sent)

    async def test_a_clean_profile_clears_without_signals(self) -> None:
        table = browser_tree()

        cleared, _ = await self.reap(table)

        self.assertTrue(cleared)
        self.assertEqual([], table.sent)

    async def test_a_pid_reused_after_the_first_survey_is_not_signalled(
        self,
    ) -> None:
        table = leftover_table()
        processes = fake_processes(table)
        original = table.snapshot
        swapped = False

        def snapshot() -> Sequence[ProcessRecord]:
            nonlocal swapped
            records = original()
            if table.snapshots == 1 and not swapped:
                swapped = True
                table.records[401] = record(401, 1, "unrelated", started="t9")
            return records

        table.snapshot = snapshot

        await processes.reap_leftovers(PINNED_EXECUTABLE, profile_lock_held=True)

        self.assertNotIn((401, signal.SIGTERM), table.sent)
        self.assertIn(401, table.records)


class ProcessTableParsingTests(unittest.TestCase):
    LISTING = (
        "  501     1 Sun Nov  1 09:00:00 2026     /Applications/Example.app/browser"
        " -headless -profile /tmp/profile\n"
        "  502   501 Sun Nov  1 09:00:01 2026     /Applications/Example.app/content"
        " -isForBrowser\n"
        "  503   501 Sun Nov  1 09:00:02 2026     (content)\n"
    )

    def test_records_keep_their_command_when_ps_cannot_read_a_state(self) -> None:
        records = parse_process_table(self.LISTING, "  501     \n  502     \n  503 Z\n")

        self.assertEqual(
            [
                ProcessRecord(
                    501,
                    1,
                    "Sun Nov 1 09:00:00 2026",
                    "/Applications/Example.app/browser -headless -profile /tmp/profile",
                ),
                ProcessRecord(
                    502,
                    501,
                    "Sun Nov 1 09:00:01 2026",
                    "/Applications/Example.app/content -isForBrowser",
                ),
                ProcessRecord(
                    503, 501, "Sun Nov 1 09:00:02 2026", "(content)", defunct=True
                ),
            ],
            records,
        )

    def test_a_process_missing_from_the_state_listing_counts_as_live(self) -> None:
        records = parse_process_table(self.LISTING, "")

        self.assertEqual([False, False, False], [record.defunct for record in records])


PORTABLE_LOCALE = {"LANG": "C", "LC_ALL": "C"}
FRENCH_LOCALE = {"LANG": "fr_FR.UTF-8", "LC_ALL": "fr_FR.UTF-8"}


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

            outcome = await asyncio.wait_for(processes.close(None), HANG_GUARD_SECONDS)

            self.assertTrue(outcome.exited)
            self.assertEqual(-signal.SIGTERM, browser.wait(timeout=HANG_GUARD_SECONDS))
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

            outcome = await asyncio.wait_for(processes.close(None), HANG_GUARD_SECONDS)

            self.assertTrue(outcome.exited)
            self.assertEqual(-signal.SIGKILL, browser.wait(timeout=HANG_GUARD_SECONDS))

    async def test_process_table_lists_this_process_with_a_stable_identity(
        self,
    ) -> None:
        table = PsProcessTable()

        first = {item.pid: item for item in table.snapshot()}[os.getpid()]
        second = {item.pid: item for item in table.snapshot()}[os.getpid()]

        self.assertEqual(first.started, second.started)
        self.assertEqual(os.getppid(), first.parent_pid)
        self.assertFalse(first.defunct)

    async def test_process_table_reads_the_same_start_under_a_french_locale(
        self,
    ) -> None:
        table = PsProcessTable()

        with mock.patch.dict(os.environ, PORTABLE_LOCALE):
            portable = {item.pid: item for item in table.snapshot()}[os.getpid()]
        with mock.patch.dict(os.environ, FRENCH_LOCALE):
            french = {item.pid: item for item in table.snapshot()}[os.getpid()]

        self.assertEqual(portable.started, french.started)

    @unittest.skipUnless(sys.platform == "darwin", "pins how the macOS ps prints")
    async def test_a_profile_outside_ascii_is_recognised_only_under_a_utf8_locale(
        self,
    ) -> None:
        sleeper = "import time; print('ready', flush=True); time.sleep(60)"
        with tempfile.TemporaryDirectory() as directory:
            profile = Path(directory) / "profil\u00e9"
            browser = self.spawn(profile, sleeper)

            with mock.patch.dict(os.environ, PORTABLE_LOCALE):
                unseen = await asyncio.wait_for(
                    BrowserProcesses(profile, policy=FAST).close(None),
                    HANG_GUARD_SECONDS,
                )

            self.assertTrue(unseen.exited)
            self.assertIsNone(browser.poll())

            with mock.patch.dict(os.environ, FRENCH_LOCALE):
                seen = await asyncio.wait_for(
                    BrowserProcesses(profile, policy=FAST).close(None),
                    HANG_GUARD_SECONDS,
                )

            self.assertTrue(seen.exited)
            self.assertEqual(-signal.SIGTERM, browser.wait(timeout=HANG_GUARD_SECONDS))


ORPHAN_LAUNCHER = (
    "import subprocess, sys\n"
    "child = subprocess.Popen(\n"
    "    [sys.argv[1], '-c', sys.argv[2], '-profile', sys.argv[3]],\n"
    "    stdin=subprocess.DEVNULL,\n"
    "    stdout=subprocess.PIPE,\n"
    "    stderr=subprocess.DEVNULL,\n"
    "    start_new_session=True,\n"
    ")\n"
    "assert child.stdout.readline() == b'ready\\n'\n"
    "print(child.pid, flush=True)\n"
)
SLEEPER = "import time; print('ready', flush=True); time.sleep(60)"
INTERPRETER = (
    Path(sys.base_prefix) / "bin" / f"python{sys.version_info[0]}.{sys.version_info[1]}"
)


class RealLeftoverTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.pinned = self.link("firefox")
        self.other = self.link("other-browser")
        self.profile = self.root / "profile"
        self.pids: list[int] = []
        self.addCleanup(self.kill_all)

    def link(self, name: str) -> Path:
        path = self.root / name
        path.symlink_to(INTERPRETER)
        return path

    def kill_all(self) -> None:
        for pid in self.pids:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass

    def alive(self, pid: int) -> bool:
        return any(
            item.pid == pid and not item.defunct for item in PsProcessTable().snapshot()
        )

    def spawn_orphan(self, executable: Path, profile: Path) -> int:
        launcher = subprocess.run(
            [
                sys.executable,
                "-c",
                ORPHAN_LAUNCHER,
                str(executable),
                SLEEPER,
                str(profile),
            ],
            capture_output=True,
            text=True,
            timeout=HANG_GUARD_SECONDS,
            check=True,
        )
        pid = int(launcher.stdout.strip())
        self.pids.append(pid)
        deadline = time.monotonic() + HANG_GUARD_SECONDS
        while (
            next(
                item.parent_pid
                for item in PsProcessTable().snapshot()
                if item.pid == pid
            )
            != 1
        ):
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.05)
        return pid

    def spawn_child_of_a_live_parent(self, executable: Path, profile: Path) -> int:
        parent = subprocess.Popen(
            [
                sys.executable,
                "-c",
                ORPHAN_LAUNCHER + "import time; time.sleep(60)",
                str(executable),
                SLEEPER,
                str(profile),
            ],
            stdout=subprocess.PIPE,
            text=True,
        )
        assert parent.stdout is not None
        self.addCleanup(parent.stdout.close)
        self.addCleanup(parent.wait)
        self.addCleanup(parent.kill)
        pid = int(parent.stdout.readline())
        self.pids.append(pid)
        return pid

    async def test_reaps_a_real_orphaned_pinned_browser_and_nothing_else(self) -> None:
        leftover = self.spawn_orphan(self.pinned, self.profile)
        other_profile = self.spawn_orphan(self.pinned, self.root / "other-profile")
        other_executable = self.spawn_orphan(self.other, self.profile)
        prefix_profile = self.spawn_orphan(self.pinned, self.root / "profile-2")
        processes = BrowserProcesses(self.profile, policy=FAST)

        cleared = await asyncio.wait_for(
            processes.reap_leftovers(str(self.pinned), profile_lock_held=True),
            HANG_GUARD_SECONDS,
        )

        self.assertTrue(cleared)
        self.assertFalse(self.alive(leftover))
        for survivor in (other_profile, other_executable, prefix_profile):
            self.assertTrue(self.alive(survivor))

    async def test_reaps_a_real_leftover_that_ignores_terminate(self) -> None:
        stubborn = (
            "import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); "
            "print('ready', flush=True); time.sleep(60)"
        )
        launcher = ORPHAN_LAUNCHER.replace("sys.argv[2]", repr(stubborn))
        started = subprocess.run(  # noqa: ASYNC221
            [
                sys.executable,
                "-c",
                launcher,
                str(self.pinned),
                "unused",
                str(self.profile),
            ],
            capture_output=True,
            text=True,
            timeout=HANG_GUARD_SECONDS,
            check=True,
        )
        leftover = int(started.stdout.strip())
        self.pids.append(leftover)
        processes = BrowserProcesses(self.profile, policy=FAST)

        cleared = await asyncio.wait_for(
            processes.reap_leftovers(str(self.pinned), profile_lock_held=True),
            HANG_GUARD_SECONDS,
        )

        self.assertTrue(cleared)
        self.assertFalse(self.alive(leftover))

    async def test_signals_nothing_for_a_real_browser_under_a_live_parent(self) -> None:
        child = self.spawn_child_of_a_live_parent(self.pinned, self.profile)
        processes = BrowserProcesses(self.profile, policy=FAST, owner_pid=lambda: 2**22)

        cleared = await asyncio.wait_for(
            processes.reap_leftovers(str(self.pinned), profile_lock_held=True),
            HANG_GUARD_SECONDS,
        )

        self.assertFalse(cleared)
        self.assertTrue(self.alive(child))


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
