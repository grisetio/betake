from __future__ import annotations

import os
import unittest

from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import SMOKE_ENV, CamoufoxLiveHarness, snapshot_ref


@unittest.skipUnless(os.environ.get(SMOKE_ENV) == "1", f"set {SMOKE_ENV}=1")
class CamoufoxSessionTests(CamoufoxLiveHarness, unittest.TestCase):
    def test_two_sessions_open_and_read_their_own_pages_and_cannot_see_each_other(
        self,
    ) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            first = self.session_name("first")
            second = self.session_name("second")

            self.session_result(first, "open", self.pages.index_url)
            self.session_result(second, "open", self.pages.linker_url)

            self.assertEqual(
                "Fixture Index", self.session_result(first, "get", "title")["title"]
            )
            self.assertEqual(
                "Fixture Linker", self.session_result(second, "get", "title")["title"]
            )
            first_tabs = self.session_result(first, "tab", "list")["tabs"]
            second_tabs = self.session_result(second, "tab", "list")["tabs"]
            first_ids = {tab["tab_id"] for tab in first_tabs}
            second_ids = {tab["tab_id"] for tab in second_tabs}
            self.assertEqual(1, len(first_ids))
            self.assertEqual(1, len(second_ids))
            self.assertFalse(first_ids & second_ids)

            (first_tab_id,) = first_ids
            foreign_tab = self.session_error(
                second, "get", "url", "--tab", str(first_tab_id)
            )
            missing_tab = self.session_error(second, "get", "url", "--tab", "tab-999")
            self.assertEqual("not_found", foreign_tab["code"])
            self.assertEqual(missing_tab, foreign_tab)

            snapshot = self.session_result(first, "snapshot", "-i")
            first_ref = snapshot_ref(str(snapshot["content"]), "link")
            foreign_ref = self.session_error(second, "click", f"@{first_ref}")
            missing_ref = self.session_error(second, "click", "@e999999")
            self.assertEqual("not_found", foreign_ref["code"])
            self.assertEqual(missing_ref, foreign_ref)

            self.assertEqual(
                "Fixture Index", self.session_result(first, "get", "title")["title"]
            )
            self.assertEqual(
                "Fixture Linker", self.session_result(second, "get", "title")["title"]
            )

            self.stop_browser(admin_path)


if __name__ == "__main__":
    unittest.main()
