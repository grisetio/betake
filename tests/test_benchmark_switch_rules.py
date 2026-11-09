from __future__ import annotations

import sqlite3
import tempfile
import unittest
from datetime import UTC, datetime, timedelta
from pathlib import Path

from benchmark.switch.arms import BASELINE, CANDIDATE
from benchmark.switch.plan import EXTRA_TRIALS, extension, pair_order, pending, schedule
from benchmark.switch.safety import (
    HOURLY_LOAD_LIMIT,
    REPOSITORY,
    SafetyError,
    Stop,
    StopRules,
    Visit,
    earliest_round,
    earliest_visit,
    public_record,
    require_quiet_egress,
    results_outside_tree,
)
from benchmark.switch.safety import Outcome as VisitOutcome
from benchmark.switch.targets import (
    APPROVED_TARGETS,
    PROPOSED_TARGETS,
    Marker,
    MarkerKind,
    Role,
    Target,
    TargetApprovalError,
    approved_targets,
)
from benchmark.switch.trace import Attribution, Row, attribute, read_rows, summarize

NOW = datetime(2026, 11, 9, 10, 0, tzinfo=UTC)


class ScheduleTests(unittest.TestCase):
    def test_each_task_alternates_which_engine_goes_first(self) -> None:
        units = schedule("pi", ["a", "b"], range(1, 4))

        orders = [
            (unit.trial, unit.task, unit.engine) for unit in units if unit.task == "a"
        ]
        self.assertEqual(
            [
                (1, "a", CANDIDATE),
                (1, "a", BASELINE),
                (2, "a", BASELINE),
                (2, "a", CANDIDATE),
                (3, "a", CANDIDATE),
                (3, "a", BASELINE),
            ],
            orders,
        )
        self.assertEqual(12, len(units))
        self.assertNotEqual(pair_order(0, 1), pair_order(1, 1))

    def test_trials_run_round_by_round_across_tasks(self) -> None:
        units = schedule("pi", ["a", "b", "c"], range(1, 3))

        self.assertEqual([1] * 6 + [2] * 6, [unit.trial for unit in units])

    def test_pending_skips_finished_units_and_keeps_order(self) -> None:
        units = schedule("pi", ["a"], range(1, 3))

        left = pending(units, [units[0].key, units[2].key])

        self.assertEqual([units[1], units[3]], left)

    def test_discordant_tasks_get_five_more_trials_per_engine(self) -> None:
        units = extension("pi", ["a", "b", "c"], ["c", "a"], 3)

        self.assertEqual({"a", "c"}, {unit.task for unit in units})
        self.assertEqual(2 * 2 * EXTRA_TRIALS, len(units))
        self.assertEqual({4, 5, 6, 7, 8}, {unit.trial for unit in units})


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
        self.assertEqual((), trace.page_loads)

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

    def test_attribution_separates_tool_agent_and_timeout(self) -> None:
        faulty = summarize(self.rows())
        clean = summarize(self.rows()[:2])

        self.assertIs(Attribution.PASSED, attribute(True, False, faulty))
        self.assertIs(Attribution.TOOL, attribute(False, True, faulty))
        self.assertIs(Attribution.TIMEOUT, attribute(False, True, clean))
        self.assertIs(Attribution.AGENT, attribute(False, False, clean))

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
                " diagnostic_stage TEXT, sanitized_cause TEXT)"
            )
            connection.execute(
                "INSERT INTO journal_events VALUES"
                " (1, 'request.terminal', 'page.read', 'succeeded', NULL, 5, 7,"
                " NULL, NULL, NULL, NULL, NULL, NULL)"
            )
            connection.commit()
            connection.close()

            self.assertEqual(12, summarize(read_rows(data)).tool_seconds * 1e6)
            self.assertEqual([], read_rows(data / "missing"))


def target(key: str, role: Role = Role.PROTECTED, vendor: str = "datadome") -> Target:
    return Target(
        key,
        f"{key}.example",
        vendor,
        role,
        url=f"https://www.{key}.example/page",
        marker=Marker(MarkerKind.ROLE_COUNT, "link", 5),
    )


class TargetTests(unittest.TestCase):
    def test_nothing_is_approved_so_every_public_run_refuses(self) -> None:
        self.assertEqual((), APPROVED_TARGETS)
        with self.assertRaises(TargetApprovalError):
            approved_targets([])
        with self.assertRaises(TargetApprovalError):
            approved_targets(["mdn-reference"])

    def test_the_proposal_follows_the_report_and_excludes_amazon(self) -> None:
        self.assertEqual(16, len(PROPOSED_TARGETS))
        self.assertEqual(
            ["lacentrale-listing"],
            [item.key for item in PROPOSED_TARGETS if item.sentinel],
        )
        self.assertFalse(any("amazon" in str(item.site) for item in PROPOSED_TARGETS))
        self.assertTrue(all(item.url == "" for item in PROPOSED_TARGETS))

    def test_an_approved_list_must_name_https_pages_on_their_site_and_a_marker(
        self,
    ) -> None:
        good = target("shop")
        self.assertEqual((good,), approved_targets([], (good,)))
        self.assertEqual((good,), approved_targets(["shop"], (good,)))
        with self.assertRaises(TargetApprovalError):
            approved_targets(["other"], (good,))
        for bad in (
            Target("x", "x.example", "none", Role.CONTROL, url="http://x.example/"),
            Target("x", "x.example", "none", Role.CONTROL, url="https://y.example/"),
            Target("x", "x.example", "none", Role.CONTROL, url="https://x.example/"),
            Target(
                "x",
                "amazon.com",
                "none",
                Role.CONTROL,
                url="https://www.amazon.com/",
                marker=Marker(MarkerKind.ROLE_COUNT, "link"),
            ),
        ):
            with self.subTest(bad=bad), self.assertRaises(TargetApprovalError):
                approved_targets([], (bad,))


