from __future__ import annotations

import json
import re
import tempfile
import unicodedata
from collections import defaultdict
from collections.abc import Callable, Iterable, Mapping, Sequence
from dataclasses import dataclass, field
from datetime import datetime
from enum import StrEnum
from pathlib import Path
from typing import Final
from urllib.parse import urlsplit

from benchmark.broker import IsolatedBroker
from benchmark.claude_stream import parse_claude_events
from benchmark.pi_stream import parse_events
from benchmark.runner import (
    claude_command,
    install_project_skill,
    pi_command,
    without_claude_session,
)
from benchmark.switch.agentic import Harness
from benchmark.switch.arms import BASELINE, CANDIDATE, Arm
from benchmark.switch.client import Client
from benchmark.switch.confine import (
    API_ENDPOINTS,
    TASK_LOAD_CAP,
    AllowlistProxy,
    JournalWatcher,
    StopReason,
    confined_command,
    proxy_environment,
    run_confined,
    sandbox_profile,
)
from benchmark.switch.decision import Finding
from benchmark.switch.ledger import Kind, moment, of_kind, parse_moment
from benchmark.switch.plan import Unit, pending, schedule
from benchmark.switch.public import PublicRun, RunResult, classify_visit
from benchmark.switch.safety import (
    CONTROL_BLOCK_MESSAGE,
    Outcome,
    SafetyError,
    Stop,
    public_record,
)
from benchmark.switch.store import RunStore
from benchmark.switch.targets import Target
from benchmark.switch.trace import (
    Attribution,
    Trace,
    attribute,
    breaker_holds,
    read_rows,
    summarize,
)
from live_web.installation import BrokerEngine
from live_web.page_classifier import registrable_site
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
    OFF_LIST = "off_list"
    UNKNOWN = "unknown"
    LOAD_CAP = "load_cap"


@dataclass(frozen=True)
class HardTask:
    target: str
    json_type: str
    path: tuple[str | int, ...]
    kind: AnswerKind
    question: str
    needs_account: bool = False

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
    return bool(expected_text) and normalized_text(answer) == expected_text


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


def on_approved_page(url: object, target: Target) -> bool:
    if not isinstance(url, str):
        return False
    given, approved = urlsplit(url), urlsplit(target.url)
    return (
        given.scheme == approved.scheme
        and registrable_site(url) == target.site
        and given.path.rstrip("/") == approved.path.rstrip("/")
    )


def current_url(client: Client) -> object:
    tabs = client("tab", "list").result.get("tabs")
    if not isinstance(tabs, list):
        return None
    current = [tab for tab in tabs if isinstance(tab, Mapping) and tab.get("current")]
    return current[0].get("url") if len(current) == 1 else None


@dataclass(frozen=True)
class Attempt:
    answer: str
    truth: object | None
    timed_out: bool
    trace: Trace
    usage: Mapping[str, object] = field(default_factory=dict)
    wall_seconds: float = 0.0
    stopped: StopReason | None = None
    breakers: Mapping[str, datetime] = field(default_factory=dict)


def page_verdict(target: Target, attempt: Attempt) -> Outcome:
    return classify_visit(attempt.trace.page_loads, target)[0]


def classify(task: HardTask, target: Target, attempt: Attempt) -> TaskOutcome:
    page = page_verdict(target, attempt)
    if page is Outcome.OFF_LIST:
        return TaskOutcome.OFF_LIST
    if page is Outcome.BLOCKED:
        return TaskOutcome.BLOCKED
    if page is Outcome.CHALLENGE or attempt.stopped is StopReason.CHALLENGE:
        return TaskOutcome.CHALLENGED
    if page is Outcome.UNKNOWN:
        return TaskOutcome.UNKNOWN
    if attempt.stopped is StopReason.LOAD_CAP:
        return TaskOutcome.LOAD_CAP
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


