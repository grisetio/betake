from __future__ import annotations

import json
import unittest
from collections.abc import Mapping
from datetime import UTC, datetime, timedelta
from typing import cast

from tests.broker_test_support import RunningBroker
from tests.in_process_broker import InProcessLiveHarness
from tests.live_engines import engine_neutral, parallel_live, serial_live
from tests.live_support import (
    snapshot_ref,
)


@parallel_live
@engine_neutral
class LiveDetectionTests(InProcessLiveHarness, unittest.TestCase):
    journaled = True
    challenge_wait_seconds = 2.0
    tab_flags: tuple[str, ...] = ()

    def setUp(self) -> None:
        super().setUp()
        self.now = datetime(2026, 3, 1, 12, 0, 0, tzinfo=UTC)
        self.wall_clock = lambda: self.now

    def report_row(self, session: str) -> Mapping[str, object]:
        completed = self.cli(session, "detection", "report", "--json")
        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        rows = json.loads(completed.stdout)["result"]["rows"]
        self.assertEqual(1, len(rows))
        return cast("Mapping[str, object]", rows[0])

    def classes(self, session: str) -> dict[str, int]:
        return cast("dict[str, int]", self.report_row(session)["classes"])

    def page_loads(self, session: str) -> list[Mapping[str, object]]:
        completed = self.cli(session, "logs", "--full", "--json")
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
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()

            self.open_tab(session, self.pages.index_url)
            self.assertEqual({"ok": 1}, self.classes(session))
            row = self.report_row(session)
            self.assertEqual("<loopback>", row["site"])
            self.assertEqual(1, row["loads"])

            unresolved = self.session_error(session, "open", self.pages.challenge_url)
            self.assertEqual("challenge_needs_human", unresolved["code"])
            self.assertEqual({"ok": 1, "challenge": 1}, self.classes(session))
            self.assertEqual({"cloudflare": 1}, self.report_row(session)["vendors"])
            self.now += timedelta(minutes=10)
            challenge = self.page_loads(session)[-1]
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
            self.assertEqual({"ok": 2, "challenge": 1}, self.classes(session))
            snapshot = self.session_result(session, "snapshot", "-i")
            link_ref = snapshot_ref(str(snapshot["content"]), 'link "Go next"')
            self.session_result(session, "click", f"@{link_ref}")
            self.session_result(session, "wait", "--text", "next")
            self.assertEqual(
                {"url": self.pages.next_url},
                self.session_result(session, "get", "url"),
            )
            self.assertEqual({"ok": 3, "challenge": 1}, self.classes(session))

            self.session_result(session, "open", self.pages.redirect_url)
            self.assertEqual(
                {"url": self.pages.next_url},
                self.session_result(session, "get", "url"),
            )
            self.assertEqual({"ok": 4, "challenge": 1}, self.classes(session))
            self.assertEqual(5, self.report_row(session)["loads"])
            statuses = {load["http_status"] for load in self.page_loads(session)}
            self.assertIn(403, statuses)
            self.assertLessEqual(statuses, {200, 304, 403})
            self.stop_browser()

    def test_a_challenge_fixture_opens_the_breaker_and_the_next_navigation_fails_fast(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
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
                json.loads(self.cli(session, "detection", "report", "--json").stdout)[
                    "result"
                ]["cooldowns"],
            )

            self.now += timedelta(minutes=10)
            self.session_result(session, "open", self.pages.index_url)
            self.stop_browser()


@serial_live("launches a second private Firefox browser within request timeout")
class LivePrivateDetectionTests(LiveDetectionTests):
    tab_flags = ("--private",)


if __name__ == "__main__":
    unittest.main()
