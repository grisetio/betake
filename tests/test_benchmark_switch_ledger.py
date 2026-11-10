from __future__ import annotations

import stat
import tempfile
import unittest
from collections.abc import Mapping, Sequence
from datetime import UTC, datetime, timedelta
from pathlib import Path

from benchmark.switch.ledger import (
    LOAD_BUDGET,
    PRODUCT_DATA,
    Kind,
    PublicLedger,
    ledger_violations,
    moment,
    replay,
    require_round_zero,
    round_zero_failures,
)
from benchmark.switch.public import PublicRun
from benchmark.switch.safety import REPOSITORY, SafetyError
from benchmark.switch.targets import Marker, MarkerKind, Role, Target

NOW = datetime(2026, 11, 20, 9, 0, tzinfo=UTC)
A = "camoufox"
B = "firefox-patched"


def target(key: str, role: Role, vendor: str = "datadome") -> Target:
    return Target(
        key,
        f"{key}.example",
        vendor,
        role,
        url=f"https://{key}.example/page",
        marker=Marker(MarkerKind.ROLE_COUNT, "article", 3),
    )


CONTROL = target("control", Role.CONTROL, "none")
NEWS = target("news", Role.CONSENT, "consent")
SHOP = target("shop", Role.PROTECTED, "akamai")
APPROVED = (CONTROL, NEWS, SHOP)


def visit(
    item: Target,
    engine: str,
    started: datetime,
    *,
    part: str = "B",
    round_index: int = 0,
    outcome: str = "ok",
    match: bool | None = True,
    seconds: float = 10,
    loads: int = 1,
) -> dict[str, object]:
    return {
        "part": part,
        "target": item.key,
        "site": item.site,
        "role": item.role.value,
        "listed_vendor": item.vendor,
        "vendor": None,
        "engine": engine,
        "round": round_index,
        "started": moment(started),
        "ended": moment(started + timedelta(seconds=seconds)),
        "outcome": outcome,
        "sentinel": False,
        "loads": loads,
        "match": match,
    }


def round_zero(start: datetime = NOW) -> list[dict[str, object]]:
    records = []
    at = start
    for item in (CONTROL, NEWS):
        for engine in (A, B):
            records.append(visit(item, engine, at))
            at += timedelta(minutes=5)
    return records


def with_kind(
    records: Sequence[Mapping[str, object]], kind: Kind = Kind.VISIT
) -> list[Mapping[str, object]]:
    return [{**record, "kind": kind.value} for record in records]


