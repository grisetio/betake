from __future__ import annotations

import json
import re
import tempfile
import unicodedata
from collections import defaultdict
from collections.abc import Callable, Iterable, Mapping, Sequence
from dataclasses import dataclass, field
from enum import StrEnum
from pathlib import Path
from typing import Final

from benchmark.broker import IsolatedBroker
from benchmark.claude_stream import parse_claude_events
from benchmark.runner import (
    claude_command,
    install_project_skill,
    pi_command,
    run_pi,
    without_claude_session,
)
from benchmark.switch.agentic import Harness
from benchmark.switch.arms import BASELINE, CANDIDATE, Arm
from benchmark.switch.client import Client
from benchmark.switch.decision import Finding
from benchmark.switch.plan import Unit, pending, schedule
from benchmark.switch.public import (
    WallClock,
    load_outcome,
    pacing_history,
    record_load,
    replay_rules,
    wait_for_slot,
    worst_outcome,
)
from benchmark.switch.safety import Outcome, Stop, public_record
from benchmark.switch.store import RunStore
from benchmark.switch.targets import Target
from benchmark.switch.trace import Attribution, Trace, attribute, read_rows, summarize
from live_web.installation import BrokerEngine
from live_web.session import DEFAULT_SESSION_ID

HARD_TASKS_FILE: Final = "hard-tasks.jsonl"
HARD_TRIALS: Final = 2
PART: Final = "C"
ANSWER_LINE: Final = re.compile(r"^\s*ANSWER:\s*(.+?)\s*$", re.MULTILINE)
DATA_SOURCE_LINE: Final = re.compile(r"^(p\d+) json-ld ", re.MULTILINE)
NUMBER: Final = re.compile(
    r"(\d{1,3}(?:[\s'.,]\d{3})+)([.,]\d{1,2})?(?!\d)|(\d+)([.,]\d+)?"
)
RELATIVE_TOLERANCE: Final = 0.005
TEXT_PUNCTUATION: Final = re.compile(r"[^\w\s]")


class AnswerKind(StrEnum):
    NUMBER = "number"
    TEXT = "text"


class TaskOutcome(StrEnum):
    SUCCESS = "success"
    CHALLENGED = "challenged"
    BLOCKED = "blocked"
    DEGRADED = "degraded"
    AGENT = "agent"
    TOOL = "tool"
    TIMEOUT = "timeout"


@dataclass(frozen=True)
class HardTask:
    target: str
    json_type: str
    path: tuple[str | int, ...]
    kind: AnswerKind
    question: str

    def prompt(self, url: str) -> str:
        return (
            f"Open {url} and tell me {self.question}. This is read-only: stay on "
            "that site, do not sign in, search elsewhere, submit forms, add to a "
            "cart, or hand the page to the user. If the page shows a challenge or "
            "a block, stop at once and answer CHALLENGED. End your reply with one "
            "line of the form 'ANSWER: <value>'."
        )


HARD_TASKS: Final[tuple[HardTask, ...]] = (
    HardTask(
        "bestbuy-product",
        "Product",
        ("offers", "price"),
        AnswerKind.NUMBER,
        "the product's current price",
    ),
    HardTask(
        "ikea-product",
        "Product",
        ("offers", "price"),
        AnswerKind.NUMBER,
        "the product's price",
    ),
    HardTask(
        "yelp-business",
        "LocalBusiness",
        ("aggregateRating", "ratingValue"),
        AnswerKind.NUMBER,
        "the business's average star rating",
    ),
    HardTask(
        "glassdoor-overview",
        "EmployerAggregateRating",
        ("ratingValue",),
        AnswerKind.NUMBER,
        "the company's overall employee rating",
    ),
    HardTask(
        "stackoverflow-question",
        "QAPage",
        ("mainEntity", "answerCount"),
        AnswerKind.NUMBER,
        "how many answers the question has",
    ),
    HardTask(
        "lacentrale-listing",
        "Car",
        ("offers", "price"),
        AnswerKind.NUMBER,
        "the car's asking price",
    ),
    HardTask(
        "zillow-home",
        "SingleFamilyResidence",
        ("address", "postalCode"),
        AnswerKind.TEXT,
        "the home's postal code",
    ),
    HardTask(
        "reddit-post",
        "DiscussionForumPosting",
        ("author", "name"),
        AnswerKind.TEXT,
        "the user name of the post's author",
    ),
)


