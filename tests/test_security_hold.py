from __future__ import annotations

import os
import stat
import tempfile
import unittest
from datetime import UTC, date, datetime, timedelta
from pathlib import Path

from betake.firefox_releases import FirefoxVersion, ReleaseLine, UpstreamRelease
from betake.protocol.warning_codes import SECURITY_UPDATE_PENDING
from betake.security_hold import (
    RELEASES_STALE_AFTER,
    TOLERANCE,
    AdvisoryVerdict,
    SecurityHold,
    UnknownSource,
    WarningReason,
    WatchedRelease,
    WatchState,
    WatchStateError,
    evaluate,
    parse_watch_state,
    watch_state_path,
    write_watch_state,
)

RELEASE_DAY = date(2026, 10, 27)
RELEASED_AT = datetime(2026, 10, 27, tzinfo=UTC)
RUNNING = FirefoxVersion.parse("158.0.1")


def watched(
    version: str,
    published_on: date = RELEASE_DAY,
    verdict: AdvisoryVerdict = AdvisoryVerdict.NOT_EXPLOITED,
    exploited: tuple[str, ...] = (),
) -> WatchedRelease:
    return WatchedRelease(
        UpstreamRelease(FirefoxVersion.parse(version), published_on),
        verdict,
        None if verdict is AdvisoryVerdict.UNKNOWN else "mfsa2026-118",
        exploited,
    )


def state(
    *releases: WatchedRelease,
    line: ReleaseLine = ReleaseLine.RAPID,
    checked_at: datetime | None = RELEASED_AT,
    releases_failed_at: datetime | None = None,
    advisories_failed_at: datetime | None = None,
) -> WatchState:
    return WatchState(
        line=line,
        releases=releases,
        releases_checked_at=checked_at,
        releases_failed_at=releases_failed_at,
        advisories_failed_at=advisories_failed_at,
    )


BEHIND = state(watched("158.0.1", date(2026, 10, 20)), watched("159.0"))
LAST_ESR = FirefoxVersion.parse("153.12")
END_OF_LIFE_AT = datetime(2027, 7, 13, tzinfo=UTC)


def end_of_life(checked_at: datetime, exploited: tuple[str, ...] = ()) -> WatchState:
    return state(
        watched("153.12", date(2027, 6, 15)),
        watched("175.2", date(2027, 6, 15)),
        watched(
            "175.3",
            END_OF_LIFE_AT.date(),
            AdvisoryVerdict.EXPLOITED if exploited else AdvisoryVerdict.NOT_EXPLOITED,
            exploited,
        ),
        line=ReleaseLine.ESR,
        checked_at=checked_at,
    )


