from __future__ import annotations

import json
import tempfile
import unittest
from datetime import UTC, datetime, timedelta
from pathlib import Path

from benchmark.switch.egress import EGRESS_WINDOW, egress_counts, record_egress
from benchmark.switch.safety import SafetyError
from benchmark.switch.store import EGRESS_FILE, RunStore
from benchmark.switch.trace import breaker_holds, read_rows, summarize
from live_web.page_classifier import PageClass
from live_web.site_pacing import SiteBreaker
from tests.switch_journal import JournalLoad, write_journal

NOW = datetime(2026, 11, 20, 9, 0, tzinfo=UTC)
AWKWARD: tuple[str, ...] = ("plain", "with space", "query?mode=rw", "hash#x", "pct%41")


def hours_ago(hours: float) -> datetime:
    return NOW - timedelta(hours=hours)


LOADS = (
    JournalLoad(hours_ago(49), "shop.example", PageClass.BLOCKED, "akamai"),
    JournalLoad(hours_ago(3), "news.example"),
    JournalLoad(hours_ago(2), "shop.example"),
    JournalLoad(hours_ago(1), "shop.example", PageClass.CHALLENGE, "datadome"),
)


class EgressCountTests(unittest.TestCase):
    def test_counts_protected_loads_and_pushback_in_the_last_two_days(self) -> None:
        for name in AWKWARD:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as directory:
                path = write_journal(Path(directory) / name, LOADS, now=NOW)

                counts = egress_counts(path, {"shop.example"}, NOW)

                self.assertEqual(
                    {
                        "window_hours": EGRESS_WINDOW.total_seconds() // 3600,
                        "journal": "read",
                        "page_loads": 3,
                        "protected_site_loads": 2,
                        "pushback_by_vendor": {"datadome": 1},
                    },
                    counts,
                )
                self.assertNotIn("shop.example", json.dumps(counts))
                self.assertEqual(
                    {path.name}, {item.name for item in path.parent.glob("*.sqlite3")}
                )

    def test_isolated_journals_at_awkward_paths_give_loads_times_and_breakers(
        self,
    ) -> None:
        for name in AWKWARD:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as directory:
                data_dir = Path(directory) / name
                reopens = int((NOW + timedelta(hours=1)).timestamp())
                write_journal(
                    data_dir,
                    LOADS,
                    {"shop.example": SiteBreaker(1, reopens)},
                    now=NOW,
                )

                loads = summarize(read_rows(data_dir), keep_loads=True).page_loads

                self.assertEqual(4, len(loads))
                self.assertEqual(
                    hours_ago(1).isoformat(timespec="microseconds"), loads[-1]["at"]
                )
                self.assertEqual(
                    {"shop.example": NOW + timedelta(hours=1)}, breaker_holds(data_dir)
                )

    def test_a_missing_or_unreadable_journal_is_recorded_as_such(self) -> None:
        self.assertEqual("not_given", egress_counts(None, set(), NOW)["journal"])
        with tempfile.TemporaryDirectory() as directory:
            missing = Path(directory) / "absent.sqlite3"
            self.assertEqual(
                "unreadable", egress_counts(missing, set(), NOW)["journal"]
            )
            self.assertFalse(missing.exists())

    def test_egress_records_pass_the_public_record_check(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            store = RunStore(Path(directory) / "run")
            record_egress(store, "B", 1, NOW, egress_counts(None, set(), NOW))
            with self.assertRaises(SafetyError):
                record_egress(store, "B", 2, NOW, {"journal": "/Users/someone/journal"})
            with self.assertRaises(SafetyError):
                record_egress(store, "B", 2, NOW, {"pushback_by_vendor": {"a b": 1}})

            self.assertEqual(
                [1], [record["round"] for record in store.records(EGRESS_FILE)]
            )


if __name__ == "__main__":
    unittest.main()
