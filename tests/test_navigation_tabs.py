from __future__ import annotations

import asyncio
import json
import os
import shutil
import subprocess
import tempfile
import threading
import unittest
from collections.abc import Awaitable, Callable
from pathlib import Path
from typing import Self

from live_web.authority import AdministratorCredential, WorkspaceCredential
from live_web.broker import Broker
from live_web.driver import DriverPageOpened, DriverTab


class FakeDriver:
    def __init__(self) -> None:
        self.tabs: dict[str, DriverTab] = {}
        self.next_tab = 1
        self.navigation_calls: list[tuple[str, str, str]] = []
        self.history_calls: list[tuple[str, str, str]] = []
        self.reload_calls: list[tuple[str, str]] = []
        self.closed_tabs: list[str] = []
        self.activated_tabs: list[str] = []
        self.workspace_dispositions: list[tuple[str, str]] = []
        self.page_opened_handler: Callable[[DriverPageOpened], Awaitable[None]] | None = None

    def set_page_opened_handler(
        self, handler: Callable[[DriverPageOpened], Awaitable[None]]
    ) -> None:
        self.page_opened_handler = handler

    async def emit_page(self, opener_tab_id: str | None) -> DriverTab:
        tab_id = f"tab-{self.next_tab}"
        self.next_tab += 1
        tab = DriverTab(tab_id, "https://popup.test/", "Popup")
        self.tabs[tab_id] = tab
        if self.page_opened_handler is None:
            raise RuntimeError("page-opened handler was not registered")
        await self.page_opened_handler(DriverPageOpened(tab, opener_tab_id))
        return tab

    async def create_tab(self, url: str | None = None) -> DriverTab:
        tab_id = f"tab-{self.next_tab}"
        self.next_tab += 1
        tab = DriverTab(tab_id, "about:blank", "")
        self.tabs[tab_id] = tab
        return tab

    async def navigate(
        self, tab_id: str, url: str, *, wait_until: str
    ) -> DriverTab:
        self.navigation_calls.append((tab_id, url, wait_until))
        tab = DriverTab(tab_id, url + "/final", "Final title")
        self.tabs[tab_id] = tab
        return tab

    async def traverse_history(
        self, tab_id: str, direction: str, *, wait_until: str
    ) -> DriverTab:
        self.history_calls.append((tab_id, direction, wait_until))
        return self.tabs[tab_id]

    async def reload(self, tab_id: str, *, wait_until: str) -> DriverTab:
        self.reload_calls.append((tab_id, wait_until))
        return self.tabs[tab_id]

    async def get_url(self, tab_id: str) -> str:
        return self.tabs[tab_id].url

    async def close_tab(self, tab_id: str) -> None:
        self.closed_tabs.append(tab_id)
        self.tabs.pop(tab_id)

    async def activate_tab(self, tab_id: str) -> None:
        self.activated_tabs.append(tab_id)

    async def dispose_workspace_tabs(
        self, workspace_id: str, tab_ids: tuple[str, ...], disposition: str
    ) -> None:
        self.workspace_dispositions.append((workspace_id, disposition))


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
        environment = os.environ.copy()
        environment["LIVE_WEB_SOCKET_PATH"] = str(root / "broker.sock")
        environment["LIVE_WEB_CREDENTIAL_PATH"] = str(
            credential_path or root / "workspace.credential"
        )
        executable = shutil.which("live-web")
        self.assertIsNotNone(executable)
        return subprocess.run(
            [executable or "live-web", *arguments],
            text=True,
            capture_output=True,
            env=environment,
            check=False,
        )

    def run_admin_cli(
        self, root: Path, *arguments: str
    ) -> subprocess.CompletedProcess[str]:
        credential_path = root / "admin.credential"
        credential_path.write_text(self.admin_credential + "\n", encoding="utf-8")
        credential_path.chmod(0o600)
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
        return subprocess.CompletedProcess(
            completed.args,
            completed.returncode,
            completed.stdout.removeprefix("^D\b\b").replace("\r\n", "\n"),
            completed.stderr.replace("\r\n", "\n"),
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

    def test_workspace_navigation_accepts_http_loopback_and_rejects_other_schemes_before_the_driver(self) -> None:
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

    def test_owned_tab_lifecycle_and_override_preserve_the_selected_tab_without_activation(self) -> None:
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
        self.assertEqual("tab-1", next(tab for tab in listed_tabs if tab["current"])["tab_id"])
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

        self.assertEqual("tab-1", json.loads(first.stdout)["result"]["tabs"][0]["tab_id"])
        self.assertEqual("tab-2", json.loads(second.stdout)["result"]["tabs"][0]["tab_id"])
        for completed in foreign_results:
            self.assertEqual(1, completed.returncode)
            self.assertEqual("not_found", json.loads(completed.stdout)["error"]["code"])
        self.assertEqual([], driver.closed_tabs)

    def test_closing_the_last_owned_tab_immediately_creates_a_current_blank_tab(self) -> None:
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

    def test_popups_inherit_owned_openers_and_unmatched_openerless_pages_are_unowned(self) -> None:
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
                self.run_cli(
                    root, "tab", "list", "--json", credential_path=first_path
                )
                self.run_cli(
                    root, "tab", "list", "--json", credential_path=second_path
                )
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
                released = self.run_admin_cli(
                    root, "tab", "release", "tab-1", "--json"
                )
                workspace_tabs = self.run_cli(root, "tab", "list", "--json")
                closed = self.run_admin_cli(
                    root, "tab", "close", "tab-1", "--json"
                )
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
        self.assertEqual(
            {"tab_id": "tab-1"}, json.loads(closed.stdout)["result"]
        )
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
        self.assertEqual(
            [("tab-1", "domcontentloaded")], driver.reload_calls
        )


if __name__ == "__main__":
    unittest.main()
