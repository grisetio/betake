from __future__ import annotations

import argparse
import json
import os
import platform
import signal
import subprocess
import sys
import tempfile
import time
from collections.abc import Callable, Mapping, Sequence
from datetime import datetime
from pathlib import Path
from typing import Final, TextIO, cast

from benchmark.cli import write_generated_skill
from benchmark.isolation import resolve_claude_executable, resolve_pi_executable
from benchmark.runner import DEFAULT_TIMEOUT_SECONDS, skill_revision
from benchmark.switch.agentic import done_keys, run_units
from benchmark.switch.analysis import GATED_HARNESS, analyse, outcomes_by_task
from benchmark.switch.arms import (
    BASELINE,
    CANDIDATE,
    ENGINES,
    Arm,
    arms_from,
    require_public_identity,
)
from benchmark.switch.confine import TASK_LOAD_CAP
from benchmark.switch.decision import Explanations, Finding
from benchmark.switch.detectors import (
    DETECTORS_FILE,
    detector_findings,
    load_bundles,
    run_detectors,
)
from benchmark.switch.detectors import build as build_detectors
from benchmark.switch.detectors import compare as compare_detectors
from benchmark.switch.egress import egress_counts, record_egress
from benchmark.switch.frozen_code import frozen_code
from benchmark.switch.handoff import REPETITIONS, handoff_engines
from benchmark.switch.hard_tasks import (
    HARD_TASKS,
    HARD_TASKS_FILE,
    HARD_TRIALS,
    hard_task_findings,
    hard_units,
    refuse_account_tasks,
    run_attempt,
    run_hard_tasks,
)
from benchmark.switch.hard_tasks import PART as HARD_PART
from benchmark.switch.harness import Harness
from benchmark.switch.ledger import (
    LOAD_BUDGET,
    PUBLIC_ROOT,
    Kind,
    PublicLedger,
    moment,
    require_account_home,
    round_zero_failures,
)
from benchmark.switch.measures import measure_findings
from benchmark.switch.panel import (
    PANEL_ROUNDS,
    Panel,
    hard_site_evidence,
    panel_rounds,
    panel_visits,
    safety_evidence,
    visit_page,
)
from benchmark.switch.panel import PART as PANEL_PART
from benchmark.switch.plan import (
    CLAUDE_TRIALS,
    PI_TRIALS,
    Unit,
    extension,
    pending,
    schedule,
)
from benchmark.switch.public import PublicRun, RealWallClock, RunResult
from benchmark.switch.real_pages import PART as REAL_PART
from benchmark.switch.real_pages import ROUNDS as REAL_PAGE_ROUNDS
from benchmark.switch.real_pages import (
    BrowserSession,
    RealPageRun,
    efficiency_targets,
    page_sequence,
    real_page_findings,
    real_page_sessions,
    round_order,
)
from benchmark.switch.reaper import reap
from benchmark.switch.report import render
from benchmark.switch.safety import KEY_TEXT, SafetyError, earliest_round
from benchmark.switch.soak import SoakPlan, soak_engines
from benchmark.switch.stats import discordant_tasks
from benchmark.switch.store import MEASURES_FILE, TRIALS_FILE, RunStore
from benchmark.switch.sweep import (
    live_roots,
    marks_in,
    owned_roots,
    process_commands,
    sweep_stale_roots,
)
from benchmark.switch.system_identity import (
    SystemIdentityError,
    read_system_values,
    system_identity,
)
from benchmark.switch.targets import (
    APPROVED_TARGETS,
    PROPOSED_TARGETS,
    Role,
    Target,
    TargetApprovalError,
    approved_targets,
)
from benchmark.tasks import KNOWN_TASKS, Task
from live_web.installation import BrokerEngine
from live_web.machine_identity import MachineIdentity

REPOSITORY: Final = Path(__file__).resolve().parents[2]
EGRESS_HELP: Final = (
    "a broker journal to count this egress's protected-site loads in the last "
    "48 hours, as context; read only, counts only"
)
TRIALS: Final = {"pi": PI_TRIALS, "claude": CLAUDE_TRIALS}
EXTENDED_HARNESSES: Final = frozenset({GATED_HARNESS})
DETECTOR_RUNS: Final = 3
LOCK_POLL_SECONDS: Final = 20.0
CHUNK_GAP_SECONDS: Final = LOCK_POLL_SECONDS + 10.0
DETECTOR_SEED: Final = 381


