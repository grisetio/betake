from __future__ import annotations

import asyncio
import base64
import json
import os
import shutil
import socket
import stat
import struct
import subprocess
import tempfile
import threading
import unittest
from pathlib import Path
from typing import Self

from live_web.broker import AdministratorCredential, Broker
from live_web.driver import DriverTab, PageOpenedHandler
from live_web.protocol import ProtocolError, decode_payload, encode_frame

_LENGTH_PREFIX = struct.Struct(">I")


def receive_message(connection: socket.socket) -> dict[str, object]:
    prefix = connection.recv(_LENGTH_PREFIX.size)
    if len(prefix) != _LENGTH_PREFIX.size:
        raise RuntimeError("connection closed before the frame prefix")
    (length,) = _LENGTH_PREFIX.unpack(prefix)
    payload = bytearray()
    while len(payload) < length:
        chunk = connection.recv(length - len(payload))
        if not chunk:
            raise RuntimeError("connection closed before the frame payload")
        payload.extend(chunk)
    return decode_payload(bytes(payload))


class FakeDriver:
    def __init__(self, *, disposition_failures: int = 0) -> None:
        self.disposition_failures = disposition_failures
        self.get_url_calls: list[str | None] = []
        self.workspace_dispositions: list[tuple[str, str]] = []
        self.next_tab = 1

    def set_page_opened_handler(self, handler: PageOpenedHandler) -> None:
        pass

    async def create_tab(self, url: str | None = None) -> DriverTab:
        tab = DriverTab(f"tab-{self.next_tab}", "about:blank", "")
        self.next_tab += 1
        return tab

    async def navigate(
        self, tab_id: str, url: str, *, wait_until: str
    ) -> DriverTab:
        return DriverTab(tab_id, url, "")

    async def traverse_history(
        self, tab_id: str, direction: str, *, wait_until: str
    ) -> DriverTab:
        return DriverTab(tab_id, "https://example.test/fake-tab", "")

    async def reload(self, tab_id: str, *, wait_until: str) -> DriverTab:
        return DriverTab(tab_id, "https://example.test/fake-tab", "")

    async def get_url(self, tab_id: str) -> str:
        self.get_url_calls.append(tab_id)
        if tab_id == "missing-tab":
            raise ProtocolError("not_found", "tab was not found")
        return "https://example.test/fake-tab"

    async def close_tab(self, tab_id: str) -> None:
        pass

    async def dispose_workspace_tabs(
        self, workspace_id: str, tab_ids: tuple[str, ...], disposition: str
    ) -> None:
        self.workspace_dispositions.append((workspace_id, disposition))
        if self.disposition_failures:
            self.disposition_failures -= 1
            raise ProtocolError("browser_crashed", "tab disposition failed")


class RunningBroker:
    def __init__(self, broker: Broker) -> None:
        self.broker = broker
        self.loop = asyncio.new_event_loop()
        self.thread = threading.Thread(target=self._run, daemon=True)

    def _run(self) -> None:
        asyncio.set_event_loop(self.loop)
        self.loop.run_forever()

    def __enter__(self) -> Self:
        self.thread.start()
        asyncio.run_coroutine_threadsafe(self.broker.start(), self.loop).result(5)
        return self

    def __exit__(self, *args: object) -> None:
        asyncio.run_coroutine_threadsafe(self.broker.close(), self.loop).result(5)
        self.loop.call_soon_threadsafe(self.loop.stop)
        self.thread.join(5)
        self.loop.close()


