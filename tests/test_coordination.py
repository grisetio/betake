from __future__ import annotations

import socket
import tempfile
import threading
import unittest
from collections.abc import Awaitable, Callable, Mapping
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import cast

from live_web.authority import AdministratorCredential, WorkspaceCredential
from live_web.broker import Broker
from live_web.driver import (
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverSnapshotDocument,
    DriverTab,
    VisibleInputMarker,
)
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    FakeDriver,
    RunningBroker,
    _DriverGate,
    open_command_request,
    receive_message,
    run_cli,
    seed_credential_file,
)


class _InputRecordingDriver(FakeDriver):
    def __init__(self, first_input_gate: _DriverGate) -> None:
        super().__init__()
        target = object()
        self.page_snapshot = DriverPageSnapshot(
            url="https://example.test/form",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Save", target=target, interactive=True
                    ),
                )
            ),
        )
        self.first_input_gate = first_input_gate
        self.input_order: list[str] = []

    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        mark_visible_input()
        self.input_order.append(f"{tab_id}:start")
        if tab_id == "tab-1":
            await self.first_input_gate.wait()
        self.input_order.append(f"{tab_id}:end")


class _InputAndObservationDriver(_InputRecordingDriver):
    def __init__(
        self, first_input_gate: _DriverGate, observation_gate: _DriverGate
    ) -> None:
        super().__init__(first_input_gate)
        self.observation_gate = observation_gate

    async def get_title(self, tab_id: str) -> str:
        await self.observation_gate.wait()
        return await super().get_title(tab_id)


class _PageCreationRecordingDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.creation_gate: _DriverGate | None = None
        self.creation_order: list[str] = []

    def block_next_creation(self) -> _DriverGate:
        self.creation_gate = _DriverGate()
        return self.creation_gate

    async def create_tab(self, url: str | None = None) -> DriverTab:
        number = self.next_tab
        self.creation_order.append(f"create-{number}:start")
        if self.creation_gate is not None:
            gate = self.creation_gate
            self.creation_gate = None
            await gate.wait()
        tab = self._new_tab(url or "about:blank", "")
        self.creation_order.append(f"create-{number}:end")
        return tab


class _WorkspaceOrderDriver(FakeDriver):
    def __init__(self, first_request_gate: _DriverGate) -> None:
        super().__init__()
        self.first_request_gate = first_request_gate
        self.request_order: list[str] = []

    async def get_title(self, tab_id: str) -> str:
        self.request_order.append("title:start")
        await self.first_request_gate.wait()
        self.request_order.append("title:end")
        return self.title

    async def get_url(self, tab_id: str) -> str:
        self.request_order.append("url:start")
        result = await super().get_url(tab_id)
        self.request_order.append("url:end")
        return result