def parity_tasks() -> tuple[Task, ...]:
    return tuple(task for task in KNOWN_TASKS if not task.public)


def _arms_arguments(parser: argparse.ArgumentParser) -> None:
    parser.add_argument("--camoufox", type=Path, required=True)
    parser.add_argument("--patched", type=Path, required=True)
    parser.add_argument("--addon", type=Path, action="append", default=[])
    parser.add_argument(
        "--phishing-list",
        type=Path,
        help="a local copy of uBlock Origin's curben-phishing list for the patched build",
    )


def _agentic_arguments(parser: argparse.ArgumentParser) -> None:
    parser.add_argument("--run-dir", type=Path, required=True)
    parser.add_argument("--harness", choices=sorted(TRIALS), required=True)
    parser.add_argument("--model", required=True)
    parser.add_argument("--executable", required=True)
    parser.add_argument("--task", action="append", default=[])
    parser.add_argument("--trials", type=int)
    parser.add_argument("--timeout", type=float, default=DEFAULT_TIMEOUT_SECONDS)
    _arms_arguments(parser)


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="python -m benchmark.switch")
    commands = parser.add_subparsers(dest="command", required=True)
    agentic = commands.add_parser("agentic", help="run pending part A trials")
    _agentic_arguments(agentic)
    agentic.add_argument("--max-units", type=int)
    run = commands.add_parser(
        "run", help="run every part in lock-held chunks, then analyse"
    )
    _agentic_arguments(run)
    run.add_argument("--chunk", type=int, default=8)
    run.add_argument(
        "--chunk-gap",
        type=float,
        default=CHUNK_GAP_SECONDS,
        help="seconds without the lock between chunks, so other waiters can take it",
    )
    run.add_argument("--lock", default="", help="command prefix that holds the lock")
    soak = commands.add_parser(
        "soak", help="soak both engines side by side, then kill and recover"
    )
    soak.add_argument("--run-dir", type=Path, required=True)
    soak.add_argument("--active-minutes", type=float, default=SoakPlan.active_minutes)
    _arms_arguments(soak)
    handoff = commands.add_parser(
        "handoff", help="hand a sign-in to a scripted user on each engine"
    )
    handoff.add_argument("--run-dir", type=Path, required=True)
    handoff.add_argument("--repetitions", type=int, default=REPETITIONS)
    _arms_arguments(handoff)
    _panel_parser(commands)
    _hard_tasks_command(commands)
    _real_pages_command(commands)
    acknowledge = commands.add_parser(
        "acknowledge",
        help="for the user only: release the hold after a control site blocked",
    )
    acknowledge.add_argument("--site", required=True)
    _window_argument(acknowledge)
    report = commands.add_parser("analyse", help="apply the decision rule")
    report.add_argument("--run-dir", type=Path, required=True)
    report.add_argument("--explanations", type=Path)
    detectors = commands.add_parser(
        "detectors", help="run part D's offline detectors on loopback"
    )
    actions = detectors.add_subparsers(dest="action", required=True)
    build = actions.add_parser("build", help="clone the pins and bundle them")
    build.add_argument("--out", type=Path, required=True)
    scripted = actions.add_parser("run", help="run the scripted scenario")
    scripted.add_argument("--bundles", type=Path, required=True)
    scripted.add_argument("--run-dir", type=Path, required=True)
    scripted.add_argument("--runs", type=int, default=DETECTOR_RUNS)
    scripted.add_argument("--seed", type=int, default=DETECTOR_SEED)
    _arms_arguments(scripted)
    compared = actions.add_parser("compare", help="list engine differences")
    compared.add_argument("--run-dir", type=Path, required=True)
    return parser


def _panel_parser(
    commands: argparse._SubParsersAction[argparse.ArgumentParser],
) -> None:
    panel = commands.add_parser(
        "panel", help="visit the approved public targets in paced rounds"
    )
    _public_arguments(panel)
    panel.add_argument("--rounds", type=int, default=PANEL_ROUNDS)


