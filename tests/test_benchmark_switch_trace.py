from __future__ import annotations

import sqlite3
import tempfile
import unittest
from pathlib import Path

from benchmark.switch.trace import Row, read_rows, summarize


class TraceTests(unittest.TestCase):
    def rows(self) -> list[Row]:
        return [
            Row("request.terminal", "page.read", "succeeded", None, 1000, 499_000),
            Row("request.terminal", "element.click", "failed", "stale_ref", 0, 500_000),
            Row("request.terminal", "page.open", "failed", "browser_crashed", 0, 0),
            Row("browser.failed"),
            Row("page.load", site="127.0.0.1", page_class="ok"),
        ]

    def test_sums_broker_spans_and_counts_tool_faults_only(self) -> None:
        trace = summarize(self.rows())

        self.assertEqual(3, trace.requests)
        self.assertAlmostEqual(1.0, trace.tool_seconds)
        self.assertEqual({"stale_ref": 1, "browser_crashed": 1}, trace.error_codes)
        self.assertEqual(2, trace.tool_faults)

    def test_a_refused_agent_input_is_not_a_tool_fault(self) -> None:
        refused = Row(
            "driver.failure",
            "page.press",
            "failed",
            stage="target_validation",
            cause="invalid_target",
        )
        transport = Row(
            "driver.failure",
            "page.read",
            "failed",
            stage="transport",
            cause="engine_transport_failure",
        )

        trace = summarize([refused, transport])

        self.assertEqual(
            {"driver.refusal": 1, "driver.failure": 1}, dict(trace.fault_events)
        )
        self.assertEqual(1, trace.tool_faults)

    def test_reads_the_isolated_journal_read_only(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            data = Path(directory)
            (data / "journal").mkdir()
            path = data / "journal" / "operational-journal.sqlite3"
            connection = sqlite3.connect(path)
            connection.execute(
                "CREATE TABLE journal_events (sequence INTEGER, event_type TEXT,"
                " operation TEXT, outcome TEXT, error_code TEXT,"
                " queue_duration_us INTEGER, execution_duration_us INTEGER,"
                " site TEXT, page_class TEXT, vendor TEXT, challenge_outcome TEXT,"
                " diagnostic_stage TEXT, sanitized_cause TEXT, timestamp_us INTEGER)"
            )
            connection.execute(
                "INSERT INTO journal_events VALUES"
                " (1, 'request.terminal', 'page.read', 'succeeded', NULL, 5, 7,"
                " NULL, NULL, NULL, NULL, NULL, NULL, 1)"
            )
            connection.commit()
            connection.close()

            self.assertEqual(12, summarize(read_rows(data)).tool_seconds * 1e6)
            self.assertEqual([], read_rows(data / "missing"))


if __name__ == "__main__":
    unittest.main()
