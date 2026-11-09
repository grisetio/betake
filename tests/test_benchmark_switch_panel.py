from __future__ import annotations

import io
import json
import tempfile
import unittest
from collections import Counter, defaultdict
from collections.abc import Callable, Mapping
from contextlib import ExitStack, redirect_stderr
from datetime import UTC, datetime, timedelta
from itertools import pairwise
from pathlib import Path
from unittest import mock

from benchmark.switch.cli import main
from benchmark.switch.client import Reply
from benchmark.switch.ledger import (
    Kind,
    PublicLedger,
    ledger_violations,
    moment,
    of_kind,
    orphan_intents,
)
from benchmark.switch.panel import (
    GENTLE_ROUND,
    Panel,
    PlannedVisit,
    VisitResult,
    classify,
    hard_site_evidence,
    panel_rounds,
    ref_counts,
)
from benchmark.switch.public import PublicRun, Status
from benchmark.switch.safety import (
    AFTER_VISIT_GAP,
    SAME_SITE_GAP,
    SENTINEL_WAIT,
    Outcome,
    SafetyError,
)
from benchmark.switch.store import EGRESS_FILE, VISITS_FILE, RunStore
from benchmark.switch.targets import Marker, MarkerKind, Role, Target

A = "camoufox"
B = "firefox-patched"
START = datetime(2026, 11, 20, 9, 0, tzinfo=UTC)


def target(
    key: str,
    vendor: str = "datadome",
    role: Role = Role.PROTECTED,
    sentinel: bool = False,
) -> Target:
    return Target(
        key,
        f"{key}.example",
        vendor,
        role,
        sentinel=sentinel,
        url=f"https://{key}.example/page",
        marker=Marker(MarkerKind.ROLE_COUNT, "article", 3),
    )


SENTINEL = target("sentinel", sentinel=True)
CONTROL = target("control", "none", role=Role.CONTROL)
NEWS = target("news", "consent", role=Role.CONSENT)
SHOP = target("shop", "akamai")
SEARCH = target("search", "google", role=Role.SEARCH)
TARGETS = (SENTINEL, CONTROL, SHOP, SEARCH)


class FakeClock:
    def __init__(self) -> None:
        self.time = START

    def now(self) -> datetime:
        return self.time

    def sleep(self, seconds: float) -> None:
        self.time += timedelta(seconds=seconds)


class Interrupted(RuntimeError):
    pass


def load(
    site: str,
    page_class: str,
    outcome: str | None = None,
    vendor: str | None = "datadome",
) -> dict[str, str | None]:
    return {
        "site": site,
        "page_class": page_class,
        "vendor": vendor,
        "challenge_outcome": outcome,
    }


class ScheduleTests(unittest.TestCase):
    def test_round_zero_visits_every_approved_gentle_target_whatever_is_chosen(
        self,
    ) -> None:
        approved = (*TARGETS, NEWS)
        gentle = panel_rounds((SHOP,), approved, rounds=4)[0]

        self.assertEqual(
            {(key, engine) for key in ("control", "news") for engine in (A, B)},
            {(visit.target.key, visit.engine.value) for visit in gentle},
        )
        self.assertEqual({GENTLE_ROUND}, {visit.round_index for visit in gentle})

    def test_each_round_opens_on_the_approved_sentinel_and_pairs_every_target(
        self,
    ) -> None:
        rounds = panel_rounds((CONTROL, SHOP, SEARCH), TARGETS, rounds=4)

        self.assertEqual(5, len(rounds))
        for visits in rounds[1:]:
            self.assertTrue(visits[0].sentinel)
            self.assertEqual("sentinel", visits[0].target.key)
            scored = Counter(
                (visit.target.key, visit.engine.value)
                for visit in visits
                if not visit.sentinel
            )
            self.assertEqual(
                {
                    (key, engine)
                    for key in ("control", "shop", "search")
                    for engine in (A, B)
                },
                set(scored),
            )
            self.assertEqual({1}, set(scored.values()))

    def test_the_first_engine_alternates_within_and_across_rounds(self) -> None:
        rounds = panel_rounds(TARGETS, TARGETS, rounds=2)

        firsts = [
            [visit.engine.value for visit in visits[1::2]] for visits in rounds[1:]
        ]
        self.assertEqual([B, A, B], firsts[0])
        self.assertEqual([A, B, A], firsts[1])
        self.assertEqual(rounds, panel_rounds(TARGETS, TARGETS, rounds=2))

    def test_more_rounds_than_decided_are_refused(self) -> None:
        with self.assertRaises(SafetyError):
            panel_rounds(TARGETS, TARGETS, rounds=5)


