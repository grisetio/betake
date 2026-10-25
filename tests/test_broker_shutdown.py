from __future__ import annotations

import asyncio
import os
import signal
import tempfile
import time
import unittest
from pathlib import Path

from live_web.authority import AdministratorCredential, WorkspaceCredential
from live_web.broker import Broker
from live_web.installation import _serve_broker
from live_web.protocol import ProtocolError
from live_web.protocol.errors import BROWSER_CRASHED
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    FakeDriver,
    RunningBroker,
    open_command_request,
    receive_message,
)
from tests.test_driver_exit_confirmation import DriverFixture


def make_broker(root: Path, driver: object) -> Broker:
    return Broker(
        root / "broker.sock",
        credentials=(
            WorkspaceCredential.create(
                principal="one", workspace_id="workspace-1", credential="11" * 32
            ),
        ),
        administrator_credentials=(
            AdministratorCredential.create(
                principal="administrator", credential=DEFAULT_ADMINISTRATOR_CREDENTIAL
            ),
        ),
        driver=driver,  # type: ignore[arg-type]
    )


def administrator_request(root: Path, operation: str) -> dict[str, object]:
    request_id = f"{operation}-{time.monotonic_ns()}"
    with open_command_request(
        root / "broker.sock",
        DEFAULT_ADMINISTRATOR_CREDENTIAL,
        request_id=request_id,
        operation=operation,
        arguments={},
    ) as connection:
        receive_message(connection)
        return receive_message(connection)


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
                ).result(5)
                self.assertEqual("failed", running.broker._browser_state.value)

        self.assertEqual([None], driver.stop_calls)
        self.assertEqual("stopped", running.broker._browser_state.value)

    def test_close_does_not_stop_a_browser_the_operator_already_stopped(self) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(make_broker(root, driver)):
                administrator_request(root, "admin.browser.stop")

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
                    ).result(5)
                socket_remains = (root / "broker.sock").exists()
            finally:
                running.__exit__()

        self.assertFalse(socket_remains)
        self.assertEqual([None], driver.stop_calls)


class ServeShutdownTests(unittest.IsolatedAsyncioTestCase):
    async def serve(
        self, root: Path, driver: FakeDriver, **options: object
    ) -> tuple[Broker, asyncio.Task[int]]:
        broker = make_broker(root, driver)
        task = asyncio.create_task(_serve_broker(broker, **options))  # type: ignore[arg-type]
        deadline = time.monotonic() + 5
        while not (root / "broker.sock").exists():
            if task.done():
                task.result()
            if time.monotonic() > deadline:
                raise AssertionError("broker did not start")
            await asyncio.sleep(0.01)
        started = await asyncio.to_thread(
            administrator_request, root, "admin.browser.start"
        )
        self.assertEqual("succeeded", started["status"])
        return broker, task

    async def test_admin_broker_shutdown_stops_the_browser_before_serve_returns(
        self,
    ) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            broker, task = await self.serve(root, driver, stop=asyncio.Event())

            response = await asyncio.to_thread(
                administrator_request, root, "admin.broker.shutdown"
            )
            status = await asyncio.wait_for(task, 5)

        self.assertEqual("succeeded", response["status"])
        self.assertEqual(0, status)
        self.assertEqual([None], driver.stop_calls)
        self.assertEqual("stopped", broker._browser_state.value)

    async def test_a_termination_signal_stops_the_browser_before_serve_returns(
        self,
    ) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            broker, task = await self.serve(root, driver)

            os.kill(os.getpid(), signal.SIGTERM)
            status = await asyncio.wait_for(task, 5)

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
            status = await asyncio.wait_for(task, 5)

        self.assertEqual(0, status)
        self.assertEqual([None], driver.stop_calls)
        self.assertEqual("stopped", broker._browser_state.value)


class SupervisedShutdownTests(DriverFixture, unittest.TestCase):
    def broker_over(self, root: Path) -> tuple[RunningBroker, object]:
        driver, transport = self.make(root)
        running = RunningBroker(make_broker(root, driver))
        return running, transport

    def close(self, running: RunningBroker) -> None:
        asyncio.run_coroutine_threadsafe(running.broker.close(), running.loop).result(5)

    def test_close_confirms_the_browser_tree_is_gone_before_returning(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            running, transport = self.broker_over(root)
            transport.exit_delay_snapshots = 6  # type: ignore[attr-defined]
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
            running, transport = self.broker_over(root)
            transport.closes = "hang"  # type: ignore[attr-defined]
            with running:
                started = time.monotonic()
                self.close(running)
                elapsed = time.monotonic() - started
                survivors = self.survivors()

        self.assertEqual(set(), survivors)
        self.assertLess(elapsed, 4)
        self.assertTrue(self.table.sent)

    def test_close_fails_without_hanging_when_the_exit_cannot_be_confirmed(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            running, transport = self.broker_over(root)
            transport.closes = "hang"  # type: ignore[attr-defined]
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
