from __future__ import annotations

import json
import os
import unittest
from collections.abc import Mapping
from datetime import UTC, datetime
from pathlib import Path
from typing import cast

from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import SMOKE_ENV, CamoufoxLiveHarness

REOPENS = "2026-03-01T12:10:00Z"


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox challenge tests",
)
class CamoufoxChallengeTests(CamoufoxLiveHarness, unittest.TestCase):
    journaled = True
    challenge_wait_seconds = 3.0

    def setUp(self) -> None:
        super().setUp()
        self.wall_clock = lambda: datetime(2026, 3, 1, 12, 0, 0, tzinfo=UTC)

    def challenge_loads(self, admin_path: Path) -> list[Mapping[str, object]]:
        completed = self.admin_cli(admin_path, "logs", "--full")
        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        records = json.loads(completed.stdout)["result"]["records"]
        return [
            record
            for record in reversed(records)
            if record["event_type"] == "page.load"
            and record["page_class"] == "challenge"
        ]

    def cooldown_sites(self, admin_path: Path) -> list[str]:
        completed = self.admin_cli(admin_path, "detection", "report")
        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        cooldowns = json.loads(completed.stdout)["result"]["cooldowns"]
        return [
            cooldown["site"] for cooldown in cast("list[dict[str, str]]", cooldowns)
        ]

    def seed_admin(self) -> Path:
        return seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )

    def test_an_automatic_check_that_clears_returns_the_cleared_page(self) -> None:
        admin_path = self.seed_admin()
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            workspace_path = self.create_workspace(admin_path)

            opened = self.workspace_result(
                workspace_path, "open", self.pages.challenge_auto_clears_url
            )
            self.assertEqual("Welcome", opened["title"])
            self.assertIn("Welcome", str(self.workspace_result(workspace_path, "read")))
            self.workspace_result(workspace_path, "open", self.pages.index_url)
            self.assertEqual([], self.cooldown_sites(admin_path))
            [load] = self.challenge_loads(admin_path)
            self.assertEqual("cleared_automatically", load["challenge_outcome"])
            self.assertEqual("cloudflare_challenge_title", load["rule"])
            self.stop_browser(admin_path)

    def test_an_automatic_check_that_never_clears_needs_a_human(self) -> None:
        admin_path = self.seed_admin()
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            workspace_path = self.create_workspace(admin_path)

            error = self.workspace_error(
                workspace_path, "open", self.pages.challenge_url
            )
            self.assertEqual("challenge_needs_human", error["code"])
            self.assertEqual(
                "cloudflare automatic did not clear, needs a human; "
                f"<loopback> reopens at {REOPENS}",
                error["detail"],
            )
            refused = self.workspace_error(workspace_path, "open", self.pages.index_url)
            self.assertEqual("site_cooling_down", refused["code"])
            self.assertEqual(["<loopback>"], self.cooldown_sites(admin_path))
            [load] = self.challenge_loads(admin_path)
            self.assertEqual("unresolved", load["challenge_outcome"])
            self.stop_browser(admin_path)

    def test_a_checkbox_in_an_iframe_is_clicked_once_and_clears(self) -> None:
        admin_path = self.seed_admin()
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            workspace_path = self.create_workspace(admin_path)

            opened = self.workspace_result(
                workspace_path, "open", self.pages.challenge_checkbox_clears_url
            )
            self.assertEqual(
                self.pages.challenge_cleared_url + "?from=checkbox", opened["final_url"]
            )
            self.assertEqual("Welcome", opened["title"])
            self.assertEqual(
                1,
                self.pages.challenge_requests().count(
                    "/challenge/cleared?from=checkbox"
                ),
            )
            self.workspace_result(workspace_path, "open", self.pages.index_url)
            self.assertEqual([], self.cooldown_sites(admin_path))
            [load] = self.challenge_loads(admin_path)
            self.assertEqual("cleared_by_click", load["challenge_outcome"])
            self.assertEqual("cloudflare_challenge_title", load["rule"])
            self.stop_browser(admin_path)

    def test_a_checkbox_that_reappears_is_not_clicked_again(self) -> None:
        admin_path = self.seed_admin()
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            workspace_path = self.create_workspace(admin_path)

            error = self.workspace_error(
                workspace_path, "open", self.pages.challenge_checkbox_loop_url
            )
            self.assertEqual("challenge_needs_human", error["code"])
            self.assertEqual(
                "cloudflare checkbox did not clear, needs a human; "
                f"<loopback> reopens at {REOPENS}",
                error["detail"],
            )
            requests = self.pages.challenge_requests()
            self.assertEqual(1, requests.count("/challenge/checkbox-loop?round=2"))
            self.assertNotIn("/challenge/checkbox-loop?round=3", requests)
            self.assertEqual(["<loopback>"], self.cooldown_sites(admin_path))
            first = self.challenge_loads(admin_path)[0]
            self.assertEqual("unresolved", first["challenge_outcome"])
            self.stop_browser(admin_path)

    def test_a_puzzle_is_never_attempted_and_goes_to_the_human(self) -> None:
        admin_path = self.seed_admin()
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            workspace_path = self.create_workspace(admin_path)

            error = self.workspace_error(
                workspace_path, "open", self.pages.challenge_puzzle_url
            )
            self.assertEqual("challenge_needs_human", error["code"])
            self.assertEqual(
                "hcaptcha puzzle did not clear, needs a human; "
                f"<loopback> reopens at {REOPENS}",
                error["detail"],
            )
            self.assertNotIn(
                "/challenge/cleared?from=puzzle", self.pages.challenge_requests()
            )
            self.assertEqual(["<loopback>"], self.cooldown_sites(admin_path))
            [load] = self.challenge_loads(admin_path)
            self.assertEqual(
                ("hcaptcha", "unresolved"), (load["vendor"], load["challenge_outcome"])
            )
            self.stop_browser(admin_path)


if __name__ == "__main__":
    unittest.main()
