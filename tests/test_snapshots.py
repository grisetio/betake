from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import live_web.protocol.framing as protocol_framing
from live_web.authority import AdministratorCredential, WorkspaceCredential
from live_web.broker import Broker
from live_web.driver import (
    DriverAccessibilityNode,
    DriverChildFrameSnapshot,
    DriverElementMatch,
    DriverPageSnapshot,
    DriverSnapshotDocument,
)
from live_web.observation import ObservationAdapterFailure, ObservationEngine
from live_web.output_bounds import HARD_OUTPUT_BYTES
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    FakeDriver,
    RunningBroker,
    open_command_request,
    receive_message,
    run_cli,
    seed_credential_file,
)


class SnapshotContractTests(unittest.TestCase):
    credential = "88" * 32

    def broker(
        self,
        root: Path,
        driver: FakeDriver,
        observations: ObservationEngine | None = None,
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
            observations=observations,
            administrator_credentials=(
                AdministratorCredential.create(
                    principal="test-administrator",
                    credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
                ),
            ),
        )

    def test_full_and_interactive_observations_have_stable_model_facing_output(
        self,
    ) -> None:
        target = object
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            url="https://example.test/path?query=one",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "document",
                        "Example",
                        children=(
                            DriverAccessibilityNode(
                                "heading",
                                "Welcome",
                                states=("level=1",),
                                target=target(),
                                children=(DriverAccessibilityNode("text", "Hello"),),
                            ),
                            DriverAccessibilityNode(
                                "button",
                                "Search",
                                states=("disabled",),
                                target=target(),
                                interactive=True,
                            ),
                            DriverAccessibilityNode(
                                "navigation",
                                "Primary",
                                target=target(),
                                children=(
                                    DriverAccessibilityNode(
                                        "link",
                                        "Docs",
                                        target=target(),
                                        interactive=True,
                                    ),
                                ),
                            ),
                            DriverChildFrameSnapshot(
                                DriverSnapshotDocument(
                                    (
                                        DriverAccessibilityNode(
                                            "link",
                                            "Child link",
                                            target=target(),
                                            interactive=True,
                                        ),
                                    )
                                )
                            ),
                            DriverChildFrameSnapshot(None),
                        ),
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
                full = run_cli(root, ("snapshot",), credential_path=credential_path)
                interactive = run_cli(
                    root,
                    ("snapshot", "-i", "--json"),
                    credential_path=credential_path,
                )

        self.assertEqual(0, full.returncode)
        self.assertEqual("", full.stderr)
        self.assertEqual(
            '[tab=tab-1 url="https://example.test/path?query=one"]\n'
            '- document "Example"\n'
            '  - heading "Welcome" [ref=e1] [level=1]\n'
            '    - text "Hello"\n'
            '  - button "Search" [ref=e2] [disabled]\n'
            '  - navigation "Primary" [ref=e3]\n'
            '    - link "Docs" [ref=e4]\n'
            "  [frame 1]\n"
            '    - link "Child link" [ref=e5]\n'
            "  [/frame 1]\n"
            "  [frame 2 unavailable]",
            full.stdout,
        )
        self.assertEqual(0, interactive.returncode)
        self.assertEqual("", interactive.stderr)
        self.assertEqual(
            {
                "content": '[tab=tab-1 url="https://example.test/path?query=one"]\n'
                '- heading "Welcome" [ref=e6] [level=1]\n'
                '- button "Search" [ref=e7] [disabled]\n'
                '- navigation "Primary" [ref=e8]\n'
                '  - link "Docs" [ref=e9]\n'
                "[frame 1]\n"
                '  - link "Child link" [ref=e10]\n'
                "[/frame 1]\n"
                "[frame 2 unavailable]"
            },
            json.loads(interactive.stdout)["result"],
        )
        self.assertEqual([("tab-1", None), ("tab-1", None)], driver.capture_calls)
        self.assertEqual([], driver.activated_tabs)

    def test_success_replaces_only_the_target_tab_and_failure_preserves_refs(
        self,
    ) -> None:
        def observed(target: object) -> DriverPageSnapshot:
            return DriverPageSnapshot(
                url="https://example.test/",
                document=DriverSnapshotDocument(
                    (
                        DriverAccessibilityNode(
                            "button",
                            "Continue",
                            target=target,
                            interactive=True,
                        ),
                    )
                ),
            )

        first_target = object()
        second_target = object()
        replacement_target = object()
        driver = FakeDriver()
        state = ObservationEngine(driver)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            broker = self.broker(root, driver, observations=state)
            with RunningBroker(broker):
                driver.page_snapshot = observed(first_target)
                first = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )
                run_cli(root, ("tab", "new"), credential_path=credential_path)
                driver.page_snapshot = observed(second_target)
                second = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )
                driver.page_snapshot = observed(replacement_target)
                replacement = run_cli(
                    root,
                    ("snapshot", "--tab", "tab-1", "--json"),
                    credential_path=credential_path,
                )
                driver.capture_failure = ObservationAdapterFailure.TRANSPORT
                failed = run_cli(
                    root,
                    ("snapshot", "--tab", "tab-1", "--json"),
                    credential_path=credential_path,
                )

        self.assertIn("[ref=e1]", json.loads(first.stdout)["result"]["content"])
        self.assertIn("[ref=e2]", json.loads(second.stdout)["result"]["content"])
        self.assertIn("[ref=e3]", json.loads(replacement.stdout)["result"]["content"])
        self.assertEqual(1, failed.returncode)
        self.assertEqual("browser_crashed", json.loads(failed.stdout)["error"]["code"])
        self.assertEqual({}, state.active_refs("workspace-1", "tab-1"))
        self.assertEqual({}, state.active_refs("workspace-1", "tab-2"))
        self.assertEqual([None], driver.recover_calls)

    def test_ref_eligible_nodes_without_targets_are_rendered_without_refs(
        self,
    ) -> None:
        driver = FakeDriver()

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver)):
                driver.page_snapshot = DriverPageSnapshot(
                    "https://example.test/",
                    DriverSnapshotDocument(
                        (
                            DriverAccessibilityNode(
                                "button",
                                "Broken",
                                interactive=True,
                            ),
                        )
                    ),
                )
                interactive = run_cli(
                    root,
                    ("snapshot", "-i", "--json", "--debug"),
                    credential_path=credential_path,
                )
                driver.page_snapshot = DriverPageSnapshot(
                    "https://example.test/",
                    DriverSnapshotDocument(
                        (DriverAccessibilityNode("heading", "Welcome"),)
                    ),
                )
                named = run_cli(
                    root,
                    ("snapshot", "--json", "--debug"),
                    credential_path=credential_path,
                )
                outside = run_cli(
                    root,
                    ("snapshot", "-i", "--json"),
                    credential_path=credential_path,
                )

        self.assertEqual(0, interactive.returncode)
        interactive_document = json.loads(interactive.stdout)
        self.assertIn("[no-ref]", interactive_document["result"]["content"])
        self.assertNotIn("diagnostic", repr(interactive_document["debug"]))
        self.assertEqual(0, named.returncode)
        named_document = json.loads(named.stdout)
        self.assertNotIn("[ref=", named_document["result"]["content"])
        self.assertEqual(0, outside.returncode)
        self.assertNotIn("[ref=", json.loads(outside.stdout)["result"]["content"])

    def test_malformed_observation_preserves_refs_without_recovery(self) -> None:
        target = object()
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            "https://example.test/",
            DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Keep", target=target, interactive=True
                    ),
                )
            ),
        )
        observations = ObservationEngine(driver)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver, observations=observations)):
                observed = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )
                driver.capture_failure = ObservationAdapterFailure.MALFORMED_CAPTURE
                failed = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )
                preserved = run_cli(
                    root, ("read", "@e1", "--json"), credential_path=credential_path
                )
                active_refs = dict(observations.active_refs("workspace-1", "tab-1"))

        self.assertEqual(0, observed.returncode)
        self.assertEqual(
            "observation_failed", json.loads(failed.stdout)["error"]["code"]
        )
        self.assertEqual(0, preserved.returncode)
        self.assertEqual([], driver.recover_calls)
        self.assertEqual({"@e1": target}, active_refs)

    def test_transport_observation_recovers_and_invalidates_refs(self) -> None:
        target = object()
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            "https://example.test/",
            DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Keep", target=target, interactive=True
                    ),
                )
            ),
        )
        observations = ObservationEngine(driver)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver, observations=observations)):
                observed = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )
                driver.capture_failure = ObservationAdapterFailure.TRANSPORT
                failed = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )

        self.assertEqual(0, observed.returncode)
        self.assertEqual("browser_crashed", json.loads(failed.stdout)["error"]["code"])
        self.assertEqual([None], driver.recover_calls)
        self.assertEqual({}, observations.active_refs("workspace-1", "tab-1"))

    def test_detached_scoped_snapshot_expires_only_the_affected_ref(self) -> None:
        first = object()
        second = object()
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            "https://example.test/",
            DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "First", target=first, interactive=True
                    ),
                    DriverAccessibilityNode(
                        "button", "Second", target=second, interactive=True
                    ),
                )
            ),
        )
        observations = ObservationEngine(driver)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver, observations=observations)):
                observed = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )
                driver.capture_failure = ObservationAdapterFailure.TARGET_DETACHED
                detached = run_cli(
                    root,
                    ("snapshot", "@e1", "--json"),
                    credential_path=credential_path,
                )
                remaining = run_cli(
                    root,
                    ("read", "@e2", "--json"),
                    credential_path=credential_path,
                )
                expired = run_cli(
                    root,
                    ("read", "@e1", "--json"),
                    credential_path=credential_path,
                )
                active_refs = dict(observations.active_refs("workspace-1", "tab-1"))

        self.assertEqual(0, observed.returncode)
        self.assertEqual("stale_ref", json.loads(detached.stdout)["error"]["code"])
        self.assertEqual(0, remaining.returncode)
        self.assertEqual("stale_ref", json.loads(expired.stdout)["error"]["code"])
        self.assertEqual([], driver.recover_calls)
        self.assertEqual({"@e2": second}, active_refs)

    def test_unknown_scoped_snapshot_ref_returns_not_found(self) -> None:
        driver = FakeDriver()

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(
                    root,
                    ("snapshot", "@e1", "--json"),
                    credential_path=credential_path,
                )

        self.assertEqual(1, completed.returncode)
        self.assertEqual(
            "not_found",
            json.loads(completed.stdout)["error"]["code"],
        )
        self.assertEqual([], driver.capture_calls)

    def test_ref_numbering_increases_for_the_broker_lifetime_only(self) -> None:
        def observed(target: object) -> DriverPageSnapshot:
            return DriverPageSnapshot(
                url="https://example.test/",
                document=DriverSnapshotDocument(
                    (
                        DriverAccessibilityNode(
                            "button",
                            "Continue",
                            target=target,
                            interactive=True,
                        ),
                    )
                ),
            )

        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver)):
                driver.page_snapshot = observed(object())
                first = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )
                driver.page_snapshot = observed(object())
                second = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )
            with RunningBroker(self.broker(root, driver)):
                driver.page_snapshot = observed(object())
                restarted = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )

        self.assertIn("[ref=e1]", json.loads(first.stdout)["result"]["content"])
        self.assertIn("[ref=e2]", json.loads(second.stdout)["result"]["content"])
        self.assertIn("[ref=e1]", json.loads(restarted.stdout)["result"]["content"])

    def test_snapshot_replaces_invalid_unicode_code_units(self) -> None:
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            "https://example.test/\ud800",
            DriverSnapshotDocument((DriverAccessibilityNode("text", "\udfff"),)),
        )

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(
                    root,
                    ("snapshot", "--json"),
                    credential_path=credential_path,
                )

        self.assertEqual(0, completed.returncode)
        self.assertEqual(
            '[tab=tab-1 url="https://example.test/�"]\n- text "�"',
            json.loads(completed.stdout)["result"]["content"],
        )

    def test_deep_snapshot_trees_render_without_recursion_failure(self) -> None:
        node = DriverAccessibilityNode(
            "button", "Deep action", target=object(), interactive=True
        )
        for index in reversed(range(600)):
            node = DriverAccessibilityNode("group", f"Depth {index}", children=(node,))
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            "https://example.test/", DriverSnapshotDocument((node,))
        )

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(
                    root,
                    ("snapshot", "--full", "--json"),
                    credential_path=credential_path,
                )

        self.assertEqual(0, completed.returncode)
        content = json.loads(completed.stdout)["result"]["content"]
        self.assertEqual(602, len(content.splitlines()))
        self.assertIn('- button "Deep action" [ref=e1]', content)

    def test_snapshot_bounds_apply_before_the_new_ref_set_becomes_active(self) -> None:
        driver = FakeDriver()
        state = ObservationEngine(driver)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            broker = self.broker(root, driver, observations=state)
            with RunningBroker(broker):
                long_name = "x" * 20_000
                driver.page_snapshot = DriverPageSnapshot(
                    "https://example.test/",
                    DriverSnapshotDocument(
                        (DriverAccessibilityNode("text", long_name),)
                    ),
                )
                bounded = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )
                full = run_cli(
                    root,
                    ("snapshot", "--full", "--json"),
                    credential_path=credential_path,
                )
                driver.page_snapshot = DriverPageSnapshot(
                    "https://example.test/",
                    DriverSnapshotDocument(
                        (
                            DriverAccessibilityNode(
                                "button",
                                long_name,
                                target=object(),
                                interactive=True,
                            ),
                        )
                    ),
                )
                bounded_interactive = run_cli(
                    root,
                    ("snapshot", "-i", "--json"),
                    credential_path=credential_path,
                )

                active_target = object()
                driver.page_snapshot = DriverPageSnapshot(
                    "https://example.test/",
                    DriverSnapshotDocument(
                        (
                            DriverAccessibilityNode(
                                "button",
                                "Keep me",
                                target=active_target,
                                interactive=True,
                            ),
                        )
                    ),
                )
                active = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )

                driver.page_snapshot = DriverPageSnapshot(
                    "https://example.test/",
                    DriverSnapshotDocument(
                        (
                            DriverAccessibilityNode(
                                "button",
                                "x" * HARD_OUTPUT_BYTES,
                                target=object(),
                                interactive=True,
                            ),
                        )
                    ),
                )
                oversized = run_cli(
                    root,
                    ("snapshot", "--full"),
                    credential_path=credential_path,
                )
                active_refs = dict(state.active_refs("workspace-1", "tab-1"))

        bounded_result = json.loads(bounded.stdout)["result"]
        self.assertEqual(0, bounded.returncode)
        self.assertEqual(
            '[tab=tab-1 url="https://example.test/"]\n',
            bounded_result["content"],
        )
        self.assertTrue(bounded_result["truncated"])
        self.assertEqual(
            [
                "live-web snapshot --full",
                "live-web snapshot -i",
            ],
            bounded_result["recovery"],
        )
        self.assertEqual(0, full.returncode)
        self.assertIn(long_name, json.loads(full.stdout)["result"]["content"])
        self.assertEqual(
            ["live-web snapshot -i --full"],
            json.loads(bounded_interactive.stdout)["result"]["recovery"],
        )
        self.assertIn("[ref=e2]", json.loads(active.stdout)["result"]["content"])
        self.assertEqual(1, oversized.returncode)
        self.assertEqual("", oversized.stdout)
        self.assertTrue(oversized.stderr.startswith("output_too_large:"))
        self.assertIs(active_target, active_refs["@e2"])

    def test_debug_frame_failure_does_not_publish_observation_refs(self) -> None:
        driver = FakeDriver()
        observations = ObservationEngine(driver)

        def request(
            root: Path, request_id: str, *, debug: bool = False
        ) -> dict[str, object]:
            with open_command_request(
                root / "broker.sock",
                self.credential,
                request_id=request_id,
                operation="page.find_text",
                arguments={"text": "Save"},
                debug=debug,
            ) as connection:
                self.assertEqual(
                    {"type": "accepted", "request_id": request_id},
                    receive_message(connection),
                )
                return receive_message(connection)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver, observations=observations)):
                driver.text_matches = (DriverElementMatch("button", "Save", object()),)
                first = request(root, "seed-ref")
                driver.text_matches = tuple(
                    DriverElementMatch("button", "x" * 440, object()) for _ in range(10)
                )
                with mock.patch.object(protocol_framing, "MAX_FRAME_BYTES", 5_000):
                    failed = request(root, "debug-frame-too-large", debug=True)
                active_ref_count = len(observations.active_refs("workspace-1", "tab-1"))

        self.assertEqual("succeeded", first["status"])
        self.assertEqual("failed", failed["status"])
        self.assertEqual("output_too_large", failed["error"]["code"])
        self.assertEqual(1, active_ref_count)


if __name__ == "__main__":
    unittest.main()
