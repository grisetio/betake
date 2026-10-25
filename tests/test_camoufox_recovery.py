from __future__ import annotations

import json
import os
import socket
import unittest
from pathlib import Path
from typing import cast

from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import (
    SMOKE_ENV,
    CamoufoxLiveHarness,
    snapshot_ref,
)


def refused_loopback_url() -> str:
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    return f"http://127.0.0.1:{port}/"


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox recovery tests",
)
class CamoufoxRecoveryTests(CamoufoxLiveHarness, unittest.TestCase):
    def tab_ids(self, workspace_path: Path) -> list[str]:
        tabs = self.workspace_result(workspace_path, "tab", "list")["tabs"]
        return [
            cast("dict[str, str]", tab)["tab_id"] for tab in cast("list[object]", tabs)
        ]

    def browser_state(self, admin_path: Path) -> str:
        completed = self.admin_cli(admin_path, "status")
        return json.loads(completed.stdout)["result"]["browser_state"]

    def test_navigation_failures_are_typed_and_leave_the_browser_in_place(
        self,
    ) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        failing_urls = {
            "connection_refused": refused_loopback_url(),
            "name_not_resolved": "http://live-web-unresolvable.invalid/",
        }
        with RunningBroker(self.broker(), start_browser=False) as running:
            self.start_browser(admin_path)
            workspace_path = self.create_workspace(admin_path)
            self.workspace_result(workspace_path, "tab", "new", self.pages.index_url)
            tabs = self.tab_ids(workspace_path)
            generation = running.broker._browser_generation

            for reason, url in failing_urls.items():
                with self.subTest(reason=reason):
                    error = self.workspace_error(workspace_path, "open", url)

                    self.assertEqual("navigation_failed", error["code"])
                    self.assertIn(reason, cast("str", error["detail"]))
                    self.assertEqual(tabs, self.tab_ids(workspace_path))
                    self.assertEqual(generation, running.broker._browser_generation)
                    self.assertEqual("running", self.browser_state(admin_path))

            self.workspace_result(workspace_path, "open", self.pages.next_url)
            self.assertEqual(
                {"url": self.pages.next_url},
                self.workspace_result(workspace_path, "get", "url"),
            )
            self.assertEqual(tabs, self.tab_ids(workspace_path))
            self.assertEqual(generation, running.broker._browser_generation)
            self.stop_browser(admin_path)

    def test_select_and_check_reject_wrong_targets_without_recovery(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False) as running:
            self.start_browser(admin_path)
            workspace_path = self.create_workspace(admin_path)
            self.workspace_result(workspace_path, "tab", "new", self.pages.recovery_url)
            snapshot = cast(
                "str",
                self.workspace_result(workspace_path, "snapshot", "-i")["content"],
            )
            custom = snapshot_ref(snapshot, "Custom choice")
            native = snapshot_ref(snapshot, "Native choice")
            plain = snapshot_ref(snapshot, "Plain button")
            tabs = self.tab_ids(workspace_path)
            generation = running.broker._browser_generation

            custom_error = self.workspace_error(
                workspace_path, "select", f"@{custom}", "two"
            )
            check_error = self.workspace_error(workspace_path, "check", f"@{plain}")

            self.assertEqual("invalid_target", custom_error["code"])
            self.assertEqual("invalid_target", check_error["code"])
            self.assertEqual(generation, running.broker._browser_generation)
            self.assertEqual(tabs, self.tab_ids(workspace_path))
            self.assertEqual("running", self.browser_state(admin_path))

            self.assertEqual(
                {},
                self.workspace_result(workspace_path, "select", f"@{native}", "two"),
            )
            self.workspace_result(workspace_path, "wait", "--text", "selected-two")
            self.assertEqual(generation, running.broker._browser_generation)
            self.stop_browser(admin_path)


if __name__ == "__main__":
    unittest.main()