class ClassifyTests(unittest.TestCase):
    def test_reads_the_final_load_wherever_it_landed(self) -> None:
        loads = [
            load("shop.example", "ok", vendor="akamai"),
            load("shop.example", "blocked", vendor="akamai"),
        ]

        self.assertIs(Outcome.BLOCKED, classify(loads, SHOP, True)[0])
        self.assertIs(Outcome.UNKNOWN, classify([], SHOP, True)[0])

    def test_a_load_off_the_targets_site_or_vendor_is_off_the_list(self) -> None:
        elsewhere = [
            load("ads.example", "ok", vendor=None),
            load("shop.example", "ok", vendor="akamai"),
        ]
        other_vendor = [load("shop.example", "ok", vendor="cloudflare")]
        generic = [load("shop.example", "ok", vendor="origin_or_waf")]

        self.assertIs(Outcome.OFF_LIST, classify(elsewhere, SHOP, True)[0])
        self.assertIs(Outcome.OFF_LIST, classify(other_vendor, SHOP, True)[0])
        self.assertIs(Outcome.OK, classify(generic, SHOP, True)[0])

    def test_an_unresolved_challenge_stops_and_a_cleared_one_is_scored(self) -> None:
        site = "shop.example"
        challenged = [load(site, "challenge", "unresolved", "akamai")]
        cleared = [load(site, "challenge", "cleared_automatically", "akamai")]

        self.assertIs(Outcome.CHALLENGE, classify(challenged, SHOP, None)[0])
        self.assertIs(Outcome.OK, classify(cleared, SHOP, True)[0])
        self.assertIs(Outcome.DEGRADED, classify(cleared, SHOP, False)[0])

    def test_unrecognised_pages_and_uncleared_consent_walls_are_unknown(self) -> None:
        site = "shop.example"
        for page_class in ("unclassified", "consent", None):
            with self.subTest(page_class=page_class):
                loads = [{"site": site, "page_class": page_class, "vendor": None}]
                self.assertIs(Outcome.UNKNOWN, classify(loads, SHOP, True)[0])
        self.assertIs(
            Outcome.DEGRADED, classify([load(site, "ok", vendor=None)], SHOP, False)[0]
        )

    def test_counts_refs_names_and_media_without_keeping_them(self) -> None:
        reply = Reply(
            ("snapshot",),
            "succeeded",
            {
                "refs": {
                    "@e1": {"role": "link", "name": "Next"},
                    "@e2": {"role": "img", "name": ""},
                    "@e3": {"role": "button", "name": "Buy"},
                }
            },
        )
        self.assertEqual((3, 2, 1), ref_counts(reply))


Visitor = Callable[[PlannedVisit], VisitResult]


