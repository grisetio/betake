from __future__ import annotations

import tempfile
import threading
import unittest
from pathlib import Path

from live_web.authority import AdministratorCredential, WorkspaceCredential
from live_web.broker import Broker
from live_web.driver import (
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverSnapshotDocument,
    LoadState,
    VisibleInputMarker,
)
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    FakeDriver,
    RunningBroker,
    _DriverGate,
    open_command_request,
    receive_message,
)


class _BlockingFirstClickDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.page_snapshot = DriverPageSnapshot(
            url="https://example.test/",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Save", target=object(), interactive=True
                    ),
                )
            ),
        )
        self.first_click_gate = _DriverGate()

    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        mark_visible_input()
        self.action_calls.append(("click", tab_id, target))
        if len(self.action_calls) == 1:
            await self.first_click_gate.wait()


class TakeoverContractTests(unittest.TestCase):
    credential = "a1" * 32
    second_credential = "b2" * 32
    third_credential = "c3" * 32

    def broker(self, root: Path, driver: FakeDriver) -> Broker:
        return Broker(
            root / "broker.sock",
            credentials=(
                WorkspaceCredential.create(
                    principal="worker",
                    workspace_id="workspace-1",
                    credential=self.credential,
                ),
                WorkspaceCredential.create(
                    principal="second",
                    workspace_id="workspace-2",
                    credential=self.second_credential,
                ),
                WorkspaceCredential.create(
                    principal="third",
                    workspace_id="workspace-3",
                    credential=self.third_credential,
                ),
            ),
            driver=driver,
            administrator_credentials=(
                AdministratorCredential.create(
                    principal="test-administrator",
                    credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
                ),
            ),
        )

    def request(
        self,
        root: Path,
        credential: str,
        request_id: str,
        operation: str,
        arguments: dict[str, object] | None = None,
    ) -> dict[str, object]:
        with open_command_request(
            root / "broker.sock",
            credential,
            request_id=request_id,
            operation=operation,
            arguments={} if arguments is None else arguments,
        ) as connection:
            self.assertEqual("accepted", receive_message(connection)["type"])
            return receive_message(connection)

    def error_code(self, terminal: dict[str, object]) -> object:
        error = terminal.get("error")
        self.assertIsInstance(error, dict)
        assert isinstance(error, dict)
        return error.get("code")

    def test_release_requires_each_affected_tab_to_receive_a_fresh_snapshot(
        self,
    ) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                created = self.request(
                    root,
                    self.credential,
                    "create-second-tab",
                    "tab.new",
                )
                self.assertEqual("succeeded", created["status"])
                created_result = created.get("result")
                self.assertIsInstance(created_result, dict)
                assert isinstance(created_result, dict)
                second_tab_id = created_result.get("tab_id")
                self.assertIsInstance(second_tab_id, str)
                assert isinstance(second_tab_id, str)

                self.request(
                    root,
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "begin-takeover",
                    "admin.takeover.begin",
                )
                self.request(
                    root,
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "release-takeover",
                    "admin.takeover.release",
                )

                blocked_first = self.request(
                    root,
                    self.credential,
                    "blocked-first-tab",
                    "page.open",
                    {"url": "https://first.test/", "tab_id": "tab-1"},
                )
                observed_first = self.request(
                    root,
                    self.credential,
                    "observe-first-tab",
                    "page.snapshot",
                    {"tab_id": "tab-1"},
                )
                allowed_first = self.request(
                    root,
                    self.credential,
                    "allowed-first-tab",
                    "page.open",
                    {"url": "https://first.test/", "tab_id": "tab-1"},
                )
                blocked_second = self.request(
                    root,
                    self.credential,
                    "blocked-second-tab",
                    "page.open",
                    {"url": "https://second.test/", "tab_id": second_tab_id},
                )

        self.assertEqual("failed", blocked_first["status"])
        self.assertEqual("browser_state_changed", self.error_code(blocked_first))
        self.assertEqual("succeeded", observed_first["status"])
        self.assertEqual("succeeded", allowed_first["status"])
        self.assertEqual("failed", blocked_second["status"])
        self.assertEqual("browser_state_changed", self.error_code(blocked_second))
        self.assertEqual(
            [("tab-1", "https://first.test/", LoadState.DOM_CONTENT_LOADED)],
            driver.navigation_calls,
        )

    def test_release_blocks_tab_select_and_close_before_a_fresh_snapshot(
        self,
    ) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                self.request(
                    root,
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "begin-takeover-before-tab-actions",
                    "admin.takeover.begin",
                )
                self.request(
                    root,
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "release-takeover-before-tab-actions",
                    "admin.takeover.release",
                )
                blocked_select = self.request(
                    root,
                    self.credential,
                    "blocked-select",
                    "tab.select",
                    {"tab_id": "tab-1"},
                )
                blocked_close = self.request(
                    root,
                    self.credential,
                    "blocked-close",
                    "tab.close",
                    {"tab_id": "tab-1"},
                )

        self.assertEqual("failed", blocked_select["status"])
        self.assertEqual("browser_state_changed", self.error_code(blocked_select))
        self.assertEqual("failed", blocked_close["status"])
        self.assertEqual("browser_state_changed", self.error_code(blocked_close))

    def test_observation_parks_then_authorizes_its_tab_after_release(self) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)) as running:
                self.request(
                    root,
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "begin-takeover",
                    "admin.takeover.begin",
                )
                parked = open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="parked-snapshot",
                    operation="page.snapshot",
                    arguments={"tab_id": "tab-1"},
                )
                with parked:
                    self.assertEqual("accepted", receive_message(parked)["type"])
                    broker_turn = threading.Event()
                    running.loop.call_soon_threadsafe(broker_turn.set)
                    self.assertTrue(broker_turn.wait(2))
                    self.assertEqual([], driver.capture_calls)

                    self.request(
                        root,
                        DEFAULT_ADMINISTRATOR_CREDENTIAL,
                        "release-takeover",
                        "admin.takeover.release",
                    )
                    terminal = receive_message(parked)

                action = self.request(
                    root,
                    self.credential,
                    "action-after-parked-snapshot",
                    "page.open",
                    {"url": "https://after.test/", "tab_id": "tab-1"},
                )

        self.assertEqual("succeeded", terminal["status"])
        self.assertEqual([("tab-1", None)], driver.capture_calls)
        self.assertEqual("succeeded", action["status"])

    def test_snapshot_started_before_release_does_not_reauthorize_its_tab(self) -> None:
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            url="https://example.test/",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Save", target=object(), interactive=True
                    ),
                )
            ),
        )
        capture_gate = driver.block_capture()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                snapshot = open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="spanning-snapshot",
                    operation="page.snapshot",
                    arguments={"tab_id": "tab-1"},
                )
                with snapshot:
                    self.assertEqual("accepted", receive_message(snapshot)["type"])
                    self.assertTrue(capture_gate.entered.wait(2))
                    self.request(
                        root,
                        DEFAULT_ADMINISTRATOR_CREDENTIAL,
                        "begin-takeover",
                        "admin.takeover.begin",
                    )
                    self.request(
                        root,
                        DEFAULT_ADMINISTRATOR_CREDENTIAL,
                        "release-takeover",
                        "admin.takeover.release",
                    )
                    capture_gate.release()
                    spanning_terminal = receive_message(snapshot)

                blocked = self.request(
                    root,
                    self.credential,
                    "blocked-after-spanning-snapshot",
                    "page.click",
                    {"ref": "@e1", "tab_id": "tab-1"},
                )
                fresh = self.request(
                    root,
                    self.credential,
                    "fresh-snapshot",
                    "page.snapshot",
                    {"tab_id": "tab-1"},
                )
                allowed = self.request(
                    root,
                    self.credential,
                    "allowed-after-fresh-snapshot",
                    "page.click",
                    {"ref": "@e2", "tab_id": "tab-1"},
                )

        self.assertEqual("failed", spanning_terminal["status"])
        self.assertEqual("browser_state_changed", self.error_code(spanning_terminal))
        self.assertEqual("failed", blocked["status"])
        self.assertEqual("not_found", self.error_code(blocked))
        self.assertEqual("succeeded", fresh["status"])
        self.assertEqual("succeeded", allowed["status"])
        self.assertEqual(1, len(driver.action_calls))

    def test_started_navigation_does_not_clear_the_fresh_snapshot_requirement(
        self,
    ) -> None:
        driver = FakeDriver()
        driver.block_navigation = True
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                started = open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="started-navigation",
                    operation="page.open",
                    arguments={"url": "https://started.test/", "tab_id": "tab-1"},
                )
                with started:
                    self.assertEqual("accepted", receive_message(started)["type"])
                    self.assertTrue(driver.navigation_started.wait(2))
                    self.request(
                        root,
                        DEFAULT_ADMINISTRATOR_CREDENTIAL,
                        "begin-takeover",
                        "admin.takeover.begin",
                    )
                    self.request(
                        root,
                        DEFAULT_ADMINISTRATOR_CREDENTIAL,
                        "release-takeover",
                        "admin.takeover.release",
                    )
                    driver.navigation_release.set()
                    started_terminal = receive_message(started)

                blocked = self.request(
                    root,
                    self.credential,
                    "blocked-after-started-navigation",
                    "page.open",
                    {"url": "https://blocked.test/", "tab_id": "tab-1"},
                )
                fresh = self.request(
                    root,
                    self.credential,
                    "snapshot-after-started-navigation",
                    "page.snapshot",
                    {"tab_id": "tab-1"},
                )
                allowed = self.request(
                    root,
                    self.credential,
                    "allowed-after-started-navigation",
                    "page.open",
                    {"url": "https://allowed.test/", "tab_id": "tab-1"},
                )

        self.assertEqual("succeeded", started_terminal["status"])
        self.assertEqual("failed", blocked["status"])
        self.assertEqual("browser_state_changed", self.error_code(blocked))
        self.assertEqual("succeeded", fresh["status"])
        self.assertEqual("succeeded", allowed["status"])

    def test_release_rejects_unstarted_actions_but_not_a_started_action(self) -> None:
        driver = _BlockingFirstClickDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                for index, credential in enumerate(
                    (
                        self.credential,
                        self.second_credential,
                        self.third_credential,
                    ),
                    start=1,
                ):
                    observed = self.request(
                        root,
                        credential,
                        f"observe-{index}",
                        "page.snapshot",
                    )
                    self.assertEqual("succeeded", observed["status"])

                started = open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="started-click",
                    operation="page.click",
                    arguments={"ref": "@e1"},
                )
                queued_before = open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="queued-before-takeover",
                    operation="page.click",
                    arguments={"ref": "@e1"},
                )
                with started, queued_before:
                    self.assertEqual("accepted", receive_message(started)["type"])
                    self.assertTrue(driver.first_click_gate.entered.wait(2))
                    self.request(
                        root,
                        DEFAULT_ADMINISTRATOR_CREDENTIAL,
                        "begin-takeover",
                        "admin.takeover.begin",
                    )
                    queued_during = open_command_request(
                        root / "broker.sock",
                        self.third_credential,
                        request_id="queued-during-takeover",
                        operation="page.click",
                        arguments={"ref": "@e1"},
                    )
                    with queued_during:
                        self.assertEqual(
                            "accepted", receive_message(queued_during)["type"]
                        )
                        self.request(
                            root,
                            DEFAULT_ADMINISTRATOR_CREDENTIAL,
                            "release-takeover",
                            "admin.takeover.release",
                        )
                        driver.first_click_gate.release()
                        started_terminal = receive_message(started)
                        self.assertEqual(
                            "accepted", receive_message(queued_before)["type"]
                        )
                        before_terminal = receive_message(queued_before)
                        during_terminal = receive_message(queued_during)

        self.assertEqual("succeeded", started_terminal["status"])
        self.assertEqual("failed", before_terminal["status"])
        self.assertEqual("browser_state_changed", self.error_code(before_terminal))
        self.assertEqual("failed", during_terminal["status"])
        self.assertEqual("browser_state_changed", self.error_code(during_terminal))
        self.assertEqual(1, len(driver.action_calls))


if __name__ == "__main__":
    unittest.main()
