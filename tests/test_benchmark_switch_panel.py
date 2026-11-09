from __future__ import annotations

import io
import json
import tempfile
import unittest
from collections import Counter
from contextlib import redirect_stderr
from datetime import UTC, datetime, timedelta
from itertools import pairwise
from pathlib import Path

from benchmark.switch.cli import main
from benchmark.switch.client import Reply
from benchmark.switch.panel import (
    SENTINEL_ORDER,
    Panel,
    PlannedVisit,
    VisitResult,
    classify,
    hard_site_evidence,
    pacing_violations,
    panel_rounds,
    ref_counts,
)
from benchmark.switch.safety import (
    AFTER_VISIT_GAP,
    SAME_SITE_GAP,
    SENTINEL_WAIT,
    Outcome,
    SafetyError,
)
from benchmark.switch.store import VISITS_FILE, RunStore
from benchmark.switch.targets import Marker, MarkerKind, Role, Target

A = "camoufox"
B = "firefox-patched"
START = datetime(2026, 11, 20, 9, 0, tzinfo=UTC)
QUIET = START - timedelta(hours=72)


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


TARGETS = (
    target("sentinel", sentinel=True),
    target("control", "none", role=Role.CONTROL),
    target("shop", "akamai"),
    target("search", "google", role=Role.SEARCH),
)


class FakeClock:
    def __init__(self) -> None:
        self.time = START

    def now(self) -> datetime:
        return self.time

    def sleep(self, seconds: float) -> None:
        self.time += timedelta(seconds=seconds)


def load(
    site: str, page_class: str, outcome: str | None = None
) -> dict[str, str | None]:
    return {
        "site": site,
        "page_class": page_class,
        "vendor": "datadome",
        "challenge_outcome": outcome,
    }


class ScheduleTests(unittest.TestCase):
    def test_each_round_opens_on_the_sentinel_and_pairs_every_target(self) -> None:
        rounds = panel_rounds(TARGETS, rounds=4)

        for visits in rounds:
            self.assertTrue(visits[0].sentinel)
            scored = Counter(
                (visit.target.key, visit.engine.value)
                for visit in visits
                if not visit.sentinel
            )
            self.assertEqual(
                {(item.key, engine) for item in TARGETS for engine in (A, B)},
                set(scored),
            )
            self.assertEqual({1}, set(scored.values()))

    def test_the_first_engine_alternates_within_and_across_rounds(self) -> None:
        rounds = panel_rounds(TARGETS, rounds=2)

        firsts = [[visit.engine.value for visit in visits[1::2]] for visits in rounds]
        self.assertEqual([A, B, A, B], firsts[0])
        self.assertEqual([B, A, B, A], firsts[1])
        self.assertEqual(rounds, panel_rounds(TARGETS, rounds=2))


class ClassifyTests(unittest.TestCase):
    def test_reads_the_targets_own_last_load(self) -> None:
        loads = [load("ads.example", "blocked"), load("shop.example", "ok")]

        self.assertIs(Outcome.OK, classify(loads, "shop.example", True)[0])
        self.assertIs(Outcome.ERROR, classify([], "shop.example", True)[0])

    def test_an_unresolved_challenge_stops_and_a_cleared_one_is_scored(self) -> None:
        challenged = [load("s", "challenge", "unresolved")]
        cleared = [load("s", "challenge", "cleared_automatically")]

        self.assertIs(Outcome.CHALLENGE, classify(challenged, "s", None)[0])
        self.assertIs(Outcome.OK, classify(cleared, "s", True)[0])
        self.assertIs(Outcome.DEGRADED, classify(cleared, "s", False)[0])

    def test_blocks_consent_walls_and_soft_blocks(self) -> None:
        self.assertIs(Outcome.BLOCKED, classify([load("s", "blocked")], "s", True)[0])
        self.assertIs(Outcome.CONSENT, classify([load("s", "consent")], "s", True)[0])
        self.assertIs(Outcome.DEGRADED, classify([load("s", "ok")], "s", False)[0])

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


