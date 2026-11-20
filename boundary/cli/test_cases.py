from __future__ import annotations

import json
import os
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import ClassVar, Final
from unittest import mock

from .cases import (
    CASE_FILE,
    CASES_DIRECTORY,
    SKILL_PATH,
    CaseError,
    canonical,
    case_names,
    load,
    relative,
)
from .run import SOCKET_VARIABLE, Outcome, Places, binary, environment, failure, run

__unittest = True

HELP_CASE: Final = "help"
RECORD_COMMAND: Final = "devenv shell -- uv run python -m boundary.cli.record"


def _outcome(name: str, executable: Path) -> Outcome | CaseError:
    try:
        return run(load(name), executable)
    except CaseError as error:
        return error


class CliCases(unittest.TestCase):
    executable: ClassVar[Path]
    outcomes: ClassVar[dict[str, Outcome | CaseError]]

    @classmethod
    def setUpClass(cls) -> None:
        cls.executable = binary()
        names = case_names()
        with ThreadPoolExecutor(max_workers=min(16, os.cpu_count() or 4)) as pool:
            cls.outcomes = dict(
                zip(
                    names,
                    pool.map(lambda name: _outcome(name, cls.executable), names),
                    strict=True,
                )
            )

    def check_case(self, name: str) -> None:
        outcome = self.outcomes[name]
        if isinstance(outcome, CaseError):
            self.fail(str(outcome))
        problem = failure(load(name), outcome, self.executable)
        if problem is not None:
            self.fail(problem)


def _case_test(name: str):
    def test(self: CliCases) -> None:
        self.check_case(name)

    return test


for _name in case_names():
    setattr(CliCases, f"test_{_name.replace('-', '_')}", _case_test(_name))


class EnvironmentTests(unittest.TestCase):
    def test_the_binary_sees_only_the_case_environment(self) -> None:
        places = Places.under(Path("/nonexistent/scratch"))
        inherited = {SOCKET_VARIABLE: "/real/broker.sock", "BETAKE_SESSION": "real"}
        with mock.patch.dict(os.environ, inherited):
            built = environment(load("session-named"), places)
        self.assertEqual(
            {
                "PATH": "/usr/bin:/bin",
                "HOME": str(places.home),
                SOCKET_VARIABLE: str(places.socket),
                "BETAKE_SESSION": "agent-7",
            },
            built,
        )

    def test_a_relative_binary_is_taken_from_where_the_runner_started(self) -> None:
        with mock.patch.dict(os.environ, {"BETAKE_BIN": "target/debug/betake"}):
            self.assertEqual(Path.cwd() / "target/debug/betake", binary())


class CaseFileTests(unittest.TestCase):
    def test_every_case_file_is_in_canonical_form(self) -> None:
        drifted = [
            relative(path)
            for path in sorted(CASES_DIRECTORY.glob(f"*/{CASE_FILE}"))
            if path.read_text(encoding="utf-8")
            != canonical(json.loads(path.read_text(encoding="utf-8")))
        ]
        self.assertEqual(
            [],
            drifted,
            f"rewrite them in canonical form with {RECORD_COMMAND} CASE...",
        )

    def test_the_skill_embeds_the_help_index(self) -> None:
        index = (CASES_DIRECTORY / HELP_CASE / "stdout").read_text(encoding="utf-8")
        self.assertIn(
            f"```text\n{index}```\n",
            SKILL_PATH.read_text(encoding="utf-8"),
            f"{relative(SKILL_PATH)} does not embed the stdout of case {HELP_CASE}",
        )


if __name__ == "__main__":
    unittest.main()
