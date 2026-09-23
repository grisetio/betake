"""Opt-in headed acceptance for administrator manual login.

Run with ``LIVE_WEB_MANUAL_LOGIN_CHECK=1`` to pause after the local HTTPS login
page opens. During the pause:

1. Confirm the browser shows "Local HTTPS Login" without a certificate warning.
2. Focus the password, address, and card fields. Confirm Firefox offers no saved
   passwords, form history, addresses, or payment data.
3. Enter dummy values, select "Sign in", and confirm Firefox offers no
   password-save prompt. Return to the terminal and press Enter.
"""

from __future__ import annotations

import json
import os
import unittest

from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import (
    BROWSER_TIMEOUT,
    SMOKE_ENV,
    CamoufoxLiveHarness,
    HttpsLoginFixture,
)

MANUAL_CHECK_ENV = "LIVE_WEB_MANUAL_LOGIN_CHECK"


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox manual-login test",
)
class CamoufoxManualLoginTests(CamoufoxLiveHarness, unittest.TestCase):
    ignore_https_errors = True
    login_page: HttpsLoginFixture

    def setUp(self) -> None:
        super().setUp()
        self.login_page = HttpsLoginFixture(self.root)

    def tearDown(self) -> None:
        self.login_page.close()
        super().tearDown()

    def test_public_manual_login_flow_against_local_https(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            workspace_path = self.create_workspace(admin_path)
            workspace_list = json.loads(
                self.admin_cli(admin_path, "workspace", "list").stdout
            )["result"]["workspaces"]
            self.assertEqual(1, len(workspace_list))
            workspace_id = str(workspace_list[0]["workspace_id"])
            started = self.admin_cli(
                admin_path, "browser", "start", "--timeout", BROWSER_TIMEOUT
            )
            self.assertEqual(0, started.returncode, started.stdout + started.stderr)

            login = self.admin_cli(
                admin_path,
                "login",
                self.login_page.login_url,
                "--timeout",
                BROWSER_TIMEOUT,
            )
            self.assertEqual(0, login.returncode, login.stdout + login.stderr)
            self.assertEqual("succeeded", json.loads(login.stdout)["status"])

            listed = self.admin_cli(admin_path, "tab", "list")
            self.assertEqual(0, listed.returncode, listed.stdout + listed.stderr)
            tabs = json.loads(listed.stdout)["result"]["tabs"]
            login_tabs = [
                tab for tab in tabs if tab.get("url") == self.login_page.login_url
            ]
            self.assertEqual(1, len(login_tabs), tabs)
            login_tab = login_tabs[0]
            self.assertEqual("Local HTTPS Login", login_tab["title"])
            self.assertEqual("unowned", login_tab["ownership"])
            self.assertNotIn("workspace_id", login_tab)
            tab_id = str(login_tab["tab_id"])

            if os.environ.get(MANUAL_CHECK_ENV) == "1":
                input("Complete the headed checklist, then press Enter: ")

            released = self.admin_cli(admin_path, "takeover", "release")
            self.assertEqual(0, released.returncode, released.stdout + released.stderr)
            self.assertEqual({}, json.loads(released.stdout)["result"])

            hidden = self.workspace_error(workspace_path, "get", "url", "--tab", tab_id)
            self.assertEqual("not_found", hidden["code"])

            claimed = self.admin_cli(admin_path, "tab", "claim", tab_id, workspace_id)
            self.assertEqual(0, claimed.returncode, claimed.stdout + claimed.stderr)
            visible = self.workspace_result(
                workspace_path, "get", "url", "--tab", tab_id
            )
            self.assertTrue(str(visible["url"]).startswith("https://127.0.0.1:"))

            released_tab = self.admin_cli(admin_path, "tab", "release", tab_id)
            self.assertEqual(
                0,
                released_tab.returncode,
                released_tab.stdout + released_tab.stderr,
            )
            hidden_again = self.workspace_error(
                workspace_path, "get", "url", "--tab", tab_id
            )
            self.assertEqual("not_found", hidden_again["code"])

            stopped = self.admin_cli(
                admin_path, "browser", "stop", "--timeout", BROWSER_TIMEOUT
            )
            self.assertEqual(0, stopped.returncode, stopped.stdout + stopped.stderr)


if __name__ == "__main__":
    unittest.main()