class PanelRunTests(unittest.TestCase):
    def setUp(self) -> None:
        self.directory = tempfile.TemporaryDirectory()
        self.store = RunStore(Path(self.directory.name))
        self.clock = FakeClock()
        self.visited: list[tuple[datetime, PlannedVisit]] = []

    def tearDown(self) -> None:
        self.directory.cleanup()

    def panel(self, outcomes: dict[str, list[Outcome]] | None = None) -> Panel:
        queued = {key: list(values) for key, values in (outcomes or {}).items()}

        def visitor(visit: PlannedVisit) -> VisitResult:
            self.visited.append((self.clock.now(), visit))
            self.clock.sleep(10)
            planned = queued.get(visit.target.key)
            outcome = planned.pop(0) if planned else Outcome.OK
            return VisitResult(outcome, "ok", None, None, True, 2.5, 40, 30, 2)

        return Panel(
            panel_rounds(TARGETS, rounds=2), self.store, visitor, QUIET, self.clock
        )

    def test_refuses_without_a_quiet_egress(self) -> None:
        panel = self.panel()
        panel.quiet_since = START - timedelta(hours=12)
        with self.assertRaises(SafetyError):
            panel.run()
        panel.quiet_since = None
        with self.assertRaises(SafetyError):
            panel.run()

    def test_paces_visits_and_spaces_rounds(self) -> None:
        self.assertEqual("panel complete", self.panel().run())

        times = [at for at, _visit in self.visited]
        self.assertTrue(
            all(
                later - earlier >= AFTER_VISIT_GAP for earlier, later in pairwise(times)
            )
        )
        by_site: dict[str, list[datetime]] = {}
        for at, visit in self.visited:
            by_site.setdefault(visit.target.key, []).append(at)
        for visits in by_site.values():
            self.assertTrue(all(b - a >= SAME_SITE_GAP for a, b in pairwise(visits)))
        second_round = next(at for at, visit in self.visited if visit.round_index == 1)
        self.assertGreaterEqual(second_round - START, timedelta(hours=3))
        records = list(self.store.records(VISITS_FILE))
        self.assertEqual(
            [], pacing_violations(records, {t.key: t.vendor for t in TARGETS})
        )
        self.assertNotIn("https", json.dumps(records))

    def test_a_challenged_sentinel_waits_then_proceeds(self) -> None:
        self.panel({"sentinel": [Outcome.CHALLENGE, Outcome.OK]}).run()

        sentinels = [at for at, visit in self.visited if visit.sentinel]
        self.assertGreaterEqual(sentinels[1] - sentinels[0], SENTINEL_WAIT)

    def test_three_challenged_sentinel_waits_end_the_day(self) -> None:
        result = self.panel({"sentinel": [Outcome.CHALLENGE] * 4}).run()

        self.assertIn("sentinel", result)
        self.assertTrue(all(visit.sentinel for _at, visit in self.visited))

    def test_a_search_challenge_ends_the_day_and_a_resume_skips_done_visits(
        self,
    ) -> None:
        result = self.panel({"search": [Outcome.CHALLENGE]}).run()
        self.assertIn("ended the day", result)
        done = len(self.visited)

        self.assertIn("stop rules", self.panel().run())
        self.assertEqual(done, len(self.visited))

        self.clock.sleep(24 * 3600)
        self.assertEqual("panel complete", self.panel().run())
        keys = [visit.key for _at, visit in self.visited if not visit.sentinel]
        self.assertEqual(len(keys), len(set(keys)))
        self.assertEqual(2 * 2 * len(TARGETS), len(keys))

    def test_a_blocked_control_stops_the_run(self) -> None:
        result = self.panel({"control": [Outcome.BLOCKED]}).run()

        self.assertIn("48 hours", result)


class EvidenceTests(unittest.TestCase):
    def record(
        self, key: str, engine: str, outcome: Outcome, round_index: int = 0
    ) -> dict[str, object]:
        return {
            "part": "B",
            "target": key,
            "site": f"{key}.example",
            "engine": engine,
            "round": round_index,
            "order": 1,
            "outcome": outcome.value,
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
        records = [
            self.record("sentinel", A, Outcome.CHALLENGE) | {"order": SENTINEL_ORDER}
        ]
        self.assertIsNone(hard_site_evidence(records, TARGETS))

    def test_flags_visits_closer_than_the_pacing_allows(self) -> None:
        records = [
            {
                "part": "B",
                "target": "shop",
                "site": "shop.example",
                "at": START.isoformat(),
            },
            {
                "part": "B",
                "target": "shop",
                "site": "shop.example",
                "at": (START + timedelta(seconds=15)).isoformat(),
            },
        ]

        found = pacing_violations(records, {"shop": "akamai"})

        self.assertEqual(3, len(found))


class PanelCommandTests(unittest.TestCase):
    def test_refuses_while_no_target_is_approved(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            errors = io.StringIO()
            with redirect_stderr(errors):
                code = main(
                    [
                        "panel",
                        "--run-dir",
                        directory,
                        "--camoufox",
                        "/nonexistent",
                        "--patched",
                        "/nonexistent",
                        "--quiet-since",
                        QUIET.isoformat(),
                    ]
                )
            self.assertEqual(2, code)
            self.assertIn("no public target is approved", errors.getvalue())
            self.assertEqual([], list(Path(directory).iterdir()))


if __name__ == "__main__":
    unittest.main()