def hard_record(
    unit: Unit,
    task: HardTask,
    target: Target,
    attempt: Attempt,
    started: datetime,
    ended: datetime,
) -> dict[str, object]:
    outcome = classify(task, target, attempt)
    loads = attempt.trace.page_loads
    final = loads[-1] if loads else {}
    return public_record(
        {
            "part": PART,
            "harness": unit.harness,
            "trial": unit.trial,
            "round": unit.trial,
            "target": target.key,
            "site": target.site,
            "engine": unit.engine.value,
            "started": moment(started),
            "ended": moment(ended),
            "success": outcome is TaskOutcome.SUCCESS,
            "attribution": outcome.value,
            "outcome": page_verdict(target, attempt).value,
            "page_class": final.get("page_class"),
            "challenge_outcome": final.get("challenge_outcome"),
            "vendor": final.get("vendor"),
            "listed_vendor": target.vendor,
            "loads": len(loads),
            "reason": None if attempt.stopped is None else attempt.stopped.value,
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


def harness_command(harness: Harness, prompt: str) -> list[str]:
    if harness.name == "claude":
        return claude_command(harness.model, prompt, harness.executable)
    return pi_command(harness.model, harness.skill_dir, prompt, harness.executable)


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
        AllowlistProxy(API_ENDPOINTS[harness.name]) as proxy,
    ):
        environment = broker.agent_environment()
        data_dir = Path(broker.variables["LIVE_WEB_DATA_DIR"])
        if harness.name == "claude":
            install_project_skill(harness.skill_dir, broker.work_dir)
            environment = without_claude_session(environment)
        watcher = JournalWatcher(data_dir, target)
        run, elapsed, _code, timed_out = run_confined(
            confined_command(
                harness_command(harness, task.prompt(target.url)),
                sandbox_profile(
                    Path(broker.variables["LIVE_WEB_SOCKET_PATH"]), proxy.port
                ),
            ),
            proxy_environment(environment, proxy.port),
            broker.work_dir,
            harness.timeout_seconds,
            parse_claude_events if harness.name == "claude" else parse_events,
            watcher,
        )
        client = Client(
            harness.executable_dir / "live-web",
            broker.agent_environment(),
            DEFAULT_SESSION_ID,
        )
        truth = (
            truth_from_sources(task, data_sources(client))
            if watcher.reason is None and on_approved_page(current_url(client), target)
            else None
        )
        trace = summarize(read_rows(data_dir), keep_loads=True)
        breakers = breaker_holds(data_dir)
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
        watcher.reason,
        breakers,
    )


def refuse_account_tasks(tasks: Sequence[HardTask]) -> None:
    signed_in = [task.target for task in tasks if task.needs_account]
    if signed_in:
        raise SafetyError(
            "nothing signs in, so these hard tasks are refused: " + ", ".join(signed_in)
        )


def hard_units(
    harness: str,
    tasks: Sequence[HardTask],
    records: Iterable[Mapping[str, object]],
    trials: int = HARD_TRIALS,
) -> list[Unit]:
    if trials > HARD_TRIALS:
        raise SafetyError(f"part C runs at most {HARD_TRIALS} trials")
    units = schedule(harness, [task.target for task in tasks], range(1, trials + 1))
    done = {
        (
            str(record["harness"]),
            int(str(record["round"])),
            str(record["target"]),
            str(record["engine"]),
        )
        for record in hard_attempts(records)
    }
    return pending(units, done)


def hard_attempts(
    records: Iterable[Mapping[str, object]],
) -> list[Mapping[str, object]]:
    return [
        record for record in of_kind(records, Kind.VISIT) if record.get("part") == PART
    ]


Attempter = Callable[[HardTask, Target, Arm], Attempt]


def task_ended(attempt: Attempt, started: datetime) -> datetime:
    moments = [
        parse_moment(load["at"])
        for load in attempt.trace.page_loads
        if load.get("at") is not None
    ]
    return max([started, *moments])


def run_hard_tasks(
    units: Sequence[Unit],
    tasks: Mapping[str, HardTask],
    targets: Mapping[str, Target],
    arms: Mapping[BrokerEngine, Arm],
    store: RunStore,
    run: PublicRun,
    attempt: Attempter,
    progress: Callable[[str], None] = lambda _message: None,
) -> RunResult:
    for unit in units:
        target = targets[unit.task]
        if run.held_until() is not None:
            return RunResult.stopped("the stop rules hold every site")
        run.guard(target, TASK_LOAD_CAP)
        if not run.available(target):
            progress(f"skip {unit.task} {unit.engine.value}: held by a stop rule")
            continue
        run.open_round(unit.trial)
        launch = run.launch(
            target, unit.engine.value, unit.trial, TASK_LOAD_CAP, harness=unit.harness
        )
        if launch is None:
            progress(f"skip {unit.task} {unit.engine.value}: held by a stop rule")
            continue
        started = launch.started
        progress(f"hard {unit.trial} {unit.task} {unit.engine.value}")
        result = attempt(tasks[unit.task], target, arms[unit.engine])
        ended = task_ended(result, started)
        stop, _record = run.record_visit(
            target=target,
            engine=unit.engine.value,
            round_index=unit.trial,
            started=started,
            ended=ended,
            loads=result.trace.page_loads,
            outcome=page_verdict(target, result),
            harness=unit.harness,
            intent=launch.intent,
        )
        run.record_holds(result.breakers, result.trace.page_loads)
        record = hard_record(unit, tasks[unit.task], target, result, started, ended)
        store.append(HARD_TASKS_FILE, record)
        progress(f"  {record['attribution']}")
        if stop is Stop.END_DAY:
            return RunResult.stopped(f"ended the day after {target.key}")
        if stop is Stop.STOP_RUN:
            return RunResult.stopped(CONTROL_BLOCK_MESSAGE)
    return RunResult.complete("hard tasks complete")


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
