from __future__ import annotations

import io
import json
import tempfile
import unittest
from collections.abc import Mapping, Sequence
from contextlib import AbstractContextManager, redirect_stderr
from dataclasses import replace
from datetime import UTC, datetime, timedelta
from itertools import pairwise
from pathlib import Path
from types import TracebackType
from typing import Self
from unittest import mock

from benchmark.switch import cli
from benchmark.switch.analysis import analyse
from benchmark.switch.arms import BASELINE, CANDIDATE, Arm
from benchmark.switch.client import Client, Reply
from benchmark.switch.confine import StopReason
from benchmark.switch.decision import Explanations, GateState
from benchmark.switch.hard_tasks import (
    HARD_TASKS,
    HARD_TASKS_FILE,
    AnswerKind,
    Attempt,
    HardTask,
    TaskOutcome,
    classify,
    data_sources,
    final_answer,
    hard_record,
    hard_task_findings,
    hard_units,
    matches,
    on_approved_page,
    parse_number,
    run_hard_tasks,
    truth_from_sources,
)
from benchmark.switch.ledger import Kind, PublicLedger, moment, of_kind
from benchmark.switch.plan import Unit
from benchmark.switch.public import PublicRun, Status
from benchmark.switch.real_pages import (
    PAGES_PER_SESSION,
    Browser,
    RealPageRun,
    real_page_findings,
    round_order,
)
from benchmark.switch.safety import SAME_SITE_GAP, SafetyError
from benchmark.switch.store import MEASURES_FILE, RunStore
from benchmark.switch.targets import PROPOSED_TARGETS, Marker, MarkerKind, Role, Target
from benchmark.switch.trace import Trace
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY

A = BASELINE.value
B = CANDIDATE.value
START = datetime(2026, 11, 20, 9, 0, tzinfo=UTC)
MARKER = Marker(MarkerKind.ROLE_COUNT, "listitem", 3)


def target(key: str, site: str, vendor: str, role: Role = Role.PROTECTED) -> Target:
    return Target(
        key,
        site,
        vendor,
        role,
        real_page_efficiency=role is Role.CONTROL,
        url=f"https://www.{site}/page",
        marker=MARKER,
    )


BESTBUY = target("bestbuy-product", "bestbuy.com", "akamai")
YELP = target("yelp-business", "yelp.com", "datadome")
GLASSDOOR = target("glassdoor-overview", "glassdoor.com", "cloudflare")
ARMS = {
    BASELINE: Arm(BASELINE, Path("/c")),
    CANDIDATE: Arm(CANDIDATE, Path("/p")),
}


class FakeClock:
    def __init__(self) -> None:
        self.time = START
        self.slept: list[float] = []

    def now(self) -> datetime:
        return self.time

    def sleep(self, seconds: float) -> None:
        self.slept.append(seconds)
        self.time += timedelta(seconds=max(0.0, seconds))


def load(
    page_class: str = "ok",
    site: str = "bestbuy.com",
    vendor: str | None = None,
    challenge_outcome: str | None = None,
    at: datetime | None = None,
) -> dict[str, str | None]:
    return {
        "site": site,
        "page_class": page_class,
        "vendor": vendor,
        "challenge_outcome": challenge_outcome,
        "at": None if at is None else moment(at),
    }


def attempt(
    answer: str = "ANSWER: $1,299.99",
    truth: object | None = "1299.99",
    loads: Sequence[Mapping[str, str | None]] = (load(),),
    error_codes: Mapping[str, int] | None = None,
    timed_out: bool = False,
    stopped: StopReason | None = None,
) -> Attempt:
    return Attempt(
        answer,
        truth,
        timed_out,
        Trace(
            requests=4,
            tool_seconds=3.2,
            error_codes=dict(error_codes or {}),
            page_loads=tuple(loads),
        ),
        {"tool_calls": 4, "model_calls": 5, "prompt_tokens": 9000, "output_tokens": 80},
        41.0,
        stopped,
    )


PRICE = HardTask(
    "bestbuy-product", "Product", ("offers", "price"), AnswerKind.NUMBER, "the price"
)


