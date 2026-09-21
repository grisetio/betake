from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

from live_web.authority import WorkspaceCredential
from live_web.broker import Broker
from live_web.driver import DriverElementMatch
from live_web.protocol import ProtocolError
from live_web.snapshot import SnapshotState
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
    run_cli,
    seed_credential_file,
)


class SemanticFindContractTests(unittest.TestCase):
    credential = "26" * 32

    def broker(
        self,
        root: Path,
        driver: FakeDriver,
        *,
        snapshots: SnapshotState | None = None,
        credentials: tuple[WorkspaceCredential, ...] | None = None,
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
            snapshots=snapshots,
        )

    def test_plain_lookup_renders_copyable_refs_in_document_order(self) -> None:
        driver = FakeDriver()
        driver.text_matches = (
            DriverElementMatch("button", "Save\tchanges", object()),
            DriverElementMatch("separator", None, object()),
        )

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(
                    root,
                    ("find", "text", "Save"),
                    credential_path=credential_path,
                )

        self.assertEqual(0, completed.returncode)
        self.assertEqual(
            '@e1\tbutton\t"Save\\tchanges"\n@e2\tseparator\n',
            completed.stdout,
        )

    def test_default_lookup_bounds_results_and_active_refs_to_100(self) -> None:
        driver = FakeDriver()
        driver.text_matches = tuple(
            DriverElementMatch("link", f"Match {number}", object())
            for number in range(1, 102)
        )
        snapshots = SnapshotState()

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver, snapshots=snapshots)):
                completed = run_cli(
                    root,
                    ("find", "text", "Match", "--json"),
                    credential_path=credential_path,
                )
                default_active = set(snapshots.active_refs("workspace-1", "tab-1"))
                full = run_cli(
                    root,
                    ("find", "text", "Match", "--full", "--json"),
                    credential_path=credential_path,
                )

        result = json.loads(completed.stdout)["result"]
        self.assertEqual(0, completed.returncode)
        self.assertEqual(100, len(result["matches"]))
        self.assertEqual("@e1", result["matches"][0]["ref"])
        self.assertEqual("@e100", result["matches"][-1]["ref"])
        self.assertEqual(100, result["returned_items"])
        self.assertEqual(101, result["total_items"])
        self.assertTrue(result["truncated"])
        self.assertEqual({f"@e{number}" for number in range(1, 101)}, default_active)
        full_result = json.loads(full.stdout)["result"]
        self.assertEqual(101, len(full_result["matches"]))
        self.assertNotIn("truncated", full_result)
        self.assertEqual(
            {f"@e{number}" for number in range(102, 203)},
            set(snapshots.active_refs("workspace-1", "tab-1")),
        )

    def test_targetless_match_fails_without_reusing_or_replacing_refs(self) -> None:
        driver = FakeDriver()
        driver.text_matches = (DriverElementMatch("button", "Active", object()),)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver)):
                run_cli(
                    root,
                    ("find", "text", "Active", "--json"),
                    credential_path=credential_path,
                )
                driver.text_matches = (
                    DriverElementMatch("button", "Minted", object()),
                    DriverElementMatch("button", "Broken", None),
                )
                failed = run_cli(
                    root,
                    ("find", "text", "Broken", "--json"),
                    credential_path=credential_path,
                )
                preserved = run_cli(
                    root,
                    ("read", "@e1", "--json"),
                    credential_path=credential_path,
                )
                driver.text_matches = (
                    DriverElementMatch("button", "After failure", object()),
                )
                after_failure = run_cli(
                    root,
                    ("find", "text", "After failure", "--json"),
                    credential_path=credential_path,
                )

        self.assertEqual("browser_crashed", json.loads(failed.stdout)["error"]["code"])
        self.assertEqual(0, preserved.returncode)
        self.assertEqual(
            "@e3",
            json.loads(after_failure.stdout)["result"]["matches"][0]["ref"],
        )

    def test_lookup_refs_are_workspace_monotonic_tab_scoped_and_private(self) -> None:
        other_credential = "27" * 32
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
        driver.text_matches = (DriverElementMatch("button", "Action", object()),)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            first_path = seed_credential_file(
                root / "first.credential", self.credential
            )
            second_path = seed_credential_file(
                root / "second.credential", other_credential
            )
            with RunningBroker(self.broker(root, driver, credentials=credentials)):
                first = run_cli(
                    root,
                    ("find", "text", "Action", "--json"),
                    credential_path=first_path,
                )
                run_cli(root, ("tab", "new"), credential_path=first_path)
                second_tab = run_cli(
                    root,
                    ("find", "text", "Action", "--json"),
                    credential_path=first_path,
                )
                other_workspace = run_cli(
                    root,
                    ("find", "text", "Action", "--json"),
                    credential_path=second_path,
                )
                attempts = (
                    run_cli(
                        root,
                        ("read", "@e1", "--tab", "tab-2", "--json"),
                        credential_path=first_path,
                    ),
                    run_cli(
                        root,
                        ("read", "@e2", "--json"),
                        credential_path=second_path,
                    ),
                    run_cli(
                        root,
                        ("read", "@e999", "--json"),
                        credential_path=second_path,
                    ),
                )

        self.assertEqual("@e1", json.loads(first.stdout)["result"]["matches"][0]["ref"])
        self.assertEqual(
            "@e2", json.loads(second_tab.stdout)["result"]["matches"][0]["ref"]
        )
        self.assertEqual(
            "@e1",
            json.loads(other_workspace.stdout)["result"]["matches"][0]["ref"],
        )
        for attempt in attempts:
            response = json.loads(attempt.stdout)
            self.assertEqual("not_found", response["error"]["code"])
            detail = response["error"]["detail"]
            self.assertNotIn("workspace-1", detail)
            self.assertNotIn("tab-1", detail)
            self.assertNotIn("@e2", detail)

    def test_failed_lookup_preserves_refs_and_empty_success_replaces_them(self) -> None:
        target = object()

        class FailingFindDriver(FakeDriver):
            fail = False

            async def find_by_text(
                self, tab_id: str, text: str
            ) -> tuple[DriverElementMatch, ...]:
                if self.fail:
                    raise ProtocolError("browser_crashed", "semantic lookup failed")
                return self.text_matches

        driver = FailingFindDriver()
        driver.text_matches = (DriverElementMatch("button", "Save", target),)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver)):
                observed = run_cli(
                    root,
                    ("find", "text", "Save", "--json"),
                    credential_path=credential_path,
                )
                driver.fail = True
                failed = run_cli(
                    root,
                    ("find", "text", "Save", "--json"),
                    credential_path=credential_path,
                )
                preserved = run_cli(
                    root,
                    ("read", "@e1", "--json"),
                    credential_path=credential_path,
                )
                driver.fail = False
                driver.text_matches = ()
                empty = run_cli(
                    root,
                    ("find", "text", "Missing", "--json"),
                    credential_path=credential_path,
                )
                replaced = run_cli(
                    root,
                    ("read", "@e1", "--json"),
                    credential_path=credential_path,
                )

        self.assertEqual(0, observed.returncode)
        self.assertEqual("browser_crashed", json.loads(failed.stdout)["error"]["code"])
        self.assertEqual(0, preserved.returncode)
        self.assertEqual([], json.loads(empty.stdout)["result"]["matches"])
        self.assertEqual("stale_ref", json.loads(replaced.stdout)["error"]["code"])
        self.assertIs(target, driver.read_targets[0])

    def test_all_lookup_forms_return_every_match_in_document_order(self) -> None:
        targets = [object() for _ in range(4)]

        class FindDriver(FakeDriver):
            def __init__(self) -> None:
                super().__init__()
                self.calls: list[tuple[object, ...]] = []

            async def find_by_role(
                self, tab_id: str, role: str, *, name: str | None = None
            ) -> tuple[DriverElementMatch, ...]:
                self.calls.append(("role", tab_id, role, name))
                return (DriverElementMatch("button", "Save", targets[0]),)

            async def find_by_label(
                self, tab_id: str, label: str
            ) -> tuple[DriverElementMatch, ...]:
                self.calls.append(("label", tab_id, label))
                return (
                    DriverElementMatch("textbox", "Primary email", targets[1]),
                    DriverElementMatch("textbox", "Backup email", targets[2]),
                )

            async def find_by_text(
                self, tab_id: str, text: str
            ) -> tuple[DriverElementMatch, ...]:
                self.calls.append(("text", tab_id, text))
                return (DriverElementMatch("link", "Sign in", targets[3]),)

        driver = FindDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver)):
                role = run_cli(
                    root,
                    ("find", "role", "button", "--name", "Save", "--json"),
                    credential_path=credential_path,
                )
                label = run_cli(
                    root,
                    ("find", "label", "Email", "--json"),
                    credential_path=credential_path,
                )
                text = run_cli(
                    root,
                    ("find", "text", "Sign in", "--json"),
                    credential_path=credential_path,
                )

        self.assertEqual(
            [{"ref": "@e1", "role": "button", "name": "Save"}],
            json.loads(role.stdout)["result"]["matches"],
        )
        self.assertEqual(
            [
                {"ref": "@e2", "role": "textbox", "name": "Primary email"},
                {"ref": "@e3", "role": "textbox", "name": "Backup email"},
            ],
            json.loads(label.stdout)["result"]["matches"],
        )
        self.assertEqual(
            [{"ref": "@e4", "role": "link", "name": "Sign in"}],
            json.loads(text.stdout)["result"]["matches"],
        )
        self.assertEqual(
            [
                ("role", "tab-1", "button", "Save"),
                ("label", "tab-1", "Email"),
                ("text", "tab-1", "Sign in"),
            ],
            driver.calls,
        )

    def test_role_lookup_returns_an_empty_match_list(self) -> None:
        class FindDriver(FakeDriver):
            def __init__(self) -> None:
                super().__init__()
                self.role_calls: list[tuple[str, str, str | None]] = []

            async def find_by_role(
                self, tab_id: str, role: str, *, name: str | None = None
            ) -> tuple[DriverElementMatch, ...]:
                self.role_calls.append((tab_id, role, name))
                return ()

        driver = FindDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver)):
                completed = run_cli(
                    root,
                    ("find", "role", "button", "--name", "Save", "--json"),
                    credential_path=credential_path,
                )

        self.assertEqual(0, completed.returncode)
        self.assertEqual([], json.loads(completed.stdout)["result"]["matches"])
        self.assertEqual([("tab-1", "button", "Save")], driver.role_calls)


if __name__ == "__main__":
    unittest.main()