class PanelRunTests(unittest.TestCase):
    def setUp(self) -> None:
        self.stack = ExitStack()
        self.addCleanup(self.stack.close)
        root = Path(self.stack.enter_context(tempfile.TemporaryDirectory()))
        self.root = root
        self.ledger = self.stack.enter_context(PublicLedger(root / "public"))
        self.store = RunStore(root / "run-1")
        self.clock = FakeClock()
        self.visited: list[tuple[datetime, PlannedVisit]] = []
        self.egress_reads: list[datetime] = []
        self.breakers: dict[str, datetime] = {}

    def visitor(
        self,
        outcomes: Mapping[str, list[Outcome]] | None = None,
        unmatched: frozenset[str] = frozenset(),
        interrupt: Callable[[PlannedVisit], bool] = lambda _visit: False,
    ) -> Visitor:
        queued = {key: list(values) for key, values in (outcomes or {}).items()}

        def visit(planned: PlannedVisit) -> VisitResult:
            if interrupt(planned):
                raise Interrupted
            self.visited.append((self.clock.now(), planned))
            at = moment(self.clock.now())
            self.clock.sleep(10)
            waiting = queued.get(planned.target.key)
            outcome = waiting.pop(0) if waiting else Outcome.OK
            match = planned.engine.value not in unmatched
            page_class = {
                Outcome.OK: "ok",
                Outcome.CHALLENGE: "challenge",
                Outcome.BLOCKED: "blocked",
                Outcome.UNKNOWN: "unclassified",
            }.get(outcome, "ok")
            observed = {
                "site": planned.target.site,
                "page_class": page_class,
                "vendor": planned.target.vendor,
                "challenge_outcome": None,
                "at": at,
            }
            return VisitResult(
                outcome,
                page_class,
                None,
                planned.target.vendor,
                match,
                2.5,
                40,
                30,
                2,
                loads=(observed,),
                breakers=dict(self.breakers),
            )

        return visit

    def panel(
        self,
        visitor: Visitor | None = None,
        targets: tuple[Target, ...] = TARGETS,
        approved: tuple[Target, ...] = TARGETS,
        store: RunStore | None = None,
        rounds: int = 2,
    ) -> Panel:
        def egress(now: datetime) -> dict[str, object]:
            self.egress_reads.append(now)
            return {"window_hours": 48, "journal": "read", "protected_site_loads": 3}

        return Panel(
            panel_rounds(targets, approved, rounds=rounds),
            PublicRun(self.ledger, approved, "B", self.clock),
            store or self.store,
            visitor or self.visitor(),
            egress,
        )

    def visits(self) -> list[Mapping[str, object]]:
        return of_kind(self.ledger.records(), Kind.VISIT)

    def assert_only_round_zero(self, result: str) -> None:
        self.assertIn("round 0", result)
        self.assertEqual({"control"}, {visit.target.key for _at, visit in self.visited})

    def test_a_challenged_control_keeps_protected_targets_waiting(self) -> None:
        visitor = self.visitor({"control": [Outcome.CHALLENGE, Outcome.CHALLENGE]})

        result = self.panel(visitor).run_panel()

        self.assertIs(Status.REFUSED, result.status)
        self.assert_only_round_zero(result.message)

    def test_a_marker_missed_on_one_engine_keeps_protected_targets_waiting(
        self,
    ) -> None:
        result = self.panel(self.visitor(unmatched=frozenset({B}))).run_panel()

        self.assert_only_round_zero(result.message)

    def test_an_unknown_control_page_fails_round_zero(self) -> None:
        result = self.panel(self.visitor({"control": [Outcome.UNKNOWN]})).run_panel()

        self.assertIs(Status.REFUSED, result.status)
        self.assertIn("unknown", result.message)

    def test_choosing_one_target_still_runs_round_zero_on_every_gentle_target(
        self,
    ) -> None:
        approved = (*TARGETS, NEWS)
        self.panel(targets=(SHOP,), approved=approved).run_panel()

        gentle = {
            visit.target.key
            for _at, visit in self.visited
            if visit.round_index == GENTLE_ROUND
        }
        self.assertEqual({"control", "news"}, gentle)
        first_protected = next(
            index
            for index, (_at, visit) in enumerate(self.visited)
            if visit.target.role is Role.PROTECTED
        )
        self.assertEqual(4, first_protected)

    def test_each_round_records_the_egress_counts_once(self) -> None:
        self.panel().run_panel()
        self.panel().run_panel()

        records = list(self.store.records(EGRESS_FILE))
        self.assertEqual([0, 1, 2], [record["round"] for record in records])
        self.assertEqual({3}, {record["protected_site_loads"] for record in records})
        self.assertEqual(3, len(self.egress_reads))

    def test_paces_from_each_visits_end_and_spaces_rounds_by_elapsed_time(
        self,
    ) -> None:
        self.assertIs(Status.COMPLETE, self.panel().run_panel().status)

        visits = sorted(self.visits(), key=lambda record: str(record["started"]))
        for earlier, later in pairwise(visits):
            gap = datetime.fromisoformat(
                str(later["started"])
            ) - datetime.fromisoformat(str(earlier["ended"]))
            self.assertGreaterEqual(gap, AFTER_VISIT_GAP)
        by_site: dict[str, list[Mapping[str, object]]] = {}
        for record in visits:
            by_site.setdefault(str(record["site"]), []).append(record)
        for records in by_site.values():
            for earlier, later in pairwise(records):
                self.assertGreaterEqual(
                    datetime.fromisoformat(str(later["started"]))
                    - datetime.fromisoformat(str(earlier["ended"])),
                    SAME_SITE_GAP,
                )
        rounds = of_kind(self.ledger.records(), Kind.ROUND)
        starts = [datetime.fromisoformat(str(record["at"])) for record in rounds]
        self.assertTrue(all(b - a >= timedelta(hours=3) for a, b in pairwise(starts)))
        self.assertEqual([], ledger_violations(self.ledger.records(), TARGETS))
        self.assertNotIn("https", json.dumps(self.ledger.records()))
        self.assertNotIn("https", json.dumps(list(self.store.records(VISITS_FILE))))

    def test_a_new_run_directory_keeps_the_shared_history(self) -> None:
        self.panel(self.visitor({"search": [Outcome.CHALLENGE]})).run_panel()
        done = len(self.visited)
        other = RunStore(self.root / "run-2")

        result = self.panel(store=other).run_panel()

        self.assertIs(Status.STOPPED, result.status)
        self.assertEqual(done, len(self.visited))

    def test_a_challenged_sentinel_waits_then_proceeds(self) -> None:
        self.panel(
            self.visitor({"sentinel": [Outcome.CHALLENGE, Outcome.OK]})
        ).run_panel()

        sentinels = [at for at, visit in self.visited if visit.sentinel]
        self.assertGreaterEqual(
            sentinels[1] - (sentinels[0] + timedelta(seconds=10)), SENTINEL_WAIT
        )

    def test_a_launch_without_its_visit_retires_the_site_on_restart(self) -> None:
        calls = Counter[str]()

        def second_sentinel(visit: PlannedVisit) -> bool:
            if visit.sentinel:
                calls["sentinel"] += 1
            return calls["sentinel"] == 2

        visitor = self.visitor(
            {"sentinel": [Outcome.CHALLENGE]}, interrupt=second_sentinel
        )
        with self.assertRaises(Interrupted):
            self.panel(visitor).run_panel()

        result = self.panel().run_panel()

        sentinels = [at for at, visit in self.visited if visit.sentinel]
        self.assertEqual(1, len(sentinels))
        self.assertIs(Status.STOPPED, result.status)
        state = PublicRun(self.ledger, TARGETS, "B", self.clock).state()
        sentinel = next(target for target in TARGETS if target.sentinel)
        self.assertTrue(state.rules.retired_site(str(sentinel.site), self.clock.now()))
        orphans = orphan_intents(self.ledger.records())
        self.assertEqual([True], [record.get("sentinel") for record in orphans])
        self.assertTrue(
            any(
                "without recording its visit" in violation
                for violation in ledger_violations(self.ledger.records(), TARGETS)
            )
        )

    def test_a_sentinel_that_passed_this_round_is_not_visited_again(self) -> None:
        def first_scored(visit: PlannedVisit) -> bool:
            return visit.round_index == 1 and not visit.sentinel

        with self.assertRaises(Interrupted):
            self.panel(self.visitor(interrupt=first_scored)).run_panel()

        self.panel().run_panel()

        round_one = [visit for _at, visit in self.visited if visit.round_index == 1]
        self.assertEqual(1, sum(1 for visit in round_one if visit.sentinel))

    def test_three_challenged_sentinel_waits_end_the_day(self) -> None:
        result = self.panel(
            self.visitor({"sentinel": [Outcome.CHALLENGE] * 4})
        ).run_panel()

        self.assertIs(Status.STOPPED, result.status)
        self.assertIn("sentinel", result.message)
        self.assertTrue(
            all(
                visit.sentinel
                for _at, visit in self.visited
                if visit.round_index != GENTLE_ROUND
            )
        )

    def test_a_blocked_sentinel_retires_its_site_and_ends_the_day(self) -> None:
        result = self.panel(self.visitor({"sentinel": [Outcome.BLOCKED]})).run_panel()

        self.assertIs(Status.STOPPED, result.status)
        sentinels = [visit for _at, visit in self.visited if visit.sentinel]
        self.assertEqual(1, len(sentinels))
        state = self.panel().run.state()
        self.assertTrue(state.rules.retired_site("sentinel.example", self.clock.now()))
        self.assertTrue(state.rules.held(self.clock.now()))

    def test_a_search_challenge_holds_for_a_rolling_day_and_a_resume_skips_done_visits(
        self,
    ) -> None:
        result = self.panel(self.visitor({"search": [Outcome.CHALLENGE]})).run_panel()
        self.assertIn("ended the day", result.message)
        done = len(self.visited)

        self.assertIn("stop rules", self.panel().run_panel().message)
        self.assertEqual(done, len(self.visited))

        self.clock.sleep(23 * 3600)
        self.assertIs(Status.STOPPED, self.panel().run_panel().status)
        self.clock.sleep(3600)
        self.assertIs(Status.COMPLETE, self.panel().run_panel().status)
        keys = [visit.key for _at, visit in self.visited if not visit.sentinel]
        self.assertEqual(len(keys), len(set(keys)))
        self.assertEqual(2 + 2 * 2 * 3, len(keys))

    def test_a_blocked_control_stops_the_run(self) -> None:
        result = self.panel(self.visitor({"control": [Outcome.BLOCKED]})).run_panel()

        self.assertIn("48 hours", result.message)

    def test_an_off_list_visit_retires_the_target_and_breaks_gate_one(self) -> None:
        self.panel(self.visitor({"shop": [Outcome.OFF_LIST]})).run_panel()

        shop = [visit for _at, visit in self.visited if visit.target.key == "shop"]
        self.assertEqual(1, len(shop))
        self.assertTrue(
            self.panel()
            .run.state()
            .rules.retired_site("shop.example", self.clock.now())
        )

    def test_a_broker_breaker_holds_the_site_in_the_shared_record(self) -> None:
        self.breakers = {"control.example": START + timedelta(hours=5)}
        self.panel(rounds=1).run_panel()

        control = [
            at
            for at, visit in self.visited
            if visit.target.key == "control" and visit.round_index == 1
        ]
        self.assertTrue(all(at >= START + timedelta(hours=5) for at in control))
        holds = of_kind(self.ledger.records(), Kind.HOLD)
        self.assertIn("breaker", {record["reason"] for record in holds})


