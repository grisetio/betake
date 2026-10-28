from __future__ import annotations

import json
import subprocess
import tempfile
import unittest
from collections.abc import Sequence
from pathlib import Path

from live_web.authority import AdministratorCredential
from live_web.broker import Broker
from live_web.driver import (
    DriverAccessibilityNode,
    DriverElementMatch,
    DriverPageSnapshot,
    DriverRenderedText,
    DriverSnapshotDocument,
    DriverTextChunk,
)
from live_web.observation import (
    ObservationAdapterError,
    ObservationAdapterFailure,
    ObservationEngine,
)
from live_web.protocol import ProtocolError
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    DEFAULT_WORKSPACE_ID,
    FakeDriver,
    RunningBroker,
    open_command_request,
    receive_message,
    run_cli,
    seed_credential_file,
)


class RefLifecycleContractTests(unittest.TestCase):
    first_session = "first"
    second_session = "second"
    admin_credential = "ref-lifecycle-admin-credential"

    def broker(
        self,
        root: Path,
        driver: FakeDriver,
        *,
        observations: ObservationEngine | None = None,
    ) -> Broker:
        return Broker(
            root / "broker.sock",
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
        )

    def test_read_ref_uses_the_exact_observed_element(self) -> None:
        target = object()

        class ScopedReadDriver(FakeDriver):
            observed_target: object | None = None

            async def read_rendered_text(
                self,
                tab_id: str,
                *,
                target: object | None = None,
                controls: Sequence[object] = (),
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
            with RunningBroker(self.broker(root, driver)):
                observed = run_cli(root, ("snapshot", "--json"))
                completed = run_cli(
                    root,
                    ("read", "@e1", "--json"),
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
            with RunningBroker(self.broker(root, driver)):
                run_cli(root, ("snapshot",))
                completed = run_cli(
                    root,
                    ("snapshot", "@e1", "--json"),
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
            with RunningBroker(self.broker(root, driver)):
                run_cli(root, ("snapshot",))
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
                run_cli(root, ("snapshot",))
                completed = run_cli(
                    root,
                    ("read", "@e1", "--json"),
                )

        self.assertEqual(1, completed.returncode)
        self.assertEqual("stale_ref", json.loads(completed.stdout)["error"]["code"])

    def test_a_superseded_ref_names_its_observation_and_the_new_ref(self) -> None:
        driver = FakeDriver()
        heading = object()
        driver.role_matches = (DriverElementMatch("heading", "Profile", heading),)
        driver.page_snapshot = DriverPageSnapshot(
            "https://example.test/",
            DriverSnapshotDocument(
                (
                    DriverAccessibilityNode("heading", "Profile", target=heading),
                    DriverAccessibilityNode(
                        "button", "Save", target=object(), interactive=True
                    ),
                )
            ),
        )

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                run_cli(root, ("snapshot",))
                run_cli(root, ("snapshot",))
                after_snapshot = run_cli(root, ("hover", "@e2", "--json"))
                run_cli(root, ("find", "role", "heading"))
                after_find = run_cli(root, ("click", "@e4", "--json"))
                followed = run_cli(root, ("click", "@e6", "--json"))

        self.assertEqual(
            {
                "code": "stale_ref",
                "detail": "ref is stale: a later snapshot replaced it; "
                "the same element is now @e4",
            },
            json.loads(after_snapshot.stdout)["error"],
        )
        self.assertEqual(
            {
                "code": "stale_ref",
                "detail": "ref is stale: a later find replaced it; "
                "the same element is now @e6",
            },
            json.loads(after_find.stdout)["error"],
        )
        self.assertEqual(0, followed.returncode, followed.stdout)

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
            stale_codes: list[str] = []
            with RunningBroker(self.broker(root, driver)):
                commands = (
                    ("open", "https://example.test/next"),
                    ("back",),
                    ("forward",),
                    ("reload",),
                )
                for number, command in enumerate(commands, start=1):
                    run_cli(root, ("snapshot",))
                    navigated = run_cli(root, command)
                    self.assertEqual(0, navigated.returncode)
                    stale = run_cli(
                        root,
                        ("read", f"@e{number}", "--json"),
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
            with RunningBroker(self.broker(root, driver)):
                observed = run_cli(root, ("snapshot", "--json"))
                driver.emit_document_changed("tab-1")
                stale = run_cli(root, ("read", "@e1", "--json"))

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
                self,
                tab_id: str,
                *,
                target: object | None = None,
                controls: Sequence[object] = (),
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
            with RunningBroker(self.broker(root, driver)):
                run_cli(root, ("snapshot",))
                detached = run_cli(root, ("read", "@e1", "--json"))
                driver.detached = False
                expired = run_cli(root, ("read", "@e1", "--json"))
                connected = run_cli(root, ("read", "@e2", "--json"))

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
            with RunningBroker(self.broker(root, driver)):
                run_cli(root, ("snapshot",))
                detached = run_cli(
                    root,
                    ("snapshot", "@e1", "--json"),
                )
                driver.detached = False
                expired = run_cli(
                    root,
                    ("snapshot", "@e1", "--json"),
                )
                connected = run_cli(
                    root,
                    ("snapshot", "@e2", "--json"),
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
            with RunningBroker(self.broker(root, driver)):
                run_cli(root, ("snapshot",))
                driver.next_tab = 1
                closed = run_cli(
                    root,
                    ("tab", "close", "tab-1"),
                )
                reused = run_cli(root, ("read", "@e1", "--json"))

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
            with RunningBroker(self.broker(root, driver)):
                run_cli(root, ("snapshot",))
                released = self.run_admin_cli(root, "tab", "release", "tab-1")
                claimed = self.run_admin_cli(
                    root, "tab", "claim", "tab-1", DEFAULT_WORKSPACE_ID
                )
                stale = run_cli(root, ("read", "@e1", "--json"))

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
            with RunningBroker(self.broker(root, driver)):
                run_cli(root, ("snapshot",))
                driver.next_tab = 1
                closed = self.run_admin_cli(root, "tab", "close", "tab-1")
                stale = run_cli(root, ("read", "@e1", "--json"))

        self.assertEqual(0, closed.returncode)
        self.assertEqual("stale_ref", json.loads(stale.stdout)["error"]["code"])

    def test_ref_numbers_are_session_monotonic_and_lookup_is_private(self) -> None:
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
            with RunningBroker(self.broker(root, driver)):
                first = run_cli(root, ("snapshot",), session=self.first_session)
                run_cli(root, ("tab", "new"), session=self.first_session)
                second_tab = run_cli(root, ("snapshot",), session=self.first_session)
                other_session = run_cli(
                    root, ("snapshot",), session=self.second_session
                )
                attempts = (
                    run_cli(
                        root,
                        ("read", "@e1", "--tab", "tab-2", "--json"),
                        session=self.first_session,
                    ),
                    run_cli(
                        root, ("read", "@e2", "--json"), session=self.second_session
                    ),
                    run_cli(
                        root,
                        ("read", "@e2", "--tab", "tab-1", "--json"),
                        session=self.second_session,
                    ),
                    run_cli(
                        root,
                        ("read", "@e999", "--json"),
                        session=self.second_session,
                    ),
                )

        self.assertIn("[ref=e1]", first.stdout)
        self.assertIn("[ref=e2]", second_tab.stdout)
        self.assertIn("[ref=e1]", other_session.stdout)
        for attempt in attempts:
            response = json.loads(attempt.stdout)
            self.assertEqual("not_found", response["error"]["code"])
            detail = response["error"]["detail"]
            self.assertNotIn(DEFAULT_WORKSPACE_ID, detail)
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
            with RunningBroker(self.broker(root, driver)):
                driver.page_snapshot = observed("First tab")
                run_cli(root, ("snapshot",))
                run_cli(root, ("tab", "new"))
                driver.page_snapshot = observed("Second tab")
                run_cli(root, ("snapshot",))
                driver.page_snapshot = observed("Scoped replacement")
                replacement = run_cli(
                    root,
                    ("snapshot", "@e1", "--tab", "tab-1", "--json"),
                )
                driver.fail_scoped = True
                failed = run_cli(
                    root,
                    ("snapshot", "@e3", "--tab", "tab-1", "--json"),
                )
                replaced = run_cli(
                    root,
                    ("read", "@e1", "--tab", "tab-1", "--json"),
                )
                preserved = run_cli(
                    root,
                    ("read", "@e3", "--tab", "tab-1", "--json"),
                )
                other_tab = run_cli(
                    root,
                    ("read", "@e2", "--tab", "tab-2", "--json"),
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
            with RunningBroker(self.broker(root, driver)):
                driver.page_snapshot = observed("Active")
                run_cli(root, ("snapshot",))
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
                failed = run_cli(root, ("snapshot", "--json"))
                invalidated = run_cli(root, ("read", "@e1", "--json"))
                driver.page_snapshot = observed("After failure")
                after_failure = run_cli(root, ("snapshot", "--json"))

        self.assertEqual(0, failed.returncode)
        self.assertIn("[ref=e2]", json.loads(failed.stdout)["result"]["content"])
        self.assertEqual("stale_ref", json.loads(invalidated.stdout)["error"]["code"])
        self.assertIn("[ref=e3]", json.loads(after_failure.stdout)["result"]["content"])
        self.assertEqual([], driver.recover_calls)


if __name__ == "__main__":
    unittest.main()
