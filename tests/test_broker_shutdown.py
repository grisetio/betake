from __future__ import annotations

import asyncio
import os
import signal
import tempfile
import time
import unittest
from pathlib import Path

from betake.broker import Broker
from betake.browser_processes import ShutdownPolicy
from betake.driver import SemanticDriver
from betake.installation import _serve_broker
from betake.protocol import ProtocolError
from betake.protocol.errors import BROWSER_CRASHED
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
)
from tests.browser_process_fakes import FAST, PATIENT
from tests.hang_guard import HANG_GUARD_SECONDS
from tests.test_driver_exit_confirmation import DriverFixture, SpawningDriver


def make_broker(root: Path, driver: SemanticDriver) -> Broker:
    return Broker(
        root / "broker.sock",
        driver=driver,
    )


class BrokerCloseTests(unittest.TestCase):
    def test_close_stops_a_running_browser(self) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(make_broker(root, driver)) as running:
                self.assertEqual([], driver.stop_calls)
            socket_remains = (root / "broker.sock").exists()

        self.assertEqual([None], driver.stop_calls)
        self.assertEqual("stopped", running.broker._browser_state.value)
        self.assertFalse(socket_remains)

    def test_close_stops_a_failed_browser_that_may_still_hold_the_profile(self) -> None:
        driver = FakeDriver()
        driver.recover_failures = 1_000
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(make_broker(root, driver)) as running:
                driver.crash()
                asyncio.run_coroutine_threadsafe(
                    running.broker._probe_running_browser(), running.loop
                ).result(HANG_GUARD_SECONDS)
                self.assertEqual("failed", running.broker._browser_state.value)

        self.assertEqual([None], driver.stop_calls)
        self.assertEqual("stopped", running.broker._browser_state.value)

    def test_close_does_not_stop_a_browser_that_is_already_stopped(self) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(make_broker(root, driver)) as running:
                running.stop_browser()

        self.assertEqual([None], driver.stop_calls)

    def test_close_does_not_stop_a_browser_that_never_started(self) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(make_broker(root, driver), start_browser=False):
                pass

        self.assertEqual([], driver.stop_calls)

    def test_close_reports_a_failed_stop_after_releasing_the_socket(self) -> None:
        driver = FakeDriver()
        driver.stop_failures = 1
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            running = RunningBroker(make_broker(root, driver))
            running.__enter__()
            try:
                with self.assertRaises(RuntimeError):
                    asyncio.run_coroutine_threadsafe(
                        running.broker.close(), running.loop
                    ).result(HANG_GUARD_SECONDS)
                socket_remains = (root / "broker.sock").exists()
            finally:
                running.__exit__()

        self.assertFalse(socket_remains)
        self.assertEqual([None], driver.stop_calls)


class ServeShutdownTests(unittest.IsolatedAsyncioTestCase):
    async def serve(
        self, root: Path, driver: FakeDriver
    ) -> tuple[Broker, asyncio.Task[int]]:
        broker = make_broker(root, driver)
        task = asyncio.create_task(_serve_broker(broker))
        deadline = time.monotonic() + HANG_GUARD_SECONDS
        while not (root / "broker.sock").exists():
            if task.done():
                task.result()
            if time.monotonic() > deadline:
                raise AssertionError("broker did not start")
            await asyncio.sleep(0.01)
        await broker._start_browser(None)
        return broker, task

    async def test_a_termination_signal_stops_the_browser_before_serve_returns(
        self,
    ) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            broker, task = await self.serve(root, driver)

            os.kill(os.getpid(), signal.SIGTERM)
            status = await asyncio.wait_for(task, HANG_GUARD_SECONDS)

        self.assertEqual(0, status)
        self.assertEqual([None], driver.stop_calls)
        self.assertEqual("stopped", broker._browser_state.value)

    async def test_an_interrupt_signal_stops_the_browser_before_serve_returns(
        self,
    ) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            broker, task = await self.serve(root, driver)

            os.kill(os.getpid(), signal.SIGINT)
            status = await asyncio.wait_for(task, HANG_GUARD_SECONDS)

        self.assertEqual(0, status)
        self.assertEqual([None], driver.stop_calls)
        self.assertEqual("stopped", broker._browser_state.value)


class SupervisedShutdownTests(DriverFixture, unittest.TestCase):
    def broker_over(
        self, root: Path, policy: ShutdownPolicy = FAST
    ) -> tuple[RunningBroker, SpawningDriver]:
        driver = self.make(root, policy)
        running = RunningBroker(make_broker(root, driver))
        return running, driver

    def close(self, running: RunningBroker) -> None:
        asyncio.run_coroutine_threadsafe(running.broker.close(), running.loop).result(
            HANG_GUARD_SECONDS
        )

    def test_close_confirms_the_browser_tree_is_gone_before_returning(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            running, driver = self.broker_over(root, PATIENT)
            driver.exit_delay_snapshots = 6
            with running:
                self.assertTrue(self.survivors())
                self.close(running)
                survivors = self.survivors()
                authority_remains = self.authority.exists()

        self.assertEqual(set(), survivors)
        self.assertFalse(authority_remains)
        self.assertEqual([], self.table.sent)

    def test_close_terminates_a_hung_browser_within_the_shutdown_bounds(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            running, driver = self.broker_over(root)
            driver.closes = "hang"
            with running:
                self.close(running)
                survivors = self.survivors()

        self.assertEqual(set(), survivors)
        self.assertTrue(self.table.sent)

    def test_close_fails_without_hanging_when_the_exit_cannot_be_confirmed(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            running, driver = self.broker_over(root)
            driver.closes = "hang"
            with running:
                self.table.immune = {(300, signal.SIGTERM), (300, signal.SIGKILL)}
                with self.assertRaises(ProtocolError) as caught:
                    self.close(running)
                authority_remains = self.authority.exists()
                self.table.immune.clear()

        self.assertEqual(BROWSER_CRASHED, caught.exception.code)
        self.assertTrue(authority_remains)
        self.assertFalse((root / "broker.sock").exists())


if __name__ == "__main__":
    unittest.main()
