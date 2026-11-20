from __future__ import annotations

import time
import unittest
from datetime import UTC, datetime, timedelta
from typing import cast

from betake.firefox_releases import FirefoxVersion, ReleaseLine, UpstreamRelease
from betake.security_hold import (
    AdvisoryVerdict,
    SecurityHold,
    WatchedRelease,
    WatchState,
    patched_build_hold,
    watch_state_path,
    write_watch_state,
)
from tests.broker_test_support import RunningBroker
from tests.in_process_broker import InProcessLiveHarness
from tests.live_engines import FIREFOX_BUILDS, Engine, engine_specific, firefox_config
from tests.live_support import (
    BROWSER_TIMEOUT_SECONDS,
)

EXPLOITED_FLAW = "CVE-2026-0001"


@engine_specific(
    Engine.FIREFOX_PATCHED, covered_by="tests/test_security_pause_broker.py"
)
class PatchedFirefoxSecurityPauseTests(InProcessLiveHarness, unittest.TestCase):
    def security_hold(self) -> SecurityHold | None:
        config = firefox_config(
            FIREFOX_BUILDS[self.engine.name],
            self.engine.browser_dir,
            self.browsing_settings(),
        )
        self.hold = patched_build_hold(config, self.root / "data", ReleaseLine.RAPID)
        return self.hold

    def write_state(self, *releases: WatchedRelease) -> None:
        write_watch_state(
            watch_state_path(self.root / "data"),
            WatchState(
                ReleaseLine.RAPID, releases, releases_checked_at=datetime.now(UTC)
            ),
        )

    def release(
        self,
        version: FirefoxVersion,
        days_ago: int,
        exploited: tuple[str, ...] = (),
    ) -> WatchedRelease:
        return WatchedRelease(
            UpstreamRelease(
                version, (datetime.now(UTC) - timedelta(days=days_ago)).date()
            ),
            AdvisoryVerdict.EXPLOITED if exploited else AdvisoryVerdict.NOT_EXPLOITED,
            advisory="mfsa2026-121",
            exploited=exploited,
        )

    def wait_for_security_stop(self) -> None:
        deadline = time.monotonic() + BROWSER_TIMEOUT_SECONDS
        while True:
            task = self.in_process._security_stop
            if task is not None and task.done():
                break
            if time.monotonic() > deadline:
                self.fail("the paused browser did not stop")
            time.sleep(0.05)
        self.assertEqual("stopped", self.in_process._browser_state.value)

    def test_an_exploited_release_pauses_the_patched_build_until_it_is_current(
        self,
    ) -> None:
        session = self.session_name("security")
        with RunningBroker(self.in_process_broker(), start_browser=False):
            assert self.hold is not None
            running = self.hold.running
            newer = FirefoxVersion.parse(f"{running}.1")
            self.write_state(self.release(running, 3))
            opened = self.session_result(session, "tab", "new", self.pages.index_url)
            current = self.session_result(session, "security", "status")

            self.write_state(
                self.release(running, 3),
                self.release(newer, 1, (EXPLOITED_FLAW,)),
            )
            refused = self.session_error(session, "tab", "list")
            self.wait_for_security_stop()
            self.assert_no_browser_left(self.root)
            paused = self.session_result(session, "security", "status")

            self.write_state(self.release(running, 3))
            resumed = self.session_result(session, "tab", "list")
            after = self.session_result(session, "security", "status")
            self.stop_browser()

        self.assertIn("tab_id", opened)
        self.assertEqual(str(running), current["running_version"])
        self.assertFalse(current["paused"])
        self.assertEqual([], current["unknown"])
        self.assertEqual("security_update_pending", refused["code"])
        self.assertEqual(
            f"the browser is waiting for a security update to Firefox {newer} "
            "because Mozilla reports a flaw it fixes as exploited in the wild; "
            "retry in about 60 minutes",
            refused["detail"],
        )
        self.assertTrue(paused["paused"])
        self.assertEqual("exploited_in_the_wild", paused["pause_reason"])
        self.assertEqual(str(newer), paused["newest_version"])
        self.assertEqual([EXPLOITED_FLAW], paused["exploited"])
        self.assertEqual(
            [{"tab_id": opened["tab_id"], "loaded": False}],
            [
                {"tab_id": tab["tab_id"], "loaded": tab.get("loaded", True)}
                for tab in cast("list[dict[str, object]]", resumed["tabs"])
            ],
        )
        self.assertFalse(after["paused"])


if __name__ == "__main__":
    unittest.main()
