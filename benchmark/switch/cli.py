from __future__ import annotations

import argparse
import os
import platform
import subprocess
import sys
import tempfile
from collections.abc import Callable, Mapping, Sequence
from datetime import datetime
from pathlib import Path
from typing import Final, cast

from benchmark.cli import write_generated_skill
from benchmark.isolation import resolve_claude_executable, resolve_pi_executable
from benchmark.runner import DEFAULT_TIMEOUT_SECONDS, skill_revision
from benchmark.switch.agentic import Harness, done_keys, run_units
from benchmark.switch.analysis import GATED_HARNESS, analyse, outcomes_by_task
from benchmark.switch.arms import BASELINE, CANDIDATE, ENGINES, Arm, arms_from
from benchmark.switch.decision import Explanations
from benchmark.switch.handoff import REPETITIONS, handoff_engines
from benchmark.switch.measures import measure_findings
from benchmark.switch.panel import (
    PANEL_ROUNDS,
    Panel,
    hard_site_evidence,
    panel_rounds,
    safety_evidence,
    visit_page,
)
from benchmark.switch.plan import (
    CLAUDE_TRIALS,
    PI_TRIALS,
    Unit,
    extension,
    pending,
    schedule,
)
from benchmark.switch.report import render
from benchmark.switch.safety import SafetyError
from benchmark.switch.soak import SoakPlan, soak_engines
from benchmark.switch.stats import discordant_tasks
from benchmark.switch.store import MEASURES_FILE, TRIALS_FILE, VISITS_FILE, RunStore
from benchmark.switch.targets import (
    APPROVED_TARGETS,
    PROPOSED_TARGETS,
    Target,
    TargetApprovalError,
    approved_targets,
)
from benchmark.tasks import KNOWN_TASKS, Task
from live_web.installation import BrokerEngine

REPOSITORY: Final = Path(__file__).resolve().parents[2]
TRIALS: Final = {"pi": PI_TRIALS, "claude": CLAUDE_TRIALS}
EXTENDED_HARNESSES: Final = frozenset({GATED_HARNESS})


def parity_tasks() -> tuple[Task, ...]:
    return tuple(task for task in KNOWN_TASKS if not task.public)


def _arms_arguments(parser: argparse.ArgumentParser) -> None:
    parser.add_argument("--camoufox", type=Path, required=True)
    parser.add_argument("--patched", type=Path, required=True)
    parser.add_argument("--addon", type=Path, action="append", default=[])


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
    report = commands.add_parser("analyse", help="apply the decision rule")
    report.add_argument("--run-dir", type=Path, required=True)
    report.add_argument("--explanations", type=Path)
    return parser


def _panel_parser(
    commands: argparse._SubParsersAction[argparse.ArgumentParser],
) -> None:
    panel = commands.add_parser(
        "panel", help="visit the approved public targets in paced rounds"
    )
    panel.add_argument("--run-dir", type=Path, required=True)
    panel.add_argument("--target", action="append", default=[])
    panel.add_argument("--rounds", type=int, default=PANEL_ROUNDS)
    panel.add_argument(
        "--quiet-since",
        type=datetime.fromisoformat,
        help="when this egress last ran protected-site automation",
    )
    _arms_arguments(panel)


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
    arms = dict(arms_from(arguments.camoufox, arguments.patched, arguments.addon))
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


def run(arguments: argparse.Namespace) -> int:
    store = RunStore(arguments.run_dir)
    prefix = arguments.lock.split() if arguments.lock else []
    forwarded = [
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
    ]
    while planned_units(arguments, store):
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
    arms = arms_from(arguments.camoufox, arguments.patched, arguments.addon)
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


def panel(arguments: argparse.Namespace) -> int:
    targets = approved_targets(arguments.target)
    store = RunStore(arguments.run_dir)
    arms = arms_from(arguments.camoufox, arguments.patched, arguments.addon)
    record_arms(store, arms)
    executable_dir = Path(sys.executable).parent
    outcome = Panel(
        panel_rounds(targets, arguments.rounds),
        store,
        lambda visit: visit_page(visit.target, arms[visit.engine], executable_dir),
        arguments.quiet_since,
    ).run()
    print(outcome, file=sys.stderr)
    return 0


def known_targets() -> tuple[Target, ...]:
    approved = {target.key for target in APPROVED_TARGETS}
    return APPROVED_TARGETS + tuple(
        target for target in PROPOSED_TARGETS if target.key not in approved
    )


def report(arguments: argparse.Namespace) -> int:
    store = RunStore(arguments.run_dir)
    explanations = Explanations.load(arguments.explanations)
    trials = list(store.records(TRIALS_FILE))
    measured = measure_findings(store.records(MEASURES_FILE))
    visits = list(store.records(VISITS_FILE))
    targets = known_targets()
    analysis = analyse(
        trials,
        explanations,
        safety=safety_evidence(
            visits, {target.key: target.vendor for target in targets}
        ),
        hard_sites=hard_site_evidence(visits, targets),
        extra_agentic=measured.agentic,
        extra_efficiency=measured.efficiency,
    )
    print(render(analysis, store.manifest(), explanations))
    return 0


def main(argv: Sequence[str] | None = None) -> int:
    arguments = build_parser().parse_args(argv)
    commands: dict[str, Callable[[argparse.Namespace], int]] = {
        "agentic": agentic,
        "run": run,
        "soak": soak,
        "handoff": handoff,
        "panel": panel,
        "analyse": report,
    }
    try:
        return commands[arguments.command](arguments)
    except (TargetApprovalError, SafetyError) as error:
        print(f"refused: {error}", file=sys.stderr)
        return 2