def public_arguments(command: str, run_dir: Path) -> list[str]:
    extra = (
        ["--harness", "pi", "--model", "m", "--executable", "pi"]
        if command == "hard-tasks"
        else []
    )
    return [
        command,
        "--run-dir",
        str(run_dir),
        "--window",
        "w1",
        "--camoufox",
        "/c",
        "--patched",
        "/p",
        *extra,
    ]


class RefusalTests(unittest.TestCase):
    def test_public_commands_refuse_while_nothing_is_approved(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            for command in ("hard-tasks", "real-pages"):
                run_dir = Path(directory) / command
                errors = io.StringIO()
                with redirect_stderr(errors):
                    code = cli.main(public_arguments(command, run_dir))
                self.assertEqual(2, code)
                self.assertIn("no public target is approved", errors.getvalue())
                self.assertFalse(run_dir.exists())

    def test_public_commands_refuse_more_than_the_decided_volume(self) -> None:
        approved = tuple(
            replace(item, real_page_efficiency=True) for item in PROPOSED_TARGETS
        )
        with (
            tempfile.TemporaryDirectory() as directory,
            mock.patch.object(cli, "approved_targets", return_value=approved),
            mock.patch.object(cli, "public_arms", return_value={}),
            mock.patch.object(cli, "PUBLIC_ROOT", Path(directory) / "public"),
        ):
            for command, extra in (
                ("panel", ["--rounds", "5"]),
                ("hard-tasks", ["--trials", "3"]),
                ("real-pages", ["--rounds", "4"]),
            ):
                errors = io.StringIO()
                with redirect_stderr(errors):
                    code = cli.main(
                        [*public_arguments(command, Path(directory) / command), *extra]
                    )
                self.assertEqual(2, code, command)
                self.assertIn("at most", errors.getvalue())

    def test_public_commands_refuse_the_synthetic_identity(self) -> None:
        approved = tuple(
            replace(item, real_page_efficiency=True) for item in PROPOSED_TARGETS
        )
        with (
            tempfile.TemporaryDirectory() as directory,
            mock.patch.object(cli, "approved_targets", return_value=approved),
            mock.patch.object(
                cli, "read_public_identity", return_value=SYNTHETIC_IDENTITY
            ),
        ):
            for command in ("panel", "hard-tasks", "real-pages"):
                run_dir = Path(directory) / command
                errors = io.StringIO()
                with redirect_stderr(errors):
                    code = cli.main(public_arguments(command, run_dir))
                self.assertEqual(2, code)
                self.assertIn("synthetic test identity is refused", errors.getvalue())
                self.assertFalse(run_dir.exists())

    def test_every_hard_task_names_a_proposed_target_once(self) -> None:
        keys = {item.key: item for item in PROPOSED_TARGETS}
        tasks = [task.target for task in HARD_TASKS]

        self.assertEqual(8, len(set(tasks)))
        self.assertTrue(all(keys[task].role is Role.PROTECTED for task in tasks))
        self.assertTrue(all(keys[task].site is not None for task in tasks))


class JudgeTests(unittest.TestCase):
    def test_numbers_normalise_currency_and_separators(self) -> None:
        cases = {
            "$1,299.99": 1299.99,
            "1 299,99 €": 1299.99,
            "1 299,99 €": 1299.99,
            "1.299,99 €": 1299.99,
            "€ 349": 349.0,
            "4,5 étoiles": 4.5,
            "Rated 4.5, from 812 reviews": 4.5,
            "12 answers": 12.0,
            "12,345,678": 12345678.0,
        }
        for text, expected in cases.items():
            self.assertAlmostEqual(expected, parse_number(text) or -1, msg=text)
        self.assertIsNone(parse_number("no price shown"))

    def test_number_answers_match_within_rounding_only(self) -> None:
        self.assertTrue(matches(AnswerKind.NUMBER, "$1,299.99", "1299.99"))
        self.assertTrue(matches(AnswerKind.NUMBER, "1 299 €", 1299))
        self.assertTrue(matches(AnswerKind.NUMBER, "4.5 stars", "4.5"))
        self.assertFalse(matches(AnswerKind.NUMBER, "4.4", 4.5))
        self.assertFalse(matches(AnswerKind.NUMBER, "unknown", 4.5))

    def test_text_answers_must_equal_the_truth_after_folding(self) -> None:
        self.assertTrue(matches(AnswerKind.TEXT, "75001.", "75001"))
        self.assertTrue(matches(AnswerKind.TEXT, "ÉLODIE  Martin", "élodie martin"))
        self.assertFalse(matches(AnswerKind.TEXT, "The code is 75001.", "75001"))
        self.assertFalse(matches(AnswerKind.TEXT, "u/Some_User or Other", "Some_User"))
        self.assertFalse(matches(AnswerKind.TEXT, "750012", "75001"))
        self.assertFalse(matches(AnswerKind.TEXT, "anything", ""))

    def test_truth_counts_only_on_the_approved_page(self) -> None:
        self.assertTrue(on_approved_page("https://www.bestbuy.com/page", BESTBUY))
        self.assertTrue(on_approved_page("https://bestbuy.com/page/?ref=1", BESTBUY))
        self.assertFalse(on_approved_page("https://www.bestbuy.com/other", BESTBUY))
        self.assertFalse(on_approved_page("https://www.bestbuy.ca/page", BESTBUY))
        self.assertFalse(on_approved_page("http://www.bestbuy.com/page", BESTBUY))
        self.assertFalse(on_approved_page(None, BESTBUY))

    def test_the_last_answer_line_counts(self) -> None:
        text = "ANSWER: draft\nchecked again\nANSWER:  $10 \n"
        self.assertEqual("$10", final_answer(text))
        self.assertIsNone(final_answer("the price is $10"))

    def test_truth_is_found_through_graphs_lists_and_type_lists(self) -> None:
        sources = [
            {"@type": "BreadcrumbList"},
            {
                "@graph": [
                    {"@type": ["Product", "Thing"], "offers": [{"price": "19.90"}]}
                ]
            },
        ]
        self.assertEqual("19.90", truth_from_sources(PRICE, sources))
        self.assertIsNone(truth_from_sources(PRICE, [{"@type": "Product"}]))

    def test_reads_json_ld_sources_from_the_same_session(self) -> None:
        seen: list[tuple[Sequence[str], str]] = []

        def runner(
            command: Sequence[str], environment: Mapping[str, str], timeout: float
        ) -> tuple[int, str]:
            seen.append((command[1:-1], environment["LIVE_WEB_SESSION"]))
            arguments = list(command[1:-1])
            if arguments == ["data", "--full"]:
                content = (
                    "r3 response https://x 1 KB: {}\n"
                    "p1 json-ld Product 2 KB: {offers}\n"
                    "p2 script #state 1 KB: {}\n"
                )
            else:
                content = 'p1 $\n{"@type": "Product", "offers": {"price": 5}}\n'
            body = {"status": "succeeded", "result": {"content": content}}
            return 0, json.dumps(body)

        client = Client(Path("/x/live-web"), {}, "session-default", runner=runner)
        sources = data_sources(client)

        self.assertEqual(5, truth_from_sources(PRICE, sources))
        self.assertEqual(
            [(["data", "--full"], "session-default")]
            + [(["data", "p1", "--full"], "session-default")],
            [(list(arguments), session) for arguments, session in seen],
        )


class ClassifyTests(unittest.TestCase):
    def test_outcomes(self) -> None:
        cases = [
            (attempt(), TaskOutcome.SUCCESS),
            (
                attempt(loads=(load("challenge", vendor="akamai"),)),
                TaskOutcome.CHALLENGED,
            ),
            (
                attempt(loads=(load("verification", vendor="account"),)),
                TaskOutcome.CHALLENGED,
            ),
            (
                attempt(
                    loads=(
                        load(
                            "challenge",
                            vendor="akamai",
                            challenge_outcome="cleared_automatically",
                        ),
                    )
                ),
                TaskOutcome.SUCCESS,
            ),
            (attempt(stopped=StopReason.CHALLENGE), TaskOutcome.CHALLENGED),
            (
                attempt(loads=(load(), load("blocked", vendor="akamai"))),
                TaskOutcome.BLOCKED,
            ),
            (attempt(loads=(load(), load(site="ads.example"))), TaskOutcome.OFF_LIST),
            (attempt(loads=(load(vendor="cloudflare"),)), TaskOutcome.OFF_LIST),
            (attempt(loads=(load("unclassified"),)), TaskOutcome.UNKNOWN),
            (attempt(stopped=StopReason.LOAD_CAP), TaskOutcome.LOAD_CAP),
            (attempt(truth=None), TaskOutcome.DEGRADED),
            (
                attempt(truth=None, error_codes={"browser_crashed": 1}),
                TaskOutcome.TOOL,
            ),
            (attempt(answer="ANSWER: 1"), TaskOutcome.AGENT),
            (attempt(answer="", timed_out=True), TaskOutcome.TIMEOUT),
        ]
        for given, expected in cases:
            with self.subTest(expected=expected):
                self.assertIs(expected, classify(PRICE, BESTBUY, given))

    def test_records_keep_counts_and_never_the_answer_or_url(self) -> None:
        unit = Unit("pi", 1, PRICE.target, CANDIDATE)
        given = attempt(answer="ANSWER: $1,299.99 at https://www.bestbuy.com/p")

        record = hard_record(unit, PRICE, BESTBUY, given, START, START)
        text = json.dumps(record)

        self.assertTrue(record["success"])
        self.assertNotIn("http", text)
        self.assertNotIn("1,299", text)
        self.assertEqual("ok", record["outcome"])


class FakeAttempts:
    def __init__(self, clock: FakeClock, outcomes: Mapping[str, Attempt]) -> None:
        self.clock = clock
        self.outcomes = outcomes
        self.calls: list[tuple[str, str, datetime]] = []

    def __call__(self, task: HardTask, given: Target, arm: Arm) -> Attempt:
        started = self.clock.now()
        self.calls.append((given.key, arm.engine.value, started))
        self.clock.sleep(120)
        planned = self.outcomes.get(f"{given.key}:{arm.engine.value}")
        loads = (
            planned.trace.page_loads
            if planned is not None
            else (load(site=given.site or ""), load(site=given.site or ""))
        )
        timed = tuple(
            {**item, "at": moment(started + timedelta(seconds=10 * (index + 1)))}
            for index, item in enumerate(loads)
        )
        base = planned or attempt()
        return replace(base, trace=replace(base.trace, page_loads=timed))


def seed_round_zero(ledger: PublicLedger, controls: Sequence[Target]) -> None:
    at = START - timedelta(hours=4)
    for control in controls:
        for engine in (A, B):
            ledger.append(
                Kind.VISIT,
                {
                    "part": "B",
                    "target": control.key,
                    "site": control.site,
                    "role": control.role.value,
                    "listed_vendor": control.vendor,
                    "vendor": None,
                    "engine": engine,
                    "round": 0,
                    "started": moment(at),
                    "ended": moment(at + timedelta(seconds=10)),
                    "outcome": "ok",
                    "sentinel": False,
                    "loads": 1,
                    "match": True,
                },
            )
            at += timedelta(minutes=5)


class HardTaskRunTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.ledger = PublicLedger(self.root / "public").__enter__()
        self.addCleanup(self.ledger.__exit__, None, None, None)
        self.clock = FakeClock()
        self.store = RunStore(self.root / "run")

    def tasks(self) -> dict[str, HardTask]:
        return {task.target: task for task in HARD_TASKS}

    def run_units(
        self, units: Sequence[Unit], fake: FakeAttempts, targets: Sequence[Target]
    ) -> Status:
        return run_hard_tasks(
            units,
            self.tasks(),
            {item.key: item for item in targets},
            ARMS,
            self.store,
            PublicRun(self.ledger, (*CONTROLS, *targets), "C", self.clock),
            fake,
        ).status

    def test_units_alternate_engines_abba(self) -> None:
        chosen = [self.tasks()[key] for key in (BESTBUY.key, YELP.key)]
        units = hard_units("pi", chosen, [])

        self.assertEqual(8, len(units))
        firsts = [units[index].engine for index in range(0, 8, 2)]
        self.assertEqual([CANDIDATE, BASELINE, BASELINE, CANDIDATE], firsts)
        with self.assertRaises(SafetyError):
            hard_units("pi", chosen, [], trials=3)

    def test_protected_tasks_wait_for_round_zero(self) -> None:
        fake = FakeAttempts(self.clock, {})
        units = hard_units("pi", [self.tasks()[BESTBUY.key]], [], trials=1)

        with self.assertRaises(SafetyError):
            self.run_units(units, fake, (BESTBUY,))
        self.assertEqual([], fake.calls)

    def test_each_load_keeps_its_time_and_the_next_task_paces_from_the_last(
        self,
    ) -> None:
        seed_round_zero(self.ledger, CONTROLS)
        fake = FakeAttempts(self.clock, {})
        units = hard_units("pi", [self.tasks()[BESTBUY.key]], [], trials=1)

        self.assertIs(Status.COMPLETE, self.run_units(units, fake, (BESTBUY,)))

        records = self.ledger.records()
        loads = [
            record for record in of_kind(records, Kind.LOAD) if record["part"] == "C"
        ]
        first_start = fake.calls[0][2]
        self.assertEqual(
            [moment(first_start + timedelta(seconds=10 * n)) for n in (1, 2)],
            [record["at"] for record in loads[:2]],
        )
        self.assertGreaterEqual(
            fake.calls[1][2] - (first_start + timedelta(seconds=20)), SAME_SITE_GAP
        )
        self.assertEqual(2, len(list(self.store.records(HARD_TASKS_FILE))))
        self.assertEqual([], hard_units("pi", [self.tasks()[BESTBUY.key]], records, 1))
        self.assertNotIn("http", json.dumps(records))

    def test_a_load_after_the_last_command_makes_the_visit_unknown_and_late(
        self,
    ) -> None:
        seed_round_zero(self.ledger, CONTROLS)
        unjournaled = {**load(site=BESTBUY.site or ""), "page_class": None}
        outcomes = {
            f"{BESTBUY.key}:{B}": attempt(
                loads=(load(site=BESTBUY.site or ""), unjournaled)
            )
        }
        fake = FakeAttempts(self.clock, outcomes)

        self.run_units([Unit("pi", 1, BESTBUY.key, CANDIDATE)], fake, (BESTBUY,))

        visit = next(
            record
            for record in of_kind(self.ledger.records(), Kind.VISIT)
            if record["part"] == "C"
        )
        self.assertEqual("unknown", visit["outcome"])
        self.assertEqual(2, visit["loads"])
        self.assertEqual(
            moment(fake.calls[0][2] + timedelta(seconds=120)), visit["ended"]
        )

    def test_page_data_in_a_load_never_reaches_the_record(self) -> None:
        seed_round_zero(self.ledger, CONTROLS)
        outcomes = {
            f"{BESTBUY.key}:{B}": attempt(
                loads=(load(site="https://www.bestbuy.com/site/123"),)
            )
        }
        fake = FakeAttempts(self.clock, outcomes)

        self.run_units([Unit("pi", 1, BESTBUY.key, CANDIDATE)], fake, (BESTBUY,))

        records = self.ledger.records()
        self.assertNotIn("http", json.dumps(records))
        self.assertEqual(
            "off_list",
            next(
                record
                for record in of_kind(records, Kind.VISIT)
                if record["part"] == "C"
            )["outcome"],
        )

    def test_a_block_retires_the_site_and_two_observed_vendors_end_the_day(
        self,
    ) -> None:
        seed_round_zero(self.ledger, CONTROLS)
        outcomes = {
            f"{BESTBUY.key}:{B}": attempt(loads=(load("blocked", vendor="akamai"),)),
            f"{YELP.key}:{A}": attempt(
                loads=(load("challenge", "yelp.com", "datadome"),)
            ),
            f"{GLASSDOOR.key}:{A}": attempt(
                loads=(load("challenge", "glassdoor.com", "cloudflare"),)
            ),
            f"{GLASSDOOR.key}:{B}": attempt(
                loads=(load("challenge", "glassdoor.com", "cloudflare"),)
            ),
        }
        fake = FakeAttempts(self.clock, outcomes)
        units = [
            Unit("pi", 1, BESTBUY.key, CANDIDATE),
            Unit("pi", 1, BESTBUY.key, BASELINE),
            Unit("pi", 1, YELP.key, BASELINE),
            Unit("pi", 1, GLASSDOOR.key, BASELINE),
            Unit("pi", 1, GLASSDOOR.key, CANDIDATE),
        ]

        status = self.run_units(units, fake, (BESTBUY, YELP, GLASSDOOR))

        self.assertIs(Status.STOPPED, status)
        self.assertEqual(
            [(BESTBUY.key, B), (YELP.key, A), (GLASSDOOR.key, A)],
            [(key, engine) for key, engine, _at in fake.calls],
        )

    def test_another_run_directory_sees_the_same_stop_rules(self) -> None:
        seed_round_zero(self.ledger, CONTROLS)
        outcomes = {
            f"{BESTBUY.key}:{B}": attempt(loads=(load("blocked", vendor="akamai"),))
        }
        self.run_units(
            [Unit("pi", 1, BESTBUY.key, CANDIDATE)],
            FakeAttempts(self.clock, outcomes),
            (BESTBUY,),
        )
        self.store = RunStore(self.root / "other-run")
        fake = FakeAttempts(self.clock, {})

        self.run_units([Unit("pi", 1, BESTBUY.key, BASELINE)], fake, (BESTBUY,))

        self.assertEqual([], fake.calls)


def hard(target_key: str, engine: str, number: int, outcome: str) -> dict[str, object]:
    return {
        "target": target_key,
        "engine": engine,
        "trial": number,
        "success": outcome == "success",
        "attribution": outcome,
    }


class HardTaskFindingTests(unittest.TestCase):
    def test_flags_discordant_targets_and_ignores_drift_on_both_engines(self) -> None:
        records = [
            hard("same", engine, number, "success")
            for number in (1, 2)
            for engine in (A, B)
        ]
        records += [hard("worse", A, 1, "success"), hard("worse", B, 1, "challenged")]
        records += [hard("worse", A, 2, "success"), hard("worse", B, 2, "success")]
        records += [hard("drift", A, 1, "degraded"), hard("drift", B, 1, "degraded")]
        records += [hard("drift", A, 2, "success"), hard("drift", B, 2, "success")]

        found = hard_task_findings(records)

        self.assertEqual(["task:hard:worse"], [finding.key for finding in found])

    def test_findings_reach_gate_two_and_need_a_cause(self) -> None:
        found = hard_task_findings(
            [hard("worse", A, 1, "success"), hard("worse", B, 1, "blocked")]
        )

        gate = analyse([], Explanations(), extra_hard_sites=found).decision.gates[1]
        explained = analyse(
            [],
            Explanations({"task:hard:worse": "a known site change"}),
            extra_hard_sites=found,
        ).decision.gates[1]

        self.assertIs(GateState.FAILED, gate.state)
        self.assertEqual(("task:hard:worse",), gate.unexplained)
        self.assertIs(GateState.PENDING, explained.state)


CONTROLS = (
    target("mdn-reference", "mozilla.org", "none", Role.CONTROL),
    target("wikipedia-fr", "wikipedia.org", "none", Role.CONTROL),
)


class FakeBrowser:
    def __init__(self, engine: str, clock: FakeClock, slower: float) -> None:
        self.engine = engine
        self.clock = clock
        self.slower = slower
        self.loads: list[dict[str, str | None]] = []
        self.commands: list[tuple[str, ...]] = []

    def command(self, *arguments: str) -> Reply:
        self.commands.append(arguments)
        if arguments[0] in ("open", "tab"):
            self.clock.sleep(1.0 * self.slower)
            self.loads.append(
                load(site=arguments[-1].split("/")[2][4:], at=self.clock.now())
            )
            return Reply(arguments, "succeeded", {}, None, 1.0 * self.slower)
        return Reply(arguments, "succeeded", {"content": "x" * 500}, None, 0.2)

    def page_loads(self) -> Sequence[Mapping[str, str | None]]:
        return self.loads

    def breakers(self) -> Mapping[str, datetime]:
        return {}

    def tree_bytes(self) -> int:
        return 900_000_000

    def __enter__(self) -> Self:
        return self

    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc: BaseException | None,
        traceback: TracebackType | None,
    ) -> None:
        pass


class RealPageTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.ledger = PublicLedger(self.root / "public").__enter__()
        self.addCleanup(self.ledger.__exit__, None, None, None)
        self.clock = FakeClock()
        self.store = RunStore(self.root / "run")

    def page_run(
        self, browser: type[FakeBrowser] = FakeBrowser
    ) -> tuple[RealPageRun, list[FakeBrowser]]:
        opened: list[FakeBrowser] = []

        def open_browser(arm: Arm) -> AbstractContextManager[Browser]:
            made = browser(
                arm.engine.value, self.clock, 1.3 if arm.engine is CANDIDATE else 1.0
            )
            opened.append(made)
            return made

        run = RealPageRun(
            self.store,
            CONTROLS,
            ARMS,
            PublicRun(self.ledger, CONTROLS, "D", self.clock),
        )
        self.open_browser = open_browser
        return run, opened

    def test_alternates_the_first_engine_by_round(self) -> None:
        self.assertEqual((BASELINE, CANDIDATE), round_order(1))
        self.assertEqual((CANDIDATE, BASELINE), round_order(2))

    def test_sessions_load_ten_paced_pages_and_store_counts_only(self) -> None:
        run, opened = self.page_run()
        run([1, 2], self.open_browser)
        measures = list(self.store.records(MEASURES_FILE))
        visits = [
            record
            for record in of_kind(self.ledger.records(), Kind.VISIT)
            if record["part"] == "D"
        ]
        again, reopened = self.page_run()
        again([1, 2], self.open_browser)

        self.assertEqual([A, B, B, A], [browser.engine for browser in opened])
        self.assertEqual([], reopened)
        self.assertEqual(
            [("tab", "new")] + [("open",)] * (PAGES_PER_SESSION - 1),
            [arguments[:-1] for arguments in opened[0].commands[::2]],
        )
        loads = [record for record in measures if record["measure"] == "real_page"]
        self.assertEqual(4 * PAGES_PER_SESSION, len(loads))
        self.assertEqual(4 * PAGES_PER_SESSION, len(visits))
        self.assertTrue(all(record["read_chars"] == 500 for record in loads))
        self.assertNotIn(
            "http", json.dumps(measures) + json.dumps(self.ledger.records())
        )
        mozilla = [visit for visit in visits if visit["site"] == "mozilla.org"]
        gaps = [
            datetime.fromisoformat(str(later["started"]))
            - datetime.fromisoformat(str(earlier["ended"]))
            for earlier, later in pairwise(mozilla)
        ]
        self.assertTrue(all(gap >= SAME_SITE_GAP for gap in gaps))
        self.assertEqual(
            ["efficiency:real:open_seconds"],
            [finding.key for finding in real_page_findings(measures)],
        )

    def test_a_page_without_a_journal_load_is_unknown(self) -> None:
        class Silent(FakeBrowser):
            def command(self, *arguments: str) -> Reply:
                reply = super().command(*arguments)
                self.loads.clear()
                return reply

        run, _opened = self.page_run(Silent)
        run([1], self.open_browser)

        outcomes = {
            record["outcome"]
            for record in self.store.records(MEASURES_FILE)
            if record["measure"] == "real_page"
        }
        self.assertEqual({"unknown"}, outcomes)

    def test_a_blocked_control_stops_the_run(self) -> None:
        class Blocked(FakeBrowser):
            def command(self, *arguments: str) -> Reply:
                reply = super().command(*arguments)
                if arguments[0] in ("open", "tab"):
                    self.loads[-1] = load(
                        "blocked", "mozilla.org", "akamai", at=self.clock.now()
                    )
                return reply

        controls = (replace(CONTROLS[0], vendor="akamai"), CONTROLS[1])
        run = RealPageRun(
            self.store,
            controls,
            ARMS,
            PublicRun(self.ledger, controls, "D", self.clock),
        )

        result = run([1], lambda arm: Blocked(arm.engine.value, self.clock, 1.0))
        loads = list(self.store.records(MEASURES_FILE))

        self.assertIs(Status.STOPPED, result.status)
        self.assertIn("48 hours", result.message)
        self.assertEqual(1, len(loads))

    def test_more_rounds_than_decided_are_refused(self) -> None:
        run, _opened = self.page_run()
        with self.assertRaises(SafetyError):
            run([1, 2, 3, 4], self.open_browser)


if __name__ == "__main__":
    unittest.main()