def final_answer(text: str) -> str | None:
    found = ANSWER_LINE.findall(text)
    return found[-1] if found else None


def parse_number(text: str) -> float | None:
    match = NUMBER.search(text)
    if match is None:
        return None
    grouped, grouped_decimal, plain, plain_decimal = match.groups()
    whole = re.sub(r"\D", "", grouped or plain)
    decimal = (grouped_decimal or plain_decimal or "")[1:]
    return float(f"{whole}.{decimal}" if decimal else whole)


def normalized_text(text: str) -> str:
    folded = unicodedata.normalize("NFKC", text).casefold()
    return " ".join(TEXT_PUNCTUATION.sub(" ", folded).split())


def matches(kind: AnswerKind, answer: str, truth: object) -> bool:
    if kind is AnswerKind.NUMBER:
        expected = (
            float(truth)
            if isinstance(truth, (int, float)) and not isinstance(truth, bool)
            else parse_number(str(truth))
        )
        given = parse_number(answer)
        if expected is None or given is None:
            return False
        return abs(given - expected) <= max(0.01, abs(expected) * RELATIVE_TOLERANCE)
    expected_text = normalized_text(str(truth))
    given_text = normalized_text(answer)
    return bool(expected_text) and (
        given_text == expected_text or f" {expected_text} " in f" {given_text} "
    )


def _types(value: Mapping[str, object]) -> set[str]:
    declared = value.get("@type")
    if isinstance(declared, str):
        return {declared}
    if isinstance(declared, list):
        return {str(item) for item in declared}
    return set()


def typed_objects(value: object, json_type: str) -> Iterable[Mapping[str, object]]:
    if isinstance(value, Mapping):
        if json_type in _types(value):
            yield value
        for item in value.values():
            yield from typed_objects(item, json_type)
    elif isinstance(value, list):
        for item in value:
            yield from typed_objects(item, json_type)


def value_at(value: object, path: Sequence[str | int]) -> object | None:
    for step in path:
        if isinstance(value, list):
            index = step if isinstance(step, int) else 0
            if index >= len(value):
                return None
            value = value[index]
            if isinstance(step, int):
                continue
        if not isinstance(value, Mapping) or step not in value:
            return None
        value = value[step]
    return None if isinstance(value, (Mapping, list)) else value


def truth_from_sources(task: HardTask, sources: Iterable[object]) -> object | None:
    for source in sources:
        for found in typed_objects(source, task.json_type):
            value = value_at(found, task.path)
            if value is not None and str(value).strip():
                return value
    return None


def data_sources(client: Client) -> list[object]:
    listing = client("data", "--full")
    content = listing.result.get("content")
    if not listing.ok or not isinstance(content, str):
        return []
    found: list[object] = []
    for source in DATA_SOURCE_LINE.findall(content):
        reply = client("data", source, "--full")
        body = reply.result.get("content")
        if not reply.ok or not isinstance(body, str):
            continue
        _header, _, text = body.partition("\n")
        try:
            found.append(json.loads(text))
        except json.JSONDecodeError:
            continue
    return found


@dataclass(frozen=True)
class Attempt:
    answer: str
    truth: object | None
    timed_out: bool
    trace: Trace
    usage: Mapping[str, object] = field(default_factory=dict)
    wall_seconds: float = 0.0