class LedgerFileTests(unittest.TestCase):
    def test_one_public_command_at_a_time_holds_the_record(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "public"
            with PublicLedger(root), self.assertRaises(SafetyError), PublicLedger(root):
                pass
            with PublicLedger(root):
                pass

    def test_the_record_is_private_and_written_only_under_the_lock(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "public"
            ledger = PublicLedger(root)
            with self.assertRaises(SafetyError):
                ledger.append(Kind.ROUND, {"part": "B", "round": 0, "at": moment(NOW)})
            with ledger:
                ledger.append(Kind.ROUND, {"part": "B", "round": 0, "at": moment(NOW)})
                with self.assertRaises(SafetyError):
                    ledger.append(Kind.ROUND, {"part": "B", "url": "https://x/"})

            self.assertEqual(0o700, stat.S_IMODE(root.stat().st_mode))
            self.assertEqual(0o600, stat.S_IMODE(ledger.path.stat().st_mode))
            self.assertEqual(
                [{"kind": "round", "part": "B", "round": 0, "at": moment(NOW)}],
                PublicLedger(root).records(),
            )

    def test_the_record_never_lives_in_product_data_or_the_repository(self) -> None:
        for root in (PRODUCT_DATA / "benchmark", REPOSITORY / ".work" / "public"):
            with self.subTest(root=root), self.assertRaises(SafetyError):
                PublicLedger(root)


class ReplayTests(unittest.TestCase):
    def test_every_part_feeds_one_set_of_stop_rules_and_one_history(self) -> None:
        records = with_kind(
            [
                visit(SHOP, A, NOW, part="C", round_index=1, outcome="blocked"),
                visit(CONTROL, B, NOW + timedelta(minutes=5), part="D", round_index=1),
            ]
        )

        state = replay(records)

        self.assertTrue(
            state.rules.retired_site("shop.example", NOW + timedelta(hours=1))
        )
        self.assertEqual(2, len(state.visits))
        self.assertEqual(2, state.loads_used)

    def test_a_visit_without_loads_still_spends_one_from_the_budget(self) -> None:
        records = with_kind([visit(SHOP, A, NOW, loads=0)])

        self.assertEqual(LOAD_BUDGET - 1, replay(records).budget_left)

    def test_broker_holds_are_kept_per_site(self) -> None:
        hold = {
            "part": "C",
            "site": "shop.example",
            "at": moment(NOW),
            "until": moment(NOW + timedelta(hours=2)),
            "reason": "breaker",
        }

        state = replay(with_kind([hold], Kind.HOLD))

        self.assertEqual({"shop.example": NOW + timedelta(hours=2)}, state.holds)


class RoundZeroTests(unittest.TestCase):
    def test_round_zero_needs_every_gentle_target_ok_with_its_marker_on_both_engines(
        self,
    ) -> None:
        records = with_kind(round_zero())
        self.assertEqual([], round_zero_failures(records, APPROVED))

        missing = with_kind(round_zero()[:-1])
        unmatched = with_kind([*round_zero()[:-1], visit(NEWS, B, NOW, match=None)])
        unknown = with_kind(
            [*round_zero()[:-1], visit(NEWS, B, NOW, outcome="unknown")]
        )
        for broken in (missing, unmatched, unknown):
            with self.subTest(broken=broken[-1]):
                self.assertEqual(1, len(round_zero_failures(broken, APPROVED)))

    def test_protected_loads_in_any_part_wait_for_round_zero(self) -> None:
        with self.assertRaises(SafetyError):
            require_round_zero([], APPROVED, SHOP)
        require_round_zero([], APPROVED, CONTROL)
        require_round_zero(with_kind(round_zero()), APPROVED, SHOP)

    def test_a_list_without_a_control_never_passes_round_zero(self) -> None:
        self.assertTrue(round_zero_failures(with_kind(round_zero()), (NEWS, SHOP)))


class FakeClock:
    def __init__(self) -> None:
        self.time = NOW

    def now(self) -> datetime:
        return self.time

    def sleep(self, seconds: float) -> None:
        self.time += timedelta(seconds=seconds)


class PublicRunTests(unittest.TestCase):
    def test_the_load_budget_refuses_past_the_decided_total(self) -> None:
        with (
            tempfile.TemporaryDirectory() as directory,
            PublicLedger(Path(directory) / "public") as ledger,
        ):
            for record in round_zero():
                ledger.append(Kind.VISIT, record | {"loads": 0})
            run = PublicRun(ledger, APPROVED, "C", FakeClock())
            run.guard(SHOP, LOAD_BUDGET - 4)
            with self.assertRaises(SafetyError):
                run.guard(SHOP, LOAD_BUDGET - 3)

    def test_hard_tasks_and_real_pages_refuse_protected_targets_before_round_zero(
        self,
    ) -> None:
        with (
            tempfile.TemporaryDirectory() as directory,
            PublicLedger(Path(directory) / "public") as ledger,
        ):
            for part in ("C", "D"):
                with self.subTest(part=part), self.assertRaises(SafetyError):
                    PublicRun(ledger, APPROVED, part, FakeClock()).guard(SHOP)


class ViolationTests(unittest.TestCase):
    def test_a_clean_record_has_no_violations(self) -> None:
        records = with_kind(
            [
                *round_zero(),
                visit(SHOP, A, NOW + timedelta(hours=3), part="C", round_index=1),
            ]
        )

        self.assertEqual([], ledger_violations(records, APPROVED))

    def test_protected_loads_before_round_zero_passed_break_gate_one(self) -> None:
        records = with_kind(
            [
                visit(SHOP, A, NOW - timedelta(hours=1), part="C", round_index=1),
                *round_zero(),
            ]
        )

        found = ledger_violations(records, APPROVED)

        self.assertEqual(1, len(found))
        self.assertIn("before round 0", found[0])

    def test_visits_too_close_retired_held_or_off_list_break_gate_one(self) -> None:
        later = NOW + timedelta(hours=3)
        records = with_kind(
            [
                *round_zero(),
                visit(SHOP, A, later, part="C", round_index=1, outcome="blocked"),
                visit(SHOP, B, later + timedelta(minutes=10), part="D", round_index=1),
                visit(
                    target("other", Role.PROTECTED, "akamai"),
                    A,
                    later + timedelta(minutes=20),
                    part="D",
                    round_index=1,
                    outcome="off_list",
                ),
                visit(
                    target("third", Role.PROTECTED, "akamai"),
                    A,
                    later + timedelta(minutes=20, seconds=30),
                    part="D",
                    round_index=1,
                ),
                visit(CONTROL, A, later + timedelta(minutes=20, seconds=45), part="D"),
            ]
        )
        hold = {
            "part": "D",
            "site": "news.example",
            "at": moment(later),
            "until": moment(later + timedelta(hours=1)),
            "reason": "breaker",
        }
        records += with_kind([hold], Kind.HOLD)
        records += with_kind([visit(NEWS, A, later + timedelta(minutes=30), part="D")])

        found = "\n".join(ledger_violations(records, APPROVED))

        self.assertIn("visited a retired site", found)
        self.assertIn("off the list", found)
        self.assertIn("under 20 s after a visit", found)
        self.assertIn("repeated its vendor within 25 s", found)
        self.assertIn("a site the broker held", found)


if __name__ == "__main__":
    unittest.main()
