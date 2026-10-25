from __future__ import annotations

import asyncio
import signal
import tempfile
import time
import unittest
from pathlib import Path
from typing import cast

from live_web.authority import AdministratorCredential
from live_web.broker import Broker
from live_web.camoufox_driver import (
    CamoufoxDriver,
    CamoufoxDriverConfig,
    CamoufoxLaunch,
    executable_path,
)
from live_web.protocol import ProtocolError
from live_web.protocol.errors import BROWSER_CRASHED, PROFILE_IN_USE
from live_web.supervision import SupervisionPolicy
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    RunningBroker,
    open_command_request,
    receive_message,
)
from tests.browser_process_fakes import (
    FakeProcessTable,
    browser_pids,
    browser_records,
    fake_processes,
    leftover_records,
    record,
)
from tests.test_browser_supervision import _ManualClock
from tests.test_camoufox_driver import (
    FakeContext,
    FakeTransport,
    make_browser_dir,
    seed_identity,
)


class SpawningTransport(FakeTransport):
    def __init__(self, table: FakeProcessTable) -> None:
        super().__init__()
        self.table = table
        self.generation = 0
        self.closes = "exit"
        self.exit_delay_snapshots = 0
        self.launch_leaves_process = False

    def spawn(self, profile: Path) -> None:
        self.generation += 1
        base = 300 * self.generation
        for item in browser_records(profile, base):
            self.table.records[item.pid] = item

    async def launch(self, launch: CamoufoxLaunch) -> FakeContext:
        self.spawn(launch.user_data_dir)
        if self.launch_failure is not None:
            if not self.launch_leaves_process:
                self.table.exit_all(*browser_pids(300 * self.generation))
            raise self.launch_failure
        return await super().launch(launch)

    async def shutdown(self, context: object) -> None:
        await super().shutdown(context)
        pids = browser_pids(300 * self.generation)
        if self.closes == "hang":
            await asyncio.Event().wait()
        elif self.closes == "exit":
            if self.exit_delay_snapshots:
                for offset, pid in enumerate(pids):
                    self.table.exits_after_snapshots[pid] = (
                        self.table.snapshots + self.exit_delay_snapshots + offset
                    )
            else:
                self.table.exit_all(*pids)


class DriverFixture:
    def make(self, root: Path) -> tuple[CamoufoxDriver, SpawningTransport]:
        seed_identity(root)
        config = CamoufoxDriverConfig(
            profile_dir=root / "profile",
            browser_dir=make_browser_dir(root),
            identity_path=root / "state" / "identity.json",
            profile_authority_path=root / "runtime" / "profile-authority.json",
        )
        self.table = FakeProcessTable()
        transport = SpawningTransport(self.table)
        self.authority = config.profile_authority_path
        driver = CamoufoxDriver(
            config,
            transport=transport,
            processes=fake_processes(self.table, config.profile_dir),
        )
        return driver, transport

    def survivors(self, generation: int = 1) -> set[int]:
        return set(browser_pids(300 * generation)) & set(self.table.records)