class ToleranceTests(unittest.TestCase):
    def test_a_current_build_runs_with_the_full_tolerance(self) -> None:
        standing = evaluate(
            ReleaseLine.RAPID,
            FirefoxVersion.parse("159.0"),
            BEHIND,
            RELEASED_AT + timedelta(hours=5),
        )

        self.assertFalse(standing.warning_active)
        self.assertEqual(timedelta(0), standing.behind)
        self.assertEqual(TOLERANCE, standing.tolerance_left)
        self.assertEqual(frozenset(), standing.unknown)

    def test_a_late_build_runs_inside_the_tolerance(self) -> None:
        now = RELEASED_AT + timedelta(days=6, hours=23, minutes=59)

        standing = evaluate(ReleaseLine.RAPID, RUNNING, BEHIND, now)

        self.assertFalse(standing.warning_active)
        self.assertEqual(FirefoxVersion.parse("159.0"), standing.newest)
        self.assertEqual(RELEASED_AT, standing.behind_since)
        self.assertEqual(TOLERANCE - timedelta(minutes=1), standing.behind)
        self.assertEqual(timedelta(minutes=1), standing.tolerance_left)

    def test_a_late_build_warns_at_exactly_seven_days(self) -> None:
        standing = evaluate(
            ReleaseLine.RAPID,
            RUNNING,
            BEHIND,
            RELEASED_AT + TOLERANCE,
            state_current=True,
        )

        self.assertEqual(timedelta(days=7), TOLERANCE)
        self.assertIs(WarningReason.TOLERANCE_SPENT, standing.warning_reason)
        self.assertEqual(timedelta(0), standing.tolerance_left)

    def test_the_tolerance_runs_from_the_first_release_the_build_missed(self) -> None:
        missed_twice = state(
            watched("158.0.1", date(2026, 10, 13)),
            watched("158.0.2", date(2026, 10, 21)),
            watched("159.0"),
        )

        standing = evaluate(
            ReleaseLine.RAPID,
            RUNNING,
            missed_twice,
            datetime(2026, 10, 28, tzinfo=UTC),
        )

        self.assertEqual(datetime(2026, 10, 21, tzinfo=UTC), standing.behind_since)
        self.assertIs(WarningReason.TOLERANCE_SPENT, standing.warning_reason)

    def test_an_exploited_flaw_warns_at_once(self) -> None:
        exploited = state(
            watched("158.0.1", date(2026, 10, 20)),
            watched(
                "159.0",
                verdict=AdvisoryVerdict.EXPLOITED,
                exploited=("CVE-2024-9680",),
            ),
        )

        standing = evaluate(ReleaseLine.RAPID, RUNNING, exploited, RELEASED_AT)

        self.assertIs(WarningReason.EXPLOITED_IN_THE_WILD, standing.warning_reason)
        self.assertEqual(("CVE-2024-9680",), standing.exploited)
        self.assertEqual(TOLERANCE, standing.tolerance_left)

    def test_an_exploited_flaw_the_build_already_carries_does_not_warn(self) -> None:
        fixed = state(
            watched(
                "158.0.1",
                date(2026, 10, 20),
                AdvisoryVerdict.EXPLOITED,
                ("CVE-2024-9680",),
            )
        )

        standing = evaluate(ReleaseLine.RAPID, RUNNING, fixed, RELEASED_AT)

        self.assertFalse(standing.warning_active)

    def test_an_esr_build_ignores_older_esr_majors(self) -> None:
        esr = state(
            watched("153.5.1", date(2026, 10, 20)),
            watched("153.6", date(2026, 10, 27)),
            watched("115.44", date(2026, 10, 1)),
            line=ReleaseLine.ESR,
        )
        now = datetime(2026, 11, 3, tzinfo=UTC)

        on_branch = evaluate(ReleaseLine.ESR, FirefoxVersion.parse("153.5.1"), esr, now)
        current = evaluate(ReleaseLine.ESR, FirefoxVersion.parse("153.6"), esr, now)

        self.assertIs(WarningReason.TOLERANCE_SPENT, on_branch.warning_reason)
        self.assertEqual(FirefoxVersion.parse("153.6"), on_branch.newest)
        self.assertFalse(current.warning_active)

    def test_the_overlap_with_a_later_esr_major_changes_nothing(self) -> None:
        overlap = state(
            watched("153.12", date(2027, 6, 15)),
            watched("175.0", date(2027, 5, 18)),
            watched("175.2", date(2027, 6, 15)),
            line=ReleaseLine.ESR,
            checked_at=datetime(2027, 7, 1, tzinfo=UTC),
        )

        standing = evaluate(
            ReleaseLine.ESR,
            FirefoxVersion.parse("153.12"),
            overlap,
            datetime(2027, 7, 1, tzinfo=UTC),
        )

        self.assertFalse(standing.warning_active)
        self.assertEqual(FirefoxVersion.parse("153.12"), standing.newest)
        self.assertIsNone(standing.behind_since)
        self.assertEqual(TOLERANCE, standing.tolerance_left)

    def test_the_first_release_after_esr_end_of_life_starts_the_tolerance(
        self,
    ) -> None:
        ended = END_OF_LIFE_AT
        inside = evaluate(
            ReleaseLine.ESR,
            LAST_ESR,
            end_of_life(ended + TOLERANCE - timedelta(seconds=1)),
            ended + TOLERANCE - timedelta(seconds=1),
        )
        spent = evaluate(
            ReleaseLine.ESR,
            LAST_ESR,
            end_of_life(ended + TOLERANCE),
            ended + TOLERANCE,
        )

        self.assertFalse(inside.warning_active)
        self.assertEqual(ended, inside.behind_since)
        self.assertEqual(FirefoxVersion.parse("175.3"), inside.newest)
        self.assertEqual(timedelta(seconds=1), inside.tolerance_left)
        self.assertIs(WarningReason.TOLERANCE_SPENT, spent.warning_reason)
        self.assertIn("Firefox 175.3", str(spent.warning()["detail"]))

    def test_an_exploited_flaw_after_esr_end_of_life_warns_at_once(self) -> None:
        standing = evaluate(
            ReleaseLine.ESR,
            LAST_ESR,
            end_of_life(END_OF_LIFE_AT, exploited=("CVE-2027-0001",)),
            END_OF_LIFE_AT,
        )

        self.assertIs(WarningReason.EXPLOITED_IN_THE_WILD, standing.warning_reason)
        self.assertEqual(("CVE-2027-0001",), standing.exploited)
        self.assertEqual(timedelta(0), standing.behind)

    def test_the_warning_names_the_versions_reason_and_status_command(self) -> None:
        standing = evaluate(ReleaseLine.RAPID, RUNNING, BEHIND, RELEASED_AT + TOLERANCE)

        self.assertEqual(
            {
                "code": SECURITY_UPDATE_PENDING,
                "detail": (
                    "a security update to Firefox 159.0 is pending "
                    "(running 158.0.1) because the running build has been behind "
                    "for 7 days; betake security status shows it"
                ),
            },
            standing.warning(),
        )

    def test_status_reports_versions_hours_and_tolerance(self) -> None:
        standing = evaluate(
            ReleaseLine.RAPID, RUNNING, BEHIND, RELEASED_AT + timedelta(hours=30)
        )

        self.assertEqual(
            {
                "applies": True,
                "line": "rapid",
                "running_version": "158.0.1",
                "newest_version": "159.0",
                "behind_since": "2026-10-27T00:00:00+00:00",
                "hours_behind": 30.0,
                "tolerance_hours_left": 138.0,
                "warning": False,
                "warning_reason": None,
                "exploited": [],
                "unknown": ["releases"],
                "checked_at": "2026-10-27T00:00:00+00:00",
            },
            standing.status(),
        )


