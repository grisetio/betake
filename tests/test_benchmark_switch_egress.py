from __future__ import annotations

import json
import sqlite3
import tempfile
import unittest
from datetime import UTC, datetime, timedelta
from pathlib import Path

from benchmark.switch.egress import EGRESS_WINDOW, egress_counts

NOW = datetime(2026, 11, 20, 9, 0, tzinfo=UTC)


class EgressCountTests(unittest.TestCase):
    def journal(
        self, directory: str, rows: list[tuple[int, str, str, str, str | None]]
    ) -> Path:
        path = Path(directory) / "journal.sqlite3"
        connection = sqlite3.connect(path)
        connection.execute(
            "CREATE TABLE journal_events (timestamp_us INTEGER, event_type TEXT,"
            " site TEXT, page_class TEXT, vendor TEXT)"
        )
        connection.executemany("INSERT INTO journal_events VALUES (?,?,?,?,?)", rows)
        connection.commit()
        connection.close()
        return path

    def test_counts_protected_loads_and_pushback_in_the_last_two_days(self) -> None:
        def at(hours: float) -> int:
            return int((NOW - timedelta(hours=hours)).timestamp() * 1_000_000)

        with tempfile.TemporaryDirectory() as directory:
            path = self.journal(
                directory,
                [
                    (at(1), "page.load", "shop.example", "challenge", "datadome"),
                    (at(2), "page.load", "shop.example", "ok", None),
                    (at(3), "page.load", "news.example", "ok", None),
                    (at(4), "request.terminal", "shop.example", "ok", None),
                    (at(49), "page.load", "shop.example", "blocked", "akamai"),
                ],
            )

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

    def test_a_missing_or_unreadable_journal_is_recorded_as_such(self) -> None:
        self.assertEqual("not given", egress_counts(None, set(), NOW)["journal"])
        with tempfile.TemporaryDirectory() as directory:
            missing = Path(directory) / "absent.sqlite3"
            self.assertEqual(
                "unreadable", egress_counts(missing, set(), NOW)["journal"]
            )


if __name__ == "__main__":
    unittest.main()