class WorkspaceAdministrationContractTests(unittest.TestCase):
    admin_credential = "admin-test-credential"

    def seed_admin_credential(self, root: Path) -> Path:
        path = root / "admin.credential"
        path.write_text(self.admin_credential + "\n", encoding="utf-8")
        path.chmod(0o600)
        return path

    def broker(self, root: Path, driver: FakeDriver) -> Broker:
        return Broker(
            root / "broker.sock",
            credentials=(),
            administrator_credentials=(
                AdministratorCredential.create(
                    principal="local-administrator",
                    credential=self.admin_credential,
                ),
            ),
            workspace_authority_path=root / "data" / "workspace-authority.json",
            driver=driver,
        )

    def run_cli(
        self, root: Path, credential_path: Path, *arguments: str
    ) -> subprocess.CompletedProcess[str]:
        environment = os.environ.copy()
        environment["LIVE_WEB_SOCKET_PATH"] = str(root / "broker.sock")
        environment["LIVE_WEB_CREDENTIAL_PATH"] = str(credential_path)
        executable = shutil.which("live-web")
        self.assertIsNotNone(executable)
        return subprocess.run(
            [executable or "live-web", *arguments],
            text=True,
            capture_output=True,
            env=environment,
            check=False,
            start_new_session=True,
            timeout=10,
        )

    def run_admin_cli(
        self, root: Path, credential_path: Path, *arguments: str
    ) -> subprocess.CompletedProcess[str]:
        environment = os.environ.copy()
        environment["LIVE_WEB_SOCKET_PATH"] = str(root / "broker.sock")
        environment["LIVE_WEB_CREDENTIAL_PATH"] = str(credential_path)
        executable = shutil.which("live-web")
        self.assertIsNotNone(executable)
        completed = subprocess.run(
            [
                "/usr/bin/script",
                "-q",
                "/dev/null",
                executable or "live-web",
                "admin",
                *arguments,
            ],
            text=True,
            capture_output=True,
            env=environment,
            check=False,
            timeout=10,
        )
        stdout = completed.stdout.removeprefix("^D\b\b").replace("\r\n", "\n")
        return subprocess.CompletedProcess(
            completed.args,
            completed.returncode,
            stdout,
            completed.stderr.replace("\r\n", "\n"),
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
                created = self.run_admin_cli(
                    root, admin_path, "workspace", "create"
                )
                listed = self.run_admin_cli(root, admin_path, "workspace", "list")

            fields = dict(
                line.split(": ", 1) for line in created.stdout.splitlines()
            )
            self.assertEqual(0, created.returncode)
            self.assertEqual(
                {"workspace_id", "principal", "credential"}, set(fields)
            )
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
                with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
                    connection.settimeout(2)
                    connection.connect(str(root / "broker.sock"))
                    connection.sendall(
                        encode_frame(
                            {
                                "type": "hello",
                                "protocol": {"major": 1, "minors": [0]},
                                "role": "command",
                                "credential": result["credential"],
                            }
                        )
                    )
                    self.assertEqual("welcome", receive_message(connection)["type"])

                    rotated = self.run_admin_cli(
                        root,
                        admin_path,
                        "workspace",
                        "rotate",
                        result["workspace_id"],
                        "--json",
                    )
                    self.assertEqual(0, rotated.returncode)
                    connection.sendall(
                        encode_frame(
                            {
                                "type": "request",
                                "request_id": "request-after-rotation",
                                "operation": "page.get_url",
                                "arguments": {"queue_timeout_ms": 120_000},
                            }
                        )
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
            workspace_path = root / "workspace.credential"
            workspace_path.write_text(old_secret + "\n", encoding="utf-8")
            workspace_path.chmod(0o600)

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
            workspace_path.write_text(new_secret + "\n", encoding="utf-8")

            with RunningBroker(self.broker(root, driver)):
                after_restart = self.run_cli(root, workspace_path, "get", "url")

            self.assertEqual(0, before_rotation.returncode)
            self.assertEqual(0, rotated.returncode)
            self.assertEqual(workspace_id, rotated_result["workspace_id"])
            self.assertEqual(created_result["principal"], rotated_result["principal"])
            self.assertNotEqual(old_secret, new_secret)
            self.assertEqual(
                32, len(base64.urlsafe_b64decode(new_secret + "="))
            )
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
            self.assertEqual(
                "https://example.test/fake-tab\n", after_restart.stdout
            )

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
                    path = root / f"workspace-{index}.credential"
                    path.write_text(
                        json.loads(created.stdout)["result"]["credential"] + "\n",
                        encoding="utf-8",
                    )
                    path.chmod(0o600)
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

    def test_administrator_and_workspace_authorities_cannot_cross(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            admin_path = self.seed_admin_credential(root)
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver)):
                created = self.run_admin_cli(
                    root, admin_path, "workspace", "create", "--json"
                )
                workspace_path = root / "workspace.credential"
                workspace_path.write_text(
                    json.loads(created.stdout)["result"]["credential"] + "\n",
                    encoding="utf-8",
                )
                workspace_path.chmod(0o600)

                admin_page_read = self.run_cli(
                    root, admin_path, "get", "url", "--json"
                )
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
                workspace_path = root / "workspace.credential"
                workspace_path.write_text(
                    result["credential"] + "\n", encoding="utf-8"
                )
                workspace_path.chmod(0o600)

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
                workspace_path = root / "workspace.credential"
                workspace_path.write_text(
                    created_result["credential"] + "\n", encoding="utf-8"
                )
                workspace_path.chmod(0o600)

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
                rejected = self.run_cli(
                    root, workspace_path, "get", "url", "--json"
                )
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
            self.assertEqual(
                "not_found", json.loads(unknown.stdout)["error"]["code"]
            )


if __name__ == "__main__":
    unittest.main()