class UnknownStateTests(unittest.TestCase):
    def test_no_watch_state_is_unknown_and_does_not_warn(self) -> None:
        standing = evaluate(ReleaseLine.RAPID, RUNNING, None, RELEASED_AT)

        self.assertFalse(standing.warning_active)
        self.assertEqual(frozenset({UnknownSource.WATCH_STATE}), standing.unknown)
        self.assertIsNone(standing.newest)
        self.assertIsNone(standing.behind)
        self.assertIsNone(standing.status()["hours_behind"])

    def test_a_watch_state_for_the_other_line_is_unknown(self) -> None:
        standing = evaluate(ReleaseLine.ESR, RUNNING, BEHIND, RELEASED_AT + TOLERANCE)

        self.assertFalse(standing.warning_active)
        self.assertIn(UnknownSource.WATCH_STATE, standing.unknown)

    def test_failed_product_details_are_unknown_but_the_limit_still_runs(
        self,
    ) -> None:
        failed = state(
            watched("158.0.1", date(2026, 10, 20)),
            watched("159.0"),
            releases_failed_at=RELEASED_AT + TOLERANCE,
        )

        standing = evaluate(ReleaseLine.RAPID, RUNNING, failed, RELEASED_AT + TOLERANCE)

        self.assertIn(UnknownSource.RELEASES, standing.unknown)
        self.assertIs(WarningReason.TOLERANCE_SPENT, standing.warning_reason)

    def test_a_watcher_that_stopped_reporting_leaves_releases_unknown(self) -> None:
        now = RELEASED_AT + RELEASES_STALE_AFTER + timedelta(seconds=1)

        standing = evaluate(
            ReleaseLine.RAPID, FirefoxVersion.parse("159.0"), BEHIND, now
        )

        self.assertEqual(frozenset({UnknownSource.RELEASES}), standing.unknown)
        self.assertFalse(standing.warning_active)

    def test_an_unknown_advisory_is_reported_and_waits_for_the_limit(self) -> None:
        unread = state(
            watched("158.0.1", date(2026, 10, 20)),
            watched("159.0", verdict=AdvisoryVerdict.UNKNOWN),
        )

        inside = evaluate(ReleaseLine.RAPID, RUNNING, unread, RELEASED_AT)
        spent = evaluate(ReleaseLine.RAPID, RUNNING, unread, RELEASED_AT + TOLERANCE)

        self.assertEqual(frozenset({UnknownSource.ADVISORIES}), inside.unknown)
        self.assertFalse(inside.warning_active)
        self.assertIs(WarningReason.TOLERANCE_SPENT, spent.warning_reason)

    def test_a_failed_advisory_check_is_unknown_only_while_behind(self) -> None:
        failed = state(
            watched("158.0.1", date(2026, 10, 20)),
            watched("159.0"),
            advisories_failed_at=RELEASED_AT,
        )

        behind = evaluate(ReleaseLine.RAPID, RUNNING, failed, RELEASED_AT)
        current = evaluate(
            ReleaseLine.RAPID, FirefoxVersion.parse("159.0"), failed, RELEASED_AT
        )

        self.assertIn(UnknownSource.ADVISORIES, behind.unknown)
        self.assertNotIn(UnknownSource.ADVISORIES, current.unknown)


class WatchStateFileTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.data_dir = Path(directory.name) / "data"
        self.path = watch_state_path(self.data_dir)

    def test_the_state_lives_owner_only_in_the_data_directory(self) -> None:
        write_watch_state(self.path, BEHIND)

        self.assertEqual(self.data_dir / "security-watch.json", self.path)
        self.assertEqual(0o600, stat.S_IMODE(self.path.stat().st_mode))
        self.assertEqual(0o700, stat.S_IMODE(self.data_dir.stat().st_mode))
        self.assertEqual(BEHIND, parse_watch_state(self.path.read_bytes()))
        self.assertEqual(["security-watch.json"], os.listdir(self.data_dir))

    def test_a_write_replaces_the_state_in_one_step(self) -> None:
        write_watch_state(self.path, BEHIND)
        before = self.path.stat().st_ino

        write_watch_state(self.path, state(watched("159.0")))

        self.assertNotEqual(before, self.path.stat().st_ino)
        self.assertEqual(["security-watch.json"], os.listdir(self.data_dir))

    def test_corrupt_states_are_refused(self) -> None:
        for payload in (
            b"",
            b"{",
            b"[]",
            b'{"format": 2}',
            b'{"format": 1, "line": "rapid", "releases": [{"version": "x"}]}',
            (
                b'{"format": 1, "line": "rapid", "releases": ['
                b'{"version": "159.0", "published_on": "2026-10-27", '
                b'"verdict": "exploited", "advisory": "mfsa2026-118", "exploited": []}]}'
            ),
            (
                b'{"format": 1, "line": "rapid", "releases": [], '
                b'"releases_checked_at": "2026-10-27T00:00:00"}'
            ),
        ):
            with self.subTest(payload=payload), self.assertRaises(WatchStateError):
                parse_watch_state(payload)


class SecurityHoldTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.path = watch_state_path(Path(directory.name))

    def hold(self, version: str = "158.0.1") -> SecurityHold:
        return SecurityHold(self.path, version, ReleaseLine.RAPID)

    def test_a_missing_state_file_is_unknown(self) -> None:
        standing = self.hold().standing(RELEASED_AT + TOLERANCE)

        self.assertFalse(standing.warning_active)
        self.assertEqual(frozenset({UnknownSource.WATCH_STATE}), standing.unknown)

    def test_a_corrupt_state_file_without_a_known_release_is_unknown(self) -> None:
        self.path.write_bytes(b"{not json")

        standing = self.hold().standing(RELEASED_AT + TOLERANCE)

        self.assertFalse(standing.warning_active)
        self.assertIn(UnknownSource.WATCH_STATE, standing.unknown)

    def test_a_corrupt_state_file_keeps_a_known_overdue_release_warning(self) -> None:
        hold = self.hold()
        write_watch_state(self.path, BEHIND)
        self.assertFalse(hold.standing(RELEASED_AT).warning_active)

        self.path.write_bytes(b"{truncated")
        standing = hold.standing(RELEASED_AT + TOLERANCE)

        self.assertIs(WarningReason.TOLERANCE_SPENT, standing.warning_reason)
        self.assertIn(UnknownSource.WATCH_STATE, standing.unknown)

    def test_a_removed_state_file_keeps_a_known_exploited_release_warning(self) -> None:
        hold = self.hold()
        write_watch_state(
            self.path,
            state(
                watched(
                    "159.0", verdict=AdvisoryVerdict.EXPLOITED, exploited=("CVE-1",)
                )
            ),
        )
        self.assertTrue(hold.standing(RELEASED_AT).warning_active)

        self.path.unlink()

        self.assertIs(
            WarningReason.EXPLOITED_IN_THE_WILD,
            hold.standing(RELEASED_AT).warning_reason,
        )

    def test_a_new_state_is_read_as_soon_as_it_is_written(self) -> None:
        hold = self.hold()
        write_watch_state(self.path, state(watched("158.0.1")))
        self.assertFalse(hold.standing(RELEASED_AT).warning_active)

        write_watch_state(
            self.path,
            state(
                watched(
                    "159.0", verdict=AdvisoryVerdict.EXPLOITED, exploited=("CVE-1",)
                )
            ),
        )

        self.assertTrue(hold.standing(RELEASED_AT).warning_active)

    def test_promoting_the_new_build_clears_the_warning(self) -> None:
        write_watch_state(self.path, BEHIND)
        now = RELEASED_AT + TOLERANCE + timedelta(days=1)

        late = self.hold("158.0.1").standing(now)
        promoted = self.hold("159.0").standing(now)

        self.assertTrue(late.warning_active)
        self.assertFalse(promoted.warning_active)
        self.assertEqual(timedelta(0), promoted.behind)


if __name__ == "__main__":
    unittest.main()