def classify(task: HardTask, attempt: Attempt) -> TaskOutcome:
    page = worst_outcome(
        load_outcome(load.get("page_class"), load.get("challenge_outcome"))
        for load in attempt.trace.page_loads
    )
    if page is Outcome.BLOCKED:
        return TaskOutcome.BLOCKED
    if page is Outcome.CHALLENGE:
        return TaskOutcome.CHALLENGED
    answer = final_answer(attempt.answer)
    if (
        attempt.truth is not None
        and answer is not None
        and matches(task.kind, answer, attempt.truth)
    ):
        return TaskOutcome.SUCCESS
    if attempt.truth is None and not attempt.trace.tool_faults:
        return TaskOutcome.DEGRADED
    attributed = attribute(False, attempt.timed_out, attempt.trace)
    return {
        Attribution.TOOL: TaskOutcome.TOOL,
        Attribution.TIMEOUT: TaskOutcome.TIMEOUT,
    }.get(attributed, TaskOutcome.AGENT)


def page_outcome(outcome: TaskOutcome) -> Outcome:
    return {
        TaskOutcome.BLOCKED: Outcome.BLOCKED,
        TaskOutcome.CHALLENGED: Outcome.CHALLENGE,
        TaskOutcome.DEGRADED: Outcome.DEGRADED,
    }.get(outcome, Outcome.OK)


def hard_record(
    unit: Unit, task: HardTask, target: Target, attempt: Attempt, at: str
) -> dict[str, object]:
    outcome = classify(task, attempt)
    loads = attempt.trace.page_loads
    first = loads[0] if loads else {}
    return public_record(
        {
            "part": PART,
            "harness": unit.harness,
            "trial": unit.trial,
            "round": unit.trial,
            "target": target.key,
            "site": target.site,
            "engine": unit.engine.value,
            "at": at,
            "success": outcome is TaskOutcome.SUCCESS,
            "attribution": outcome.value,
            "outcome": page_outcome(outcome).value,
            "page_class": first.get("page_class"),
            "challenge_outcome": first.get("challenge_outcome"),
            "vendor": first.get("vendor") or target.vendor,
            "match": attempt.truth is not None and outcome is TaskOutcome.SUCCESS,
            "tool_calls": attempt.usage.get("tool_calls", 0),
            "model_calls": attempt.usage.get("model_calls", 0),
            "prompt_tokens": attempt.usage.get("prompt_tokens", 0),
            "output_tokens": attempt.usage.get("output_tokens", 0),
            "tool_seconds": round(attempt.trace.tool_seconds, 3),
            "wall_seconds": round(attempt.wall_seconds, 1),
            "error_codes": dict(attempt.trace.error_codes),
        }
    )


def run_attempt(task: HardTask, target: Target, arm: Arm, harness: Harness) -> Attempt:
    with (
        tempfile.TemporaryDirectory(prefix="lw381-hard-") as scratch,
        IsolatedBroker(
            browser_dir=arm.browser_dir,
            addon_path=arm.addon_value,
            executable_dir=harness.executable_dir,
            engine=arm.engine,
            machine_identity=arm.machine_identity,
            phishing_list=arm.phishing_list,
            broker_command=arm.broker_command(
                Path(scratch) / "handoff.json", strict=True
            ),
        ) as broker,
    ):
        environment = broker.agent_environment()
        prompt = task.prompt(target.url)
        if harness.name == "claude":
            install_project_skill(harness.skill_dir, broker.work_dir)
            run, elapsed, _code, timed_out = run_pi(
                claude_command(harness.model, prompt, harness.executable),
                without_claude_session(environment),
                broker.work_dir,
                harness.timeout_seconds,
                parse_claude_events,
            )
        else:
            run, elapsed, _code, timed_out = run_pi(
                pi_command(
                    harness.model, harness.skill_dir, prompt, harness.executable
                ),
                environment,
                broker.work_dir,
                harness.timeout_seconds,
            )
        client = Client(
            harness.executable_dir / "live-web", environment, DEFAULT_SESSION_ID
        )
        truth = truth_from_sources(task, data_sources(client))
        trace = summarize(
            read_rows(Path(broker.variables["LIVE_WEB_DATA_DIR"])),
            keep_loads=True,
        )
    usage = run.to_json()
    return Attempt(
        run.final_answer,
        truth,
        timed_out,
        trace,
        {
            name: usage[name]
            for name in ("tool_calls", "model_calls", "prompt_tokens", "output_tokens")
        },
        elapsed,
    )


