from __future__ import annotations

import json
import re
import unittest
from datetime import UTC, datetime, timedelta
from typing import cast

from betake.protected_fs import replace_private_file
from tests.live_engines import (
    FIREFOX_BUILDS,
    Engine,
    engine_specific,
    firefox_config,
    parallel_live,
)
from tests.live_support import LiveHarness

EXPLOITED_FLAW = "CVE-2026-0001"
WATCH_STATE_NAME = "security-watch.json"
VERSION = re.compile(r"(?P<numbers>\d+(?:\.\d+)*)(?:esr)?")


def firefox_version(text: str) -> str:
    match = VERSION.fullmatch(text.strip())
    if match is None:
        raise ValueError(f"{text!r} is not a Firefox release version")
    numbers = [int(part) for part in match["numbers"].split(".")]
    while len(numbers) > 1 and numbers[-1] == 0:
        numbers.pop()
    shown = numbers if len(numbers) > 1 else [*numbers, 0]
    return ".".join(str(number) for number in shown)


@parallel_live
@engine_specific(
    Engine.FIREFOX_PATCHED,
    covered_by="boundary.broker.test_cases.BrokerCases.test_security_update_warns_when_tolerance_is_spent",
)
class PatchedFirefoxSecurityWarningTests(LiveHarness, unittest.TestCase):
    def running_version(self) -> str:
        config = firefox_config(
            FIREFOX_BUILDS[self.engine.name],
            self.engine.browser_dir,
            self.browsing_settings(),
        )
        return firefox_version(config.release.version)

    def write_state(self, *releases: dict[str, object]) -> None:
        state = {
            "format": 1,
            "line": "rapid",
            "releases_checked_at": datetime.now(UTC).isoformat(),
            "releases_failed_at": None,
            "advisories_failed_at": None,
            "releases": list(releases),
        }
        replace_private_file(
            self.data_dir / WATCH_STATE_NAME,
            (json.dumps(state, indent=2, sort_keys=True) + "\n").encode("utf-8"),
        )

    def release(
        self,
        version: str,
        days_ago: int,
        exploited: tuple[str, ...] = (),
    ) -> dict[str, object]:
        return {
            "version": version,
            "published_on": (
                (datetime.now(UTC) - timedelta(days=days_ago)).date().isoformat()
            ),
            "verdict": "exploited" if exploited else "not_exploited",
            "advisory": "mfsa2026-121",
            "exploited": list(exploited),
        }

    def session_payload(self, session: str, *arguments: str) -> dict[str, object]:
        completed = self.cli(session, *arguments, "--json")
        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        return cast("dict[str, object]", json.loads(completed.stdout))

    def test_an_exploited_release_warns_without_stopping_the_patched_build(
        self,
    ) -> None:
        session = self.session_name("security")
        with self.broker():
            running = self.running_version()
            newer = firefox_version(f"{running}.1")
            self.write_state(self.release(running, 3))
            opened = self.session_result(session, "tab", "new", self.pages.index_url)
            current = self.session_result(session, "security", "status")

            self.write_state(
                self.release(running, 3),
                self.release(newer, 1, (EXPLOITED_FLAW,)),
            )
            warned = self.session_payload(session, "tab", "list")
            repeated = self.session_payload(session, "tab", "list")
            status = self.session_result(session, "security", "status")

            self.write_state(self.release(running, 3))
            after_list = self.session_payload(session, "tab", "list")
            after = self.session_result(session, "security", "status")
            self.stop_broker()

        self.assertIn("tab_id", opened)
        self.assertEqual(running, current["running_version"])
        self.assertFalse(current["warning"])
        self.assertEqual([], current["unknown"])
        self.assertEqual("succeeded", warned["status"])
        self.assertEqual(
            [
                {
                    "code": "security_update_pending",
                    "detail": (
                        f"a security update to Firefox {newer} is pending "
                        f"(running {running}) because Mozilla reports a flaw "
                        "it fixes as exploited in the wild; "
                        "betake security status shows it"
                    ),
                }
            ],
            warned.get("warnings"),
        )
        self.assertEqual("succeeded", repeated["status"])
        self.assertNotIn("warnings", repeated)
        self.assertEqual(
            [{"tab_id": opened["tab_id"], "loaded": True}],
            [
                {"tab_id": tab["tab_id"], "loaded": tab.get("loaded", True)}
                for tab in cast(
                    "list[dict[str, object]]",
                    cast("dict[str, object]", warned["result"])["tabs"],
                )
            ],
        )
        self.assertTrue(status["warning"])
        self.assertEqual("exploited_in_the_wild", status["warning_reason"])
        self.assertEqual(newer, status["newest_version"])
        self.assertEqual([EXPLOITED_FLAW], status["exploited"])
        self.assertEqual("succeeded", after_list["status"])
        self.assertNotIn("warnings", after_list)
        self.assertFalse(after["warning"])


if __name__ == "__main__":
    unittest.main()