class ExitConfirmationTests(DriverFixture, unittest.IsolatedAsyncioTestCase):
    async def test_stop_returns_only_after_the_tree_exited_and_keeps_the_lock_until_then(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, transport = self.make(Path(directory))
            transport.exit_delay_snapshots = 6
            await driver.start()
            lock_held_while_alive: list[bool] = []
            self.table.observers.append(
                lambda: lock_held_while_alive.append(self.authority.exists())
            )

            await driver.stop()

            self.assertEqual(set(), self.survivors())
            self.assertTrue(lock_held_while_alive)
            self.assertTrue(all(lock_held_while_alive))
            self.assertFalse(self.authority.exists())
            self.assertEqual([], self.table.sent)

    async def test_a_hung_close_is_terminated_and_stop_still_returns(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, transport = self.make(Path(directory))
            transport.closes = "hang"
            await driver.start()

            await asyncio.wait_for(driver.stop(), 5)

            self.assertEqual(set(), self.survivors())
            self.assertFalse(self.authority.exists())
            self.assertEqual(
                {(pid, signal.SIGTERM) for pid in browser_pids(300)},
                set(self.table.sent),
            )

    async def test_a_terminate_resistant_browser_is_killed(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, transport = self.make(Path(directory))
            transport.closes = "hang"
            await driver.start()
            self.table.immune = {(300, signal.SIGTERM)}

            await asyncio.wait_for(driver.stop(), 5)

            self.assertIn((300, signal.SIGKILL), self.table.sent)
            self.assertEqual(set(), self.survivors())
            self.assertFalse(self.authority.exists())

    async def test_an_unconfirmed_exit_fails_stop_and_keeps_the_profile_claimed(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, transport = self.make(Path(directory))
            transport.closes = "hang"
            await driver.start()
            self.table.immune = {(300, signal.SIGTERM), (300, signal.SIGKILL)}

            with self.assertRaises(ProtocolError) as caught:
                await asyncio.wait_for(driver.stop(), 5)

            self.assertEqual(BROWSER_CRASHED, caught.exception.code)
            self.assertTrue(self.authority.exists())
            self.assertIn(300, self.table.records)

    async def test_recover_does_not_relaunch_while_the_old_browser_survives(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, transport = self.make(Path(directory))
            transport.closes = "hang"
            await driver.start()
            self.table.immune = {(300, signal.SIGTERM), (300, signal.SIGKILL)}

            with self.assertRaises(ProtocolError):
                await asyncio.wait_for(driver.recover(), 5)
            with self.assertRaises(ProtocolError):
                await asyncio.wait_for(driver.recover(), 5)
            with self.assertRaises(ProtocolError):
                await asyncio.wait_for(driver.start(), 5)

            self.assertEqual(1, len(transport.launches))

            self.table.immune.clear()
            transport.closes = "exit"
            await asyncio.wait_for(driver.recover(), 5)

            self.assertEqual(2, len(transport.launches))
            self.assertEqual(set(), self.survivors(1))
            self.assertTrue(self.authority.exists())

    async def test_recover_launches_only_after_the_old_tree_is_gone(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, transport = self.make(Path(directory))
            transport.exit_delay_snapshots = 5
            await driver.start()
            survivors_at_launch: list[set[int]] = []
            original = transport.launch

            async def observed_launch(launch: CamoufoxLaunch) -> FakeContext:
                survivors_at_launch.append(self.survivors(1))
                return await original(launch)

            transport.launch = observed_launch  # type: ignore[method-assign]

            await driver.recover()

            self.assertEqual([set()], survivors_at_launch)

    async def test_a_failed_launch_that_leaves_a_process_keeps_the_profile_claimed(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, transport = self.make(Path(directory))
            transport.launch_failure = RuntimeError("juggler timed out")
            transport.launch_leaves_process = True
            self.table.immune = {(300, signal.SIGTERM), (300, signal.SIGKILL)}

            with self.assertRaises(ProtocolError) as caught:
                await asyncio.wait_for(driver.start(), 5)

            self.assertEqual(BROWSER_CRASHED, caught.exception.code)
            self.assertTrue(self.authority.exists())

    async def test_a_failed_launch_with_a_clean_exit_releases_the_profile(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, transport = self.make(Path(directory))
            transport.launch_failure = RuntimeError("juggler timed out")

            with self.assertRaises(ProtocolError):
                await driver.start()

            self.assertFalse(self.authority.exists())
            self.assertEqual([], self.table.sent)


LEFTOVER_PIDS = (400, 401, 402)


class LeftoverBrowserStartTests(DriverFixture, unittest.IsolatedAsyncioTestCase):
    def add_leftover(
        self, driver: CamoufoxDriver, parent_pid: int = 1, base: int = 400
    ) -> None:
        config = driver._config
        for item in leftover_records(
            config.profile_dir,
            base=base,
            parent_pid=parent_pid,
            executable=executable_path(config.browser_dir),
        ):
            self.table.records[item.pid] = item

    async def test_start_terminates_an_orphaned_leftover_before_launching(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, transport = self.make(Path(directory))
            self.add_leftover(driver)
            alive_at_launch: list[set[int]] = []
            original = transport.launch

            async def observed_launch(launch: CamoufoxLaunch) -> FakeContext:
                alive_at_launch.append(set(LEFTOVER_PIDS) & set(self.table.records))
                return await original(launch)

            transport.launch = observed_launch  # type: ignore[method-assign]

            await asyncio.wait_for(driver.start(), 5)

            self.assertEqual([set()], alive_at_launch)
            self.assertEqual(
                {(pid, signal.SIGTERM) for pid in LEFTOVER_PIDS}, set(self.table.sent)
            )
            self.assertTrue(self.authority.exists())
            self.assertEqual(1, len(transport.launches))

    async def test_start_leaves_a_leftover_under_a_live_parent_alone_and_reports_the_profile_in_use(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, transport = self.make(Path(directory))
            self.table.records[700] = record(700, 1, "/bin/zsh")
            self.add_leftover(driver, parent_pid=700)

            with self.assertRaises(ProtocolError) as caught:
                await asyncio.wait_for(driver.start(), 5)

            self.assertEqual(PROFILE_IN_USE, caught.exception.code)
            self.assertEqual([], self.table.sent)
            self.assertEqual([], transport.launches)
            self.assertFalse(self.authority.exists())
            for pid in LEFTOVER_PIDS:
                self.assertIn(pid, self.table.records)

    async def test_start_reports_the_profile_in_use_when_the_leftover_survives(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, transport = self.make(Path(directory))
            self.add_leftover(driver)
            self.table.immune = {(400, signal.SIGTERM), (400, signal.SIGKILL)}

            with self.assertRaises(ProtocolError) as caught:
                await asyncio.wait_for(driver.start(), 5)

            self.assertEqual(PROFILE_IN_USE, caught.exception.code)
            self.assertEqual([], transport.launches)
            self.assertFalse(self.authority.exists())

            self.table.immune.clear()
            await asyncio.wait_for(driver.start(), 5)

            self.assertEqual(1, len(transport.launches))
            self.assertTrue(self.authority.exists())

    async def test_start_signals_nothing_when_the_process_table_is_unavailable(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver, transport = self.make(Path(directory))
            self.add_leftover(driver)
            self.table.failing = True

            with self.assertRaises(ProtocolError) as caught:
                await asyncio.wait_for(driver.start(), 5)

            self.assertEqual(PROFILE_IN_USE, caught.exception.code)
            self.assertEqual([], self.table.sent)
            self.assertEqual([], transport.launches)
            self.assertFalse(self.authority.exists())

    async def test_start_does_not_touch_the_browsers_of_other_profiles(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver, transport = self.make(root)
            self.add_leftover(driver)
            for item in leftover_records(
                root / "managed-profile",
                base=500,
                executable=executable_path(driver._config.browser_dir),
            ):
                self.table.records[item.pid] = item

            await asyncio.wait_for(driver.start(), 5)

            self.assertEqual({400, 401, 402}, {pid for pid, _ in self.table.sent})
            for pid in (500, 501, 502):
                self.assertIn(pid, self.table.records)


UNRESPONSIVE_BROWSER = SupervisionPolicy(
    initial_delay=0.0,
    backoff_base=2.0,
    backoff_factor=2.0,
    backoff_cap=8.0,
    watchdog_interval=15.0,
    probe_timeout=5.0,
    probe_attempts=1,
)


class SupervisedRecoveryTests(DriverFixture, unittest.TestCase):
    def status(self, root: Path) -> str:
        with open_command_request(
            root / "broker.sock",
            DEFAULT_ADMINISTRATOR_CREDENTIAL,
            request_id=f"status-{time.monotonic_ns()}",
            operation="admin.status",
            arguments={},
        ) as connection:
            receive_message(connection)
            result = cast("dict[str, dict[str, str]]", receive_message(connection))
        return result["result"]["browser_state"]

    def wait_until(self, condition: object) -> None:
        deadline = time.monotonic() + 5
        while not condition():  # type: ignore[operator]
            if time.monotonic() > deadline:
                self.fail("condition was not reached")
            time.sleep(0.005)

    def test_the_supervisor_backs_off_without_relaunching_on_a_surviving_browser(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver, transport = self.make(root)
            clock = _ManualClock()
            broker = Broker(
                root / "broker.sock",
                credentials=(),
                administrator_credentials=(
                    AdministratorCredential.create(
                        principal="administrator",
                        credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    ),
                ),
                driver=driver,
                supervision=UNRESPONSIVE_BROWSER,
                clock=clock,
            )
            with RunningBroker(broker) as running:
                transport.closes = "hang"
                assert transport.context is not None
                transport.context.cookies_failure = RuntimeError("frozen")
                self.table.immune = {(300, signal.SIGTERM), (300, signal.SIGKILL)}

                self.advance(running, clock, 15.0)
                for attempt in range(1, 4):
                    self.wait_until(lambda a=attempt: self.kill_attempts() >= a)
                    self.wait_until(
                        lambda: (
                            running.broker._next_restart_at > clock.now
                            and self.status(root) == "failed"
                        )
                    )
                    self.assertEqual(1, len(transport.launches))
                    self.assertIn(300, self.table.records)
                    self.assertTrue(self.authority.exists())
                    if attempt == 3:
                        self.table.immune.clear()
                    self.advance(running, clock, running.broker._next_restart_at)

                self.wait_until(lambda: self.status(root) == "running")

            self.assertEqual(2, len(transport.launches))
            self.assertNotIn(300, self.table.records)

    def test_a_leftover_that_cannot_be_reaped_fails_the_start_and_the_supervisor_retries(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver, transport = self.make(root)
            clock = _ManualClock()
            self.table.records[700] = record(700, 1, "/bin/zsh")
            for item in leftover_records(
                driver._config.profile_dir,
                parent_pid=700,
                executable=executable_path(driver._config.browser_dir),
            ):
                self.table.records[item.pid] = item
            broker = Broker(
                root / "broker.sock",
                credentials=(),
                administrator_credentials=(
                    AdministratorCredential.create(
                        principal="administrator",
                        credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    ),
                ),
                driver=driver,
                supervision=UNRESPONSIVE_BROWSER,
                clock=clock,
            )
            with RunningBroker(broker, start_browser=False) as running:
                failed = self.administrator_request(root, "admin.browser.start")
                state = self.status(root)
                for pid in (400, 401, 402, 700):
                    self.table.records.pop(pid)
                self.advance(running, clock, running.broker._next_restart_at)
                self.wait_until(lambda: self.status(root) == "running")

        self.assertEqual("failed", failed["status"])
        self.assertEqual("profile_in_use", failed["error"]["code"])
        self.assertEqual("failed", state)
        self.assertEqual([], self.table.sent)
        self.assertEqual(1, len(transport.launches))

    def administrator_request(self, root: Path, operation: str) -> dict[str, object]:
        with open_command_request(
            root / "broker.sock",
            DEFAULT_ADMINISTRATOR_CREDENTIAL,
            request_id=f"{operation}-{time.monotonic_ns()}",
            operation=operation,
            arguments={},
        ) as connection:
            receive_message(connection)
            return receive_message(connection)

    def kill_attempts(self) -> int:
        return sum(
            1
            for pid, number in self.table.sent
            if (pid, number) == (300, signal.SIGKILL)
        )

    def advance(self, running: RunningBroker, clock: _ManualClock, when: float) -> None:
        asyncio.run_coroutine_threadsafe(clock.advance_to(when), running.loop).result(5)


if __name__ == "__main__":
    unittest.main()