def selected(ids: Sequence[str]) -> tuple[Task, ...]:
    tasks = parity_tasks()
    if not ids:
        return tasks
    by_id = {task.id: task for task in tasks}
    unknown = [task_id for task_id in ids if task_id not in by_id]
    if unknown:
        raise SystemExit("unknown or public task: " + ", ".join(unknown))
    return tuple(by_id[task_id] for task_id in ids)


def planned_units(arguments: argparse.Namespace, store: RunStore) -> list[Unit]:
    tasks = [task.id for task in selected(arguments.task)]
    trials = arguments.trials or TRIALS[arguments.harness]
    units = schedule(arguments.harness, tasks, range(1, trials + 1))
    finished = done_keys(store)
    remaining = pending(units, finished)
    if remaining or arguments.harness not in EXTENDED_HARNESSES:
        return remaining
    records = [
        record
        for record in store.records(TRIALS_FILE)
        if int(str(record["trial"])) <= trials
    ]
    outcomes = outcomes_by_task(records, arguments.harness)
    discordant = [
        item.task
        for item in discordant_tasks(outcomes, BASELINE.value, CANDIDATE.value)
    ]
    return pending(extension(arguments.harness, tasks, discordant, trials), finished)


def resolve_harness(arguments: argparse.Namespace, skill_dir: Path) -> Harness:
    resolve: Callable[[str], str] = (
        resolve_claude_executable
        if arguments.harness == "claude"
        else resolve_pi_executable
    )
    return Harness(
        name=arguments.harness,
        model=arguments.model,
        executable=resolve(arguments.executable),
        skill_dir=skill_dir,
        executable_dir=Path(sys.executable).parent,
        timeout_seconds=arguments.timeout,
    )


def record_arms(store: RunStore, arms: Mapping[BrokerEngine, Arm]) -> dict[str, object]:
    manifest = store.manifest()
    expected = {engine.value: arm.record() for engine, arm in arms.items()}
    if manifest.get("arms") not in (None, expected):
        raise SystemExit("this run directory recorded other builds; start a new one")
    commit = subprocess.run(
        ["git", "-C", str(REPOSITORY), "rev-parse", "HEAD"],
        capture_output=True,
        text=True,
        check=False,
    ).stdout.strip()
    manifest |= {
        "arms": expected,
        "commit": manifest.get("commit", commit),
        "host": {"machine": platform.machine(), "mac": platform.mac_ver()[0]},
    }
    store.write_manifest(manifest)
    return manifest


def write_manifest(
    store: RunStore, arms: Mapping[BrokerEngine, Arm], harness: Harness
) -> None:
    manifest = record_arms(store, arms)
    models = dict(cast("Mapping[str, str]", manifest.get("models", {})))
    if models.get(harness.name) not in (None, harness.model):
        raise SystemExit(f"this run directory recorded another {harness.name} model")
    models[harness.name] = harness.model
    store.write_manifest(
        {**manifest, "models": models, "skill": skill_revision(harness.skill_dir)}
    )


def agentic(arguments: argparse.Namespace) -> int:
    store = RunStore(arguments.run_dir)
    arms = dict(
        arms_from(
            arguments.camoufox,
            arguments.patched,
            arguments.addon,
            phishing_list=arguments.phishing_list,
        )
    )
    units = planned_units(arguments, store)
    if arguments.max_units is not None:
        units = units[: arguments.max_units]
    if not units:
        print("no pending trials", file=sys.stderr)
        return 0
    with tempfile.TemporaryDirectory(prefix="lwb-skill-") as generated:
        harness = resolve_harness(arguments, write_generated_skill(Path(generated)))
        write_manifest(store, arms, harness)
        by_id = {task.id: task for task in parity_tasks()}
        run_units(
            units,
            by_id,
            arms,
            harness,
            store,
            lambda text: print(text, file=sys.stderr),
        )
    return 0


