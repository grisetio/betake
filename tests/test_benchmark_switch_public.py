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
    parse_number,
    run_hard_tasks,
    truth_from_sources,
)
from benchmark.switch.plan import Unit
from benchmark.switch.public import record_load
from benchmark.switch.real_pages import (
    PAGES_PER_SESSION,
    Browser,
    RealPageRun,
    real_page_findings,
    round_order,
)
from benchmark.switch.safety import SAME_SITE_GAP, SafetyError, Stop
from benchmark.switch.store import MEASURES_FILE, VISITS_FILE, RunStore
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
    vendor: str | None = "akamai",
    challenge_outcome: str | None = None,
) -> dict[str, str | None]:
    return {
        "site": site,
        "page_class": page_class,
        "vendor": vendor,
        "challenge_outcome": challenge_outcome,
    }


def attempt(
    answer: str = "ANSWER: $1,299.99",
    truth: object | None = "1299.99",
    loads: Sequence[Mapping[str, str | None]] = (load(),),
    error_codes: Mapping[str, int] | None = None,
    timed_out: bool = False,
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
                with self.assertRaises(SystemExit) as raised:
                    cli.main(public_arguments(command, run_dir))
                self.assertIn("no public target is approved", str(raised.exception))
                self.assertFalse(run_dir.exists())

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

    def test_names_match_whole_words_after_folding(self) -> None:
        self.assertTrue(matches(AnswerKind.TEXT, "u/Some_User", "Some_User"))
        self.assertTrue(matches(AnswerKind.TEXT, "The code is 75001.", "75001"))
        self.assertTrue(matches(AnswerKind.TEXT, "ÉLODIE  Martin", "élodie martin"))
        self.assertFalse(matches(AnswerKind.TEXT, "750012", "75001"))
        self.assertFalse(matches(AnswerKind.TEXT, "anything", ""))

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
            (attempt(loads=(load("challenge"),)), TaskOutcome.CHALLENGED),
            (attempt(loads=(load("verification"),)), TaskOutcome.CHALLENGED),
            (
                attempt(
                    loads=(
                        load("challenge", challenge_outcome="cleared_automatically"),
                    )
                ),
                TaskOutcome.SUCCESS,
            ),
            (attempt(loads=(load(), load("blocked"))), TaskOutcome.BLOCKED),
            (attempt(truth=None), TaskOutcome.DEGRADED),
            (
                attempt(truth=None, error_codes={"browser_crashed": 1}),
                TaskOutcome.TOOL,
            ),
            (attempt(answer="ANSWER: 1"), TaskOutcome.AGENT),
            (attempt(answer="", timed_out=True), TaskOutcome.TIMEOUT),
        ]
        for given, expected in cases:
            self.assertIs(expected, classify(PRICE, given))

    def test_records_keep_counts_and_never_the_answer_or_url(self) -> None:
        unit = Unit("pi", 1, PRICE.target, CANDIDATE)
        given = attempt(answer="ANSWER: $1,299.99 at https://www.bestbuy.com/p")

        record = hard_record(unit, PRICE, BESTBUY, given, START.isoformat())
        text = json.dumps(record)

        self.assertTrue(record["success"])
        self.assertNotIn("http", text)
        self.assertNotIn("1,299", text)
        self.assertEqual("ok", record["outcome"])

    def test_page_data_in_a_load_is_refused(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            store = RunStore(Path(directory) / "run")
            with self.assertRaises(SafetyError):
                record_load(
                    store,
                    [],
                    part="C",
                    target=BESTBUY,
                    engine=A,
                    round_index=1,
                    at=START,
                    load=load(site="https://www.bestbuy.com/site/123"),
                )


class FakeAttempts:
    def __init__(self, clock: FakeClock, outcomes: Mapping[str, Attempt]) -> None:
        self.clock = clock
        self.outcomes = outcomes
        self.calls: list[tuple[str, str, datetime]] = []

    def __call__(self, task: HardTask, given: Target, arm: Arm) -> Attempt:
        self.calls.append((given.key, arm.engine.value, self.clock.now()))
        self.clock.sleep(30)
        return self.outcomes.get(
            f"{given.key}:{arm.engine.value}",
            attempt(loads=(load(site=given.site or ""),)),
        )


class HardTaskRunTests(unittest.TestCase):
    def tasks(self) -> dict[str, HardTask]:
        return {task.target: task for task in HARD_TASKS}

    def test_units_alternate_engines_abba(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            store = RunStore(Path(directory) / "run")
            chosen = [self.tasks()[key] for key in (BESTBUY.key, YELP.key)]
            units = hard_units("pi", chosen, store)

        self.assertEqual(8, len(units))
        firsts = [units[index].engine for index in range(0, 8, 2)]
        self.assertEqual([CANDIDATE, BASELINE, BASELINE, CANDIDATE], firsts)

    def test_same_site_visits_are_paced_and_every_load_is_recorded(self) -> None:
        clock = FakeClock()
        fake = FakeAttempts(clock, {})
        with tempfile.TemporaryDirectory() as directory:
            store = RunStore(Path(directory) / "run")
            units = hard_units("pi", [self.tasks()[BESTBUY.key]], store, trials=1)
            stop = run_hard_tasks(
                units,
                self.tasks(),
                {BESTBUY.key: BESTBUY},
                ARMS,
                store,
                fake,
                clock,
            )
            visits = list(store.records(VISITS_FILE))
            records = list(store.records(HARD_TASKS_FILE))
            self.assertEqual(
                [], hard_units("pi", [self.tasks()[BESTBUY.key]], store, 1)
            )

        self.assertIs(Stop.CONTINUE, stop)
        self.assertEqual(2, len(records))
        self.assertEqual(2, len(visits))
        self.assertGreaterEqual(fake.calls[1][2] - fake.calls[0][2], SAME_SITE_GAP)

    def test_a_block_retires_the_site_and_two_vendors_end_the_day(self) -> None:
        clock = FakeClock()
        outcomes = {
            f"{BESTBUY.key}:{B}": attempt(loads=(load("blocked"),)),
            f"{YELP.key}:{A}": attempt(loads=(load("challenge", "yelp.com"),)),
            f"{GLASSDOOR.key}:{A}": attempt(
                loads=(load("challenge", "glassdoor.com"),)
            ),
            f"{GLASSDOOR.key}:{B}": attempt(
                loads=(load("challenge", "glassdoor.com"),)
            ),
        }
        fake = FakeAttempts(clock, outcomes)
        units = [
            Unit("pi", 1, BESTBUY.key, CANDIDATE),
            Unit("pi", 1, BESTBUY.key, BASELINE),
            Unit("pi", 1, YELP.key, BASELINE),
            Unit("pi", 1, GLASSDOOR.key, BASELINE),
            Unit("pi", 1, GLASSDOOR.key, CANDIDATE),
        ]
        with tempfile.TemporaryDirectory() as directory:
            store = RunStore(Path(directory) / "run")
            stop = run_hard_tasks(
                units,
                self.tasks(),
                {item.key: item for item in (BESTBUY, YELP, GLASSDOOR)},
                ARMS,
                store,
                fake,
                clock,
            )

        self.assertIs(Stop.END_DAY, stop)
        self.assertEqual(
            [(BESTBUY.key, B), (YELP.key, A), (GLASSDOOR.key, A)],
            [(key, engine) for key, engine, _at in fake.calls],
        )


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

        self.assertIs(GateState.PENDING, gate.state)
        self.assertEqual(("task:hard:worse",), gate.unexplained)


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
            self.loads.append(load(site=arguments[-1].split("/")[2][4:], vendor=None))
            return Reply(arguments, "succeeded", {}, None, 1.0 * self.slower)
        return Reply(arguments, "succeeded", {"content": "x" * 500}, None, 0.2)

    def page_loads(self) -> Sequence[Mapping[str, str | None]]:
        return self.loads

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
    def run_pages(
        self, store: RunStore, clock: FakeClock, rounds: Sequence[int]
    ) -> list[FakeBrowser]:
        opened: list[FakeBrowser] = []

        def open_browser(arm: Arm) -> AbstractContextManager[Browser]:
            browser = FakeBrowser(
                arm.engine.value, clock, 1.3 if arm.engine is CANDIDATE else 1.0
            )
            opened.append(browser)
            return browser

        RealPageRun(store, CONTROLS, ARMS, clock)(rounds, open_browser)
        return opened

    def test_alternates_the_first_engine_by_round(self) -> None:
        self.assertEqual((BASELINE, CANDIDATE), round_order(1))
        self.assertEqual((CANDIDATE, BASELINE), round_order(2))

    def test_sessions_load_ten_paced_pages_and_store_counts_only(self) -> None:
        clock = FakeClock()
        with tempfile.TemporaryDirectory() as directory:
            store = RunStore(Path(directory) / "run")
            opened = self.run_pages(store, clock, [1, 2])
            measures = list(store.records(MEASURES_FILE))
            visits = list(store.records(VISITS_FILE))
            again = self.run_pages(store, clock, [1, 2])

        self.assertEqual([A, B, B, A], [browser.engine for browser in opened])
        self.assertEqual([], again)
        self.assertEqual(
            [("tab", "new")] + [("open",)] * (PAGES_PER_SESSION - 1),
            [arguments[:-1] for arguments in opened[0].commands[::2]],
        )
        loads = [record for record in measures if record["measure"] == "real_page"]
        self.assertEqual(4 * PAGES_PER_SESSION, len(loads))
        self.assertEqual(4 * PAGES_PER_SESSION, len(visits))
        self.assertTrue(all(record["read_chars"] == 500 for record in loads))
        self.assertNotIn("http", json.dumps(measures) + json.dumps(visits))
        mozilla = [
            datetime.fromisoformat(str(visit["at"]))
            for visit in visits
            if visit["site"] == "mozilla.org"
        ]
        gaps = [later - earlier for earlier, later in pairwise(mozilla)]
        self.assertTrue(all(gap >= SAME_SITE_GAP for gap in gaps))
        self.assertEqual(
            ["efficiency:real:open_seconds"],
            [finding.key for finding in real_page_findings(measures)],
        )

    def test_a_blocked_control_stops_the_run(self) -> None:
        clock = FakeClock()

        class Blocked(FakeBrowser):
            def command(self, *arguments: str) -> Reply:
                reply = super().command(*arguments)
                if arguments[0] in ("open", "tab"):
                    self.loads[-1] = load("blocked", "mozilla.org", None)
                return reply

        def open_browser(arm: Arm) -> AbstractContextManager[Browser]:
            return Blocked(arm.engine.value, clock, 1.0)

        with tempfile.TemporaryDirectory() as directory:
            store = RunStore(Path(directory) / "run")
            stop = RealPageRun(store, CONTROLS, ARMS, clock)([1], open_browser)
            loads = list(store.records(MEASURES_FILE))

        self.assertIs(Stop.STOP_RUN, stop)
        self.assertEqual(1, len(loads))


if __name__ == "__main__":
    unittest.main()
