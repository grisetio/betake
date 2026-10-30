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


class ChallengeHarness(CamoufoxLiveHarness):
    journaled = True

    def setUp(self) -> None:
        super().setUp()
        self.wall_clock = lambda: datetime(2026, 3, 1, 12, 0, 0, tzinfo=UTC)

    def loads_of_class(
        self, admin_path: Path, page_class: str
    ) -> list[Mapping[str, object]]:
        completed = self.admin_cli(admin_path, "logs", "--full")
        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        records = json.loads(completed.stdout)["result"]["records"]
        return [
            record
            for record in reversed(records)
            if record["event_type"] == "page.load"
            and record["page_class"] == page_class
        ]

    def challenge_loads(self, admin_path: Path) -> list[Mapping[str, object]]:
        return self.loads_of_class(admin_path, "challenge")

    def cooldown_sites(self, admin_path: Path) -> list[str]:
        completed = self.admin_cli(admin_path, "detection", "report")
        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        cooldowns = json.loads(completed.stdout)["result"]["cooldowns"]
        return [
            cooldown["site"] for cooldown in cast("list[dict[str, str]]", cooldowns)
        ]

    def refused_sites(self, admin_path: Path) -> list[str]:
        completed = self.admin_cli(admin_path, "detection", "report")
        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        refusals = json.loads(completed.stdout)["result"]["refusals"]
        return [refusal["site"] for refusal in cast("list[dict[str, str]]", refusals)]

    def seed_admin(self) -> Path:
        return seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox challenge tests",
)
class CamoufoxChallengeTests(ChallengeHarness, unittest.TestCase):
    challenge_wait_seconds = 3.0

    def test_an_automatic_check_that_clears_returns_the_cleared_page(self) -> None:
        admin_path = self.seed_admin()
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()

            opened = self.session_result(
                session, "open", self.pages.challenge_auto_clears_url
            )
            self.assertEqual("Welcome", opened["title"])
            self.assertIn("Welcome", str(self.session_result(session, "read")))
            self.session_result(session, "open", self.pages.index_url)
            self.assertEqual([], self.cooldown_sites(admin_path))
            [load] = self.challenge_loads(admin_path)
            self.assertEqual("cleared_automatically", load["challenge_outcome"])
            self.assertEqual("cloudflare_challenge_title", load["rule"])
            self.stop_browser(admin_path)

    def test_a_check_that_reloads_its_own_address_is_journaled_as_cleared(
        self,
    ) -> None:
        admin_path = self.seed_admin()
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()

            opened = self.session_result(
                session, "open", self.pages.challenge_cookie_clears_url
            )
            self.assertEqual("Welcome", opened["title"])
            self.assertEqual(
                self.pages.challenge_cookie_clears_url, opened["final_url"]
            )
            self.session_result(session, "open", self.pages.index_url)
            self.assertEqual([], self.cooldown_sites(admin_path))
            [load] = self.challenge_loads(admin_path)
            self.assertEqual(
                ("cloudflare_challenge_title", 403, "cleared_automatically"),
                (load["rule"], load["http_status"], load["challenge_outcome"]),
            )
            self.assertEqual([], self.loads_of_class(admin_path, "blocked"))
            self.stop_browser(admin_path)

    def test_an_automatic_check_that_never_clears_needs_a_human(self) -> None:
        admin_path = self.seed_admin()
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()

            error = self.session_error(session, "open", self.pages.challenge_url)
            self.assertEqual("challenge_needs_human", error["code"])
            self.assertEqual(
                "cloudflare automatic did not clear, needs a human; "
                f"<loopback> reopens at {REOPENS}",
                error["detail"],
            )
            refused = self.session_error(session, "open", self.pages.index_url)
            self.assertEqual("site_cooling_down", refused["code"])
            self.assertEqual(["<loopback>"], self.cooldown_sites(admin_path))
            [load] = self.challenge_loads(admin_path)
            self.assertEqual("unresolved", load["challenge_outcome"])
            self.stop_browser(admin_path)

    def test_a_checkbox_in_an_iframe_is_clicked_once_and_clears(self) -> None:
        admin_path = self.seed_admin()
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()

            opened = self.session_result(
                session, "open", self.pages.challenge_checkbox_clears_url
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
            self.session_result(session, "open", self.pages.index_url)
            self.assertEqual([], self.cooldown_sites(admin_path))
            [load] = self.challenge_loads(admin_path)
            self.assertEqual("cleared_by_click", load["challenge_outcome"])
            self.assertEqual("cloudflare_challenge_title", load["rule"])
            self.stop_browser(admin_path)

    def test_a_checkbox_that_reappears_is_not_clicked_again(self) -> None:
        admin_path = self.seed_admin()
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()

            error = self.session_error(
                session, "open", self.pages.challenge_checkbox_loop_url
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

    def test_a_blocked_page_fails_the_open_and_the_site_cools_down(self) -> None:
        admin_path = self.seed_admin()
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()

            error = self.session_error(
                session, "open", self.pages.challenge_ip_restricted_url
            )
            self.assertEqual("site_blocked", error["code"])
            self.assertEqual(
                "<loopback> blocked this load and offers nothing to solve; "
                f"automated navigation reopens at {REOPENS}",
                error["detail"],
            )
            refused = self.session_error(session, "open", self.pages.index_url)
            self.assertEqual("site_cooling_down", refused["code"])
            self.assertEqual(["<loopback>"], self.cooldown_sites(admin_path))
            [load] = self.loads_of_class(admin_path, "blocked")
            self.assertEqual(
                ("datadome_cookie_forbidden", 403), (load["rule"], load["http_status"])
            )
            self.stop_browser(admin_path)

    def test_a_page_refusing_ai_agents_stops_the_site_across_restarts(
        self,
    ) -> None:
        admin_path = self.seed_admin()
        refusal = {
            "code": "site_refuses_agents",
            "detail": "<loopback> refuses AI agents acting for a user, so "
            "live-web will not continue there; tell the user",
        }
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()

            error = self.session_error(
                session, "open", self.pages.challenge_agents_refused_url
            )
            self.assertEqual(refusal, error)
            again = self.session_error(session, "open", self.pages.index_url)
            self.assertEqual(refusal, again)
            self.assertEqual(["<loopback>"], self.refused_sites(admin_path))
            self.assertEqual([], self.cooldown_sites(admin_path))
            [load] = self.loads_of_class(admin_path, "refused")
            self.assertEqual(
                ("amazon_unauthorized_agent_text", 200),
                (load["rule"], load["http_status"]),
            )
            self.stop_browser(admin_path)
        requests = len(self.pages.challenge_requests())

        with RunningBroker(self.broker(), start_browser=False):
            after_restart = self.session_error(
                self.session_name(), "open", self.pages.challenge_cleared_url
            )

        self.assertEqual(refusal, after_restart)
        self.assertEqual(requests, len(self.pages.challenge_requests()))

    def test_an_article_quoting_an_agent_refusal_opens_normally(self) -> None:
        admin_path = self.seed_admin()
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()

            opened = self.session_result(
                session, "open", self.pages.challenge_agent_refusal_article_url
            )
            self.assertEqual("Amazon blocks Muse", opened["title"])
            self.session_result(session, "open", self.pages.index_url)
            self.assertEqual([], self.refused_sites(admin_path))
            self.assertEqual([], self.loads_of_class(admin_path, "refused"))
            self.stop_browser(admin_path)

    def test_a_post_titled_with_block_wording_is_journaled_as_a_suspect(
        self,
    ) -> None:
        admin_path = self.seed_admin()
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()

            opened = self.session_result(
                session, "open", self.pages.challenge_block_mention_url
            )
            self.assertEqual(
                "Sorry, you have been blocked - Community", opened["title"]
            )
            self.session_result(session, "open", self.pages.index_url)
            self.assertEqual([], self.cooldown_sites(admin_path))
            self.assertEqual([], self.loads_of_class(admin_path, "blocked"))
            flagged = [
                (load["page_flags"], load["http_status"])
                for load in self.loads_of_class(admin_path, "ok")
                if "page_flags" in load
            ]
            self.assertEqual([("cloudflare_blocked_text", 200)], flagged)
            self.stop_browser(admin_path)

    def test_a_puzzle_is_never_attempted_and_goes_to_the_human(self) -> None:
        admin_path = self.seed_admin()
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()

            error = self.session_error(session, "open", self.pages.challenge_puzzle_url)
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


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox challenge tests",
)
class CamoufoxTurnstileTests(ChallengeHarness, unittest.TestCase):
    challenge_wait_seconds = 8.0

    def test_a_turnstile_checkbox_out_of_reach_is_clicked_on_its_widget(
        self,
    ) -> None:
        admin_path = self.seed_admin()
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()

            opened = self.session_result(
                session, "open", self.pages.challenge_turnstile_clears_url
            )
            self.assertEqual(
                self.pages.challenge_cleared_url + "?from=turnstile",
                opened["final_url"],
            )
            self.assertEqual("Welcome", opened["title"])
            self.assertEqual(
                1, self.pages.challenge_requests().count("/challenge/turnstile-clicked")
            )
            self.session_result(session, "open", self.pages.index_url)
            self.assertEqual([], self.cooldown_sites(admin_path))
            [load] = self.challenge_loads(admin_path)
            self.assertEqual(
                ("cloudflare", "cleared_by_click"),
                (load["vendor"], load["challenge_outcome"]),
            )
            self.stop_browser(admin_path)

    def test_a_turnstile_that_never_clears_still_needs_a_human(self) -> None:
        admin_path = self.seed_admin()
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()

            error = self.session_error(
                session, "open", self.pages.challenge_turnstile_stuck_url
            )
            self.assertEqual("challenge_needs_human", error["code"])
            self.assertEqual(
                "cloudflare checkbox did not clear, needs a human; "
                f"<loopback> reopens at {REOPENS}",
                error["detail"],
            )
            self.assertEqual(
                1, self.pages.challenge_requests().count("/challenge/turnstile-clicked")
            )
            self.assertEqual(["<loopback>"], self.cooldown_sites(admin_path))
            [load] = self.challenge_loads(admin_path)
            self.assertEqual("unresolved", load["challenge_outcome"])
            self.stop_browser(admin_path)


if __name__ == "__main__":
    unittest.main()