def agentic_arguments(arguments: argparse.Namespace, store: RunStore) -> list[str]:
    return [
        "--run-dir",
        str(store.directory),
        "--harness",
        arguments.harness,
        "--model",
        arguments.model,
        "--executable",
        arguments.executable,
        "--timeout",
        str(arguments.timeout),
        "--camoufox",
        str(arguments.camoufox),
        "--patched",
        str(arguments.patched),
        *(item for task in arguments.task for item in ("--task", task)),
        *(item for addon in arguments.addon for item in ("--addon", str(addon))),
        *(("--trials", str(arguments.trials)) if arguments.trials else ()),
        *(
            ("--phishing-list", str(arguments.phishing_list))
            if arguments.phishing_list
            else ()
        ),
    ]


def run(arguments: argparse.Namespace) -> int:
    store = RunStore(arguments.run_dir)
    prefix = arguments.lock.split() if arguments.lock else []
    forwarded = agentic_arguments(arguments, store)
    chunks = 0
    while planned_units(arguments, store):
        if chunks:
            time.sleep(arguments.chunk_gap)
        chunks += 1
        completed = subprocess.run(
            [
                *prefix,
                sys.executable,
                "-m",
                "benchmark.switch",
                "agentic",
                *forwarded,
                "--max-units",
                str(arguments.chunk),
            ],
            env={
                name: value
                for name, value in os.environ.items()
                if not name.startswith("LIVE_WEB_")
            },
            check=False,
        )
        if completed.returncode != 0:
            return completed.returncode
    return report(argparse.Namespace(run_dir=store.directory, explanations=None))


def ordered_arms(arguments: argparse.Namespace, store: RunStore) -> list[Arm]:
    arms = arms_from(
        arguments.camoufox,
        arguments.patched,
        arguments.addon,
        phishing_list=arguments.phishing_list,
    )
    record_arms(store, arms)
    return [arms[engine] for engine in ENGINES]


def soak(arguments: argparse.Namespace) -> int:
    store = RunStore(arguments.run_dir)
    arms = ordered_arms(arguments, store)
    plan = SoakPlan(active_minutes=arguments.active_minutes)
    for record in soak_engines(arms, plan, Path(sys.executable).parent):
        store.append(MEASURES_FILE, record)
    return 0


def handoff(arguments: argparse.Namespace) -> int:
    store = RunStore(arguments.run_dir)
    arms = ordered_arms(arguments, store)
    for record in handoff_engines(
        arms, Path(sys.executable).parent, arguments.repetitions
    ):
        print(record, file=sys.stderr)
        store.append(MEASURES_FILE, record)
    return 0


def read_public_identity() -> MachineIdentity:
    return system_identity(read_system_values())


def public_arms(arguments: argparse.Namespace) -> Mapping[BrokerEngine, Arm]:
    identity = read_public_identity()
    require_public_identity(identity)
    return arms_from(
        arguments.camoufox,
        arguments.patched,
        arguments.addon,
        identity,
        arguments.phishing_list,
    )


def egress_counter(
    journal: Path | None, targets: Sequence[Target]
) -> Callable[[datetime], Mapping[str, object]]:
    sites = {
        target.site
        for target in targets
        if target.site and target.role in (Role.PROTECTED, Role.SEARCH)
    }
    return lambda now: egress_counts(journal, sites, now)


def known_targets() -> tuple[Target, ...]:
    approved = {target.key for target in APPROVED_TARGETS}
    return APPROVED_TARGETS + tuple(
        target for target in PROPOSED_TARGETS if target.key not in approved
    )


def public_ledger() -> PublicLedger:
    require_account_home()
    return PublicLedger(PUBLIC_ROOT)


def run_window(text: str) -> str:
    if KEY_TEXT.fullmatch(text) is None:
        raise argparse.ArgumentTypeError(
            "a run window is lowercase letters, digits and -"
        )
    return text


def _window_argument(parser: argparse.ArgumentParser) -> None:
    parser.add_argument(
        "--window",
        type=run_window,
        required=True,
        help="the named run window that scopes round 0 and the load budget",
    )


def _public_arguments(parser: argparse.ArgumentParser) -> None:
    parser.add_argument("--run-dir", type=Path, required=True)
    _window_argument(parser)
    parser.add_argument(
        "--reap",
        action="store_true",
        help="kill processes left in earlier benchmark roots and record it, "
        "instead of refusing to start",
    )
    parser.add_argument("--target", action="append", default=[])
    parser.add_argument("--egress-journal", type=Path, help=EGRESS_HELP)
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="check approval, identity and the shared record, print the schedule, "
        "and start no broker",
    )
    _arms_arguments(parser)