class CoordinationContractTests(unittest.TestCase):
    first_credential = "a1" * 32
    second_credential = "b2" * 32

    def broker(
        self,
        root: Path,
        driver: FakeDriver,
        *,
        before_tab_ownership_assignment: (
            Callable[[str, str], Awaitable[None]] | None
        ) = None,
    ) -> Broker:
        return Broker(
            root / "broker.sock",
            credentials=(
                WorkspaceCredential.create(
                    principal="first",
                    workspace_id="workspace-1",
                    credential=self.first_credential,
                ),
                WorkspaceCredential.create(
                    principal="second",
                    workspace_id="workspace-2",
                    credential=self.second_credential,
                ),
            ),
            driver=driver,
            administrator_credentials=(
                AdministratorCredential.create(
                    principal="test-administrator",
                    credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
                ),
            ),
            before_tab_ownership_assignment=before_tab_ownership_assignment,
        )

    def open_request(
        self,
        root: Path,
        credential: str,
        request_id: str,
        operation: str,
        arguments: dict[str, object],
    ) -> socket.socket:
        connection = open_command_request(
            root / "broker.sock",
            credential,
            request_id=request_id,
            operation=operation,
            arguments=arguments,
        )
        self.assertEqual(
            {"type": "accepted", "request_id": request_id},
            receive_message(connection),
        )
        return connection

    def wait_for_broker_turn(self, running: RunningBroker) -> None:
        completed = threading.Event()
        running.loop.call_soon_threadsafe(completed.set)
        self.assertTrue(completed.wait(2))

    def test_workspace_requests_execute_in_broker_acceptance_order(self) -> None:
        request_gate = _DriverGate()
        driver = _WorkspaceOrderDriver(request_gate)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            first_path = seed_credential_file(
                root / "first.credential", self.first_credential
            )
            with RunningBroker(self.broker(root, driver)) as running:
                initialized = run_cli(
                    root,
                    ("tab", "list", "--json"),
                    credential_path=first_path,
                )
                self.assertEqual(0, initialized.returncode)

                with self.open_request(
                    root,
                    self.first_credential,
                    "first-request",
                    "page.get_title",
                    {},
                ) as first:
                    self.assertTrue(request_gate.entered.wait(2))
                    with open_command_request(
                        root / "broker.sock",
                        self.first_credential,
                        request_id="second-request",
                        operation="page.get_url",
                        arguments={},
                    ) as second:
                        self.wait_for_broker_turn(running)
                        request_gate.release()
                        first_terminal = receive_message(first)
                        second_acceptance = receive_message(second)
                        second_terminal = receive_message(second)

        self.assertEqual(
            ["title:start", "title:end", "url:start", "url:end"],
            driver.request_order,
        )
        self.assertEqual("succeeded", first_terminal["status"])
        self.assertEqual(
            {"type": "accepted", "request_id": "second-request"},
            second_acceptance,
        )
        self.assertEqual("succeeded", second_terminal["status"])

    def test_visible_input_sequences_do_not_interleave_across_workspaces(self) -> None:
        first_gate = _DriverGate()
        driver = _InputRecordingDriver(first_gate)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            first_path = seed_credential_file(
                root / "first.credential", self.first_credential
            )
            second_path = seed_credential_file(
                root / "second.credential", self.second_credential
            )
            with (
                RunningBroker(self.broker(root, driver)) as running,
                ThreadPoolExecutor(max_workers=1) as executor,
            ):
                for credential_path in (first_path, second_path):
                    observed = run_cli(
                        root,
                        ("snapshot", "--json"),
                        credential_path=credential_path,
                    )
                    self.assertEqual(0, observed.returncode)

                first = executor.submit(
                    run_cli,
                    root,
                    ("click", "@e1", "--json"),
                    credential_path=first_path,
                )
                self.assertTrue(first_gate.entered.wait(2))
                with self.open_request(
                    root,
                    self.second_credential,
                    "second-click",
                    "page.click",
                    {"ref": "@e1"},
                ) as second:
                    self.wait_for_broker_turn(running)
                    order_while_first_is_blocked = list(driver.input_order)
                    first_gate.release()
                    first_result = first.result(5)
                    second_result = receive_message(second)

        self.assertEqual(["tab-1:start"], order_while_first_is_blocked)
        self.assertEqual(
            ["tab-1:start", "tab-1:end", "tab-2:start", "tab-2:end"],
            driver.input_order,
        )
        self.assertEqual(0, first_result.returncode)
        self.assertEqual("succeeded", second_result["status"])

    def test_passive_observation_does_not_acquire_the_visible_input_lock(self) -> None:
        input_gate = _DriverGate()
        observation_gate = _DriverGate()
        driver = _InputAndObservationDriver(input_gate, observation_gate)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            first_path = seed_credential_file(
                root / "first.credential", self.first_credential
            )
            second_path = seed_credential_file(
                root / "second.credential", self.second_credential
            )
            with (
                RunningBroker(self.broker(root, driver)),
                ThreadPoolExecutor(max_workers=2) as executor,
            ):
                for credential_path in (first_path, second_path):
                    observed = run_cli(
                        root,
                        ("snapshot", "--json"),
                        credential_path=credential_path,
                    )
                    self.assertEqual(0, observed.returncode)

                action = executor.submit(
                    run_cli,
                    root,
                    ("click", "@e1", "--json"),
                    credential_path=first_path,
                )
                self.assertTrue(input_gate.entered.wait(2))
                observation = executor.submit(
                    run_cli,
                    root,
                    ("get", "title", "--json"),
                    credential_path=second_path,
                )
                self.assertTrue(observation_gate.entered.wait(2))
                observation_gate.release()
                observed = observation.result(5)
                input_gate.release()
                acted = action.result(5)

        self.assertEqual(0, observed.returncode)
        self.assertEqual(0, acted.returncode)

    def test_page_creation_finishes_ownership_assignment_before_the_next_creation(
        self,
    ) -> None:
        ownership_assignment_gate = _DriverGate()
        driver = _PageCreationRecordingDriver()

        async def pause_ownership_assignment(_workspace_id: str, tab_id: str) -> None:
            if tab_id == "tab-3":
                await ownership_assignment_gate.wait()

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            first_path = seed_credential_file(
                root / "first.credential", self.first_credential
            )
            with (
                RunningBroker(
                    self.broker(
                        root,
                        driver,
                        before_tab_ownership_assignment=pause_ownership_assignment,
                    )
                ) as running,
                ThreadPoolExecutor(max_workers=1) as executor,
            ):
                creation_gate = driver.block_next_creation()
                first_creation = executor.submit(
                    run_cli,
                    root,
                    ("tab", "new", "--json"),
                    credential_path=first_path,
                )
                self.assertTrue(creation_gate.entered.wait(2))
                with self.open_request(
                    root,
                    self.second_credential,
                    "second-tab",
                    "tab.new",
                    {},
                ) as second_creation:
                    self.wait_for_broker_turn(running)
                    order_while_first_is_blocked = list(driver.creation_order)
                    creation_gate.release()
                    self.assertTrue(ownership_assignment_gate.entered.wait(2))
                    order_while_ownership_is_pending = list(driver.creation_order)
                    ownership_assignment_gate.release()
                    first_result = first_creation.result(5)
                    second_result = receive_message(second_creation)

                with self.open_request(
                    root,
                    self.first_credential,
                    "first-tabs",
                    "tab.list",
                    {},
                ) as first_tabs:
                    first_list = receive_message(first_tabs)
                with self.open_request(
                    root,
                    self.second_credential,
                    "second-tabs",
                    "tab.list",
                    {},
                ) as second_tabs:
                    second_list = receive_message(second_tabs)

        self.assertEqual(
            [
                "create-1:start",
                "create-1:end",
                "create-2:start",
                "create-2:end",
                "create-3:start",
            ],
            order_while_first_is_blocked,
        )
        self.assertEqual(
            [*order_while_first_is_blocked, "create-3:end"],
            order_while_ownership_is_pending,
        )
        self.assertEqual(
            [
                "create-1:start",
                "create-1:end",
                "create-2:start",
                "create-2:end",
                "create-3:start",
                "create-3:end",
                "create-4:start",
                "create-4:end",
            ],
            driver.creation_order,
        )
        self.assertEqual(0, first_result.returncode)
        self.assertEqual("succeeded", second_result["status"])
        first_tab_list = cast(
            "list[Mapping[str, object]]",
            cast("Mapping[str, object]", first_list["result"])["tabs"],
        )
        second_tab_list = cast(
            "list[Mapping[str, object]]",
            cast("Mapping[str, object]", second_list["result"])["tabs"],
        )
        self.assertEqual(["tab-1", "tab-3"], [tab["tab_id"] for tab in first_tab_list])
        self.assertEqual(["tab-2", "tab-4"], [tab["tab_id"] for tab in second_tab_list])