class PacingTests(unittest.TestCase):
    def test_same_site_vendor_and_any_visit_gaps_hold(self) -> None:
        history = [Visit(NOW, "a.example", "datadome", 1)]

        self.assertEqual(
            NOW + timedelta(seconds=150),
            earliest_visit(history, "a.example", "akamai", NOW),
        )
        self.assertEqual(
            NOW + timedelta(seconds=25),
            earliest_visit(history, "b.example", "datadome", NOW),
        )
        self.assertEqual(
            NOW + timedelta(seconds=20),
            earliest_visit(history, "b.example", "akamai", NOW),
        )
        self.assertEqual(
            NOW + timedelta(seconds=20),
            earliest_visit(history, "b.example", "none", NOW),
        )

    def test_at_most_sixty_loads_in_any_hour(self) -> None:
        history = [
            Visit(NOW + timedelta(seconds=index), f"s{index}", "none", 1)
            for index in range(HOURLY_LOAD_LIMIT)
        ]
        later = NOW + timedelta(seconds=HOURLY_LOAD_LIMIT + 30)

        allowed = earliest_visit(history, "new", "none", later)

        self.assertEqual(NOW + timedelta(hours=1), allowed)
        window = [
            visit
            for visit in history
            if allowed - timedelta(hours=1) < visit.at <= allowed
        ]
        self.assertLess(len(window), HOURLY_LOAD_LIMIT)

    def test_rounds_on_one_day_are_three_hours_apart(self) -> None:
        self.assertEqual(NOW, earliest_round([], NOW))
        self.assertEqual(
            NOW + timedelta(hours=3), earliest_round([NOW], NOW + timedelta(hours=1))
        )
        tomorrow = NOW + timedelta(days=1)
        self.assertEqual(tomorrow, earliest_round([NOW], tomorrow))

    def test_the_egress_must_have_been_quiet_for_two_days(self) -> None:
        with self.assertRaises(SafetyError):
            require_quiet_egress(None, NOW)
        with self.assertRaises(SafetyError):
            require_quiet_egress(NOW - timedelta(hours=47), NOW)
        require_quiet_egress(NOW - timedelta(hours=48), NOW)


class StopRuleTests(unittest.TestCase):
    def test_a_block_retires_the_site_for_a_day(self) -> None:
        rules = StopRules()
        site = target("shop")

        self.assertIs(
            Stop.RETIRE_SITE, rules.record(site, 1, VisitOutcome.BLOCKED, NOW)
        )
        self.assertFalse(rules.available(site, NOW + timedelta(hours=23)))
        self.assertTrue(rules.available(site, NOW + timedelta(hours=24)))
        self.assertTrue(rules.available(target("other"), NOW))

    def test_challenges_from_two_vendors_in_one_round_end_the_day(self) -> None:
        rules = StopRules()

        first = rules.record(target("a"), 1, VisitOutcome.CHALLENGE, NOW)
        same = rules.record(target("b"), 1, VisitOutcome.CHALLENGE, NOW)
        other = rules.record(
            target("c", vendor="akamai"), 1, VisitOutcome.CHALLENGE, NOW
        )

        self.assertEqual(
            [Stop.CONTINUE, Stop.CONTINUE, Stop.END_DAY], [first, same, other]
        )
        self.assertFalse(rules.available(target("d"), NOW + timedelta(hours=1)))
        self.assertTrue(rules.available(target("d"), NOW + timedelta(days=1)))

    def test_any_search_challenge_ends_the_day(self) -> None:
        rules = StopRules()

        self.assertIs(
            Stop.END_DAY,
            rules.record(target("s", Role.SEARCH), 1, VisitOutcome.CHALLENGE, NOW),
        )

    def test_a_control_block_stops_the_run_for_two_days(self) -> None:
        rules = StopRules()

        self.assertIs(
            Stop.STOP_RUN,
            rules.record(target("c", Role.CONTROL), 1, VisitOutcome.BLOCKED, NOW),
        )
        self.assertFalse(rules.available(target("x"), NOW + timedelta(hours=47)))
        self.assertTrue(rules.available(target("x"), NOW + timedelta(hours=48)))

    def test_a_challenged_sentinel_waits_three_times_then_abandons_the_day(
        self,
    ) -> None:
        rules = StopRules()

        self.assertEqual(timedelta(0), rules.sentinel(VisitOutcome.OK, NOW))
        waits = [rules.sentinel(VisitOutcome.CHALLENGE, NOW) for _ in range(4)]

        self.assertEqual([timedelta(minutes=45)] * 3 + [None], waits)
        self.assertFalse(rules.available(target("x"), NOW))


class PublicRecordTests(unittest.TestCase):
    def test_keeps_only_declared_fields_without_page_data(self) -> None:
        record = {
            "target": "shop",
            "site": "shop.example",
            "engine": "camoufox",
            "outcome": "ok",
            "marker": True,
            "error_codes": ["site_blocked"],
        }
        self.assertEqual(record, public_record(record))
        for bad in (
            {"title": "Shop"},
            {"site": "https://shop.example/item/1"},
            {"vendor": "x" * 65},
            {"error_codes": ["see www.shop.example"]},
        ):
            with self.subTest(bad=bad), self.assertRaises(SafetyError):
                public_record(bad)

    def test_results_must_live_outside_the_repository(self) -> None:
        with self.assertRaises(SafetyError):
            results_outside_tree(REPOSITORY / ".work" / "results")
        with tempfile.TemporaryDirectory() as directory:
            self.assertEqual(
                Path(directory).resolve(), results_outside_tree(Path(directory))
            )


if __name__ == "__main__":
    unittest.main()