def describe_state(run: PublicRun) -> list[str]:
    state = run.state()
    now = run.clock.now()
    lines = [
        f"shared record: {run.ledger.path}",
        f"loads used: {state.loads_used} of {LOAD_BUDGET}",
    ]
    held = state.rules.held_until(now)
    if held is not None:
        lines.append(f"held until {held.isoformat(timespec='seconds')}")
    lines += [
        f"retired: {site}"
        + ("" if until is None else f" until {until.isoformat(timespec='seconds')}")
        for site, until in sorted(state.rules.retired.items())
        if state.rules.retired_site(site, now)
    ]
    lines += [
        f"broker hold: {site} until {until.isoformat(timespec='seconds')}"
        for site, until in sorted(state.holds.items())
        if until > now
    ]
    lines += [
        f"round 0: {failure}"
        for failure in round_zero_failures(run.records(), run.approved, run.window)
    ]
    lines.append(
        "next round from "
        + earliest_round(state.round_starts, now).isoformat(timespec="seconds")
    )
    return lines


def dry_run(run: PublicRun, schedule_lines: Sequence[str]) -> RunResult:
    for line in [*describe_state(run), *schedule_lines]:
        print(line)
    held = run.held_until()
    if held is not None:
        return RunResult.stopped(f"the stop rules hold every site until {held}")
    return RunResult.complete("dry run: nothing was visited")


def finish(result: RunResult) -> int:
    print(result, file=sys.stderr)
    return result.exit_code


def start_public_run(
    run: PublicRun, reap_roots: bool, directory: Path | None = None
) -> None:
    temporary = directory or Path(tempfile.gettempdir())
    live = live_roots(temporary, process_commands())
    if live and not reap_roots:
        raise SafetyError(
            "earlier benchmark roots still have live processes or sockets: "
            + ", ".join(str(path) for path in live)
            + "; pass --reap to kill them"
        )
    if live:
        leftover = [path for path, _modified in owned_roots(temporary)]
        killed = reap([], live, marks=marks_in(leftover))
        run.ledger.append(
            Kind.REAP,
            {
                "at": moment(run.clock.now()),
                "roots": len(live),
                "processes": len(killed),
                "window": run.window,
            },
        )
        print(f"reaped {len(killed)} processes in {len(live)} roots", file=sys.stderr)
    for path in sweep_stale_roots(directory):
        print(f"removed a stale broker root: {path}", file=sys.stderr)


def panel(arguments: argparse.Namespace) -> int:
    approved = approved_targets([])
    targets = approved_targets(arguments.target)
    plan = panel_rounds(targets, approved, arguments.rounds)
    arms = public_arms(arguments)
    clock = RealWallClock()
    with public_ledger() as ledger:
        run = PublicRun(ledger, approved, PANEL_PART, clock, arguments.window)
        if arguments.dry_run:
            done = {
                (
                    record.get("round"),
                    record.get("order"),
                    record.get("target"),
                    record.get("engine"),
                )
                for record in panel_visits(run.records())
                if not record.get("sentinel")
            }
            return finish(
                dry_run(
                    run,
                    [
                        f"round {visit.round_index} order {visit.order} "
                        f"{visit.target.key} on {visit.engine.value}"
                        for visits in plan
                        for visit in visits
                        if visit.sentinel or visit.key not in done
                    ],
                )
            )
        start_public_run(run, arguments.reap)
        store = RunStore(arguments.run_dir)
        record_arms(store, arms)
        executable_dir = Path(sys.executable).parent
        result = Panel(
            plan,
            run,
            store,
            lambda visit: visit_page(visit.target, arms[visit.engine], executable_dir),
            egress_counter(arguments.egress_journal, targets),
        ).run_panel()
    return finish(result)


