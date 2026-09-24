"""Opt-in local-browser check of a protected failed-operation artifact.

Run with LIVE_WEB_CAMOUFOX_SMOKE=1 and LIVE_WEB_CAMOUFOX_BROWSER_DIR set.
"""

from __future__ import annotations

import json
import os
import unittest

from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import SMOKE_ENV, CamoufoxLiveHarness


@unittest.skipUnless(os.environ.get(SMOKE_ENV) == "1", f"set {SMOKE_ENV}=1")
class CamoufoxCaptureTests(CamoufoxLiveHarness, unittest.TestCase):
    def test_failed_read_persists_real_accessibility_artifact(self) -> None:
        admin = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin)
            workspace = self.create_workspace(admin)
            self.workspace_result(workspace, "tab", "new", self.pages.rich_url)
            started = self.admin_cli(
                admin,
                "diagnostics",
                "capture",
                "start",
                "--operation",
                "page.read",
                "--duration",
                "2m",
                "--next-failure",
            )
            self.assertEqual(0, started.returncode, started.stdout + started.stderr)
            self.assertIn("authenticated page data", started.stdout)
            error = self.workspace_error(workspace, "read", "@e999999")
            self.assertEqual("not_found", error["code"])
            artifacts = list((self.root / "capture").iterdir())
            self.assertEqual(1, len(artifacts))
            self.assertEqual(0o600, artifacts[0].stat().st_mode & 0o777)
            self.assertIn("Fixture Controls", artifacts[0].read_text())
            exported = self.admin_cli(admin, "logs", "export")
            self.assertNotIn("Fixture Controls", exported.stdout)
            status = self.admin_cli(admin, "diagnostics", "capture", "status")
            self.assertFalse(json.loads(status.stdout)["result"]["active"])
