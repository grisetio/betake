from __future__ import annotations

import asyncio
import signal
import tempfile
import time
import unittest
from collections.abc import Callable, Mapping
from pathlib import Path
from typing import cast

from betake.broker import Broker
from betake.browser_processes import ShutdownPolicy
from betake.firefox_channel import FirefoxChannel
from betake.firefox_driver import (
    FirefoxBuild,
    FirefoxDriver,
    FirefoxDriverConfig,
    FirefoxRelease,
    _Running,
)
from betake.firefox_install import MACOS
from betake.protocol import ProtocolError
from betake.protocol.errors import BROWSER_CRASHED, PROFILE_IN_USE
from betake.supervision import SupervisionPolicy
from tests.broker_test_support import RunningBroker
from tests.browser_process_fakes import (
    FAST,
    LEFTOVER_TREE,
    PATIENT,
    FakeProcessTable,
    browser_pids,
    browser_records,
    fake_processes,
    leftover_records,
    record,
)
from tests.hang_guard import HANG_GUARD_SECONDS
from tests.test_browser_supervision import _ManualClock

RELEASE = FirefoxRelease("153.6.0", "20261022211647")


class FakeBrowser:
    def __init__(self, table: FakeProcessTable, base: int) -> None:
        self.table = table
        self.base = base
        self.pid = base
        self.closes = "exit"
        self.exit_delay_snapshots = 0
        self.quit = False

    def terminate(self) -> None:
        if self.closes == "exit":
            self.exit()

    def exit(self) -> None:
        self.quit = True
        pids = browser_pids(self.base)
        if self.exit_delay_snapshots:
            for offset, pid in enumerate(pids):
                self.table.exits_after_snapshots[pid] = (
                    self.table.snapshots + self.exit_delay_snapshots + offset
                )
        else:
            self.table.exit_all(*pids)

    async def wait(self) -> int:
        while not self.quit and set(browser_pids(self.base)) & set(self.table.records):
            await asyncio.sleep(0.01)
        return 0


class FakeChannel:
    def __init__(self, browser: FakeBrowser) -> None:
        self.browser = browser
        self.closed = False
        self.ping_failure: Exception | None = None

    @property
    def is_open(self) -> bool:
        return not self.closed

    def set_event_handler(self, handler: object) -> None:
        pass

    def set_binary_handler(self, handler: object) -> None:
        pass

    async def call(
        self,
        method: str,
        params: Mapping[str, object] | None = None,
        *,
        timeout: float,
    ) -> object:
        if method == "ping" and self.ping_failure is not None:
            raise self.ping_failure
        if method == "quit":
            if self.browser.closes == "hang":
                await asyncio.Event().wait()
            self.browser.exit()
        return None

    async def close(self) -> None:
        self.closed = True


class SpawningDriver(FirefoxDriver):
    def __init__(
        self,
        config: FirefoxDriverConfig,
        table: FakeProcessTable,
        policy: ShutdownPolicy = FAST,
    ) -> None:
        super().__init__(
            config, processes=fake_processes(table, config.profile_dir, policy)
        )
        self.table = table
        self.launches: list[FakeBrowser] = []
        self.launch_failure: BaseException | None = None
        self.closes = "exit"
        self.exit_delay_snapshots = 0

    @property
    def channel(self) -> FakeChannel:
        assert self._running is not None
        return cast("FakeChannel", self._running.channel)

    async def _launch(self) -> _Running:
        base = 300 * (len(self.launches) + 1)
        for item in browser_records(self._config.profile_dir, base):
            self.table.records[item.pid] = item
        browser = FakeBrowser(self.table, base)
        browser.closes = self.closes
        browser.exit_delay_snapshots = self.exit_delay_snapshots
        self.launches.append(browser)
        self._process = cast("asyncio.subprocess.Process", browser)
        if self.launch_failure is not None:
            raise self.launch_failure
        return _Running(
            cast("asyncio.subprocess.Process", browser),
            cast("FirefoxChannel", FakeChannel(browser)),
            None,
        )


