from __future__ import annotations

import unittest

from benchmark.fixtures import FixtureSite, Visit
from benchmark.switch.trace import Row
from benchmark.timeline import timeline

STARTED = 1_000.0


class TimelineTests(unittest.TestCase):
    def test_orders_broker_requests_by_start_among_site_requests(self) -> None:
        rows = [
            Row(
                "request.terminal",
                operation="ref.click",
                timestamp_us=1_012_500_000,
                queue_us=100_000,
                execution_us=1_400_000,
            ),
            Row("page.load", timestamp_us=1_011_000_000),
            Row(
                "request.terminal",
                operation="page.read",
                error_code="browser_state_changed",
                timestamp_us=1_013_000_000,
                execution_us=200_000,
            ),
        ]
        visits = [Visit("GET", "/mail/message/x", at=1_015.25)]

        self.assertEqual(
            [
                {"at": 11.0, "ended": 12.5, "broker": "ref.click", "error_code": None},
                {
                    "at": 12.8,
                    "ended": 13.0,
                    "broker": "page.read",
                    "error_code": "browser_state_changed",
                },
                {"at": 15.25, "site": "GET /mail/message/x"},
            ],
            timeline(rows, visits, STARTED),
        )

    def test_the_site_stamps_each_request_when_it_arrives(self) -> None:
        site = FixtureSite()

        site.handle("GET", "/mail")

        (visit,) = site.visit_log()
        self.assertGreater(visit.at, 0)
        self.assertEqual(Visit("GET", "/mail"), visit)


if __name__ == "__main__":
    unittest.main()
