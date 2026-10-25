from __future__ import annotations

import asyncio
import json
import socket
import tempfile
import threading
import unittest
from pathlib import Path
from typing import Self
from unittest import mock

from live_web.authority import AdministratorCredential, WorkspaceCredential
from live_web.broker import Broker
from live_web.driver import (
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverRenderedText,
    DriverSnapshotDocument,
    DriverTextChunk,
    VisibleInputMarker,
)
from live_web.protocol import encode_frame
from live_web.protocol import framing as protocol_framing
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


class _AcceptedThenCloseBroker:
    def __init__(self, socket_path: Path) -> None:
        self.socket_path = socket_path
        self.listener: socket.socket | None = None
        self.request_id: str | None = None
        self.error: BaseException | None = None
        self.thread = threading.Thread(target=self._run, daemon=True)

    def _run(self) -> None:
        if self.listener is None:
            raise RuntimeError("listener was not initialized")
        try:
            connection, _ = self.listener.accept()
            with connection:
                receive_message(connection)
                connection.sendall(
                    encode_frame(
                        {
                            "type": "welcome",
                            "protocol": {"major": 1, "minor": 0},
                            "broker_instance_id": "test-broker",
                            "principal": "researcher",
                            "authority": "workspace",
                            "workspace": {"id": "workspace-1"},
                        }
                    )
                )
                request = receive_message(connection)
                request_id = request.get("request_id")
                if not isinstance(request_id, str):
                    raise TypeError("client request had no request ID")
                self.request_id = request_id
                connection.sendall(encode_frame(self.accepted_message(request_id)))
        except (OSError, RuntimeError, TypeError, ValueError) as error:
            self.error = error

    def accepted_message(self, request_id: str) -> dict[str, object]:
        return {"type": "accepted", "request_id": request_id}

    def __enter__(self) -> Self:
        self.listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.listener.bind(str(self.socket_path))
        self.listener.listen()
        self.thread.start()
        return self

    def __exit__(self, *args: object) -> None:
        if self.listener is None:
            raise RuntimeError("listener was not initialized")
        self.listener.close()
        self.thread.join(5)
        if self.thread.is_alive():
            raise RuntimeError("test broker did not stop")
        if self.error is not None:
            raise self.error


class _MalformedAcceptedBroker(_AcceptedThenCloseBroker):
    def accepted_message(self, request_id: str) -> dict[str, object]:
        return {"type": "accepted", "request_id": 123}


class _BlockingTitleDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.title_gate = _DriverGate()

    async def get_title(self, tab_id: str) -> str:
        self.get_title_calls.append(tab_id)
        await self.title_gate.wait()
        return "Finished title"


class _CrashingTitleDriver(FakeDriver):
    async def get_title(self, tab_id: str) -> str:
        self.get_title_calls.append(tab_id)
        self.crash()
        raise RuntimeError("engine socket disconnected")


class _BeforeBoundaryFailingClickDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.page_snapshot = DriverPageSnapshot(
            url="https://example.test/form",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Save", target=object(), interactive=True
                    ),
                )
            ),
        )
        self.actionability_gate = _DriverGate()
        self.click_calls = 0

    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        self.click_calls += 1
        await self.actionability_gate.wait()
        self.crash()
        raise RuntimeError("driver failed before sending input")


class _BoundaryFailingClickDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.page_snapshot = DriverPageSnapshot(
            url="https://example.test/form",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Save", target=object(), interactive=True
                    ),
                )
            ),
        )
        self.visible_input_gate = _DriverGate()

    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        mark_visible_input()
        self.action_calls.append(("click", tab_id, target))
        await self.visible_input_gate.wait()
        self.crash()
        raise RuntimeError("driver lost the action result")


