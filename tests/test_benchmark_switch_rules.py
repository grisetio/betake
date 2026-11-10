from __future__ import annotations

import sqlite3
import tempfile
import unittest
from dataclasses import replace
from datetime import UTC, datetime, timedelta
from pathlib import Path

from benchmark.switch.arms import BASELINE, CANDIDATE
from benchmark.switch.hard_tasks import HARD_TASKS, refuse_account_tasks
from benchmark.switch.plan import EXTRA_TRIALS, extension, pair_order, pending, schedule
from benchmark.switch.safety import (
    HOURLY_LOAD_LIMIT,
    REPOSITORY,
    Observation,
    SafetyError,
    Stop,
    StopRules,
    Visit,
    earliest_round,
    earliest_visit,
    public_record,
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
        control = target("control", Role.CONTROL, "none")
        good = replace(target("shop"), sentinel=True)
        self.assertEqual((control, good), approved_targets([], (control, good)))
        self.assertEqual((good,), approved_targets(["shop"], (control, good)))
        with self.assertRaises(TargetApprovalError):
            approved_targets(["other"], (control, good))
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
                approved_targets([], (bad, good))

    def test_an_approved_list_without_a_control_is_refused(self) -> None:
        with self.assertRaises(TargetApprovalError):
            approved_targets(["shop"], (replace(target("shop"), sentinel=True),))

    def test_an_approved_list_needs_exactly_one_sentinel(self) -> None:
        control = target("control", Role.CONTROL, "none")
        for sentinels in (0, 2):
            listed = (
                control,
                *(
                    replace(target(f"s{index}"), sentinel=True)
                    for index in range(sentinels)
                ),
            )
            with (
                self.subTest(sentinels=sentinels),
                self.assertRaises(TargetApprovalError),
            ):
                approved_targets([], listed)

    def test_nothing_that_needs_an_account_is_approved(self) -> None:
        control = target("control", Role.CONTROL, "none")
        sentinel = replace(target("shop"), sentinel=True)
        for signed_in in (
            replace(target("mail"), needs_account=True),
            target("verify", vendor="account"),
        ):
            with (
                self.subTest(target=signed_in.key),
                self.assertRaises(TargetApprovalError),
            ):
                approved_targets([], (control, sentinel, signed_in))
        task = replace(HARD_TASKS[0], needs_account=True)
        with self.assertRaises(SafetyError):
            refuse_account_tasks([HARD_TASKS[0], task])
        refuse_account_tasks(HARD_TASKS)

    def test_no_hard_task_types_into_a_page(self) -> None:
        self.assertEqual([], [task.target for task in HARD_TASKS if task.search_box])


def visit(started: datetime, site: str, vendor: str, seconds: float = 0) -> Visit:
    return Visit(started, started + timedelta(seconds=seconds), site, vendor)


class PacingTests(unittest.TestCase):
    def test_same_site_vendor_and_any_visit_gaps_run_from_the_visits_end(
        self,
    ) -> None:
        history = [visit(NOW, "a.example", "datadome", seconds=100)]
        end = NOW + timedelta(seconds=100)

        self.assertEqual(
            end + timedelta(seconds=150),
            earliest_visit(history, [], "a.example", "akamai", NOW),
        )
        self.assertEqual(
            end + timedelta(seconds=25),
            earliest_visit(history, [], "b.example", "datadome", NOW),
        )
        self.assertEqual(
            end + timedelta(seconds=20),
            earliest_visit(history, [], "b.example", "akamai", NOW),
        )
        self.assertEqual(
            end + timedelta(seconds=20),
            earliest_visit(history, [], "b.example", "none", NOW),
        )

    def test_a_broker_hold_delays_its_site(self) -> None:
        later = NOW + timedelta(hours=2)

        self.assertEqual(
            later,
            earliest_visit([], [], "a.example", "none", NOW, {"a.example": later}),
        )
        self.assertEqual(
            NOW, earliest_visit([], [], "b.example", "none", NOW, {"a.example": later})
        )

    def test_at_most_sixty_loads_in_any_hour(self) -> None:
        loads = [NOW + timedelta(seconds=index) for index in range(HOURLY_LOAD_LIMIT)]
        later = NOW + timedelta(seconds=HOURLY_LOAD_LIMIT + 30)

        allowed = earliest_visit([], loads, "new", "none", later)

        self.assertEqual(NOW + timedelta(hours=1), allowed)
        window = [at for at in loads if allowed - timedelta(hours=1) < at <= allowed]
        self.assertLess(len(window), HOURLY_LOAD_LIMIT)

    def test_rounds_are_three_hours_apart_by_elapsed_time(self) -> None:
        self.assertEqual(NOW, earliest_round([], NOW))
        self.assertEqual(
            NOW + timedelta(hours=3), earliest_round([NOW], NOW + timedelta(hours=1))
        )
        late = datetime(2026, 11, 9, 23, 0, tzinfo=UTC)
        self.assertEqual(
            late + timedelta(hours=3), earliest_round([late], late + timedelta(hours=2))
        )


def observed(
    key: str,
    outcome: VisitOutcome,
    *,
    role: Role = Role.PROTECTED,
    vendor: str | None = "datadome",
    round_index: int = 1,
    part: str = "B",
    at: datetime = NOW,
    sentinel: bool = False,
) -> Observation:
    return Observation(
        part, round_index, f"{key}.example", role, outcome, vendor, at, sentinel
    )


class StopRuleTests(unittest.TestCase):
    def test_a_block_retires_the_site_for_a_day(self) -> None:
        rules = StopRules()

        self.assertIs(
            Stop.RETIRE_SITE, rules.record(observed("shop", VisitOutcome.BLOCKED))
        )
        self.assertFalse(rules.available("shop.example", NOW + timedelta(hours=23)))
        self.assertTrue(rules.available("shop.example", NOW + timedelta(hours=24)))
        self.assertTrue(rules.available("other.example", NOW))

    def test_unknown_and_off_list_visits_retire_the_site_for_good(self) -> None:
        rules = StopRules()

        rules.record(observed("odd", VisitOutcome.UNKNOWN))
        rules.record(observed("wander", VisitOutcome.OFF_LIST))
        rules.record(observed("odd", VisitOutcome.BLOCKED))

        for site in ("odd.example", "wander.example"):
            self.assertFalse(rules.available(site, NOW + timedelta(days=30)))

    def test_challenges_from_two_observed_vendors_in_one_round_end_the_day(
        self,
    ) -> None:
        rules = StopRules()

        first = rules.record(observed("a", VisitOutcome.CHALLENGE))
        same = rules.record(observed("b", VisitOutcome.CHALLENGE))
        other_round = rules.record(
            observed("c", VisitOutcome.CHALLENGE, vendor="akamai", round_index=2)
        )
        other_part = rules.record(
            observed("c", VisitOutcome.CHALLENGE, vendor="akamai", part="C")
        )
        other = rules.record(observed("c", VisitOutcome.CHALLENGE, vendor="akamai"))

        self.assertEqual(
            [Stop.CONTINUE] * 4 + [Stop.END_DAY],
            [first, same, other_round, other_part, other],
        )
        self.assertFalse(rules.available("d.example", NOW + timedelta(hours=23)))
        self.assertTrue(rules.available("d.example", NOW + timedelta(hours=24)))

    def test_each_unattributed_site_counts_as_its_own_vendor(self) -> None:
        rules = StopRules()

        first = rules.record(observed("a", VisitOutcome.CHALLENGE, vendor=None))
        again = rules.record(observed("a", VisitOutcome.CHALLENGE, vendor="origin"))
        second = rules.record(
            observed("b", VisitOutcome.CHALLENGE, vendor="unattributed")
        )

        self.assertEqual(
            [Stop.CONTINUE, Stop.CONTINUE, Stop.END_DAY], [first, again, second]
        )

    def test_ending_the_day_holds_for_a_rolling_day(self) -> None:
        rules = StopRules()
        late = datetime(2026, 11, 9, 23, 30, tzinfo=UTC)

        rules.record(observed("s", VisitOutcome.CHALLENGE, role=Role.SEARCH, at=late))

        self.assertTrue(rules.held(late + timedelta(hours=1)))
        self.assertTrue(rules.held(late + timedelta(hours=23, minutes=59)))
        self.assertFalse(rules.held(late + timedelta(hours=24)))

    def test_any_search_challenge_ends_the_day(self) -> None:
        rules = StopRules()

        self.assertIs(
            Stop.END_DAY,
            rules.record(observed("s", VisitOutcome.CHALLENGE, role=Role.SEARCH)),
        )

    def test_a_control_block_holds_until_acknowledged_and_two_days_pass(self) -> None:
        rules = StopRules()

        self.assertIs(
            Stop.STOP_RUN,
            rules.record(observed("c", VisitOutcome.BLOCKED, role=Role.CONTROL)),
        )
        self.assertFalse(rules.available("x.example", NOW + timedelta(days=30)))
        rules.acknowledge("elsewhere.example")
        self.assertFalse(rules.available("x.example", NOW + timedelta(days=30)))
        rules.acknowledge("c.example")
        self.assertFalse(rules.available("x.example", NOW + timedelta(hours=47)))
        self.assertTrue(rules.available("x.example", NOW + timedelta(hours=48)))

    def test_a_challenged_sentinel_waits_three_times_then_ends_the_day(
        self,
    ) -> None:
        rules = StopRules()

        self.assertIs(
            Stop.CONTINUE, rules.record(observed("s", VisitOutcome.OK, sentinel=True))
        )
        stops = [
            rules.record(
                observed(
                    "s",
                    VisitOutcome.CHALLENGE,
                    sentinel=True,
                    at=NOW + index * timedelta(minutes=46),
                )
            )
            for index in range(4)
        ]

        self.assertEqual([Stop.SENTINEL_WAIT] * 3 + [Stop.END_DAY], stops)
        self.assertFalse(rules.available("x.example", NOW + timedelta(hours=4)))
        self.assertEqual({}, rules.challenged_vendors)

    def test_a_blocked_sentinel_retires_its_site_and_ends_the_day(self) -> None:
        rules = StopRules()

        stop = rules.record(observed("s", VisitOutcome.BLOCKED, sentinel=True))

        self.assertIs(Stop.END_DAY, stop)
        self.assertTrue(rules.retired_site("s.example", NOW + timedelta(hours=23)))
        self.assertTrue(rules.held(NOW + timedelta(hours=23)))


class PublicRecordTests(unittest.TestCase):
    def test_keeps_only_declared_fields_in_their_shapes(self) -> None:
        record = {
            "kind": "visit",
            "part": "B",
            "target": "shop-1",
            "site": "shop.example",
            "engine": "firefox-patched",
            "outcome": "off_list",
            "vendor": "datadome",
            "started": "2026-11-09T10:00:00.123456+00:00",
            "match": True,
            "error_codes": ["site_blocked"],
            "pushback_by_vendor": {"datadome": 2},
            "loads": 3,
            "open_seconds": 1.5,
            "page_class": None,
        }
        self.assertEqual(record, public_record(record))
        for bad in (
            {"title": "Shop"},
            {"site": "https://shop.example/item/1"},
            {"site": "Shop.example"},
            {"site": "shop.example/item"},
            {"vendor": "x" * 65},
            {"vendor": "data dome"},
            {"outcome": "ok?x=1"},
            {"target": "a@b"},
            {"part": "E"},
            {"started": "yesterday"},
            {"round": "1"},
            {"match": "yes"},
            {"error_codes": ["see www.shop.example"]},
            {"error_codes": {"a=b": 1}},
            {"pushback_by_vendor": {"datadome": "two"}},
            {"pushback_by_vendor": {"x&y": 1}},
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
