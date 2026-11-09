from __future__ import annotations

import argparse
import os
import platform
import subprocess
import sys
import tempfile
from collections.abc import Callable, Mapping, Sequence
from pathlib import Path
from typing import Final, cast

from benchmark.cli import write_generated_skill
from benchmark.isolation import resolve_claude_executable, resolve_pi_executable
from benchmark.runner import DEFAULT_TIMEOUT_SECONDS, skill_revision
from benchmark.switch.agentic import Harness, done_keys, run_units
from benchmark.switch.analysis import GATED_HARNESS, analyse, outcomes_by_task
from benchmark.switch.arms import BASELINE, CANDIDATE, Arm, arms_from
from benchmark.switch.decision import Explanations
from benchmark.switch.plan import (
    CLAUDE_TRIALS,
    PI_TRIALS,
    Unit,
    extension,
    pending,
    schedule,
)
from benchmark.switch.report import render
from benchmark.switch.stats import discordant_tasks
from benchmark.switch.store import TRIALS_FILE, RunStore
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
    report = commands.add_parser("analyse", help="apply the decision rule")
    report.add_argument("--run-dir", type=Path, required=True)
    report.add_argument("--explanations", type=Path)
    return parser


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


def write_manifest(
    store: RunStore, arms: Mapping[BrokerEngine, Arm], harness: Harness
) -> None:
    manifest = store.manifest()
    expected = {engine.value: arm.record() for engine, arm in arms.items()}
    if manifest.get("arms") not in (None, expected):
        raise SystemExit("this run directory recorded other builds; start a new one")
    models = dict(cast("Mapping[str, str]", manifest.get("models", {})))
    if models.get(harness.name) not in (None, harness.model):
        raise SystemExit(f"this run directory recorded another {harness.name} model")
    models[harness.name] = harness.model
    commit = subprocess.run(
        ["git", "-C", str(REPOSITORY), "rev-parse", "HEAD"],
        capture_output=True,
        text=True,
        check=False,
    ).stdout.strip()
    store.write_manifest(
        {
            **manifest,
            "arms": expected,
            "models": models,
            "commit": manifest.get("commit", commit),
            "skill": skill_revision(harness.skill_dir),
            "host": {"machine": platform.machine(), "mac": platform.mac_ver()[0]},
        }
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


def report(arguments: argparse.Namespace) -> int:
    store = RunStore(arguments.run_dir)
    explanations = Explanations.load(arguments.explanations)
    trials = list(store.records(TRIALS_FILE))
    print(render(analyse(trials, explanations), store.manifest(), explanations))
    return 0


def main(argv: Sequence[str] | None = None) -> int:
    arguments = build_parser().parse_args(argv)
    commands = {"agentic": agentic, "run": run, "analyse": report}
    return commands[arguments.command](arguments)
