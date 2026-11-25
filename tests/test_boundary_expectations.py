from __future__ import annotations

import json
import unittest
from pathlib import Path
from typing import Final

from betake.cli import render_help
from betake.registry import REGISTRY
from betake.skill import render_skill

REPOSITORY_ROOT: Final = Path(__file__).resolve().parents[1]
BOUNDARY_CLI: Final = REPOSITORY_ROOT / "boundary" / "cli"
CASES: Final = BOUNDARY_CLI / "cases"
SKILL: Final = BOUNDARY_CLI / "skill.md"
RECORD: Final = "devenv shell -- uv run python -m boundary.cli.record"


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
