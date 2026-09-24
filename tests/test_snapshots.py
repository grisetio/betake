from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

from live_web.authority import AdministratorCredential, WorkspaceCredential
from live_web.broker import Broker
from live_web.driver import (
    DriverAccessibilityNode,
    DriverChildFrameSnapshot,
    DriverPageSnapshot,
    DriverSnapshotDocument,
)
from live_web.output_bounds import HARD_OUTPUT_BYTES
from live_web.protocol import ProtocolError
from live_web.snapshot import SnapshotState
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    FakeDriver,
    RunningBroker,
    run_cli,
    seed_credential_file,
)


class SnapshotContractTests(unittest.TestCase):
    credential = "88" * 32

    def broker(
        self, root: Path, driver: FakeDriver, snapshots: SnapshotState | None = None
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
            administrator_credentials=(
                AdministratorCredential.create(
                    principal="test-administrator",
                    credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
                ),
            ),
        )

    def test_full_and_interactive_snapshots_have_stable_model_facing_output(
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
                '- button "Search" [ref=e6] [disabled]\n'
                '- link "Docs" [ref=e7]\n'
                "[frame 1]\n"
                '  - link "Child link" [ref=e8]\n'
                "[/frame 1]\n"
                "[frame 2 unavailable]"
            },
            json.loads(interactive.stdout)["result"],
        )
        self.assertEqual([("tab-1", False), ("tab-1", True)], driver.snapshot_calls)
        self.assertEqual([], driver.activated_tabs)

    def test_success_replaces_only_the_target_tab_and_failure_preserves_refs(
        self,
    ) -> None:
        class FailingSnapshotDriver(FakeDriver):
            failure: ProtocolError | None = None

            async def snapshot(
                self,
                tab_id: str,
                *,
                interactive_only: bool,
                target: object | None = None,
            ) -> DriverPageSnapshot:
                if self.failure is not None:
                    raise self.failure
                return await super().snapshot(
                    tab_id, interactive_only=interactive_only, target=target
                )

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
        driver = FailingSnapshotDriver()
        state = SnapshotState()

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            broker = self.broker(root, driver, snapshots=state)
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
                driver.failure = ProtocolError(
                    "wait_timeout", "snapshot observation timed out"
                )
                failed = run_cli(
                    root,
                    ("snapshot", "--tab", "tab-1", "--json"),
                    credential_path=credential_path,
                )

        self.assertIn("[ref=e1]", json.loads(first.stdout)["result"]["content"])
        self.assertIn("[ref=e2]", json.loads(second.stdout)["result"]["content"])
        self.assertIn("[ref=e3]", json.loads(replacement.stdout)["result"]["content"])
        self.assertEqual(1, failed.returncode)
        self.assertEqual("wait_timeout", json.loads(failed.stdout)["error"]["code"])
        self.assertEqual(
            {"@e3": replacement_target},
            state.active_refs("workspace-1", "tab-1"),
        )
        self.assertEqual(
            {"@e2": second_target},
            state.active_refs("workspace-1", "tab-2"),
        )

    def test_ref_eligible_nodes_without_targets_fail_with_browser_crashed(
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

        self.assertEqual(1, interactive.returncode)
        interactive_document = json.loads(interactive.stdout)
        self.assertEqual("browser_crashed", interactive_document["error"]["code"])
        self.assertIn(
            {
                "type": "diagnostic",
                "stage": "element_ref_resolution",
                "cause": "unresolved_target",
            },
            interactive_document["debug"]["events"],
        )
        self.assertNotIn("Broken", repr(interactive_document["debug"]))
        self.assertNotIn("https://example.test/", repr(interactive_document["debug"]))
        self.assertEqual(1, named.returncode)
        named_document = json.loads(named.stdout)
        self.assertEqual("browser_crashed", named_document["error"]["code"])
        self.assertIn(
            {
                "type": "diagnostic",
                "stage": "element_ref_resolution",
                "cause": "unresolved_target",
            },
            named_document["debug"]["events"],
        )
        self.assertEqual(0, outside.returncode)
        self.assertNotIn("[ref=", json.loads(outside.stdout)["result"]["content"])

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
        self.assertEqual([], driver.snapshot_calls)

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
        state = SnapshotState()

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            broker = self.broker(root, driver, snapshots=state)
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
        self.assertIs(
            active_target,
            state.active_refs("workspace-1", "tab-1")["@e2"],
        )


if __name__ == "__main__":
    unittest.main()