def _hard_tasks_command(
    commands: argparse._SubParsersAction[argparse.ArgumentParser],
) -> None:
    parser = commands.add_parser(
        "hard-tasks", help="run part C's read-only agentic tasks on approved targets"
    )
    _public_arguments(parser)
    parser.add_argument("--harness", choices=sorted(TRIALS), required=True)
    parser.add_argument("--model", required=True)
    parser.add_argument("--executable", required=True)
    parser.add_argument("--trials", type=int, default=HARD_TRIALS)
    parser.add_argument("--timeout", type=float, default=DEFAULT_TIMEOUT_SECONDS)


def hard_tasks(arguments: argparse.Namespace) -> int:
    known = {task.target for task in HARD_TASKS}
    unknown = sorted(set(arguments.target) - known)
    if unknown:
        raise SystemExit("no hard task on: " + ", ".join(unknown))
    wanted = [
        task
        for task in HARD_TASKS
        if not arguments.target or task.target in arguments.target
    ]
    refuse_account_tasks(wanted)
    approved = approved_targets([])
    targets = approved_targets([task.target for task in wanted])
    arms = dict(public_arms(arguments))
    clock = RealWallClock()
    with public_ledger() as ledger:
        run = PublicRun(ledger, approved, HARD_PART, clock, arguments.window)
        units = hard_units(arguments.harness, wanted, run.records(), arguments.trials)
        by_key = {target.key: target for target in targets}
        for unit in units[:1]:
            run.guard(by_key[unit.task], TASK_LOAD_CAP)
        run.require_sentinel_pass()
        if arguments.dry_run:
            return finish(
                dry_run(
                    run,
                    [
                        f"trial {unit.trial} {unit.task} on {unit.engine.value}"
                        for unit in units
                    ],
                )
            )
        start_public_run(run, arguments.reap)
        store = RunStore(arguments.run_dir)
        now = clock.now()
        record_egress(
            store,
            HARD_PART,
            0,
            now,
            egress_counter(arguments.egress_journal, targets)(now),
        )
        with (
            tempfile.TemporaryDirectory(prefix="lwb-skill-") as generated,
            frozen_code() as code,
        ):
            harness = resolve_harness(arguments, write_generated_skill(Path(generated)))
            write_manifest(store, arms, harness)
            result = run_hard_tasks(
                units,
                {task.target: task for task in wanted},
                by_key,
                arms,
                store,
                run,
                lambda task, target, arm: run_attempt(task, target, arm, harness, code),
                lambda text: print(text, file=sys.stderr),
            )
    return finish(result)


def _real_pages_command(
    commands: argparse._SubParsersAction[argparse.ArgumentParser],
) -> None:
    parser = commands.add_parser(
        "real-pages", help="time real control pages on both engines, counts only"
    )
    _public_arguments(parser)
    parser.add_argument("--rounds", type=int, default=REAL_PAGE_ROUNDS)


def real_pages(arguments: argparse.Namespace) -> int:
    if arguments.rounds > REAL_PAGE_ROUNDS:
        raise SafetyError(f"part D runs at most {REAL_PAGE_ROUNDS} rounds")
    approved = approved_targets([])
    targets = efficiency_targets(approved_targets(arguments.target))
    if not targets:
        raise SystemExit("no approved target is marked for real-page efficiency")
    arms = public_arms(arguments)
    clock = RealWallClock()
    with public_ledger() as ledger:
        run = PublicRun(ledger, approved, REAL_PART, clock, arguments.window)
        for target in targets:
            run.guard(target)
        run.require_sentinel_pass()
        if arguments.dry_run:
            done = real_page_sessions(run.records())
            return finish(
                dry_run(
                    run,
                    [
                        f"round {round_index} {engine.value}: "
                        + ", ".join(target.key for target in page_sequence(targets))
                        for round_index in range(1, arguments.rounds + 1)
                        for engine in round_order(round_index)
                        if (round_index, engine.value) not in done
                    ],
                )
            )
        start_public_run(run, arguments.reap)
        store = RunStore(arguments.run_dir)
        now = clock.now()
        record_egress(
            store,
            REAL_PART,
            0,
            now,
            egress_counter(arguments.egress_journal, targets)(now),
        )
        record_arms(store, arms)
        executable_dir = Path(sys.executable).parent
        result = RealPageRun(
            store, targets, arms, run, lambda text: print(text, file=sys.stderr)
        )(
            range(1, arguments.rounds + 1),
            lambda arm: BrowserSession(arm, executable_dir),
        )
    return finish(result)