class EvidenceTests(unittest.TestCase):
    def record(
        self,
        key: str,
        engine: str,
        outcome: Outcome,
        round_index: int = 0,
        sentinel: bool = False,
    ) -> dict[str, object]:
        return {
            "kind": "visit",
            "part": "B",
            "target": key,
            "site": f"{key}.example",
            "engine": engine,
            "round": round_index,
            "order": 1,
            "outcome": outcome.value,
            "sentinel": sentinel,
        }

    def test_a_marker_failing_on_both_engines_is_drift(self) -> None:
        records = [
            self.record("shop", A, Outcome.DEGRADED),
            self.record("shop", B, Outcome.DEGRADED),
        ]

        evidence = hard_site_evidence(records, TARGETS)

        assert evidence is not None
        self.assertEqual((), evidence.discordant_sites)
        self.assertFalse(any(vendor.candidate_worse for vendor in evidence.vendors))

    def test_a_worse_vendor_and_its_site_are_both_reported(self) -> None:
        records = [
            self.record("shop", A, Outcome.OK, 0),
            self.record("shop", B, Outcome.CHALLENGE, 0),
            self.record("shop", A, Outcome.OK, 1),
            self.record("shop", B, Outcome.OK, 1),
        ]

        evidence = hard_site_evidence(records, TARGETS)

        assert evidence is not None
        self.assertEqual(
            ["akamai"], [v.vendor for v in evidence.vendors if v.candidate_worse]
        )
        self.assertEqual(
            [("shop.example", (2, 2), (1, 2))],
            [(s.site, s.baseline, s.candidate) for s in evidence.discordant_sites],
        )
        self.assertIsNone(hard_site_evidence([], TARGETS))

    def test_sentinel_visits_are_not_scored(self) -> None:
        records = [self.record("sentinel", A, Outcome.CHALLENGE, sentinel=True)]
        self.assertIsNone(hard_site_evidence(records, TARGETS))


