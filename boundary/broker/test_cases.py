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
    CaseError,
    canonical,
    case_names,
    load,
    relative,
)
from .run import BINARY_VARIABLE, Outcome, Places, binary, environment, failure, run

__unittest = True

RECORD_COMMAND: Final = "devenv shell -- uv run python -m boundary.broker.record"
WORKERS: Final = 8


def _outcome(name: str, executable: Path) -> Outcome | CaseError:
    try:
        return run(load(name), executable)
    except CaseError as error:
        return error


class BrokerCases(unittest.TestCase):
    executable: ClassVar[Path]
    outcomes: ClassVar[dict[str, Outcome | CaseError]]

    @classmethod
    def setUpClass(cls) -> None:
        cls.executable = binary()
        names = case_names()
        with ThreadPoolExecutor(max_workers=min(WORKERS, os.cpu_count() or 4)) as pool:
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
    def test(self: BrokerCases) -> None:
        self.check_case(name)

    return test


for _name in case_names():
    setattr(BrokerCases, f"test_{_name.replace('-', '_')}", _case_test(_name))


class EnvironmentTests(unittest.TestCase):
    def test_the_broker_sees_only_the_case_places(self) -> None:
        places = Places(Path("/nonexistent/scratch"))
        inherited = {
            "BETAKE_SOCKET_PATH": "/real/broker.sock",
            "BETAKE_DATA_DIR": "/real/data",
            "BETAKE_SESSION": "real",
        }
        with mock.patch.dict(os.environ, inherited):
            built = environment(places)
        self.assertEqual(
            {
                "PATH": "/usr/bin:/bin",
                "HOME": "/nonexistent/scratch/home",
                "BETAKE_DATA_DIR": "/nonexistent/scratch/data",
                "BETAKE_RUNTIME_DIR": "/nonexistent/scratch/runtime",
                "BETAKE_SOCKET_PATH": "/nonexistent/scratch/run/broker.sock",
                "BETAKE_FIREFOX_PATCHED_BROWSER_DIR": "/nonexistent/scratch/browser",
            },
            built,
        )

    def test_a_relative_binary_is_taken_from_where_the_runner_started(self) -> None:
        with mock.patch.dict(
            os.environ, {BINARY_VARIABLE: "target/debug/betake-broker"}
        ):
            self.assertEqual(Path.cwd() / "target/debug/betake-broker", binary())


class CaseFileTests(unittest.TestCase):
    def test_every_case_file_is_in_canonical_form(self) -> None:
        drifted = [
            relative(path)
            for path in sorted(CASES_DIRECTORY.glob(f"*/{CASE_FILE}"))
            if path.read_text(encoding="utf-8")
            != canonical(json.loads(path.read_text(encoding="utf-8")))
        ]
        self.assertEqual(
            [], drifted, f"rewrite them in canonical form with {RECORD_COMMAND} CASE..."
        )


if __name__ == "__main__":
    unittest.main()
