from __future__ import annotations

import json
import subprocess
import tempfile
import unittest
from pathlib import Path

from live_web.authority import AdministratorCredential, WorkspaceCredential
from live_web.broker import Broker
from live_web.driver import (
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverRenderedText,
    DriverSnapshotDocument,
    DriverTextChunk,
)
from live_web.observation import (
    ObservationAdapterError,
    ObservationAdapterFailure,
    ObservationEngine,
    ObservationEngineError,
)
from live_web.protocol import ProtocolError
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    FakeDriver,
    RunningBroker,
    open_command_request,
    receive_message,
    run_cli,
    seed_credential_file,
)


class RefLifecycleContractTests(unittest.TestCase):
    credential = "24" * 32
    admin_credential = "ref-lifecycle-admin-credential"

    def broker(
        self,
        root: Path,
        driver: FakeDriver,
        *,
        credentials: tuple[WorkspaceCredential, ...] | None = None,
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
            )
            if credentials is None
            else credentials,
            driver=driver,
            observations=observations,
            administrator_credentials=(
                AdministratorCredential.create(
                    principal="local-administrator",
                    credential=self.admin_credential,
                ),
                AdministratorCredential.create(
                    principal="test-administrator",
                    credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
                ),
            ),
        )

    def run_admin_cli(
        self, root: Path, *arguments: str
    ) -> subprocess.CompletedProcess[str]:
        credential_path = seed_credential_file(
            root / "admin.credential", self.admin_credential
        )
        return run_cli(
            root,
            ("admin", *arguments),
            credential_path=credential_path,
            administrator_tty=True,
        )

    def test_read_ref_uses_the_exact_observed_element(self) -> None:
        target = object()

        class ScopedReadDriver(FakeDriver):
            observed_target: object | None = None

            async def read_rendered_text(
                self, tab_id: str, *, target: object | None = None
            ) -> DriverRenderedText:
                self.observed_target = target
                content = "scoped element" if target is not None else "whole page"
                return DriverRenderedText((DriverTextChunk(content),))

        driver = ScopedReadDriver()
        driver.page_snapshot = DriverPageSnapshot(
            "https://example.test/",
            DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Exact", target=target, interactive=True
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
                completed = run_cli(
                    root,
                    ("read", "@e1", "--json"),
                    credential_path=credential_path,
                )

        self.assertEqual(0, observed.returncode)
        self.assertEqual(0, completed.returncode)
        self.assertEqual(
            {"content": "scoped element"},
            json.loads(completed.stdout)["result"],
        )
        self.assertIs(target, driver.observed_target)

    def test_snapshot_ref_scopes_to_the_exact_observed_element(self) -> None:
        scope_target = object()
        descendant = object()

        class ScopedCaptureDriver(FakeDriver):
            async def capture(
                self, tab_id: str, *, target: object | None = None
            ) -> DriverPageSnapshot:
                self.capture_calls.append((tab_id, target))
                observed_target = descendant if target is not None else scope_target
                name = "Descendant" if target is not None else "Scope"
                return DriverPageSnapshot(
                    "https://example.test/",
                    DriverSnapshotDocument(
                        (
                            DriverAccessibilityNode(
                                "button",
                                name,
                                target=observed_target,
                                interactive=True,
                            ),
                        )
                    ),
                )

        driver = ScopedCaptureDriver()

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver)):
                run_cli(root, ("snapshot",), credential_path=credential_path)
                completed = run_cli(
                    root,
                    ("snapshot", "@e1", "--json"),
                    credential_path=credential_path,
                )

        self.assertEqual(0, completed.returncode)
        self.assertIn(
            '- button "Descendant" [ref=e2]',
            json.loads(completed.stdout)["result"]["content"],
        )
        self.assertIs(scope_target, driver.capture_calls[-1][1])

    def test_replaced_ref_returns_stale_ref(self) -> None:
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            "https://example.test/",
            DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "First", target=object(), interactive=True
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
                run_cli(root, ("snapshot",), credential_path=credential_path)
                driver.page_snapshot = DriverPageSnapshot(
                    "https://example.test/",
                    DriverSnapshotDocument(
                        (
                            DriverAccessibilityNode(
                                "button", "Second", target=object(), interactive=True
                            ),
                        )
                    ),
                )
                run_cli(root, ("snapshot",), credential_path=credential_path)
                completed = run_cli(
                    root,
                    ("read", "@e1", "--json"),
                    credential_path=credential_path,
                )

        self.assertEqual(1, completed.returncode)
        self.assertEqual("stale_ref", json.loads(completed.stdout)["error"]["code"])

    def test_navigation_history_and_reload_invalidate_tab_refs(self) -> None:
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            "https://example.test/",
            DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Action", target=object(), interactive=True
                    ),
                )
            ),
        )

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            stale_codes: list[str] = []
            with RunningBroker(self.broker(root, driver)):
                commands = (
                    ("open", "https://example.test/next"),
                    ("back",),
                    ("forward",),
                    ("reload",),
                )
                for number, command in enumerate(commands, start=1):
                    run_cli(root, ("snapshot",), credential_path=credential_path)
                    navigated = run_cli(root, command, credential_path=credential_path)
                    self.assertEqual(0, navigated.returncode)
                    stale = run_cli(
                        root,
                        ("read", f"@e{number}", "--json"),
                        credential_path=credential_path,
                    )
                    stale_codes.append(json.loads(stale.stdout)["error"]["code"])

        self.assertEqual(["stale_ref"] * 4, stale_codes)

    def test_browser_document_change_invalidates_active_refs(self) -> None:
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            "https://example.test/",
            DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Action", target=object(), interactive=True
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
                driver.emit_document_changed("tab-1")
                stale = run_cli(
                    root, ("read", "@e1", "--json"), credential_path=credential_path
                )

        self.assertEqual(0, observed.returncode)
        self.assertEqual("stale_ref", json.loads(stale.stdout)["error"]["code"])

    def test_browser_document_change_rejects_an_in_flight_observation(self) -> None:
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            "https://example.test/",
            DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Action", target=object(), interactive=True
                    ),
                )
            ),
        )
        capture_gate = driver.block_capture()

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                request = open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="document-change-during-snapshot",
                    operation="page.snapshot",
                    arguments={},
                )
                with request:
                    self.assertEqual("accepted", receive_message(request)["type"])
                    self.assertTrue(capture_gate.entered.wait(2))
                    driver.emit_document_changed("tab-1")
                    capture_gate.release()
                    terminal = receive_message(request)

        self.assertEqual("failed", terminal["status"])
        self.assertEqual(
            "browser_state_changed",
            terminal["error"]["code"],  # type: ignore[index]
        )

    def test_detached_element_expires_only_the_affected_ref(self) -> None:
        first_target = object()
        second_target = object()

        class DetachingDriver(FakeDriver):
            detached = True
            scoped_calls = 0

            async def read_rendered_text(
                self, tab_id: str, *, target: object | None = None
            ) -> DriverRenderedText:
                if target is first_target:
                    self.scoped_calls += 1
                    if self.detached:
                        raise ProtocolError("stale_ref", "element is detached")
                return DriverRenderedText((DriverTextChunk("connected"),))

        driver = DetachingDriver()
        driver.page_snapshot = DriverPageSnapshot(
            "https://example.test/",
            DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "First", target=first_target, interactive=True
                    ),
                    DriverAccessibilityNode(
                        "button", "Second", target=second_target, interactive=True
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
                run_cli(root, ("snapshot",), credential_path=credential_path)
                detached = run_cli(
                    root, ("read", "@e1", "--json"), credential_path=credential_path
                )
                driver.detached = False
                expired = run_cli(
                    root, ("read", "@e1", "--json"), credential_path=credential_path
                )
                connected = run_cli(
                    root, ("read", "@e2", "--json"), credential_path=credential_path
                )

        self.assertEqual("stale_ref", json.loads(detached.stdout)["error"]["code"])
        self.assertEqual("stale_ref", json.loads(expired.stdout)["error"]["code"])
        self.assertEqual(1, driver.scoped_calls)
        self.assertEqual(0, connected.returncode)

    def test_detached_scoped_snapshot_expires_only_the_affected_ref(self) -> None:
        first_target = object()
        second_target = object()

        class DetachingCaptureDriver(FakeDriver):
            detached = True
            detached_target_calls = 0

            async def capture(
                self, tab_id: str, *, target: object | None = None
            ) -> DriverPageSnapshot:
                if target is first_target:
                    self.detached_target_calls += 1
                    if self.detached:
                        raise ObservationAdapterError(
                            ObservationAdapterFailure.TARGET_DETACHED
                        )
                return await super().capture(tab_id, target=target)

        driver = DetachingCaptureDriver()
        driver.page_snapshot = DriverPageSnapshot(
            "https://example.test/",
            DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "First", target=first_target, interactive=True
                    ),
                    DriverAccessibilityNode(
                        "button", "Second", target=second_target, interactive=True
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
                run_cli(root, ("snapshot",), credential_path=credential_path)
                detached = run_cli(
                    root,
                    ("snapshot", "@e1", "--json"),
                    credential_path=credential_path,
                )
                driver.detached = False
                expired = run_cli(
                    root,
                    ("snapshot", "@e1", "--json"),
                    credential_path=credential_path,
                )
                connected = run_cli(
                    root,
                    ("snapshot", "@e2", "--json"),
                    credential_path=credential_path,
                )

        self.assertEqual("stale_ref", json.loads(detached.stdout)["error"]["code"])
        self.assertEqual("stale_ref", json.loads(expired.stdout)["error"]["code"])
        self.assertEqual(1, driver.detached_target_calls)
        self.assertEqual(0, connected.returncode)

    def test_tab_closure_invalidates_refs_even_if_a_tab_id_is_reused(self) -> None:
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            "https://example.test/",
            DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Action", target=object(), interactive=True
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
                run_cli(root, ("snapshot",), credential_path=credential_path)
                driver.next_tab = 1
                closed = run_cli(
                    root,
                    ("tab", "close", "tab-1"),
                    credential_path=credential_path,
                )
                reused = run_cli(
                    root, ("read", "@e1", "--json"), credential_path=credential_path
                )

        self.assertEqual(0, closed.returncode)
        self.assertEqual("stale_ref", json.loads(reused.stdout)["error"]["code"])

    def test_administrator_release_invalidates_refs_before_reclaim(self) -> None:
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            "https://example.test/",
            DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Action", target=object(), interactive=True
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
                run_cli(root, ("snapshot",), credential_path=credential_path)
                released = self.run_admin_cli(root, "tab", "release", "tab-1")
                claimed = self.run_admin_cli(
                    root, "tab", "claim", "tab-1", "workspace-1"
                )
                stale = run_cli(
                    root, ("read", "@e1", "--json"), credential_path=credential_path
                )

        self.assertEqual(0, released.returncode)
        self.assertEqual(0, claimed.returncode)
        self.assertEqual("stale_ref", json.loads(stale.stdout)["error"]["code"])

    def test_administrator_tab_close_invalidates_refs_if_tab_id_is_reused(
        self,
    ) -> None:
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            "https://example.test/",
            DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Action", target=object(), interactive=True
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
                run_cli(root, ("snapshot",), credential_path=credential_path)
                driver.next_tab = 1
                closed = self.run_admin_cli(root, "tab", "close", "tab-1")
                stale = run_cli(
                    root, ("read", "@e1", "--json"), credential_path=credential_path
                )

        self.assertEqual(0, closed.returncode)
        self.assertEqual("stale_ref", json.loads(stale.stdout)["error"]["code"])

    def test_administrator_workspace_close_invalidates_all_workspace_refs(
        self,
    ) -> None:
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            "https://example.test/",
            DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Action", target=object(), interactive=True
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
                run_cli(root, ("snapshot",), credential_path=credential_path)
                run_cli(root, ("tab", "new"), credential_path=credential_path)
                run_cli(root, ("snapshot",), credential_path=credential_path)
                closed = self.run_admin_cli(
                    root,
                    "workspace",
                    "close",
                    "workspace-1",
                    "--tabs",
                    "release",
                )

        self.assertEqual(0, closed.returncode)
        for tab_id, public_ref in (("tab-1", "@e1"), ("tab-2", "@e2")):
            with self.assertRaises(ObservationEngineError) as raised:
                observations.resolve("workspace-1", tab_id, public_ref)
            self.assertEqual("stale_ref", raised.exception.code)

    def test_ref_numbers_are_workspace_monotonic_and_lookup_is_private(self) -> None:
        other_credential = "25" * 32
        credentials = (
            WorkspaceCredential.create(
                principal="first",
                workspace_id="workspace-1",
                credential=self.credential,
            ),
            WorkspaceCredential.create(
                principal="second",
                workspace_id="workspace-2",
                credential=other_credential,
            ),
        )
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            "https://example.test/",
            DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Action", target=object(), interactive=True
                    ),
                )
            ),
        )

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            first_path = seed_credential_file(
                root / "first.credential", self.credential
            )
            second_path = seed_credential_file(
                root / "second.credential", other_credential
            )
            with RunningBroker(self.broker(root, driver, credentials=credentials)):
                first = run_cli(root, ("snapshot",), credential_path=first_path)
                run_cli(root, ("tab", "new"), credential_path=first_path)
                second_tab = run_cli(root, ("snapshot",), credential_path=first_path)
                other_workspace = run_cli(
                    root, ("snapshot",), credential_path=second_path
                )
                attempts = (
                    run_cli(
                        root,
                        ("read", "@e1", "--tab", "tab-2", "--json"),
                        credential_path=first_path,
                    ),
                    run_cli(
                        root, ("read", "@e2", "--json"), credential_path=second_path
                    ),
                    run_cli(
                        root,
                        ("read", "@e2", "--tab", "tab-1", "--json"),
                        credential_path=second_path,
                    ),
                    run_cli(
                        root,
                        ("read", "@e999", "--json"),
                        credential_path=second_path,
                    ),
                )

        self.assertIn("[ref=e1]", first.stdout)
        self.assertIn("[ref=e2]", second_tab.stdout)
        self.assertIn("[ref=e1]", other_workspace.stdout)
        for attempt in attempts:
            response = json.loads(attempt.stdout)
            self.assertEqual("not_found", response["error"]["code"])
            detail = response["error"]["detail"]
            self.assertNotIn("workspace-1", detail)
            self.assertNotIn("tab-1", detail)
            self.assertNotIn("@e2", detail)

    def test_scoped_snapshot_replaces_only_its_tab_and_failure_preserves_refs(
        self,
    ) -> None:
        class FailingScopedCaptureDriver(FakeDriver):
            fail_scoped = False

            async def capture(
                self, tab_id: str, *, target: object | None = None
            ) -> DriverPageSnapshot:
                if target is not None and self.fail_scoped:
                    raise ObservationAdapterError(
                        ObservationAdapterFailure.TARGET_DETACHED
                    )
                return await super().capture(tab_id, target=target)

        def observed(name: str) -> DriverPageSnapshot:
            return DriverPageSnapshot(
                "https://example.test/",
                DriverSnapshotDocument(
                    (
                        DriverAccessibilityNode(
                            "button", name, target=object(), interactive=True
                        ),
                    )
                ),
            )

        driver = FailingScopedCaptureDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver)):
                driver.page_snapshot = observed("First tab")
                run_cli(root, ("snapshot",), credential_path=credential_path)
                run_cli(root, ("tab", "new"), credential_path=credential_path)
                driver.page_snapshot = observed("Second tab")
                run_cli(root, ("snapshot",), credential_path=credential_path)
                driver.page_snapshot = observed("Scoped replacement")
                replacement = run_cli(
                    root,
                    ("snapshot", "@e1", "--tab", "tab-1", "--json"),
                    credential_path=credential_path,
                )
                driver.fail_scoped = True
                failed = run_cli(
                    root,
                    ("snapshot", "@e3", "--tab", "tab-1", "--json"),
                    credential_path=credential_path,
                )
                replaced = run_cli(
                    root,
                    ("read", "@e1", "--tab", "tab-1", "--json"),
                    credential_path=credential_path,
                )
                preserved = run_cli(
                    root,
                    ("read", "@e3", "--tab", "tab-1", "--json"),
                    credential_path=credential_path,
                )
                other_tab = run_cli(
                    root,
                    ("read", "@e2", "--tab", "tab-2", "--json"),
                    credential_path=credential_path,
                )

        self.assertEqual(0, replacement.returncode)
        self.assertIn("[ref=e3]", json.loads(replacement.stdout)["result"]["content"])
        self.assertEqual("stale_ref", json.loads(failed.stdout)["error"]["code"])
        self.assertEqual("stale_ref", json.loads(replaced.stdout)["error"]["code"])
        self.assertEqual("stale_ref", json.loads(preserved.stdout)["error"]["code"])
        self.assertEqual(0, other_tab.returncode)

    def test_targetless_snapshot_nodes_burn_no_public_ref_numbers(self) -> None:
        driver = FakeDriver()

        def observed(name: str) -> DriverPageSnapshot:
            return DriverPageSnapshot(
                "https://example.test/",
                DriverSnapshotDocument(
                    (
                        DriverAccessibilityNode(
                            "button", name, target=object(), interactive=True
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
                driver.page_snapshot = observed("Active")
                run_cli(root, ("snapshot",), credential_path=credential_path)
                driver.page_snapshot = DriverPageSnapshot(
                    "https://example.test/",
                    DriverSnapshotDocument(
                        (
                            DriverAccessibilityNode(
                                "button", "Minted", target=object(), interactive=True
                            ),
                            DriverAccessibilityNode(
                                "button", "Broken", interactive=True
                            ),
                        )
                    ),
                )
                failed = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )
                invalidated = run_cli(
                    root, ("read", "@e1", "--json"), credential_path=credential_path
                )
                driver.page_snapshot = observed("After failure")
                after_failure = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )

        self.assertEqual(0, failed.returncode)
        self.assertIn("[ref=e2]", json.loads(failed.stdout)["result"]["content"])
        self.assertEqual("stale_ref", json.loads(invalidated.stdout)["error"]["code"])
        self.assertIn("[ref=e3]", json.loads(after_failure.stdout)["result"]["content"])
        self.assertEqual([], driver.recover_calls)


if __name__ == "__main__":
    unittest.main()