def typed_confirmation(
    site: str, terminal: TextIO | None = None, prompt: TextIO | None = None
) -> None:
    reader = sys.stdin if terminal is None else terminal
    writer = sys.stderr if prompt is None else prompt
    if reader is None or writer is None or not reader.isatty():
        raise SafetyError(
            "acknowledge needs a person at an interactive terminal to type the site"
        )
    print(f"Type {site} to acknowledge its control block: ", end="", file=writer)
    writer.flush()
    if reader.readline().strip() != site:
        raise SafetyError("the typed name did not match; nothing was acknowledged")


def acknowledge(arguments: argparse.Namespace) -> int:
    typed_confirmation(arguments.site)
    with public_ledger() as ledger:
        run = PublicRun(ledger, (), PANEL_PART, RealWallClock(), arguments.window)
        blocked = run.state().rules.control_blocked
        if blocked != arguments.site:
            raise SafetyError(
                f"no unacknowledged control block on {arguments.site}"
                + ("" if blocked is None else f"; the blocked control is {blocked}")
            )
        run.acknowledge(arguments.site)
    print(f"acknowledged the control block on {arguments.site}", file=sys.stderr)
    return 0


def public_findings(store: RunStore) -> tuple[list[Finding], list[Finding]]:
    return (
        [
            *hard_task_findings(store.records(HARD_TASKS_FILE)),
            *detector_findings(store.records(DETECTORS_FILE)),
        ],
        real_page_findings(store.records(MEASURES_FILE)),
    )


def report(arguments: argparse.Namespace) -> int:
    store = RunStore(arguments.run_dir)
    explanations = Explanations.load(arguments.explanations)
    trials = list(store.records(TRIALS_FILE))
    measured = measure_findings(store.records(MEASURES_FILE))
    shared = public_ledger().records()
    hard, real = public_findings(store)
    analysis = analyse(
        trials,
        explanations,
        safety=safety_evidence(shared, APPROVED_TARGETS),
        hard_sites=hard_site_evidence(shared, known_targets()),
        extra_agentic=measured.agentic,
        extra_efficiency=(*measured.efficiency, *real),
        extra_hard_sites=hard,
    )
    print(render(analysis, store.manifest(), explanations))
    return 0


def detectors(arguments: argparse.Namespace) -> int:
    if arguments.action == "build":
        manifest = build_detectors(arguments.out)
        print(json.dumps(manifest, indent=1))
        return 0
    store = RunStore(arguments.run_dir)
    if arguments.action == "compare":
        for finding in compare_detectors(list(store.records(DETECTORS_FILE))):
            print(f"{finding.key}: {finding.summary}")
        return 0
    arms = dict(
        arms_from(
            arguments.camoufox,
            arguments.patched,
            arguments.addon,
            phishing_list=arguments.phishing_list,
        )
    )
    run_detectors(
        arms,
        load_bundles(arguments.bundles),
        store,
        arguments.runs,
        arguments.seed,
        Path(sys.executable).parent,
        lambda text: print(text, file=sys.stderr),
    )
    return 0


def exit_on_termination(signum: int, _frame: object) -> None:
    raise SystemExit(128 + signum)


def main(argv: Sequence[str] | None = None) -> int:
    signal.signal(signal.SIGTERM, exit_on_termination)
    arguments = build_parser().parse_args(argv)
    commands: dict[str, Callable[[argparse.Namespace], int]] = {
        "agentic": agentic,
        "run": run,
        "soak": soak,
        "handoff": handoff,
        "panel": panel,
        "hard-tasks": hard_tasks,
        "real-pages": real_pages,
        "acknowledge": acknowledge,
        "analyse": report,
        "detectors": detectors,
    }
    try:
        return commands[arguments.command](arguments)
    except (TargetApprovalError, SafetyError, SystemIdentityError) as error:
        print(f"refused: {error}", file=sys.stderr)
        return 2
    except Exception as error:  # noqa: BLE001
        print(f"failed: {type(error).__name__}: {error}", file=sys.stderr)
        return 2