class DriverFixture:
    def make(self, root: Path, policy: ShutdownPolicy = FAST) -> SpawningDriver:
        app = root / "browser" / "Firefox.app"
        (app / MACOS.executable).parent.mkdir(parents=True)
        (app / MACOS.executable).touch()
        (app / "Contents" / "Resources").mkdir()
        (app / "Contents" / "Resources" / "application.ini").write_text(
            f"[App]\nVersion={RELEASE.version}\nBuildID={RELEASE.build_id}\n"
        )
        config = FirefoxDriverConfig(
            profile_dir=root / "profile",
            browser_dir=root / "browser",
            build=FirefoxBuild.SIGNED,
            release=RELEASE,
            profile_authority_path=root / "runtime" / "profile-authority.json",
            platform=MACOS,
        )
        self.table = FakeProcessTable()
        self.authority = config.profile_authority_path
        return SpawningDriver(config, self.table, policy)

    def survivors(self, generation: int = 1) -> set[int]:
        return set(browser_pids(300 * generation)) & set(self.table.records)

    def add_leftover(
        self, driver: SpawningDriver, parent_pid: int = 1, base: int = 400
    ) -> None:
        for item in leftover_records(
            driver._config.profile_dir,
            base=base,
            parent_pid=parent_pid,
            executable=str(driver._config.executable),
        ):
            self.table.records[item.pid] = item