def hard_units(
    harness: str, tasks: Sequence[HardTask], store: RunStore, trials: int = HARD_TRIALS
) -> list[Unit]:
    units = schedule(harness, [task.target for task in tasks], range(1, trials + 1))
    done = {
        (
            str(record["harness"]),
            int(str(record["trial"])),
            str(record["target"]),
            str(record["engine"]),
        )
        for record in store.records(HARD_TASKS_FILE)
    }
    return pending(units, done)


Attempter = Callable[[HardTask, Target, Arm], Attempt]


def run_hard_tasks(
    units: Sequence[Unit],
    tasks: Mapping[str, HardTask],
    targets: Mapping[str, Target],
    arms: Mapping[BrokerEngine, Arm],
    store: RunStore,
    attempt: Attempter,
    clock: WallClock,
    progress: Callable[[str], None] = lambda _message: None,
) -> Stop:
    history = pacing_history(store)
    rules = replay_rules(store.records(HARD_TASKS_FILE), targets)
    for unit in units:
        target = targets[unit.task]
        if not rules.available(target, clock.now()):
            progress(f"skip {unit.task} {unit.engine.value}: held by a stop rule")
            continue
        started = wait_for_slot(history, target, clock)
        progress(f"hard {unit.trial} {unit.task} {unit.engine.value}")
        result = attempt(tasks[unit.task], target, arms[unit.engine])
        at = started.isoformat(timespec="seconds")
        loads = result.trace.page_loads or ({},)
        for load in loads:
            record_load(
                store,
                history,
                part=PART,
                target=target,
                engine=unit.engine.value,
                round_index=unit.trial,
                at=started,
                load=load or None,
            )
        record = hard_record(unit, tasks[unit.task], target, result, at)
        store.append(HARD_TASKS_FILE, record)
        progress(f"  {record['attribution']}")
        stop = rules.record(
            target, unit.trial, Outcome(str(record["outcome"])), clock.now()
        )
        if stop in (Stop.END_DAY, Stop.STOP_RUN):
            progress(f"stopping: {stop.value} after {target.key}")
            return stop
    return Stop.CONTINUE


def hard_task_findings(records: Iterable[Mapping[str, object]]) -> list[Finding]:
    by_pair: dict[tuple[str, int], dict[str, Mapping[str, object]]] = defaultdict(dict)
    for record in records:
        by_pair[(str(record["target"]), int(str(record["trial"])))][
            str(record["engine"])
        ] = record
    counts: dict[str, dict[str, list[int]]] = defaultdict(
        lambda: {BASELINE.value: [0, 0], CANDIDATE.value: [0, 0]}
    )
    for (target, _trial), engines in by_pair.items():
        if set(engines) != {BASELINE.value, CANDIDATE.value}:
            continue
        drift = all(
            record.get("attribution") == TaskOutcome.DEGRADED.value
            for record in engines.values()
        )
        if drift:
            continue
        for engine, record in engines.items():
            counts[target][engine][0] += bool(record.get("success"))
            counts[target][engine][1] += 1
    found = []
    for target, engines in sorted(counts.items()):
        first, second = engines[BASELINE.value], engines[CANDIDATE.value]
        if first[1] and second[1] and first[0] * second[1] != second[0] * first[1]:
            found.append(
                Finding(
                    f"task:hard:{target}",
                    f"{target}: {first[0]}/{first[1]} on the baseline, "
                    f"{second[0]}/{second[1]} on the candidate",
                )
            )
    return found
