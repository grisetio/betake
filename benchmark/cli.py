from __future__ import annotations

import argparse
import os
import sys
import tempfile
from collections.abc import Sequence
from pathlib import Path

from benchmark.broker import BrokerStartError
from benchmark.isolation import (
    ADDON_PATH_ENV,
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
from benchmark.synthetic_identity import SYNTHETIC_IDENTITY
from benchmark.tasks import select_tasks
from betake.installation import (
    ADDON_PATHS_ENV,
    BROWSER_DIR_ENVS,
    PHISHING_LIST_ENV,
    BrokerEngine,
)
from betake.skill import SKILL_NAME, render_skill

REPOSITORY_ROOT = Path(__file__).resolve().parent.parent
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
    run.add_argument(
        "--engine",
        type=BrokerEngine,
        choices=tuple(BrokerEngine),
        default=BrokerEngine.CAMOUFOX,
        help="browser engine the isolated broker drives",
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
        skill_dir = (
            write_generated_skill(Path(generated))
            if arguments.skill is None
            else arguments.skill.resolve()
        )
        return run(arguments, skill_dir)


def write_generated_skill(directory: Path) -> Path:
    skill_dir = directory / SKILL_NAME
    skill_dir.mkdir()
    (skill_dir / "SKILL.md").write_text(render_skill(), encoding="utf-8")
    return skill_dir


def run(arguments: argparse.Namespace, skill_dir: Path) -> int:
    if not (skill_dir / "SKILL.md").is_file():
        print(f"no SKILL.md in {skill_dir}", file=sys.stderr)
        return 2
    engine: BrokerEngine = arguments.engine
    browser_env = BROWSER_DIR_ENVS[engine]
    browser_value = os.environ.get(browser_env)
    if not browser_value:
        print(f"set {browser_env} to the pinned {engine} directory", file=sys.stderr)
        return 2
    patched = engine is BrokerEngine.FIREFOX_PATCHED
    phishing_value = os.environ.get(PHISHING_LIST_ENV) if patched else None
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
    config = RunConfig(
        model=arguments.model,
        skill_dir=skill_dir,
        tasks=tasks,
        results_dir=arguments.results_dir.resolve(),
        browser_dir=Path(browser_value),
        addon_path=os.environ.get(ADDON_PATHS_ENV if patched else ADDON_PATH_ENV),
        executable_dir=Path(sys.executable).parent,
        agent_executable=agent_executable,
        timeout_seconds=arguments.timeout,
        include_public=arguments.public,
        include_visual=arguments.visual,
        agent=arguments.agent,
        engine=engine,
        machine_identity=SYNTHETIC_IDENTITY if patched else None,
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
