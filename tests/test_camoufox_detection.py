from __future__ import annotations

import json
import os
import unittest
from collections.abc import Mapping
from pathlib import Path
from typing import cast

from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import (
    SMOKE_ENV,
    CamoufoxLiveHarness,
    snapshot_ref,
)


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox detection tests",
)
class CamoufoxDetectionTests(CamoufoxLiveHarness, unittest.TestCase):
    journaled = True

    def report_row(self, admin_path: Path) -> Mapping[str, object]:
        completed = self.admin_cli(admin_path, "detection", "report")
        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        rows = json.loads(completed.stdout)["result"]["rows"]
        self.assertEqual(1, len(rows))
        return cast("Mapping[str, object]", rows[0])

    def classes(self, admin_path: Path) -> dict[str, int]:
        return cast("dict[str, int]", self.report_row(admin_path)["classes"])

    def page_loads(self, admin_path: Path) -> list[Mapping[str, object]]:
        completed = self.admin_cli(admin_path, "logs", "--full")
        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        records = json.loads(completed.stdout)["result"]["records"]
        return [
            record
            for record in reversed(records)
            if record["event_type"] == "page.load"
        ]

    def test_loopback_fixtures_are_classified_once_per_committed_document(
        self,
    ) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            workspace_path = self.create_workspace(admin_path)

            self.workspace_result(workspace_path, "tab", "new", self.pages.index_url)
            self.assertEqual({"ok": 1}, self.classes(admin_path))
            row = self.report_row(admin_path)
            self.assertEqual("<loopback>", row["site"])
            self.assertEqual(1, row["loads"])

            self.workspace_result(workspace_path, "open", self.pages.challenge_url)
            self.assertEqual({"ok": 1, "challenge": 1}, self.classes(admin_path))
            self.assertEqual({"cloudflare": 1}, self.report_row(admin_path)["vendors"])
            challenge = self.page_loads(admin_path)[-1]
            self.assertEqual(
                ("challenge", "cloudflare", "cloudflare_challenge_title", 403),
                (
                    challenge["page_class"],
                    challenge["vendor"],
                    challenge["rule"],
                    challenge["http_status"],
                ),
            )

            self.workspace_result(workspace_path, "open", self.pages.linker_url)
            self.assertEqual({"ok": 2, "challenge": 1}, self.classes(admin_path))
            snapshot = self.workspace_result(workspace_path, "snapshot", "-i")
            link_ref = snapshot_ref(str(snapshot["content"]), 'link "Go next"')
            self.workspace_result(workspace_path, "click", f"@{link_ref}")
            self.workspace_result(workspace_path, "wait", "--text", "next")
            self.assertEqual(
                {"url": self.pages.next_url},
                self.workspace_result(workspace_path, "get", "url"),
            )
            self.assertEqual({"ok": 3, "challenge": 1}, self.classes(admin_path))

            self.workspace_result(workspace_path, "open", self.pages.redirect_url)
            self.assertEqual(
                {"url": self.pages.next_url},
                self.workspace_result(workspace_path, "get", "url"),
            )
            self.assertEqual({"ok": 4, "challenge": 1}, self.classes(admin_path))
            self.assertEqual(5, self.report_row(admin_path)["loads"])
            statuses = {load["http_status"] for load in self.page_loads(admin_path)}
            self.assertIn(403, statuses)
            self.assertLessEqual(statuses, {200, 304, 403})
            self.stop_browser(admin_path)


if __name__ == "__main__":
    unittest.main()
