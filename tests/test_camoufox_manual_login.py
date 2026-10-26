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
            session = self.session_name()
            self.start_browser(admin_path)
            self.session_result(session, "tab", "list")
            owned = [
                tab
                for tab in json.loads(self.admin_cli(admin_path, "tab", "list").stdout)[
                    "result"
                ]["tabs"]
                if tab["ownership"] == "owned"
            ]
            self.assertEqual(1, len(owned))
            session_id = str(owned[0]["session_id"])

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
            self.assertNotIn("session_id", login_tab)
            tab_id = str(login_tab["tab_id"])

            if os.environ.get(MANUAL_CHECK_ENV) == "1":
                input("Complete the headed checklist, then press Enter: ")

            released = self.admin_cli(admin_path, "takeover", "release")
            self.assertEqual(0, released.returncode, released.stdout + released.stderr)
            self.assertEqual({}, json.loads(released.stdout)["result"])

            hidden = self.session_error(session, "get", "url", "--tab", tab_id)
            self.assertEqual("not_found", hidden["code"])

            claimed = self.admin_cli(admin_path, "tab", "claim", tab_id, session_id)
            self.assertEqual(0, claimed.returncode, claimed.stdout + claimed.stderr)
            visible = self.session_result(
                session, "get", "url", "--tab", tab_id
            )
            self.assertTrue(str(visible["url"]).startswith("https://127.0.0.1:"))

            released_tab = self.admin_cli(admin_path, "tab", "release", tab_id)
            self.assertEqual(
                0,
                released_tab.returncode,
                released_tab.stdout + released_tab.stderr,
            )
            hidden_again = self.session_error(
                session, "get", "url", "--tab", tab_id
            )
            self.assertEqual("not_found", hidden_again["code"])

            self.stop_browser(admin_path)


if __name__ == "__main__":
    unittest.main()