class ExitConfirmationTests(DriverFixture, unittest.IsolatedAsyncioTestCase):
    async def test_stop_returns_only_after_the_tree_exited_and_keeps_the_lock_until_then(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver = self.make(Path(directory), PATIENT)
            driver.exit_delay_snapshots = 6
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
            driver = self.make(Path(directory))
            driver.closes = "hang"
            await driver.start()

            await asyncio.wait_for(driver.stop(), HANG_GUARD_SECONDS)

            self.assertEqual(set(), self.survivors())
            self.assertFalse(self.authority.exists())
            self.assertEqual(
                {(pid, signal.SIGTERM) for pid in browser_pids(300)},
                set(self.table.sent),
            )

    async def test_a_terminate_resistant_browser_is_killed(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver = self.make(Path(directory))
            driver.closes = "hang"
            await driver.start()
            self.table.immune = {(300, signal.SIGTERM)}

            await asyncio.wait_for(driver.stop(), HANG_GUARD_SECONDS)

            self.assertIn((300, signal.SIGKILL), self.table.sent)
            self.assertEqual(set(), self.survivors())
            self.assertFalse(self.authority.exists())

    async def test_an_unconfirmed_exit_fails_stop_and_keeps_the_profile_claimed(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver = self.make(Path(directory))
            driver.closes = "hang"
            await driver.start()
            self.table.immune = {(300, signal.SIGTERM), (300, signal.SIGKILL)}

            with self.assertRaises(ProtocolError) as caught:
                await asyncio.wait_for(driver.stop(), HANG_GUARD_SECONDS)

            self.assertEqual(BROWSER_CRASHED, caught.exception.code)
            self.assertTrue(self.authority.exists())
            self.assertIn(300, self.table.records)

    async def test_recover_does_not_relaunch_while_the_old_browser_survives(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver = self.make(Path(directory))
            driver.closes = "hang"
            await driver.start()
            self.table.immune = {(300, signal.SIGTERM), (300, signal.SIGKILL)}

            with self.assertRaises(ProtocolError):
                await asyncio.wait_for(driver.recover(), HANG_GUARD_SECONDS)
            with self.assertRaises(ProtocolError):
                await asyncio.wait_for(driver.recover(), HANG_GUARD_SECONDS)
            with self.assertRaises(ProtocolError):
                await asyncio.wait_for(driver.start(), HANG_GUARD_SECONDS)

            self.assertEqual(1, len(driver.launches))

            self.table.immune.clear()
            driver.closes = "exit"
            await asyncio.wait_for(driver.recover(), HANG_GUARD_SECONDS)

            self.assertEqual(2, len(driver.launches))
            self.assertEqual(set(), self.survivors(1))
            self.assertTrue(self.authority.exists())

    async def test_recover_launches_only_after_the_old_tree_is_gone(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver = self.make(Path(directory), PATIENT)
            driver.exit_delay_snapshots = 5
            await driver.start()
            survivors_at_launch: list[set[int]] = []
            launch = driver._launch

            async def observed_launch() -> _Running:
                survivors_at_launch.append(self.survivors(1))
                return await launch()

            driver._launch = observed_launch

            await driver.recover()

            self.assertEqual([set()], survivors_at_launch)

    async def test_a_failed_launch_that_leaves_a_process_keeps_the_profile_claimed(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver = self.make(Path(directory))
            driver.launch_failure = RuntimeError("the channel never connected")
            driver.closes = "hang"
            self.table.immune = {(300, signal.SIGTERM), (300, signal.SIGKILL)}

            with self.assertRaises(ProtocolError) as caught:
                await asyncio.wait_for(driver.start(), HANG_GUARD_SECONDS)

            self.assertEqual(BROWSER_CRASHED, caught.exception.code)
            self.assertTrue(self.authority.exists())

    async def test_a_failed_launch_with_a_clean_exit_releases_the_profile(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver = self.make(Path(directory))
            driver.launch_failure = RuntimeError("the channel never connected")

            with self.assertRaises(RuntimeError):
                await asyncio.wait_for(driver.start(), HANG_GUARD_SECONDS)

            self.assertFalse(self.authority.exists())
            self.assertEqual([], self.table.sent)


class LeftoverBrowserStartTests(DriverFixture, unittest.IsolatedAsyncioTestCase):
    async def test_start_terminates_an_orphaned_leftover_before_launching(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver = self.make(Path(directory))
            self.add_leftover(driver)
            alive_at_launch: list[set[int]] = []
            launch = driver._launch

            async def observed_launch() -> _Running:
                alive_at_launch.append(set(self.table.records) & set(LEFTOVER_TREE))
                return await launch()

            driver._launch = observed_launch

            await asyncio.wait_for(driver.start(), HANG_GUARD_SECONDS)

            self.assertEqual([set()], alive_at_launch)
            self.assertEqual(
                {(pid, signal.SIGTERM) for pid in LEFTOVER_TREE}, set(self.table.sent)
            )
            self.assertTrue(self.authority.exists())
            self.assertEqual(1, len(driver.launches))

    async def test_start_leaves_a_leftover_under_a_live_parent_alone_and_reports_the_profile_in_use(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver = self.make(Path(directory))
            self.table.records[700] = record(700, 1, "/bin/zsh")
            self.add_leftover(driver, parent_pid=700)

            with self.assertRaises(ProtocolError) as caught:
                await asyncio.wait_for(driver.start(), HANG_GUARD_SECONDS)

            self.assertEqual(PROFILE_IN_USE, caught.exception.code)
            self.assertEqual([], self.table.sent)
            self.assertEqual([], driver.launches)
            self.assertFalse(self.authority.exists())
            for pid in LEFTOVER_TREE:
                self.assertIn(pid, self.table.records)

    async def test_start_reports_the_profile_in_use_when_the_leftover_survives(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver = self.make(Path(directory))
            self.add_leftover(driver)
            self.table.immune = {(400, signal.SIGTERM), (400, signal.SIGKILL)}

            with self.assertRaises(ProtocolError) as caught:
                await asyncio.wait_for(driver.start(), HANG_GUARD_SECONDS)

            self.assertEqual(PROFILE_IN_USE, caught.exception.code)
            self.assertEqual([], driver.launches)
            self.assertFalse(self.authority.exists())

            self.table.immune.clear()
            await asyncio.wait_for(driver.start(), HANG_GUARD_SECONDS)

            self.assertEqual(1, len(driver.launches))
            self.assertTrue(self.authority.exists())

    async def test_start_signals_nothing_when_the_process_table_is_unavailable(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver = self.make(Path(directory))
            self.add_leftover(driver)
            self.table.failing = True

            with self.assertRaises(ProtocolError) as caught:
                await asyncio.wait_for(driver.start(), HANG_GUARD_SECONDS)

            self.assertEqual(PROFILE_IN_USE, caught.exception.code)
            self.assertEqual([], self.table.sent)
            self.assertEqual([], driver.launches)
            self.assertFalse(self.authority.exists())

    async def test_start_does_not_touch_the_browsers_of_other_profiles(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = self.make(root)
            self.add_leftover(driver)
            for item in leftover_records(
                root / "managed-profile",
                base=500,
                executable=str(driver._config.executable),
            ):
                self.table.records[item.pid] = item

            await asyncio.wait_for(driver.start(), HANG_GUARD_SECONDS)

            self.assertEqual(set(LEFTOVER_TREE), {pid for pid, _ in self.table.sent})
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
    def status(self, running: RunningBroker) -> str:
        return running.broker._browser_state.value

    def wait_until(self, condition: Callable[[], bool]) -> None:
        deadline = time.monotonic() + HANG_GUARD_SECONDS
        while not condition():
            if time.monotonic() > deadline:
                self.fail("condition was not reached")
            time.sleep(0.005)

    def test_the_supervisor_backs_off_without_relaunching_on_a_surviving_browser(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = self.make(root)
            clock = _ManualClock()
            broker = Broker(
                root / "broker.sock",
                driver=driver,
                supervision=UNRESPONSIVE_BROWSER,
                clock=clock,
            )
            with RunningBroker(broker) as running:
                driver.launches[0].closes = "hang"
                driver.channel.ping_failure = RuntimeError("frozen")
                self.table.immune = {(300, signal.SIGTERM), (300, signal.SIGKILL)}

                self.advance(running, clock, 15.0)
                for attempt in range(1, 4):
                    self.wait_until(lambda a=attempt: self.kill_attempts() >= a)
                    self.wait_until(
                        lambda: (
                            running.broker._next_restart_at > clock.now
                            and self.status(running) == "failed"
                        )
                    )
                    self.assertEqual(1, len(driver.launches))
                    self.assertIn(300, self.table.records)
                    self.assertTrue(self.authority.exists())
                    if attempt == 3:
                        self.table.immune.clear()
                    self.advance(running, clock, running.broker._next_restart_at)

                self.wait_until(lambda: self.status(running) == "running")

            self.assertEqual(2, len(driver.launches))
            self.assertNotIn(300, self.table.records)

    def test_a_leftover_that_cannot_be_reaped_fails_the_start_and_the_supervisor_retries(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = self.make(root)
            clock = _ManualClock()
            self.table.records[700] = record(700, 1, "/bin/zsh")
            self.add_leftover(driver, parent_pid=700)
            broker = Broker(
                root / "broker.sock",
                driver=driver,
                supervision=UNRESPONSIVE_BROWSER,
                clock=clock,
            )
            with RunningBroker(broker, start_browser=False) as running:
                with self.assertRaises(ProtocolError) as failed:
                    running.launch_browser()
                state = self.status(running)
                for pid in (*LEFTOVER_TREE, 700):
                    self.table.records.pop(pid)
                self.advance(running, clock, running.broker._next_restart_at)
                self.wait_until(lambda: self.status(running) == "running")

        self.assertEqual(PROFILE_IN_USE, failed.exception.code)
        self.assertEqual("failed", state)
        self.assertEqual([], self.table.sent)
        self.assertEqual(1, len(driver.launches))

    def kill_attempts(self) -> int:
        return sum(
            1
            for pid, number in self.table.sent
            if (pid, number) == (300, signal.SIGKILL)
        )

    def advance(self, running: RunningBroker, clock: _ManualClock, when: float) -> None:
        asyncio.run_coroutine_threadsafe(clock.advance_to(when), running.loop).result(
            HANG_GUARD_SECONDS
        )


if __name__ == "__main__":
    unittest.main()
