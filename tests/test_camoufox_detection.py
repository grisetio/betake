from __future__ import annotations

import json
import os
import unittest
from collections.abc import Mapping
from datetime import UTC, datetime, timedelta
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
    challenge_wait_seconds = 2.0
    tab_flags: tuple[str, ...] = ()

    def setUp(self) -> None:
        super().setUp()
        self.now = datetime(2026, 3, 1, 12, 0, 0, tzinfo=UTC)
        self.wall_clock = lambda: self.now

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

    def open_tab(self, session: str, *url: str) -> None:
        self.session_result(session, "tab", "new", *self.tab_flags, *url)
        tabs = cast(
            "list[Mapping[str, object]]",
            self.session_result(session, "tab", "list")["tabs"],
        )
        current = next(tab for tab in tabs if tab["current"])
        self.assertEqual(bool(self.tab_flags), current.get("private", False))

    def test_loopback_fixtures_are_classified_once_per_committed_document(
        self,
    ) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()

            self.open_tab(session, self.pages.index_url)
            self.assertEqual({"ok": 1}, self.classes(admin_path))
            row = self.report_row(admin_path)
            self.assertEqual("<loopback>", row["site"])
            self.assertEqual(1, row["loads"])

            unresolved = self.session_error(session, "open", self.pages.challenge_url)
            self.assertEqual("challenge_needs_human", unresolved["code"])
            self.assertEqual({"ok": 1, "challenge": 1}, self.classes(admin_path))
            self.assertEqual({"cloudflare": 1}, self.report_row(admin_path)["vendors"])
            self.now += timedelta(minutes=10)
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

            self.session_result(session, "open", self.pages.linker_url)
            self.assertEqual({"ok": 2, "challenge": 1}, self.classes(admin_path))
            snapshot = self.session_result(session, "snapshot", "-i")
            link_ref = snapshot_ref(str(snapshot["content"]), 'link "Go next"')
            self.session_result(session, "click", f"@{link_ref}")
            self.session_result(session, "wait", "--text", "next")
            self.assertEqual(
                {"url": self.pages.next_url},
                self.session_result(session, "get", "url"),
            )
            self.assertEqual({"ok": 3, "challenge": 1}, self.classes(admin_path))

            self.session_result(session, "open", self.pages.redirect_url)
            self.assertEqual(
                {"url": self.pages.next_url},
                self.session_result(session, "get", "url"),
            )
            self.assertEqual({"ok": 4, "challenge": 1}, self.classes(admin_path))
            self.assertEqual(5, self.report_row(admin_path)["loads"])
            statuses = {load["http_status"] for load in self.page_loads(admin_path)}
            self.assertIn(403, statuses)
            self.assertLessEqual(statuses, {200, 304, 403})
            self.stop_browser(admin_path)

    def test_a_challenge_fixture_opens_the_breaker_and_the_next_navigation_fails_fast(
        self,
    ) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()
            if self.tab_flags:
                self.open_tab(session)

            unresolved = self.session_error(session, "open", self.pages.challenge_url)
            self.assertEqual("challenge_needs_human", unresolved["code"])
            refused = self.session_error(session, "open", self.pages.index_url)
            self.assertEqual("site_cooling_down", refused["code"])
            self.assertEqual(
                "<loopback> is cooling down after a block or challenge; automated "
                "navigation reopens at 2026-03-01T12:10:00Z",
                refused["detail"],
            )
            self.assertEqual(
                "site_cooling_down",
                self.session_error(session, "reload")["code"],
            )
            self.assertEqual(
                [
                    {
                        "site": "<loopback>",
                        "level": 1,
                        "reopens_at": "2026-03-01T12:10:00Z",
                    }
                ],
                json.loads(self.admin_cli(admin_path, "detection", "report").stdout)[
                    "result"
                ]["cooldowns"],
            )

            self.now += timedelta(minutes=10)
            self.session_result(session, "open", self.pages.index_url)
            self.stop_browser(admin_path)


class CamoufoxPrivateDetectionTests(CamoufoxDetectionTests):
    tab_flags = ("--private",)


if __name__ == "__main__":
    unittest.main()