class PanelCommandTests(unittest.TestCase):
    def arguments(self, directory: str, *extra: str) -> list[str]:
        return [
            "panel",
            "--run-dir",
            directory,
            "--window",
            "w1",
            "--camoufox",
            "/nonexistent",
            "--patched",
            "/nonexistent",
            *extra,
        ]

    def test_refuses_while_no_target_is_approved(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            errors = io.StringIO()
            with redirect_stderr(errors):
                code = main(self.arguments(directory))
            self.assertEqual(2, code)
            self.assertIn("no public target is approved", errors.getvalue())
            self.assertEqual([], list(Path(directory).iterdir()))

    def test_a_dry_run_prints_the_schedule_and_starts_no_broker(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            output, errors = io.StringIO(), io.StringIO()
            with (
                mock.patch("benchmark.switch.cli.PUBLIC_ROOT", root / "public"),
                mock.patch(
                    "benchmark.switch.cli.approved_targets",
                    lambda keys: tuple(t for t in TARGETS if not keys or t.key in keys),
                ),
                mock.patch("benchmark.switch.cli.public_arms", lambda _arguments: {}),
                mock.patch("benchmark.switch.cli.visit_page") as visit_page,
                mock.patch("benchmark.switch.cli.sweep_stale_roots") as sweep,
                mock.patch("sys.stdout", output),
                redirect_stderr(errors),
            ):
                code = main(self.arguments(str(root / "run"), "--dry-run"))

            self.assertEqual(0, code)
            visit_page.assert_not_called()
            sweep.assert_not_called()
            self.assertIn("round 0 order 1 control on", output.getvalue())
            self.assertIn("loads used: 0 of 300", output.getvalue())
            self.assertFalse((root / "run").exists())

    def test_a_public_run_sweeps_stale_roots_before_its_first_visit(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            calls: list[str] = []
            with (
                mock.patch("benchmark.switch.cli.PUBLIC_ROOT", root / "public"),
                mock.patch(
                    "benchmark.switch.cli.approved_targets",
                    lambda keys: tuple(t for t in TARGETS if not keys or t.key in keys),
                ),
                mock.patch(
                    "benchmark.switch.cli.public_arms",
                    lambda _arguments: defaultdict(mock.Mock),
                ),
                mock.patch("benchmark.switch.cli.record_arms"),
                mock.patch(
                    "benchmark.switch.cli.sweep_stale_roots",
                    lambda _directory: calls.append("sweep") or [],
                ),
                mock.patch("benchmark.switch.cli.live_roots", lambda *_args: []),
                mock.patch(
                    "benchmark.switch.cli.visit_page",
                    mock.Mock(side_effect=SafetyError("no browser in this test")),
                ),
                redirect_stderr(io.StringIO()),
            ):
                code = main(self.arguments(str(root / "run")))

            self.assertEqual(2, code)
            self.assertEqual(["sweep"], calls)

    def test_a_held_record_makes_the_dry_run_exit_non_zero(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with PublicLedger(root / "public") as ledger:
                now = datetime.now(UTC)
                ledger.append(
                    Kind.VISIT,
                    {
                        "part": "B",
                        "target": "control",
                        "site": "control.example",
                        "role": "control",
                        "listed_vendor": "none",
                        "vendor": None,
                        "engine": A,
                        "round": 0,
                        "started": moment(now),
                        "ended": moment(now),
                        "outcome": "blocked",
                        "sentinel": False,
                        "loads": 1,
                    },
                )
            with (
                mock.patch("benchmark.switch.cli.PUBLIC_ROOT", root / "public"),
                mock.patch(
                    "benchmark.switch.cli.approved_targets",
                    lambda keys: tuple(t for t in TARGETS if not keys or t.key in keys),
                ),
                mock.patch("benchmark.switch.cli.public_arms", lambda _arguments: {}),
                mock.patch("sys.stdout", io.StringIO()),
                redirect_stderr(io.StringIO()),
            ):
                code = main(self.arguments(str(root / "run"), "--dry-run"))

            self.assertEqual(3, code)

    def test_a_second_public_command_is_refused_while_one_holds_the_record(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            errors = io.StringIO()
            with (
                PublicLedger(root / "public"),
                mock.patch("benchmark.switch.cli.PUBLIC_ROOT", root / "public"),
                mock.patch(
                    "benchmark.switch.cli.approved_targets",
                    lambda keys: tuple(t for t in TARGETS if not keys or t.key in keys),
                ),
                mock.patch("benchmark.switch.cli.public_arms", lambda _arguments: {}),
                redirect_stderr(errors),
            ):
                code = main(self.arguments(str(root / "run"), "--dry-run"))

            self.assertEqual(2, code)
            self.assertIn("another public command", errors.getvalue())


if __name__ == "__main__":
    unittest.main()