class RequestLifecycleContractTests(unittest.TestCase):
    credential = "d4" * 32

    def broker(self, root: Path, driver: FakeDriver) -> Broker:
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
            administrator_credentials=(
                AdministratorCredential.create(
                    principal="test-administrator",
                    credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
                ),
            ),
        )

    def test_client_diagnostic_correlates_a_call_interrupted_after_acceptance(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with _AcceptedThenCloseBroker(root / "broker.sock") as broker:
                completed = run_cli(
                    root,
                    ("get", "title"),
                    credential_path=credential_path,
                )

        self.assertEqual(1, completed.returncode)
        self.assertIsNotNone(broker.request_id)
        self.assertIn(str(broker.request_id), completed.stderr)

    def test_client_diagnostic_includes_request_id_for_malformed_response(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with _MalformedAcceptedBroker(root / "broker.sock") as broker:
                completed = run_cli(
                    root,
                    ("get", "title"),
                    credential_path=credential_path,
                )

        self.assertEqual(1, completed.returncode)
        self.assertIsNotNone(broker.request_id)
        self.assertIn(f"request_id={broker.request_id}", completed.stderr)

    def test_unexpected_observation_failure_is_retained_and_replayed(self) -> None:
        driver = _CrashingTitleDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                with open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="crashing-observation",
                    operation="page.get_title",
                    arguments={},
                ) as first:
                    self.assertEqual("accepted", receive_message(first)["type"])
                    terminal = receive_message(first)

                with open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="status-check",
                    operation="request.status",
                    arguments={"request_id": "crashing-observation"},
                ) as status:
                    self.assertEqual("accepted", receive_message(status)["type"])
                    status_terminal = receive_message(status)

                with open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="crashing-observation",
                    operation="page.get_title",
                    arguments={},
                ) as retried:
                    self.assertEqual("accepted", receive_message(retried)["type"])
                    replayed = receive_message(retried)

        self.assertEqual("failed", terminal["status"])
        error = terminal["error"]
        if not isinstance(error, dict):
            self.fail("terminal error is not an object")
        self.assertEqual("browser_crashed", error["code"])
        self.assertEqual("request failed unexpectedly", error["detail"])
        self.assertNotIn("engine socket disconnected", str(error))
        self.assertEqual(
            {
                "request_id": "crashing-observation",
                "status": "failed",
            },
            status_terminal["result"],
        )
        self.assertEqual(terminal, replayed)
        self.assertEqual(["tab-1"], driver.get_title_calls)

    def test_broker_rejects_debug_for_registry_excluded_operations(self) -> None:
        with (
            tempfile.TemporaryDirectory() as directory,
            RunningBroker(self.broker(Path(directory), FakeDriver())),
        ):
            root = Path(directory)
            with open_command_request(
                root / "broker.sock",
                self.credential,
                request_id="debugged-log-query",
                operation="logs.list",
                arguments={},
                debug=True,
            ) as connection:
                rejected = receive_message(connection)

        self.assertEqual("error", rejected["type"])
        self.assertEqual("protocol_violation", rejected["error"]["code"])
        self.assertIn("invalid_request", rejected["error"]["detail"])

    def test_successful_cli_debug_returns_only_the_current_request_trace(self) -> None:
        driver = FakeDriver()
        driver.title = "Ready"
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(
                    root,
                    ("get", "title", "--json", "--debug"),
                    credential_path=credential_path,
                )

        self.assertEqual(0, completed.returncode)
        self.assertEqual("", completed.stderr)
        document = json.loads(completed.stdout)
        self.assertEqual(
            [
                {"type": "request", "phase": "accepted"},
                {"type": "request", "phase": "queued"},
                {"type": "request", "phase": "execution_started"},
                {
                    "type": "request",
                    "phase": "terminal",
                    "outcome": "succeeded",
                },
            ],
            document["debug"]["events"],
        )
        self.assertNotIn("debug", document["result"])

    def test_debug_replay_near_frame_limit_returns_typed_output_error(self) -> None:
        driver = FakeDriver()
        retained_target = object()
        driver.page_snapshot = DriverPageSnapshot(
            url="about:blank",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "x" * 2_000, target=retained_target, interactive=True
                    ),
                )
            ),
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                with open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="large-observation-replay",
                    operation="page.snapshot",
                    arguments={},
                ) as first:
                    self.assertEqual("accepted", receive_message(first)["type"])
                    initial = receive_message(first)

                with (
                    mock.patch.object(protocol_framing, "MAX_FRAME_BYTES", 1_000),
                    open_command_request(
                        root / "broker.sock",
                        self.credential,
                        request_id="large-observation-replay",
                        operation="page.snapshot",
                        arguments={},
                        debug=True,
                    ) as replay,
                ):
                    self.assertEqual("accepted", receive_message(replay)["type"])
                    debugged = receive_message(replay)

        self.assertEqual("succeeded", initial["status"])
        self.assertEqual("failed", debugged["status"], debugged)
        self.assertEqual("output_too_large", debugged["error"]["code"])
        self.assertIn("debug", debugged)
        self.assertEqual(
            "output_too_large",
            debugged["debug"]["events"][-1]["error_code"],
        )
        self.assertIsNone(driver.capture_calls[0][1])
        self.assertEqual(1, len(driver.capture_calls))

    def test_debug_replay_preserves_warnings_in_a_fitting_fallback(self) -> None:
        driver = _CrashingTitleDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)) as running:
                for index in range(7):
                    with open_command_request(
                        root / "broker.sock",
                        self.credential,
                        request_id=f"warning-tab-{index}",
                        operation="tab.new",
                        arguments={},
                    ) as new_tab:
                        self.assertEqual("accepted", receive_message(new_tab)["type"])
                        self.assertEqual(
                            "succeeded", receive_message(new_tab)["status"]
                        )
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page("tab-1"), running.loop
                ).result(2)
                with open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="warning-debug-replay",
                    operation="page.get_title",
                    arguments={},
                ) as first:
                    self.assertEqual("accepted", receive_message(first)["type"])
                    initial = receive_message(first)

                with (
                    mock.patch.object(protocol_framing, "MAX_FRAME_BYTES", 700),
                    open_command_request(
                        root / "broker.sock",
                        self.credential,
                        request_id="warning-debug-replay",
                        operation="page.get_title",
                        arguments={},
                        debug=True,
                    ) as replay,
                ):
                    self.assertEqual("accepted", receive_message(replay)["type"])
                    debugged = receive_message(replay)

        self.assertEqual("failed", initial["status"])
        self.assertEqual("failed", debugged["status"])
        self.assertEqual("browser_crashed", debugged["error"]["code"])
        self.assertEqual(initial["warnings"], debugged["warnings"])
        self.assertTrue(debugged["debug"]["truncated"])
        self.assertIn("debug", debugged)

    def test_debug_replay_requeues_warnings_when_output_error_cannot_fit(self) -> None:
        driver = _CrashingTitleDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)) as running:
                for index in range(7):
                    with open_command_request(
                        root / "broker.sock",
                        self.credential,
                        request_id=f"warning-replay-tab-{index}",
                        operation="tab.new",
                        arguments={},
                    ) as new_tab:
                        self.assertEqual("accepted", receive_message(new_tab)["type"])
                        self.assertEqual(
                            "succeeded", receive_message(new_tab)["status"]
                        )
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page("tab-1"), running.loop
                ).result(2)
                with open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="warning-replay-too-large",
                    operation="page.get_title",
                    arguments={},
                ) as first:
                    self.assertEqual("accepted", receive_message(first)["type"])
                    initial = receive_message(first)

                with (
                    mock.patch.object(protocol_framing, "MAX_FRAME_BYTES", 400),
                    open_command_request(
                        root / "broker.sock",
                        self.credential,
                        request_id="warning-replay-too-large",
                        operation="page.get_title",
                        arguments={},
                        debug=True,
                    ) as replay,
                ):
                    self.assertEqual("accepted", receive_message(replay)["type"])
                    debugged = receive_message(replay)

                with open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="warning-after-replay",
                    operation="page.get_url",
                    arguments={},
                ) as next_command:
                    self.assertEqual("accepted", receive_message(next_command)["type"])
                    following = receive_message(next_command)

        self.assertEqual("failed", initial["status"])
        self.assertEqual("output_too_large", debugged["error"]["code"])
        self.assertNotIn("warnings", debugged)
        requeued = following["warnings"][: len(initial["warnings"])]
        self.assertEqual(initial["warnings"], requeued)
        self.assertEqual(
            ["browser_restarted"],
            [w["code"] for w in following["warnings"][len(initial["warnings"]) :]],
        )
        self.assertEqual("succeeded", following["status"])

    def test_fresh_debug_observation_publishes_refs_only_after_fallback_fits(
        self,
    ) -> None:
        driver = FakeDriver()
        retained_target = object()
        driver.page_snapshot = DriverPageSnapshot(
            url="about:blank",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Save", target=retained_target, interactive=True
                    ),
                )
            ),
        )
        driver.element_text[retained_target] = DriverRenderedText(
            (DriverTextChunk("Save"),)
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                with (
                    mock.patch.object(protocol_framing, "MAX_FRAME_BYTES", 400),
                    open_command_request(
                        root / "broker.sock",
                        self.credential,
                        request_id="fresh-debug-ref-fallback",
                        operation="page.snapshot",
                        arguments={},
                        debug=True,
                    ) as snapshot_request,
                ):
                    self.assertEqual(
                        "accepted", receive_message(snapshot_request)["type"]
                    )
                    snapshot = receive_message(snapshot_request)
                with open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="fresh-debug-ref-validity",
                    operation="page.get_text",
                    arguments={"ref": "@e1"},
                ) as text_request:
                    self.assertEqual("accepted", receive_message(text_request)["type"])
                    text = receive_message(text_request)

        self.assertEqual("succeeded", snapshot["status"])
        self.assertTrue(snapshot["debug"]["truncated"])
        self.assertEqual("Save", text["result"]["content"])

    def test_debug_presentation_does_not_change_request_replay(self) -> None:
        driver = FakeDriver()
        driver.title = "Ready"
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                with open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="debug-replay",
                    operation="page.get_title",
                    arguments={},
                    debug=True,
                ) as first:
                    self.assertEqual("accepted", receive_message(first)["type"])
                    debugged = receive_message(first)
                with open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="debug-replay",
                    operation="page.get_title",
                    arguments={},
                ) as replay:
                    self.assertEqual("accepted", receive_message(replay)["type"])
                    ordinary = receive_message(replay)

        self.assertIn("debug", debugged)
        self.assertNotIn("debug", ordinary)
        self.assertEqual(debugged["result"], ordinary["result"])
        self.assertEqual(["tab-1"], driver.get_title_calls)

    def test_failed_request_debug_includes_sanitized_recovery_trace(self) -> None:
        driver = _CrashingTitleDriver()
        with (
            tempfile.TemporaryDirectory() as directory,
            RunningBroker(self.broker(Path(directory), driver)),
        ):
            root = Path(directory)
            with open_command_request(
                root / "broker.sock",
                self.credential,
                request_id="debugged-crash",
                operation="page.get_title",
                arguments={},
                debug=True,
            ) as connection:
                self.assertEqual("accepted", receive_message(connection)["type"])
                terminal = receive_message(connection)

        self.assertEqual("failed", terminal["status"])
        self.assertEqual(
            [
                {"type": "request", "phase": "accepted"},
                {"type": "request", "phase": "queued"},
                {"type": "request", "phase": "execution_started"},
                {
                    "type": "diagnostic",
                    "stage": "transport",
                    "cause": "engine_transport_failure",
                },
                {
                    "type": "request",
                    "phase": "terminal",
                    "outcome": "failed",
                    "error_code": "browser_crashed",
                },
                {"type": "recovery", "phase": "started"},
                {"type": "recovery", "phase": "succeeded"},
            ],
            terminal["debug"]["events"],
        )
        self.assertNotIn("engine socket disconnected", str(terminal))

    def test_failed_cli_debug_renders_sanitized_recovery_trace(self) -> None:
        driver = _CrashingTitleDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(
                    root,
                    ("get", "title", "--debug"),
                    credential_path=credential_path,
                )

        self.assertEqual(1, completed.returncode)
        self.assertEqual("", completed.stdout)
        self.assertEqual([None], driver.recover_calls)
        trace_lines = completed.stderr.splitlines()[-8:]
        self.assertRegex(trace_lines[0], r"^debug\t[0-9a-f-]{36}$")
        self.assertEqual(
            [
                "debug\trequest\taccepted",
                "debug\trequest\tqueued",
                "debug\trequest\texecution_started",
                "debug\tdiagnostic\ttransport\tengine_transport_failure",
                "debug\trequest\tterminal\tfailed\tbrowser_crashed",
                "debug\trecovery\tstarted",
                "debug\trecovery\tsucceeded",
            ],
            trace_lines[1:],
        )
        self.assertNotIn("engine socket disconnected", completed.stdout)
        self.assertNotIn("engine socket disconnected", completed.stderr)

    def test_disconnected_observation_finishes_and_duplicate_replays_its_result(
        self,
    ) -> None:
        driver = _BlockingTitleDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                interrupted = open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="retry-observation",
                    operation="page.get_title",
                    arguments={},
                )
                self.assertEqual("accepted", receive_message(interrupted)["type"])
                self.assertTrue(driver.title_gate.entered.wait(2))
                interrupted.shutdown(socket.SHUT_RDWR)
                interrupted.close()
                driver.title_gate.release()

                with open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="retry-observation",
                    operation="page.get_title",
                    arguments={},
                ) as retried:
                    self.assertEqual("accepted", receive_message(retried)["type"])
                    terminal = receive_message(retried)

        self.assertEqual("succeeded", terminal["status"])
        self.assertEqual({"title": "Finished title"}, terminal["result"])
        self.assertEqual(["tab-1"], driver.get_title_calls)

    def test_disconnected_action_before_visible_input_has_a_known_failure(
        self,
    ) -> None:
        driver = _BeforeBoundaryFailingClickDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                with open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="snapshot-before-action",
                    operation="page.snapshot",
                    arguments={},
                ) as snapshot:
                    self.assertEqual("accepted", receive_message(snapshot)["type"])
                    self.assertEqual("succeeded", receive_message(snapshot)["status"])

                interrupted = open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="pre-boundary-click",
                    operation="page.click",
                    arguments={"ref": "@e1"},
                )
                self.assertEqual("accepted", receive_message(interrupted)["type"])
                self.assertTrue(driver.actionability_gate.entered.wait(2))
                interrupted.shutdown(socket.SHUT_RDWR)
                interrupted.close()
                driver.actionability_gate.release()

                with open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="pre-boundary-click",
                    operation="page.click",
                    arguments={"ref": "@e1"},
                ) as retried:
                    self.assertEqual("accepted", receive_message(retried)["type"])
                    terminal = receive_message(retried)

        self.assertEqual("failed", terminal["status"])
        error = terminal["error"]
        if not isinstance(error, dict):
            self.fail("terminal error is not an object")
        self.assertEqual("browser_crashed", error["code"])
        self.assertEqual(1, driver.click_calls)
        self.assertEqual([], driver.action_calls)

    def test_disconnected_action_after_visible_input_is_not_replayed(self) -> None:
        driver = _BoundaryFailingClickDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                with open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="snapshot",
                    operation="page.snapshot",
                    arguments={},
                ) as snapshot:
                    self.assertEqual("accepted", receive_message(snapshot)["type"])
                    self.assertEqual("succeeded", receive_message(snapshot)["status"])

                interrupted = open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="uncertain-click",
                    operation="page.click",
                    arguments={"ref": "@e1"},
                )
                self.assertEqual("accepted", receive_message(interrupted)["type"])
                self.assertTrue(driver.visible_input_gate.entered.wait(2))
                interrupted.shutdown(socket.SHUT_RDWR)
                interrupted.close()
                driver.visible_input_gate.release()

                with open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="uncertain-click",
                    operation="page.click",
                    arguments={"ref": "@e1"},
                ) as retried:
                    self.assertEqual("accepted", receive_message(retried)["type"])
                    terminal = receive_message(retried)

        self.assertEqual("failed", terminal["status"])
        error = terminal["error"]
        if not isinstance(error, dict):
            self.fail("terminal error is not an object")
        self.assertEqual("unknown_outcome", error["code"])
        self.assertEqual(1, len(driver.action_calls))


if __name__ == "__main__":
    unittest.main()
