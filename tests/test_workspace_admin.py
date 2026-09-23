from __future__ import annotations

import base64
import json
import socket
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path

from live_web.authority import AdministratorCredential, WorkspaceAuthorityStore
from live_web.broker import Broker
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    RunningBroker,
    connect_command,
    receive_message,
    run_cli,
    seed_credential_file,
    send_command_request,
)
from tests.broker_test_support import (
    FakeDriver as SharedFakeDriver,
)


class FakeDriver(SharedFakeDriver):
    def __init__(self, *, disposition_failures: int = 0) -> None:
        super().__init__(
            "https://example.test/fake-tab",
            disposition_failures=disposition_failures,
        )


class WorkspaceAuthorityStorageTests(unittest.TestCase):
    def test_load_rejects_a_symlinked_authority_record(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            root.chmod(0o700)
            authority_path = root / "workspace-authority.json"
            WorkspaceAuthorityStore(authority_path)
            target_path = root / "authority-target.json"
            authority_path.replace(target_path)
            authority_path.symlink_to(target_path)

            with self.assertRaises(RuntimeError):
                WorkspaceAuthorityStore(authority_path)

            self.assertTrue(authority_path.is_symlink())
            self.assertTrue(target_path.is_file())


class WorkspaceAdministrationContractTests(unittest.TestCase):
    admin_credential = "admin-test-credential"

    def seed_admin_credential(self, root: Path) -> Path:
        return seed_credential_file(root / "admin.credential", self.admin_credential)

    def seed_workspace_credential(self, path: Path, credential: str) -> Path:
        return seed_credential_file(path, credential)

    def broker(self, root: Path, driver: FakeDriver) -> Broker:
        return Broker(
            root / "broker.sock",
            credentials=(),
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
            workspace_authority_path=root / "data" / "workspace-authority.json",
            driver=driver,
        )

    def run_cli(
        self, root: Path, credential_path: Path, *arguments: str
    ) -> subprocess.CompletedProcess[str]:
        return run_cli(
            root,
            arguments,
            credential_path=credential_path,
            start_new_session=True,
        )

    def run_admin_cli(
        self, root: Path, credential_path: Path, *arguments: str
    ) -> subprocess.CompletedProcess[str]:
        return run_cli(
            root,
            ("admin", *arguments),
            credential_path=credential_path,
            administrator_tty=True,
        )

    def test_admin_cli_without_a_controlling_terminal_sends_no_request(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            admin_path = self.seed_admin_credential(root)
            socket_path = root / "broker.sock"
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
                listener.bind(str(socket_path))
                listener.listen()
                listener.setblocking(False)

                completed = self.run_cli(
                    root, admin_path, "admin", "workspace", "list", "--json"
                )
                with self.assertRaises(BlockingIOError):
                    listener.accept()

            self.assertEqual(2, completed.returncode)
            self.assertEqual("", completed.stdout)
            self.assertIn("controlling terminal", completed.stderr)

    def test_create_returns_one_random_secret_and_list_exposes_no_authority(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            admin_path = self.seed_admin_credential(root)
            with RunningBroker(self.broker(root, FakeDriver())):
                created = self.run_admin_cli(
                    root, admin_path, "workspace", "create", "--json"
                )
                listed = self.run_admin_cli(
                    root, admin_path, "workspace", "list", "--json"
                )

            created_output = json.loads(created.stdout)
            listed_output = json.loads(listed.stdout)
            result = created_output["result"]
            secret = result["credential"]
            decoded_secret = base64.urlsafe_b64decode(secret + "=")
            authority_path = root / "data" / "workspace-authority.json"
            authority_text = authority_path.read_text(encoding="utf-8")

            self.assertEqual(0, created.returncode)
            self.assertEqual("", created.stderr)
            self.assertEqual("succeeded", created_output["status"])
            self.assertEqual(32, len(decoded_secret))
            self.assertEqual(0, listed.returncode)
            self.assertEqual("", listed.stderr)
            self.assertEqual(
                {
                    "workspaces": [
                        {
                            "workspace_id": result["workspace_id"],
                            "principal": result["principal"],
                        }
                    ]
                },
                listed_output["result"],
            )
            self.assertNotIn(secret, authority_text)
            self.assertNotIn("credential", authority_text)
            self.assertEqual(0o600, stat.S_IMODE(authority_path.stat().st_mode))
            self.assertEqual(0o700, stat.S_IMODE(authority_path.parent.stat().st_mode))

    def test_plain_create_and_list_render_provisioning_fields(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            admin_path = self.seed_admin_credential(root)
            with RunningBroker(self.broker(root, FakeDriver())):
                created = self.run_admin_cli(root, admin_path, "workspace", "create")
                listed = self.run_admin_cli(root, admin_path, "workspace", "list")

            fields = dict(line.split(": ", 1) for line in created.stdout.splitlines())
            self.assertEqual(0, created.returncode)
            self.assertEqual({"workspace_id", "principal", "credential"}, set(fields))
            self.assertEqual(
                f"{fields['workspace_id']}\t{fields['principal']}\n", listed.stdout
            )
            self.assertNotIn(fields["credential"], listed.stdout)

    def test_rotation_rejects_a_connection_authenticated_with_the_old_secret(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            admin_path = self.seed_admin_credential(root)
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver)):
                created = self.run_admin_cli(
                    root, admin_path, "workspace", "create", "--json"
                )
                result = json.loads(created.stdout)["result"]
                with connect_command(
                    root / "broker.sock", result["credential"]
                ) as connection:
                    rotated = self.run_admin_cli(
                        root,
                        admin_path,
                        "workspace",
                        "rotate",
                        result["workspace_id"],
                        "--json",
                    )
                    self.assertEqual(0, rotated.returncode)
                    send_command_request(
                        connection,
                        request_id="request-after-rotation",
                        operation="page.get_url",
                        arguments={"queue_timeout_ms": 120_000},
                    )
                    rejected = receive_message(connection)
                    self.assertEqual(b"", connection.recv(1))

            self.assertEqual("error", rejected["type"])
            error = rejected["error"]
            self.assertIsInstance(error, dict)
            assert isinstance(error, dict)
            self.assertEqual("authentication_failed", error["code"])
            self.assertEqual([], driver.get_url_calls)

    def test_rotation_revokes_the_old_secret_and_survives_broker_restart(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            admin_path = self.seed_admin_credential(root)
            driver = FakeDriver()

            with RunningBroker(self.broker(root, driver)):
                created = self.run_admin_cli(
                    root, admin_path, "workspace", "create", "--json"
                )
            created_result = json.loads(created.stdout)["result"]
            workspace_id = created_result["workspace_id"]
            old_secret = created_result["credential"]
            workspace_path = self.seed_workspace_credential(
                root / "workspace.credential", old_secret
            )

            with RunningBroker(self.broker(root, driver)):
                before_rotation = self.run_cli(root, workspace_path, "get", "url")
                rotated = self.run_admin_cli(
                    root,
                    admin_path,
                    "workspace",
                    "rotate",
                    workspace_id,
                    "--json",
                )
                rejected_old = self.run_cli(
                    root, workspace_path, "get", "url", "--json"
                )
                unknown_rotation = self.run_admin_cli(
                    root,
                    admin_path,
                    "workspace",
                    "rotate",
                    "workspace-unknown",
                    "--json",
                )
            rotated_result = json.loads(rotated.stdout)["result"]
            new_secret = rotated_result["credential"]
            authority_text = (root / "data" / "workspace-authority.json").read_text(
                encoding="utf-8"
            )
            self.seed_workspace_credential(workspace_path, new_secret)

            with RunningBroker(self.broker(root, driver)):
                after_restart = self.run_cli(root, workspace_path, "get", "url")

            self.assertEqual(0, before_rotation.returncode)
            self.assertEqual(0, rotated.returncode)
            self.assertEqual(workspace_id, rotated_result["workspace_id"])
            self.assertEqual(created_result["principal"], rotated_result["principal"])
            self.assertNotEqual(old_secret, new_secret)
            self.assertEqual(32, len(base64.urlsafe_b64decode(new_secret + "=")))
            self.assertNotIn(new_secret, authority_text)
            self.assertNotIn(old_secret, authority_text)
            self.assertEqual(1, rejected_old.returncode)
            self.assertEqual(
                "authentication_failed",
                json.loads(rejected_old.stdout)["error"]["code"],
            )
            self.assertEqual(1, unknown_rotation.returncode)
            self.assertEqual(
                "not_found", json.loads(unknown_rotation.stdout)["error"]["code"]
            )
            self.assertEqual(0, after_restart.returncode)
            self.assertEqual("https://example.test/fake-tab\n", after_restart.stdout)

    def test_request_status_hides_foreign_and_unknown_request_ids(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            admin_path = self.seed_admin_credential(root)
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver)):
                workspace_paths: list[Path] = []
                for index in range(2):
                    created = self.run_admin_cli(
                        root, admin_path, "workspace", "create", "--json"
                    )
                    path = self.seed_workspace_credential(
                        root / f"workspace-{index}.credential",
                        json.loads(created.stdout)["result"]["credential"],
                    )
                    workspace_paths.append(path)

                first_request = self.run_cli(
                    root, workspace_paths[0], "get", "url", "--json"
                )
                first_request_id = json.loads(first_request.stdout)["request_id"]
                own_status = self.run_cli(
                    root,
                    workspace_paths[0],
                    "request",
                    "status",
                    first_request_id,
                    "--json",
                )
                foreign_status = self.run_cli(
                    root,
                    workspace_paths[1],
                    "request",
                    "status",
                    first_request_id,
                    "--json",
                )
                unknown_status = self.run_cli(
                    root,
                    workspace_paths[0],
                    "request",
                    "status",
                    "request-unknown",
                    "--json",
                )
                failed_request = self.run_cli(
                    root,
                    workspace_paths[0],
                    "get",
                    "url",
                    "--tab",
                    "missing-tab",
                    "--json",
                )
                failed_request_id = json.loads(failed_request.stdout)["request_id"]
                failed_status = self.run_cli(
                    root,
                    workspace_paths[0],
                    "request",
                    "status",
                    failed_request_id,
                    "--json",
                )

            self.assertEqual(0, own_status.returncode)
            self.assertEqual(
                {"request_id": first_request_id, "status": "succeeded"},
                json.loads(own_status.stdout)["result"],
            )
            self.assertEqual(0, failed_status.returncode)
            self.assertEqual(
                {"request_id": failed_request_id, "status": "failed"},
                json.loads(failed_status.stdout)["result"],
            )
            for hidden in (foreign_status, unknown_status):
                self.assertEqual(1, hidden.returncode)
                self.assertEqual(
                    "not_found", json.loads(hidden.stdout)["error"]["code"]
                )

    def test_workspace_cross_authority_failure_is_visible_through_request_status(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            admin_path = self.seed_admin_credential(root)
            with RunningBroker(self.broker(root, FakeDriver())):
                created = self.run_admin_cli(
                    root, admin_path, "workspace", "create", "--json"
                )
                workspace_path = self.seed_workspace_credential(
                    root / "workspace.credential",
                    json.loads(created.stdout)["result"]["credential"],
                )

                cross_authority = self.run_admin_cli(
                    root, workspace_path, "workspace", "list", "--json"
                )
                request_id = json.loads(cross_authority.stdout)["request_id"]
                status = self.run_cli(
                    root,
                    workspace_path,
                    "request",
                    "status",
                    request_id,
                    "--json",
                )

            self.assertEqual(1, cross_authority.returncode)
            self.assertEqual(
                "unsupported_operation",
                json.loads(cross_authority.stdout)["error"]["code"],
            )
            self.assertEqual(0, status.returncode)
            self.assertEqual(
                {"request_id": request_id, "status": "failed"},
                json.loads(status.stdout)["result"],
            )

    def test_administrator_and_workspace_authorities_cannot_cross(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            admin_path = self.seed_admin_credential(root)
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver)):
                created = self.run_admin_cli(
                    root, admin_path, "workspace", "create", "--json"
                )
                workspace_path = self.seed_workspace_credential(
                    root / "workspace.credential",
                    json.loads(created.stdout)["result"]["credential"],
                )

                admin_page_read = self.run_cli(root, admin_path, "get", "url", "--json")
                workspace_admin = self.run_admin_cli(
                    root, workspace_path, "workspace", "list", "--json"
                )

            self.assertEqual(1, admin_page_read.returncode)
            self.assertEqual(
                "unsupported_operation",
                json.loads(admin_page_read.stdout)["error"]["code"],
            )
            self.assertEqual(1, workspace_admin.returncode)
            self.assertEqual(
                "unsupported_operation",
                json.loads(workspace_admin.stdout)["error"]["code"],
            )
            self.assertEqual([], driver.get_url_calls)

    def test_failed_tab_disposition_leaves_workspace_open_for_close_retry(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            admin_path = self.seed_admin_credential(root)
            driver = FakeDriver(disposition_failures=1)
            with RunningBroker(self.broker(root, driver)):
                created = self.run_admin_cli(
                    root, admin_path, "workspace", "create", "--json"
                )
                result = json.loads(created.stdout)["result"]
                workspace_path = self.seed_workspace_credential(
                    root / "workspace.credential", result["credential"]
                )

                failed_close = self.run_admin_cli(
                    root,
                    admin_path,
                    "workspace",
                    "close",
                    result["workspace_id"],
                    "--tabs",
                    "close",
                    "--json",
                )
                still_active = self.run_cli(root, workspace_path, "get", "url")
                retried_close = self.run_admin_cli(
                    root,
                    admin_path,
                    "workspace",
                    "close",
                    result["workspace_id"],
                    "--tabs",
                    "close",
                    "--json",
                )

            self.assertEqual(1, failed_close.returncode)
            self.assertEqual(
                "browser_crashed",
                json.loads(failed_close.stdout)["error"]["code"],
            )
            self.assertEqual(0, still_active.returncode)
            self.assertEqual(0, retried_close.returncode)
            self.assertEqual(
                [
                    (result["workspace_id"], "close"),
                    (result["workspace_id"], "close"),
                ],
                driver.workspace_dispositions,
            )

    def test_close_revokes_the_workspace_and_completes_the_tab_disposition(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            admin_path = self.seed_admin_credential(root)
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver)):
                created = self.run_admin_cli(
                    root, admin_path, "workspace", "create", "--json"
                )
                created_result = json.loads(created.stdout)["result"]
                workspace_id = created_result["workspace_id"]
                workspace_path = self.seed_workspace_credential(
                    root / "workspace.credential", created_result["credential"]
                )

                closed = self.run_admin_cli(
                    root,
                    admin_path,
                    "workspace",
                    "close",
                    workspace_id,
                    "--tabs",
                    "release",
                    "--json",
                )
                rejected = self.run_cli(root, workspace_path, "get", "url", "--json")
                listed = self.run_admin_cli(
                    root, admin_path, "workspace", "list", "--json"
                )
                unknown = self.run_admin_cli(
                    root,
                    admin_path,
                    "workspace",
                    "close",
                    "workspace-unknown",
                    "--tabs",
                    "close",
                    "--json",
                )
            with RunningBroker(self.broker(root, driver)):
                rejected_after_restart = self.run_cli(
                    root, workspace_path, "get", "url", "--json"
                )

            self.assertEqual(0, closed.returncode)
            self.assertEqual(
                {"workspace_id": workspace_id},
                json.loads(closed.stdout)["result"],
            )
            self.assertEqual([(workspace_id, "release")], driver.workspace_dispositions)
            for closed_credential in (rejected, rejected_after_restart):
                self.assertEqual(1, closed_credential.returncode)
                self.assertEqual(
                    "authentication_failed",
                    json.loads(closed_credential.stdout)["error"]["code"],
                )
            self.assertEqual([], json.loads(listed.stdout)["result"]["workspaces"])
            self.assertEqual(1, unknown.returncode)
            self.assertEqual("not_found", json.loads(unknown.stdout)["error"]["code"])


if __name__ == "__main__":
    unittest.main()
