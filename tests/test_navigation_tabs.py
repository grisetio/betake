from __future__ import annotations

import asyncio
import json
import socket
import subprocess
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
    receive_message,
    run_cli,
)
from live_web.authority import AdministratorCredential, WorkspaceCredential
from live_web.broker import Broker
from live_web.protocol import encode_frame


class NavigationAndTabContractTests(unittest.TestCase):
    credential = "33" * 32
    admin_credential = "navigation-admin-credential"

    def seed_credential(self, root: Path) -> None:
        path = root / "workspace.credential"
        path.write_text(self.credential + "\n", encoding="utf-8")
        path.chmod(0o600)

    def broker(
        self,
        root: Path,
        driver: FakeDriver,
        credentials: tuple[WorkspaceCredential, ...] | None = None,
    ) -> Broker:
        return Broker(
            root / "broker.sock",
            credentials=credentials
            or (
                WorkspaceCredential.create(
                    principal="researcher",
                    workspace_id="workspace-1",
                    credential=self.credential,
                ),
            ),
            administrator_credentials=(
                AdministratorCredential.create(
                    principal="local-administrator",
                    credential=self.admin_credential,
                ),
            ),
            driver=driver,
        )

    def run_cli(
        self,
        root: Path,
        *arguments: str,
        credential_path: Path | None = None,
    ) -> subprocess.CompletedProcess[str]:
        return run_cli(
            root,
            arguments,
            credential_path=credential_path or root / "workspace.credential",
        )

    def run_admin_cli(
        self, root: Path, *arguments: str
    ) -> subprocess.CompletedProcess[str]:
        credential_path = root / "admin.credential"
        credential_path.write_text(self.admin_credential + "\n", encoding="utf-8")
        credential_path.chmod(0o600)
        return run_cli(
            root,
            ("admin", *arguments),
            credential_path=credential_path,
            administrator_tty=True,
        )

    def test_open_waits_for_dom_content_loaded_and_returns_final_page(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.seed_credential(root)
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver)):
                completed = self.run_cli(
                    root, "open", "https://example.test/start", "--json"
                )
                plain = self.run_cli(root, "open", "https://example.test/plain")

        self.assertEqual(0, completed.returncode)
        self.assertEqual("", completed.stderr)
        self.assertEqual(
            {
                "tab_id": "tab-1",
                "final_url": "https://example.test/start/final",
                "title": "Final title",
            },
            json.loads(completed.stdout)["result"],
        )
        self.assertEqual(
            "tab_id: tab-1\n"
            "final_url: https://example.test/plain/final\n"
            "title: Final title\n",
            plain.stdout,
        )
        self.assertEqual(
            [
                ("tab-1", "https://example.test/start", "domcontentloaded"),
                ("tab-1", "https://example.test/plain", "domcontentloaded"),
            ],
            driver.navigation_calls,
        )

    def test_same_workspace_commands_execute_in_arrival_order(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.seed_credential(root)
            driver = FakeDriver()
            driver.block_navigation = True
            with (
                RunningBroker(self.broker(root, driver)),
                ThreadPoolExecutor(max_workers=2) as executor,
            ):
                opened_future = executor.submit(
                    self.run_cli,
                    root,
                    "open",
                    "https://example.test/slow",
                    "--json",
                )
                self.assertTrue(driver.navigation_started.wait(2))
                closed_future = executor.submit(
                    self.run_cli, root, "tab", "close", "tab-1", "--json"
                )
                close_ran_during_navigation = driver.close_called.wait(1)
                driver.navigation_release.set()
                opened = opened_future.result(5)
                closed = closed_future.result(5)

        self.assertFalse(close_ran_during_navigation)
        self.assertEqual(0, opened.returncode)
        self.assertEqual(0, closed.returncode)
        self.assertEqual(["tab-1"], driver.closed_tabs)

    def test_queued_workspace_command_returns_queue_timeout(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.seed_credential(root)
            driver = FakeDriver()
            driver.block_navigation = True
            with (
                RunningBroker(self.broker(root, driver)),
                ThreadPoolExecutor(max_workers=1) as executor,
            ):
                opened_future = executor.submit(
                    self.run_cli,
                    root,
                    "open",
                    "https://example.test/slow",
                    "--json",
                )
                self.assertTrue(driver.navigation_started.wait(2))
                try:
                    queued = run_cli(
                        root,
                        (
                            "tab",
                            "close",
                            "tab-1",
                            "--queue-timeout",
                            "50ms",
                            "--json",
                        ),
                        credential_path=root / "workspace.credential",
                        timeout=2,
                    )
                finally:
                    driver.navigation_release.set()
                    opened = opened_future.result(5)

        self.assertEqual(0, opened.returncode)
        self.assertEqual(1, queued.returncode)
        self.assertEqual(
            {
                "code": "queue_timeout",
                "detail": "request waited past the queue deadline without starting",
            },
            json.loads(queued.stdout)["error"],
        )
        self.assertEqual([], driver.closed_tabs)

    def test_queued_administrator_operation_does_not_stall_other_workspaces(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            first_path = root / "first.credential"
            second_path = root / "second.credential"
            first_secret = "44" * 32
            second_secret = "55" * 32
            for path, secret in (
                (first_path, first_secret),
                (second_path, second_secret),
            ):
                path.write_text(secret + "\n", encoding="utf-8")
                path.chmod(0o600)
            credentials = (
                WorkspaceCredential.create(
                    principal="first",
                    workspace_id="workspace-1",
                    credential=first_secret,
                ),
                WorkspaceCredential.create(
                    principal="second",
                    workspace_id="workspace-2",
                    credential=second_secret,
                ),
            )
            driver = FakeDriver()
            driver.block_navigation = True
            with (
                RunningBroker(self.broker(root, driver, credentials)),
                ThreadPoolExecutor(max_workers=1) as executor,
                socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection,
            ):
                opened_future = executor.submit(
                    self.run_cli,
                    root,
                    "open",
                    "https://example.test/slow",
                    "--json",
                    credential_path=first_path,
                )
                self.assertTrue(driver.navigation_started.wait(2))
                connection.settimeout(2)
                connection.connect(str(root / "broker.sock"))
                connection.sendall(
                    encode_frame(
                        {
                            "type": "hello",
                            "protocol": {"major": 1, "minors": [0]},
                            "role": "command",
                            "credential": self.admin_credential,
                        }
                    )
                )
                self.assertEqual("welcome", receive_message(connection)["type"])
                connection.sendall(
                    encode_frame(
                        {
                            "type": "request",
                            "request_id": "blocked-admin-close",
                            "operation": "admin.workspace.close",
                            "arguments": {
                                "workspace_id": "workspace-1",
                                "tabs": "close",
                                "queue_timeout_ms": 500,
                            },
                        }
                    )
                )
                self.assertEqual("accepted", receive_message(connection)["type"])
                try:
                    healthy = self.run_admin_cli(
                        root,
                        "workspace",
                        "close",
                        "workspace-2",
                        "--tabs",
                        "close",
                        "--queue-timeout",
                        "100ms",
                        "--json",
                    )
                    blocked = receive_message(connection)
                finally:
                    driver.navigation_release.set()
                    opened = opened_future.result(5)

        self.assertEqual(0, opened.returncode)
        self.assertEqual(0, healthy.returncode)
        self.assertEqual(
            {
                "type": "result",
                "request_id": "blocked-admin-close",
                "status": "failed",
                "error": {
                    "code": "queue_timeout",
                    "detail": "request waited past the queue deadline without starting",
                },
            },
            blocked,
        )

    def test_workspace_navigation_accepts_http_loopback_and_rejects_other_schemes_before_the_driver(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.seed_credential(root)
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver)):
                loopback = self.run_cli(root, "open", "http://127.0.0.1:8080/path")
                rejected = [
                    self.run_cli(root, "open", url)
                    for url in (
                        "about:blank",
                        "data:text/plain,hello",
                        "file:///etc/passwd",
                        "ftp://example.test/file",
                        "javascript:alert(1)",
                    )
                ]

        self.assertEqual(0, loopback.returncode)
        for completed in rejected:
            self.assertEqual(2, completed.returncode)
            self.assertIn("live-web: error:", completed.stderr)
        self.assertEqual(
            [("tab-1", "http://127.0.0.1:8080/path", "domcontentloaded")],
            driver.navigation_calls,
        )

    def test_owned_tab_lifecycle_and_override_preserve_the_selected_tab_without_activation(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.seed_credential(root)
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver)):
                initial = self.run_cli(root, "tab", "list", "--json")
                created = self.run_cli(
                    root, "tab", "new", "https://second.test/start", "--json"
                )
                selected = self.run_cli(root, "tab", "select", "tab-1", "--json")
                overridden = self.run_cli(
                    root,
                    "open",
                    "https://override.test/start",
                    "--tab",
                    "tab-2",
                    "--json",
                )
                current_url = self.run_cli(root, "get", "url", "--json")
                listed = self.run_cli(root, "tab", "list", "--json")

        self.assertEqual(
            {
                "tabs": [
                    {
                        "tab_id": "tab-1",
                        "url": "about:blank",
                        "title": "",
                        "current": True,
                    }
                ],
                "count": 1,
                "limit": 8,
            },
            json.loads(initial.stdout)["result"],
        )
        self.assertEqual("tab-2", json.loads(created.stdout)["result"]["tab_id"])
        self.assertEqual("tab-1", json.loads(selected.stdout)["result"]["tab_id"])
        self.assertEqual(0, overridden.returncode)
        self.assertEqual(
            {"url": "about:blank"}, json.loads(current_url.stdout)["result"]
        )
        listed_tabs = json.loads(listed.stdout)["result"]["tabs"]
        self.assertEqual(
            "tab-1", next(tab for tab in listed_tabs if tab["current"])["tab_id"]
        )
        self.assertEqual([], driver.activated_tabs)

    def test_foreign_tabs_are_hidden_from_every_workspace_tab_operation(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            first_path = root / "first.credential"
            second_path = root / "second.credential"
            first_secret = "44" * 32
            second_secret = "55" * 32
            for path, secret in (
                (first_path, first_secret),
                (second_path, second_secret),
            ):
                path.write_text(secret + "\n", encoding="utf-8")
                path.chmod(0o600)
            credentials = (
                WorkspaceCredential.create(
                    principal="first",
                    workspace_id="workspace-1",
                    credential=first_secret,
                ),
                WorkspaceCredential.create(
                    principal="second",
                    workspace_id="workspace-2",
                    credential=second_secret,
                ),
            )
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver, credentials)):
                first = self.run_cli(
                    root, "tab", "list", "--json", credential_path=first_path
                )
                second = self.run_cli(
                    root, "tab", "list", "--json", credential_path=second_path
                )
                foreign_results = [
                    self.run_cli(
                        root, *arguments, "--json", credential_path=second_path
                    )
                    for arguments in (
                        ("get", "url", "--tab", "tab-1"),
                        ("tab", "select", "tab-1"),
                        ("tab", "close", "tab-1"),
                    )
                ]

        self.assertEqual(
            "tab-1", json.loads(first.stdout)["result"]["tabs"][0]["tab_id"]
        )
        self.assertEqual(
            "tab-2", json.loads(second.stdout)["result"]["tabs"][0]["tab_id"]
        )
        for completed in foreign_results:
            self.assertEqual(1, completed.returncode)
            self.assertEqual("not_found", json.loads(completed.stdout)["error"]["code"])
        self.assertEqual([], driver.closed_tabs)

    def test_closing_the_last_owned_tab_immediately_creates_a_current_blank_tab(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.seed_credential(root)
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver)):
                self.run_cli(root, "tab", "list", "--json")
                closed = self.run_cli(root, "tab", "close", "tab-1", "--json")
                replacement_exists_after_close = set(driver.tabs)
                listed = self.run_cli(root, "tab", "list", "--json")

        self.assertEqual(0, closed.returncode)
        self.assertEqual(
            {"closed_tab_id": "tab-1", "current_tab_id": "tab-2"},
            json.loads(closed.stdout)["result"],
        )
        self.assertEqual({"tab-2"}, replacement_exists_after_close)
        replacement = json.loads(listed.stdout)["result"]["tabs"]
        self.assertEqual(
            [
                {
                    "tab_id": "tab-2",
                    "url": "about:blank",
                    "title": "",
                    "current": True,
                }
            ],
            replacement,
        )
        self.assertEqual(["tab-1"], driver.closed_tabs)

    def test_workspace_rejects_a_ninth_tab_without_calling_the_driver(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.seed_credential(root)
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver)):
                self.run_cli(root, "tab", "list", "--json")
                for _ in range(7):
                    created = self.run_cli(root, "tab", "new", "--json")
                    self.assertEqual(0, created.returncode)
                rejected = self.run_cli(root, "tab", "new", "--json")
                listed = self.run_cli(root, "tab", "list", "--json")

        self.assertEqual(1, rejected.returncode)
        self.assertEqual(
            {
                "code": "tab_limit_reached",
                "detail": "workspace already owns the maximum of 8 tabs",
            },
            json.loads(rejected.stdout)["error"],
        )
        self.assertEqual(8, len(driver.tabs))
        self.assertEqual(8, json.loads(listed.stdout)["result"]["count"])

    def test_popup_opened_during_tab_creation_warns_on_the_triggering_command(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.seed_credential(root)
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver)):
                self.run_cli(root, "tab", "list", "--json")
                for _ in range(6):
                    self.run_cli(root, "tab", "new", "--json")
                driver.popup_on_next_create_from = "tab-1"
                created = self.run_cli(root, "tab", "new", "--json")
                next_command = self.run_cli(root, "tab", "list", "--json")

        self.assertEqual(0, created.returncode)
        self.assertEqual("", created.stderr)
        self.assertEqual(
            [
                {
                    "code": "popup_closed_tab_limit",
                    "detail": "popup tab-9 from tab-1 was closed because workspace workspace-1 already owns 8 tabs",
                    "tab_id": "tab-9",
                    "opener_tab_id": "tab-1",
                    "limit": 8,
                }
            ],
            json.loads(created.stdout)["warnings"],
        )
        self.assertNotIn("warnings", json.loads(next_command.stdout))
        self.assertNotIn("tab-9", driver.tabs)

    def test_popups_inherit_owned_openers_and_unmatched_openerless_pages_are_unowned(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.seed_credential(root)
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver)) as running:
                self.run_cli(root, "tab", "list", "--json")
                openerless = asyncio.run_coroutine_threadsafe(
                    driver.emit_page(None), running.loop
                ).result(5)
                popup = asyncio.run_coroutine_threadsafe(
                    driver.emit_page("tab-1"), running.loop
                ).result(5)
                workspace_tabs = self.run_cli(root, "tab", "list", "--json")
                all_tabs = self.run_admin_cli(root, "tab", "list", "--json")

        self.assertEqual("tab-2", openerless.tab_id)
        self.assertEqual("tab-3", popup.tab_id)
        self.assertEqual(
            ["tab-1", "tab-3"],
            [
                tab["tab_id"]
                for tab in json.loads(workspace_tabs.stdout)["result"]["tabs"]
            ],
        )
        classified = {
            tab["tab_id"]: (tab["ownership"], tab.get("workspace_id"))
            for tab in json.loads(all_tabs.stdout)["result"]["tabs"]
        }
        self.assertEqual(
            {
                "tab-1": ("owned", "workspace-1"),
                "tab-2": ("unowned", None),
                "tab-3": ("owned", "workspace-1"),
            },
            classified,
        )

    def test_overflow_popups_close_and_report_a_workspace_warning(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.seed_credential(root)
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver)) as running:
                self.run_cli(root, "tab", "list", "--json")
                for _ in range(7):
                    self.run_cli(root, "tab", "new", "--json")
                first_popup = asyncio.run_coroutine_threadsafe(
                    driver.emit_page("tab-1"), running.loop
                ).result(5)
                plain = self.run_cli(root, "tab", "list")
                no_repeat = self.run_cli(root, "tab", "list")
                second_popup = asyncio.run_coroutine_threadsafe(
                    driver.emit_page("tab-1"), running.loop
                ).result(5)
                structured = self.run_cli(root, "tab", "list", "--json")

        self.assertNotIn(first_popup.tab_id, driver.tabs)
        self.assertNotIn(second_popup.tab_id, driver.tabs)
        self.assertEqual(0, plain.returncode)
        self.assertTrue(plain.stdout.startswith("tabs: 8/8\n"))
        self.assertIn("* tab-8\tabout:blank\n", plain.stdout)
        self.assertEqual(
            "popup_closed_tab_limit: popup tab-9 from tab-1 was closed because workspace workspace-1 already owns 8 tabs\n",
            plain.stderr,
        )
        self.assertEqual("", no_repeat.stderr)
        self.assertEqual(0, structured.returncode)
        self.assertEqual("", structured.stderr)
        output = json.loads(structured.stdout)
        self.assertEqual(8, output["result"]["count"])
        self.assertEqual(
            [
                {
                    "code": "popup_closed_tab_limit",
                    "detail": "popup tab-10 from tab-1 was closed because workspace workspace-1 already owns 8 tabs",
                    "tab_id": "tab-10",
                    "opener_tab_id": "tab-1",
                    "limit": 8,
                }
            ],
            output["warnings"],
        )

    def test_workspace_close_releases_or_closes_its_tracked_tabs(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            first_path = root / "first.credential"
            second_path = root / "second.credential"
            first_secret = "66" * 32
            second_secret = "77" * 32
            for path, secret in (
                (first_path, first_secret),
                (second_path, second_secret),
            ):
                path.write_text(secret + "\n", encoding="utf-8")
                path.chmod(0o600)
            credentials = (
                WorkspaceCredential.create(
                    principal="first",
                    workspace_id="workspace-1",
                    credential=first_secret,
                ),
                WorkspaceCredential.create(
                    principal="second",
                    workspace_id="workspace-2",
                    credential=second_secret,
                ),
            )
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver, credentials)):
                self.run_cli(root, "tab", "list", "--json", credential_path=first_path)
                self.run_cli(root, "tab", "list", "--json", credential_path=second_path)
                released = self.run_admin_cli(
                    root,
                    "workspace",
                    "close",
                    "workspace-1",
                    "--tabs",
                    "release",
                    "--json",
                )
                closed = self.run_admin_cli(
                    root,
                    "workspace",
                    "close",
                    "workspace-2",
                    "--tabs",
                    "close",
                    "--json",
                )
                remaining = self.run_admin_cli(root, "tab", "list", "--json")

        self.assertEqual(0, released.returncode)
        self.assertEqual(0, closed.returncode)
        self.assertEqual(
            [("workspace-1", "release"), ("workspace-2", "close")],
            driver.workspace_dispositions,
        )
        self.assertEqual(
            [
                {
                    "tab_id": "tab-1",
                    "url": "about:blank",
                    "title": "",
                    "ownership": "unowned",
                }
            ],
            json.loads(remaining.stdout)["result"]["tabs"],
        )

    def test_administrator_can_claim_release_and_close_unowned_tabs(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.seed_credential(root)
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver)) as running:
                self.run_cli(root, "tab", "list", "--json")
                openerless = asyncio.run_coroutine_threadsafe(
                    driver.emit_page(None), running.loop
                ).result(5)
                claimed = self.run_admin_cli(
                    root,
                    "tab",
                    "claim",
                    openerless.tab_id,
                    "workspace-1",
                    "--json",
                )
                released = self.run_admin_cli(root, "tab", "release", "tab-1", "--json")
                workspace_tabs = self.run_cli(root, "tab", "list", "--json")
                closed = self.run_admin_cli(root, "tab", "close", "tab-1", "--json")
                all_tabs = self.run_admin_cli(root, "tab", "list", "--json")

        self.assertEqual(
            {"tab_id": "tab-2", "workspace_id": "workspace-1"},
            json.loads(claimed.stdout)["result"],
        )
        self.assertEqual(
            {"tab_id": "tab-1", "ownership": "unowned"},
            json.loads(released.stdout)["result"],
        )
        self.assertEqual(
            [
                {
                    "tab_id": "tab-2",
                    "url": "https://popup.test/",
                    "title": "Popup",
                    "current": True,
                }
            ],
            json.loads(workspace_tabs.stdout)["result"]["tabs"],
        )
        self.assertEqual({"tab_id": "tab-1"}, json.loads(closed.stdout)["result"])
        self.assertEqual(
            ["tab-2"],
            [tab["tab_id"] for tab in json.loads(all_tabs.stdout)["result"]["tabs"]],
        )
        self.assertEqual(["tab-1"], driver.closed_tabs)

    def test_back_forward_and_reload_wait_for_dom_content_loaded(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.seed_credential(root)
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver)):
                opened = self.run_cli(root, "open", "https://example.test/start")
                back = self.run_cli(root, "back", "--json")
                forward = self.run_cli(root, "forward", "--json")
                reload = self.run_cli(root, "reload", "--json")

        self.assertEqual(0, opened.returncode)
        for completed in (back, forward, reload):
            self.assertEqual(0, completed.returncode)
            self.assertEqual("succeeded", json.loads(completed.stdout)["status"])
        self.assertEqual(
            [
                ("tab-1", "back", "domcontentloaded"),
                ("tab-1", "forward", "domcontentloaded"),
            ],
            driver.history_calls,
        )
        self.assertEqual([("tab-1", "domcontentloaded")], driver.reload_calls)


if __name__ == "__main__":
    unittest.main()
