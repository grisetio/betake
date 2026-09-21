from __future__ import annotations

import json
import socket
import tempfile
import unittest
from collections.abc import Mapping
from pathlib import Path

from live_web.authority import WorkspaceCredential
from live_web.broker import Broker
from live_web.driver import (
    DriverAccessibilityNode,
    DriverElementInspection,
    DriverElementValueInspection,
    DriverPageSnapshot,
    DriverRenderedText,
    DriverSnapshotDocument,
    DriverTextChunk,
    ElementInspectionKind,
    ElementWaitState,
)
from live_web.protocol import encode_frame
from live_web.protocol.errors import STABLE_ERROR_CODES
from live_web.snapshot import SnapshotState
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
    receive_message,
    run_cli,
    seed_credential_file,
)


class WrongKindInspectionDriver(FakeDriver):
    async def inspect_element(
        self,
        tab_id: str,
        *,
        target: object,
        kind: ElementInspectionKind,
        attribute_name: str | None = None,
    ) -> DriverElementInspection:
        self.inspection_calls.append((tab_id, target, kind, attribute_name))
        return DriverElementValueInspection(input_type=None, value="wrong payload")


class WaitAndInspectContractTests(unittest.TestCase):
    credential = "aa" * 32

    def broker(
        self,
        root: Path,
        driver: FakeDriver,
        *,
        snapshots: SnapshotState | None = None,
    ) -> Broker:
        return Broker(
            root / "broker.sock",
            credentials=(
                WorkspaceCredential.create(
                    principal="researcher",
                    workspace_id="workspace-1",
                    credential=self.credential,
                ),
            ),
            driver=driver,
            snapshots=snapshots,
        )

    def wire_request(
        self,
        root: Path,
        operation: str,
        arguments: Mapping[str, object],
        *,
        request_id: str,
    ) -> dict[str, object]:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
            connection.settimeout(2)
            connection.connect(str(root / "broker.sock"))
            connection.sendall(
                encode_frame(
                    {
                        "type": "hello",
                        "protocol": {"major": 1, "minors": [0]},
                        "role": "command",
                        "credential": self.credential,
                    }
                )
            )
            self.assertEqual("welcome", receive_message(connection)["type"])
            connection.sendall(
                encode_frame(
                    {
                        "type": "request",
                        "request_id": request_id,
                        "operation": operation,
                        "arguments": arguments,
                    }
                )
            )
            self.assertEqual("accepted", receive_message(connection)["type"])
            return receive_message(connection)

    def test_wire_waits_apply_documented_optional_defaults(self) -> None:
        target = object()
        driver = FakeDriver("https://example.test/reports/weekly")
        driver.page_snapshot = DriverPageSnapshot(
            url="https://example.test/reports/weekly",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Save", target=target, interactive=True
                    ),
                )
            ),
        )
        driver.element_visibility[target] = True
        driver.rendered_text = DriverRenderedText((DriverTextChunk("Report ready"),))

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver)):
                observed = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )
                requests = (
                    (
                        "page.wait_ref",
                        {"ref": "@e1"},
                        "wait-ref-defaults",
                    ),
                    (
                        "page.wait_ref",
                        {"ref": "@e1", "timeout_ms": 250},
                        "wait-ref-state-default",
                    ),
                    (
                        "page.wait_ref",
                        {"ref": "@e1", "state": "visible"},
                        "wait-ref-timeout-default",
                    ),
                    (
                        "page.wait_url",
                        {"url_glob": "https://example.test/reports/*"},
                        "wait-url-default",
                    ),
                    (
                        "page.wait_text",
                        {"text": "Report ready"},
                        "wait-text-default",
                    ),
                )
                terminals = [
                    self.wire_request(
                        root,
                        operation,
                        arguments,
                        request_id=request_id,
                    )
                    for operation, arguments, request_id in requests
                ]

        self.assertEqual(0, observed.returncode)
        for terminal in terminals:
            with self.subTest(request_id=terminal["request_id"]):
                self.assertEqual("result", terminal["type"])
                self.assertEqual("succeeded", terminal["status"])
                self.assertEqual({}, terminal["result"])
        self.assertEqual(
            [
                ("tab-1", target, ElementWaitState.VISIBLE, 30_000),
                ("tab-1", target, ElementWaitState.VISIBLE, 250),
                ("tab-1", target, ElementWaitState.VISIBLE, 30_000),
            ],
            driver.wait_element_calls,
        )
        self.assertEqual(
            [("tab-1", "https://example.test/reports/*", 30_000)],
            driver.wait_url_calls,
        )
        self.assertEqual(
            [("tab-1", "Report ready", 30_000)],
            driver.wait_text_calls,
        )

    def test_wait_and_sensitive_input_failures_are_stable_public_errors(self) -> None:
        self.assertLessEqual({"wait_timeout", "sensitive_input"}, STABLE_ERROR_CODES)

    def test_sleep_javascript_and_network_idle_waits_remain_unavailable(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            for arguments in (
                ("wait", "--sleep", "1s"),
                ("wait", "--js", "window.ready"),
                ("wait", "--network-idle"),
            ):
                with self.subTest(arguments=arguments):
                    completed = run_cli(
                        root, arguments, credential_path=credential_path
                    )
                    self.assertEqual(2, completed.returncode)
                    self.assertEqual("", completed.stdout)
                    self.assertTrue(completed.stderr.startswith("live-web: error: "))
            self.assertFalse((root / "broker.sock").exists())

    def test_url_wait_passes_the_glob_and_timeout_through_the_public_cli(self) -> None:
        driver = FakeDriver("https://example.test/reports/weekly")

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(
                    root,
                    (
                        "wait",
                        "--url",
                        "https://example.test/reports/*",
                        "--timeout",
                        "250ms",
                        "--json",
                    ),
                    credential_path=credential_path,
                )

        self.assertEqual(0, completed.returncode)
        self.assertEqual("", completed.stderr)
        self.assertEqual({}, json.loads(completed.stdout)["result"])
        self.assertEqual(
            [("tab-1", "https://example.test/reports/*", 250)],
            driver.wait_url_calls,
        )

    def test_wait_timeout_is_typed_and_preserves_tabs_focus_and_refs(self) -> None:
        target = object()
        driver = FakeDriver("https://example.test/pending")
        driver.page_snapshot = DriverPageSnapshot(
            url="https://example.test/pending",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Save", target=target, interactive=True
                    ),
                )
            ),
        )
        snapshots = SnapshotState()

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver, snapshots=snapshots)):
                observed = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )
                tabs_before = run_cli(
                    root, ("tab", "list", "--json"), credential_path=credential_path
                )
                active_before = snapshots.active_refs("workspace-1", "tab-1")
                completed = run_cli(
                    root,
                    (
                        "wait",
                        "--url",
                        "https://example.test/ready/*",
                        "--timeout",
                        "1ms",
                        "--json",
                    ),
                    credential_path=credential_path,
                )
                tabs_after = run_cli(
                    root, ("tab", "list", "--json"), credential_path=credential_path
                )

        self.assertEqual(0, observed.returncode)
        self.assertEqual(1, completed.returncode)
        self.assertEqual("", completed.stderr)
        self.assertEqual("wait_timeout", json.loads(completed.stdout)["error"]["code"])
        self.assertEqual(
            json.loads(tabs_before.stdout)["result"],
            json.loads(tabs_after.stdout)["result"],
        )
        self.assertEqual(active_before, snapshots.active_refs("workspace-1", "tab-1"))
        self.assertEqual([], driver.activated_tabs)
        self.assertEqual([], driver.closed_tabs)

    def test_text_wait_uses_literal_substring_matching(self) -> None:
        driver = FakeDriver()
        driver.rendered_text = DriverRenderedText(
            (DriverTextChunk("Status: Ready [*] now"),)
        )

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(
                    root,
                    ("wait", "--text", "Ready [*]", "--json"),
                    credential_path=credential_path,
                )

        self.assertEqual(0, completed.returncode)
        self.assertEqual("", completed.stderr)
        self.assertEqual({}, json.loads(completed.stdout)["result"])
        self.assertEqual([("tab-1", "Ready [*]", 30_000)], driver.wait_text_calls)

    def test_title_inspection_returns_plain_and_structured_results(self) -> None:
        driver = FakeDriver()
        driver.title = "Weekly report"

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver)):
                plain = run_cli(root, ("get", "title"), credential_path=credential_path)
                structured = run_cli(
                    root,
                    ("get", "title", "--json"),
                    credential_path=credential_path,
                )

        self.assertEqual(0, plain.returncode)
        self.assertEqual("Weekly report\n", plain.stdout)
        self.assertEqual("", plain.stderr)
        self.assertEqual(0, structured.returncode)
        self.assertEqual(
            {"title": "Weekly report"},
            json.loads(structured.stdout)["result"],
        )
        self.assertEqual(["tab-1", "tab-1"], driver.get_title_calls)

    def test_element_text_inspection_is_rendered_normalized_and_bounded(self) -> None:
        target = object()
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            url="https://example.test/report",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "article", "Report", target=target, interactive=False
                    ),
                )
            ),
        )
        driver.element_text[target] = DriverRenderedText(
            (DriverTextChunk("a" * 10_000 + "\r\n" + "b" * 10_000),)
        )

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver)):
                observed = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )
                completed = run_cli(
                    root, ("get", "text", "@e1"), credential_path=credential_path
                )

        self.assertEqual(0, observed.returncode)
        self.assertEqual(0, completed.returncode)
        self.assertEqual("a" * 10_000 + "\n", completed.stdout)
        self.assertIn("output_truncated: returned 10001 of 20001", completed.stderr)
        self.assertEqual(
            [("tab-1", target, ElementInspectionKind.TEXT, None)],
            driver.inspection_calls,
        )

    def test_value_and_named_attribute_inspections_return_current_values(self) -> None:
        target = object()
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            url="https://example.test/form",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "textbox", "Name", target=target, interactive=True
                    ),
                )
            ),
        )
        driver.element_values[target] = "Ada"
        driver.element_attributes[(target, "aria-label")] = "Display name"

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver)):
                observed = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )
                value = run_cli(
                    root, ("get", "value", "@e1"), credential_path=credential_path
                )
                attribute = run_cli(
                    root,
                    ("get", "attribute", "@e1", "aria-label", "--json"),
                    credential_path=credential_path,
                )

        self.assertEqual(0, observed.returncode)
        self.assertEqual(0, value.returncode)
        self.assertEqual("Ada\n", value.stdout)
        self.assertEqual(0, attribute.returncode)
        self.assertEqual(
            {"value": "Display name"}, json.loads(attribute.stdout)["result"]
        )
        self.assertEqual(
            [
                ("tab-1", target, ElementInspectionKind.VALUE, None),
                ("tab-1", target, ElementInspectionKind.ATTRIBUTE, "aria-label"),
            ],
            driver.inspection_calls,
        )

    def test_missing_attribute_returns_typed_not_found_without_expiring_the_ref(
        self,
    ) -> None:
        target = object()
        hidden_target = object()
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            url="https://example.test/form",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "textbox", "Name", target=target, interactive=True
                    ),
                    DriverAccessibilityNode(
                        "textbox", "Internal", target=hidden_target, interactive=True
                    ),
                )
            ),
        )
        driver.element_input_types[hidden_target] = "hidden"
        snapshots = SnapshotState()

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver, snapshots=snapshots)):
                observed = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )
                active_before = snapshots.active_refs("workspace-1", "tab-1")
                terminal = self.wire_request(
                    root,
                    "page.get_attribute",
                    {"ref": "@e1", "name": "data-missing"},
                    request_id="missing-attribute",
                )
                hidden_terminal = self.wire_request(
                    root,
                    "page.get_attribute",
                    {"ref": "@e2", "name": "data-missing"},
                    request_id="missing-hidden-attribute",
                )

        self.assertEqual(0, observed.returncode)
        self.assertEqual("result", terminal["type"])
        self.assertEqual("failed", terminal["status"])
        error = terminal["error"]
        self.assertIsInstance(error, dict)
        assert isinstance(error, dict)
        self.assertEqual("not_found", error["code"])
        hidden_error = hidden_terminal["error"]
        self.assertIsInstance(hidden_error, dict)
        assert isinstance(hidden_error, dict)
        self.assertEqual("sensitive_input", hidden_error["code"])
        self.assertEqual(active_before, snapshots.active_refs("workspace-1", "tab-1"))

    def test_wrong_driver_inspection_payload_returns_a_typed_terminal_error(
        self,
    ) -> None:
        target = object()
        driver = WrongKindInspectionDriver()
        driver.page_snapshot = DriverPageSnapshot(
            url="https://example.test/form",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "textbox", "Name", target=target, interactive=True
                    ),
                )
            ),
        )

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver)):
                observed = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )
                terminal = self.wire_request(
                    root,
                    "page.get_text",
                    {"ref": "@e1"},
                    request_id="wrong-inspection-payload",
                )

        self.assertEqual(0, observed.returncode)
        self.assertEqual("result", terminal["type"])
        self.assertEqual("failed", terminal["status"])
        error = terminal["error"]
        self.assertIsInstance(error, dict)
        assert isinstance(error, dict)
        self.assertEqual("browser_crashed", error["code"])

    def test_sensitive_input_inspections_are_rejected_without_exposing_values(
        self,
    ) -> None:
        hidden_target = object()
        password_target = object()
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            url="https://example.test/form",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "textbox", "Internal", target=hidden_target, interactive=True
                    ),
                    DriverAccessibilityNode(
                        "textbox", "Password", target=password_target, interactive=True
                    ),
                )
            ),
        )
        driver.element_input_types.update(
            {hidden_target: "hidden", password_target: "password"}
        )
        driver.element_text[hidden_target] = DriverRenderedText(
            (DriverTextChunk("hidden-secret"),)
        )
        driver.element_values.update(
            {hidden_target: "hidden-secret", password_target: "password-secret"}
        )
        driver.element_attributes[(hidden_target, "value")] = "hidden-secret"
        snapshots = SnapshotState()

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver, snapshots=snapshots)):
                observed = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )
                active_before = snapshots.active_refs("workspace-1", "tab-1")
                results = [
                    run_cli(
                        root,
                        (*arguments, "--json"),
                        credential_path=credential_path,
                    )
                    for arguments in (
                        ("get", "text", "@e1"),
                        ("get", "value", "@e1"),
                        ("get", "attribute", "@e1", "value"),
                        ("get", "value", "@e2"),
                    )
                ]

        self.assertEqual(0, observed.returncode)
        for completed in results:
            with self.subTest(command=completed.args):
                self.assertEqual(1, completed.returncode)
                self.assertEqual("", completed.stderr)
                output = json.loads(completed.stdout)
                self.assertEqual("sensitive_input", output["error"]["code"])
                self.assertNotIn("hidden-secret", completed.stdout)
                self.assertNotIn("password-secret", completed.stdout)
        self.assertEqual(active_before, snapshots.active_refs("workspace-1", "tab-1"))
        self.assertEqual([], driver.activated_tabs)
        self.assertEqual([], driver.closed_tabs)

    def test_element_wait_defaults_visible_and_supports_hidden_without_replacing_refs(
        self,
    ) -> None:
        target = object()
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            url="https://example.test/form",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Save", target=target, interactive=True
                    ),
                )
            ),
        )
        driver.element_visibility[target] = True
        snapshots = SnapshotState()

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver, snapshots=snapshots)):
                observed = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )
                active_before = snapshots.active_refs("workspace-1", "tab-1")
                visible = run_cli(
                    root, ("wait", "@e1", "--json"), credential_path=credential_path
                )
                driver.element_visibility[target] = False
                hidden = run_cli(
                    root,
                    ("wait", "@e1", "--state", "hidden", "--json"),
                    credential_path=credential_path,
                )

        self.assertEqual(0, observed.returncode)
        self.assertEqual(0, visible.returncode)
        self.assertEqual(0, hidden.returncode)
        self.assertEqual(active_before, snapshots.active_refs("workspace-1", "tab-1"))
        self.assertEqual(
            [
                ("tab-1", target, ElementWaitState.VISIBLE, 30_000),
                ("tab-1", target, ElementWaitState.HIDDEN, 30_000),
            ],
            driver.wait_element_calls,
        )
