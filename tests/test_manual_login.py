from __future__ import annotations

import json
import socket
import tempfile
import unittest
from pathlib import Path

from live_web.authority import AdministratorCredential, WorkspaceCredential
from live_web.broker import Broker
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    FakeDriver,
    RunningBroker,
    open_command_request,
    receive_message,
    run_cli,
    seed_credential_file,
)


class ManualLoginContractTests(unittest.TestCase):
    workspace_credential = "manual-login-workspace-credential"

    def broker(self, root: Path, driver: FakeDriver) -> Broker:
        return Broker(
            root / "broker.sock",
            credentials=(
                WorkspaceCredential.create(
                    principal="worker",
                    workspace_id="workspace-1",
                    credential=self.workspace_credential,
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

    def test_admin_login_opens_an_unowned_https_tab(self) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            admin_path = seed_credential_file(
                root / "admin.credential", DEFAULT_ADMINISTRATOR_CREDENTIAL
            )
            with RunningBroker(self.broker(root, driver)):
                login = run_cli(
                    root,
                    ("admin", "login", "https://login.example.test/", "--json"),
                    credential_path=admin_path,
                    administrator_tty=True,
                )
                listed = run_cli(
                    root,
                    ("admin", "tab", "list", "--json"),
                    credential_path=admin_path,
                    administrator_tty=True,
                )

        self.assertEqual(0, login.returncode, login.stdout + login.stderr)
        self.assertEqual("succeeded", json.loads(login.stdout)["status"])
        self.assertEqual(0, listed.returncode, listed.stdout + listed.stderr)
        self.assertEqual(
            {
                "tabs": [
                    {
                        "tab_id": "tab-1",
                        "url": "about:blank",
                        "title": "",
                        "ownership": "owned",
                        "workspace_id": "workspace-1",
                        "current": True,
                    },
                    {
                        "tab_id": "tab-2",
                        "url": "https://login.example.test/",
                        "title": "",
                        "ownership": "unowned",
                    },
                ]
            },
            json.loads(listed.stdout)["result"],
        )
        self.assertNotIn(self.workspace_credential, listed.stdout)

    def test_login_starts_takeover_and_release_reports_no_login_outcome(self) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            admin_path = seed_credential_file(
                root / "admin.credential", DEFAULT_ADMINISTRATOR_CREDENTIAL
            )
            with RunningBroker(self.broker(root, driver)):
                login = run_cli(
                    root,
                    ("admin", "login", "https://login.example.test/", "--json"),
                    credential_path=admin_path,
                    administrator_tty=True,
                )
                self.assertEqual(0, login.returncode, login.stdout + login.stderr)
                parked = open_command_request(
                    root / "broker.sock",
                    self.workspace_credential,
                    request_id="parked-during-login",
                    operation="page.get_url",
                    arguments={"tab_id": "tab-1"},
                )
                with parked:
                    self.assertEqual("accepted", receive_message(parked)["type"])
                    parked.settimeout(0.05)
                    with self.assertRaises(socket.timeout):
                        receive_message(parked)
                    parked.settimeout(2)
                    released = run_cli(
                        root,
                        ("admin", "takeover", "release", "--json"),
                        credential_path=admin_path,
                        administrator_tty=True,
                    )
                    resumed = receive_message(parked)

        self.assertEqual(0, released.returncode, released.stdout + released.stderr)
        self.assertEqual({}, json.loads(released.stdout)["result"])
        self.assertEqual("succeeded", resumed["status"])

    def test_timed_out_login_reports_active_takeover_until_explicit_release(
        self,
    ) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver)):
                create_tab_gate = driver.block_create_tab()
                with open_command_request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    request_id="timed-out-login",
                    operation="admin.login",
                    arguments={
                        "url": "https://login.example.test/",
                        "timeout_ms": 50,
                    },
                ) as login:
                    self.assertEqual("accepted", receive_message(login)["type"])
                    self.assertTrue(create_tab_gate.entered.wait(2))
                    timed_out = receive_message(login)

                parked = open_command_request(
                    root / "broker.sock",
                    self.workspace_credential,
                    request_id="parked-after-timed-out-login",
                    operation="page.get_url",
                    arguments={"tab_id": "tab-1"},
                )
                with parked:
                    self.assertEqual("accepted", receive_message(parked)["type"])
                    parked.settimeout(0.05)
                    with self.assertRaises(socket.timeout):
                        receive_message(parked)
                    parked.settimeout(2)
                    with open_command_request(
                        root / "broker.sock",
                        DEFAULT_ADMINISTRATOR_CREDENTIAL,
                        request_id="release-after-timed-out-login",
                        operation="admin.takeover.release",
                        arguments={},
                    ) as release:
                        self.assertEqual("accepted", receive_message(release)["type"])
                        released = receive_message(release)
                    resumed = receive_message(parked)

        self.assertEqual("failed", timed_out["status"])
        self.assertEqual(
            {
                "code": "unknown_outcome",
                "detail": (
                    "manual login timed out; takeover remains active; run admin "
                    "status, start the browser if needed, then release takeover"
                ),
            },
            timed_out["error"],
        )
        self.assertEqual([], driver.recover_calls)
        self.assertEqual("succeeded", released["status"])
        self.assertEqual("succeeded", resumed["status"])

    def test_failed_login_keeps_takeover_active_until_explicit_release(self) -> None:
        driver = FakeDriver()
        driver.create_tab_failure_on_call = 2
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            admin_path = seed_credential_file(
                root / "admin.credential", DEFAULT_ADMINISTRATOR_CREDENTIAL
            )
            with RunningBroker(self.broker(root, driver)):
                login = run_cli(
                    root,
                    ("admin", "login", "https://login.example.test/", "--json"),
                    credential_path=admin_path,
                    administrator_tty=True,
                )
                self.assertEqual(1, login.returncode)
                self.assertEqual(
                    {
                        "code": "browser_crashed",
                        "detail": (
                            "manual login tab creation failed; takeover remains active; "
                            "run admin status, start the browser if needed, then release "
                            "takeover"
                        ),
                    },
                    json.loads(login.stdout)["error"],
                )
                parked = open_command_request(
                    root / "broker.sock",
                    self.workspace_credential,
                    request_id="parked-after-failed-login",
                    operation="page.get_url",
                    arguments={"tab_id": "tab-2"},
                )
                with parked:
                    self.assertEqual("accepted", receive_message(parked)["type"])
                    parked.settimeout(0.05)
                    with self.assertRaises(socket.timeout):
                        receive_message(parked)
                    parked.settimeout(2)
                    released = run_cli(
                        root,
                        ("admin", "takeover", "release", "--json"),
                        credential_path=admin_path,
                        administrator_tty=True,
                    )
                    resumed = receive_message(parked)

        self.assertEqual([None], driver.recover_calls)
        self.assertEqual(0, released.returncode, released.stdout + released.stderr)
        self.assertEqual({}, json.loads(released.stdout)["result"])
        self.assertEqual("succeeded", resumed["status"])

    def test_failed_recovery_requires_restart_before_takeover_release(self) -> None:
        driver = FakeDriver()
        driver.create_tab_failure_on_call = 2
        driver.recover_failures = 1
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            admin_path = seed_credential_file(
                root / "admin.credential", DEFAULT_ADMINISTRATOR_CREDENTIAL
            )
            with RunningBroker(self.broker(root, driver)):
                login = run_cli(
                    root,
                    ("admin", "login", "https://login.example.test/", "--json"),
                    credential_path=admin_path,
                    administrator_tty=True,
                )
                self.assertEqual(1, login.returncode)
                parked = open_command_request(
                    root / "broker.sock",
                    self.workspace_credential,
                    request_id="parked-after-failed-recovery",
                    operation="page.get_url",
                    arguments={},
                )
                with parked:
                    self.assertEqual("accepted", receive_message(parked)["type"])
                    parked.settimeout(0.05)
                    with self.assertRaises(socket.timeout):
                        receive_message(parked)
                    parked.settimeout(2)
                    release_while_failed = run_cli(
                        root,
                        ("admin", "takeover", "release", "--json"),
                        credential_path=admin_path,
                        administrator_tty=True,
                    )
                    restarted = run_cli(
                        root,
                        ("admin", "browser", "start", "--json"),
                        credential_path=admin_path,
                        administrator_tty=True,
                    )
                    parked.settimeout(0.05)
                    with self.assertRaises(socket.timeout):
                        receive_message(parked)
                    parked.settimeout(2)
                    released = run_cli(
                        root,
                        ("admin", "takeover", "release", "--json"),
                        credential_path=admin_path,
                        administrator_tty=True,
                    )
                    resumed = receive_message(parked)

        self.assertEqual([None], driver.recover_calls)
        self.assertEqual(1, release_while_failed.returncode)
        self.assertEqual(
            "not_running",
            json.loads(release_while_failed.stdout)["error"]["code"],
        )
        self.assertEqual(0, restarted.returncode, restarted.stdout + restarted.stderr)
        self.assertEqual(0, released.returncode, released.stdout + released.stderr)
        self.assertEqual("succeeded", resumed["status"])
        self.assertEqual({"url": "about:blank"}, resumed["result"])

    def test_login_tab_remains_unowned_until_claimed_and_can_be_released(self) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            admin_path = seed_credential_file(
                root / "admin.credential", DEFAULT_ADMINISTRATOR_CREDENTIAL
            )
            workspace_path = seed_credential_file(
                root / "workspace.credential", self.workspace_credential
            )
            with RunningBroker(self.broker(root, driver)):
                login = run_cli(
                    root,
                    ("admin", "login", "https://login.example.test/", "--json"),
                    credential_path=admin_path,
                    administrator_tty=True,
                )
                self.assertEqual(0, login.returncode, login.stdout + login.stderr)
                released_takeover = run_cli(
                    root,
                    ("admin", "takeover", "release", "--json"),
                    credential_path=admin_path,
                    administrator_tty=True,
                )
                hidden_before_claim = run_cli(
                    root,
                    ("get", "url", "--tab", "tab-2", "--json"),
                    credential_path=workspace_path,
                )
                claimed = run_cli(
                    root,
                    (
                        "admin",
                        "tab",
                        "claim",
                        "tab-2",
                        "workspace-1",
                        "--json",
                    ),
                    credential_path=admin_path,
                    administrator_tty=True,
                )
                visible_after_claim = run_cli(
                    root,
                    ("get", "url", "--tab", "tab-2"),
                    credential_path=workspace_path,
                )
                released_tab = run_cli(
                    root,
                    ("admin", "tab", "release", "tab-2", "--json"),
                    credential_path=admin_path,
                    administrator_tty=True,
                )
                hidden_after_release = run_cli(
                    root,
                    ("get", "url", "--tab", "tab-2", "--json"),
                    credential_path=workspace_path,
                )

        self.assertEqual(0, released_takeover.returncode)
        self.assertEqual(1, hidden_before_claim.returncode)
        self.assertEqual(
            "not_found", json.loads(hidden_before_claim.stdout)["error"]["code"]
        )
        self.assertEqual(0, claimed.returncode, claimed.stdout + claimed.stderr)
        self.assertEqual(
            {"tab_id": "tab-2", "workspace_id": "workspace-1"},
            json.loads(claimed.stdout)["result"],
        )
        self.assertEqual(0, visible_after_claim.returncode)
        self.assertEqual("https://login.example.test/\n", visible_after_claim.stdout)
        self.assertEqual(0, released_tab.returncode)
        self.assertEqual(
            {"tab_id": "tab-2", "ownership": "unowned"},
            json.loads(released_tab.stdout)["result"],
        )
        self.assertEqual(1, hidden_after_release.returncode)
        self.assertEqual(
            "not_found", json.loads(hidden_after_release.stdout)["error"]["code"]
        )


if __name__ == "__main__":
    unittest.main()
