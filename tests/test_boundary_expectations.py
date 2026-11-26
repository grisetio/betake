from __future__ import annotations

import json
import unittest
from pathlib import Path
from typing import Final

from betake.cli import parse_command, render_help
from betake.registry import REGISTRY, VIEW_SETUP_OPERATION
from betake.skill import render_skill
from boundary.cli.cases import Case, case_names, load

REPOSITORY_ROOT: Final = Path(__file__).resolve().parents[1]
BOUNDARY_CLI: Final = REPOSITORY_ROOT / "boundary" / "cli"
CASES: Final = BOUNDARY_CLI / "cases"
SKILL: Final = BOUNDARY_CLI / "skill.md"
RECORD: Final = "devenv shell -- uv run python -m boundary.cli.record"
LOCAL_OPERATIONS: Final = frozenset({VIEW_SETUP_OPERATION})
USAGE_STATUS: Final = 2


def help_topics() -> list[tuple[str, ...]]:
    return sorted(
        {()}
        | {
            command.path[:length]
            for command in REGISTRY
            for length in range(1, len(command.path) + 1)
        }
    )


def help_cases() -> dict[tuple[str, ...], Path]:
    found: dict[tuple[str, ...], Path] = {}
    for path in sorted(CASES.glob("*/case.json")):
        case = json.loads(path.read_text(encoding="utf-8"))
        args = case.get("args", [])
        stdout = case.get("streams", {}).get("stdout", "pipe")
        if args[:1] == ["help"] and stdout == "pipe":
            found[tuple(args[1:])] = path.parent
    return found


def sent_operations(case: Case) -> set[str]:
    return {
        operation
        for steps in case.connections
        for step in steps
        if step.receive is not None
        and step.receive.get("type") == "request"
        and isinstance(operation := step.receive.get("operation"), str)
    }


def local_operation(case: Case) -> str | None:
    if case.program not in (None, "betake") or case.exit == USAGE_STATUS:
        return None
    try:
        operation = parse_command(case.args).operation
    except ValueError:
        return None
    return operation if operation in LOCAL_OPERATIONS else None


def operations_with_cases() -> set[str]:
    operations: set[str] = set()
    for name in case_names():
        case = load(name)
        operations.update(sent_operations(case))
        local = local_operation(case)
        if local is not None:
            operations.add(local)
    return operations


class BoundaryExpectationTests(unittest.TestCase):
    def test_the_checked_in_skill_is_the_generated_skill(self) -> None:
        self.assertEqual(
            render_skill(),
            SKILL.read_text(encoding="utf-8"),
            "boundary/cli/skill.md differs from the generated skill; rewrite it with "
            "devenv shell -- uv run python -m betake.skill > boundary/cli/skill.md",
        )

    def test_every_help_topic_has_a_case(self) -> None:
        cases = help_cases()
        missing = [
            f"boundary/cli/cases/{'-'.join(('help', *topic))}/case.json with "
            f"{json.dumps({'args': ['help', *topic], 'exit': 0})}"
            for topic in help_topics()
            if topic not in cases
        ]
        self.assertEqual(
            [], missing, f"add these cases, then record them with {RECORD} CASE..."
        )

    def test_every_registry_command_has_a_case_that_runs_it(self) -> None:
        covered = operations_with_cases()
        missing = [
            f"betake {' '.join(command.path)} ({command.operation})"
            for command in REGISTRY
            if command.operation not in covered
        ]
        self.assertEqual(
            [],
            missing,
            "add a case under boundary/cli/cases/ that runs each of these commands, "
            f"then record it with {RECORD} CASE...",
        )

    def test_every_help_case_shows_the_generated_help(self) -> None:
        stale = [
            directory.name
            for topic, directory in help_cases().items()
            if topic in help_topics()
            and (directory / "stdout").read_text(encoding="utf-8") != render_help(topic)
        ]
        self.assertEqual(
            [], stale, f"the help changed; rerecord these cases with {RECORD} CASE..."
        )


if __name__ == "__main__":
    unittest.main()
