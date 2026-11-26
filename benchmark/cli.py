from __future__ import annotations

import argparse
import os
import shutil
import sys
import tempfile
from collections.abc import Sequence
from pathlib import Path

from benchmark.binaries import BinaryMissing, binaries
from benchmark.broker import BrokerStartError
from benchmark.isolation import (
    ADDON_PATHS_ENV,
    BROWSER_DIR_ENV,
    PHISHING_LIST_ENV,
    IsolationError,
    resolve_claude_executable,
    resolve_pi_executable,
)
from benchmark.report import render_summary
from benchmark.runner import (
    DEFAULT_TIMEOUT_SECONDS,
    MissingUsageError,
    RunConfig,
    run_suite,
)
from benchmark.server import FixtureServer
from benchmark.tasks import select_tasks

REPOSITORY_ROOT = Path(__file__).resolve().parent.parent
SKILL_NAME = "betake"
GENERATED_SKILL = REPOSITORY_ROOT / "boundary" / "cli" / "skill.md"
DEFAULT_RESULTS_DIR = REPOSITORY_ROOT / ".work" / "benchmark" / "results"


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="python -m benchmark")
    commands = parser.add_subparsers(dest="command", required=True)
    run = commands.add_parser("run", help="run benchmark tasks through Pi")
    run.add_argument("--model", required=True, help="Pi model pattern")
    run.add_argument(
        "--skill", type=Path, help="skill directory; defaults to the generated skill"
    )
    run.add_argument(
        "--public", action="store_true", help="include tasks that use public sites"
    )
    run.add_argument(
        "--visual",
        action="store_true",
        help="include tasks that need visual observation or pointer input",
    )
    run.add_argument("--task", action="append", default=[], help="task id")
    run.add_argument(
        "--agent",
        choices=("pi", "claude"),
        default="pi",
        help="agent harness that runs each task",
    )
    run.add_argument("--pi", default="pi", help="Pi executable, not a wrapper")
    run.add_argument(
        "--claude", default="claude", help="Claude Code executable, not a wrapper"
    )
    run.add_argument("--timeout", type=float, default=DEFAULT_TIMEOUT_SECONDS)
    run.add_argument("--results-dir", type=Path, default=DEFAULT_RESULTS_DIR)
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    arguments = build_parser().parse_args(argv)
    with tempfile.TemporaryDirectory(prefix="lwb-skill-") as generated:
        if arguments.skill is not None:
            return run(arguments, arguments.skill.resolve())
        if not GENERATED_SKILL.is_file():
            print(
                f"no generated skill at {GENERATED_SKILL}; pass --skill",
                file=sys.stderr,
            )
            return 2
        return run(arguments, write_generated_skill(Path(generated), GENERATED_SKILL))


def write_generated_skill(directory: Path, generated: Path) -> Path:
    skill_dir = directory / SKILL_NAME
    skill_dir.mkdir()
    shutil.copyfile(generated, skill_dir / "SKILL.md")
    return skill_dir


def run(arguments: argparse.Namespace, skill_dir: Path) -> int:
    if not (skill_dir / "SKILL.md").is_file():
        print(f"no SKILL.md in {skill_dir}", file=sys.stderr)
        return 2
    browser_value = os.environ.get(BROWSER_DIR_ENV)
    if not browser_value:
        print(
            f"set {BROWSER_DIR_ENV} to the pinned patched Firefox directory",
            file=sys.stderr,
        )
        return 2
    phishing_value = os.environ.get(PHISHING_LIST_ENV)
    try:
        tasks = select_tasks(arguments.public, tuple(arguments.task), arguments.visual)
    except ValueError as error:
        print(str(error), file=sys.stderr)
        return 2
    try:
        agent_executable = (
            resolve_claude_executable(arguments.claude)
            if arguments.agent == "claude"
            else resolve_pi_executable(arguments.pi)
        )
    except IsolationError as error:
        print(f"benchmark stopped: {error}", file=sys.stderr)
        return 1
    try:
        chosen = binaries()
    except BinaryMissing as error:
        print(f"benchmark stopped: {error}", file=sys.stderr)
        return 1
    config = RunConfig(
        model=arguments.model,
        skill_dir=skill_dir,
        tasks=tasks,
        results_dir=arguments.results_dir.resolve(),
        browser_dir=Path(browser_value),
        addon_path=os.environ.get(ADDON_PATHS_ENV),
        binaries=chosen,
        agent_executable=agent_executable,
        timeout_seconds=arguments.timeout,
        include_public=arguments.public,
        include_visual=arguments.visual,
        agent=arguments.agent,
        phishing_list=Path(phishing_value) if phishing_value else None,
    )
    try:
        with FixtureServer() as server:
            document, path = run_suite(
                config, server, lambda message: print(message, file=sys.stderr)
            )
    except (IsolationError, BrokerStartError, MissingUsageError) as error:
        print(f"benchmark stopped: {error}", file=sys.stderr)
        return 1
    print(render_summary(document))
    print(f"\nresults: {path}", file=sys.stderr)
    return 0
