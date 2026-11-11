from __future__ import annotations

import unittest
from pathlib import Path
from typing import Any
from unittest import mock

from tests.firefox_build_support import (
    BEHAVIOURS,
    CADENCE_INTERVAL_MS,
    CADENCE_MOVES,
    STOCK_CADENCE_FOLLOWS_THE_DISPLAY,
    cadence_problems,
)
from tests.test_firefox_patched_build import stock_problems

PATCHED_INTERVALS = ([8.34] * 5 + [8.32, 7.63, 9.03]) * 15


def cadence_report(
    intervals: list[float], coalesced: list[int] | None = None
) -> dict[str, Any]:
    counts = [1] * CADENCE_MOVES if coalesced is None else coalesced
    log = [{"type": "pointermove", "coalesced": count} for count in counts]
    log.insert(0, {"type": "pointerdown"})
    return {"page": {"idleFrames": intervals, "log": log}}


class CadenceCheckTests(unittest.TestCase):
    def test_the_patched_cadence_passes(self) -> None:
        self.assertEqual(cadence_problems(cadence_report(PATCHED_INTERVALS)), [])

    def test_moves_coalesced_into_fewer_events_still_count(self) -> None:
        coalesced = [1] * (CADENCE_MOVES - 6) + [2, 2, 2]

        self.assertEqual(
            cadence_problems(cadence_report(PATCHED_INTERVALS, coalesced)), []
        )

    def test_a_lost_move_fails(self) -> None:
        coalesced = [1] * (CADENCE_MOVES - 1)

        self.assertEqual(
            cadence_problems(cadence_report(PATCHED_INTERVALS, coalesced)),
            [f"{CADENCE_MOVES - 1} coalesced pointer moves for {CADENCE_MOVES} moves"],
        )

    def test_a_tenth_of_late_frames_still_passes(self) -> None:
        intervals = PATCHED_INTERVALS[:108] + [10.66] * 12

        self.assertEqual(cadence_problems(cadence_report(intervals)), [])

    def test_more_late_frames_fail_on_their_share(self) -> None:
        intervals = PATCHED_INTERVALS[:107] + [10.66] * 13

        self.assertEqual(
            cadence_problems(cadence_report(intervals)),
            [
                f"89% of 120 idle rAF intervals within 1.0 ms of {CADENCE_INTERVAL_MS:.2f} ms"
            ],
        )

    def test_the_stock_sixty_hertz_cadence_fails(self) -> None:
        problems = cadence_problems(cadence_report([16.66] * 120))

        self.assertEqual(problems[0], "idle rAF median 16.66 ms")
        self.assertEqual(len(problems), 3)

    def test_a_median_off_by_more_than_a_fifth_of_a_millisecond_fails(self) -> None:
        self.assertEqual(
            cadence_problems(
                cadence_report([interval + 0.22 for interval in PATCHED_INTERVALS])
            ),
            ["idle rAF median 8.56 ms"],
        )

    def test_a_strict_clock_fails_for_lacking_early_frames(self) -> None:
        self.assertEqual(
            cadence_problems(cadence_report([8.34] * 118 + [8.32, 8.35])),
            ["0 idle rAF intervals over 0.4 ms short"],
        )

    def test_no_frame_fails(self) -> None:
        self.assertIn("no idle rAF interval", cadence_problems(cadence_report([])))


class StockCadenceSkipTests(unittest.TestCase):
    cadence = next(b for b in BEHAVIOURS if b.patch_number == "0004")

    def stock(self, *readings: bool) -> tuple[mock.Mock, list[str]]:
        behaviour = mock.Mock(
            stock_follows_the_display=self.cadence.stock_follows_the_display
        )
        behaviour.run.return_value = ["idle rAF median 16.66 ms"]
        with mock.patch(
            "tests.test_firefox_patched_build.read_displays_asleep",
            side_effect=readings,
        ):
            return behaviour, stock_problems(
                self, behaviour, Path("Nightly.app"), enabled=True
            )

    def test_only_the_cadence_follows_the_display(self) -> None:
        self.assertEqual(
            [b.patch_number for b in BEHAVIOURS if b.stock_follows_the_display],
            ["0004"],
        )

    def test_the_stock_cadence_runs_while_every_display_sleeps(self) -> None:
        behaviour, problems = self.stock(True, True)

        behaviour.run.assert_called_once()
        self.assertEqual(problems, ["idle rAF median 16.66 ms"])

    def test_an_awake_display_skips_with_its_reason_before_launching(self) -> None:
        with self.assertRaises(unittest.SkipTest) as skipped:
            self.stock(False)

        self.assertEqual(str(skipped.exception), STOCK_CADENCE_FOLLOWS_THE_DISPLAY)

    def test_a_display_waking_during_the_run_skips_with_its_reason(self) -> None:
        with self.assertRaises(unittest.SkipTest) as skipped:
            self.stock(True, False)

        self.assertEqual(str(skipped.exception), STOCK_CADENCE_FOLLOWS_THE_DISPLAY)


if __name__ == "__main__":
    unittest.main()
