from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
import unittest
from collections.abc import Iterator, Mapping, Sequence
from dataclasses import asdict, dataclass, field
from pathlib import Path
from traceback import format_exception_only
from types import TracebackType
from typing import Literal, cast

from tests.live_engines import (
    DEFAULT_ENGINE,
    ENGINE_ENV,
    LIVE_PATTERN,
    TESTS_DIR,
    Engine,
    EngineSpecific,
    PublicTarget,
    declaration_of,
    known_engine,
    live_modules,
)

Outcome = Literal["passed", "failed", "error", "skipped"]


@dataclass(frozen=True)
class GateOutcome:
    test: str
    outcome: Outcome
    declared_skip: bool = False
    detail: str = ""


@dataclass
class EngineResult:
    engine: str
    outcomes: list[GateOutcome] = field(default_factory=list)
    exit_code: int = 0

    def count(self, outcome: Outcome) -> int:
        return sum(1 for entry in self.outcomes if entry.outcome == outcome)

    @property
    def undeclared_skips(self) -> list[GateOutcome]:
        return [
            entry
            for entry in self.outcomes
            if entry.outcome == "skipped" and not entry.declared_skip
        ]

    @property
    def problems(self) -> list[GateOutcome]:
        return [
            entry
            for entry in self.outcomes
            if entry.outcome in {"failed", "error"}
            or (entry.outcome == "skipped" and not entry.declared_skip)
        ]

    @property
    def passed_gate(self) -> bool:
        return (
            self.exit_code in {0, 1}
            and bool(self.outcomes)
            and not self.problems
            and self.count("passed") > 0
        )

    def summary(self) -> str:
        skipped = self.count("skipped")
        undeclared = len(self.undeclared_skips)
        failed = self.count("failed") + self.count("error")
        return (
            f"{self.engine}: {self.count('passed')} passed, {failed} failed, "
            f"{skipped} skipped ({skipped - undeclared} declared, "
            f"{undeclared} undeclared)"
        )


def _cases(suite: unittest.TestSuite) -> Iterator[unittest.TestCase]:
    for test in suite:
        if isinstance(test, unittest.TestSuite):
            yield from _cases(test)
        else:
            yield cast("unittest.TestCase", test)


def gate_suite(pattern: str) -> unittest.TestSuite:
    loader = unittest.TestLoader()
    suite = unittest.TestSuite()
    for module in live_modules(pattern):
        for case in _cases(loader.loadTestsFromModule(module)):
            declaration = declaration_of(type(case))
            if declaration is not None and not isinstance(declaration, PublicTarget):
                suite.addTest(case)
    return suite


def declared_skip(test: unittest.TestCase, engine: str) -> bool:
    declaration = declaration_of(type(getattr(test, "test_case", test)))
    known = known_engine(engine)
    return (
        isinstance(declaration, EngineSpecific)
        and known is not None
        and known not in declaration.engines
    )


ExcInfo = (
    tuple[type[BaseException], BaseException, TracebackType] | tuple[None, None, None]
)


def described(err: ExcInfo) -> str:
    error = err[1]
    return "" if error is None else "".join(format_exception_only(error)).strip()


class GateResult(unittest.TestResult):
    def __init__(self, engine: str) -> None:
        super().__init__()
        self.engine = engine
        self.outcomes: list[GateOutcome] = []

    def _record(self, outcome: GateOutcome) -> None:
        self.outcomes.append(outcome)
        line = f"{outcome.test} ... {outcome.outcome}"
        print(f"{line}: {outcome.detail}" if outcome.detail else line, file=sys.stderr)

    def addSuccess(self, test: unittest.TestCase) -> None:
        super().addSuccess(test)
        self._record(GateOutcome(test.id(), "passed"))

    def addFailure(self, test: unittest.TestCase, err: ExcInfo) -> None:
        super().addFailure(test, err)
        self._record(GateOutcome(test.id(), "failed", detail=described(err)))

    def addError(self, test: unittest.TestCase, err: ExcInfo) -> None:
        super().addError(test, err)
        self._record(GateOutcome(test.id(), "error", detail=described(err)))

    def addSubTest(
        self,
        test: unittest.TestCase,
        subtest: unittest.TestCase,
        err: ExcInfo | None,
    ) -> None:
        super().addSubTest(test, subtest, err)
        if err is None:
            return
        failed = err[0] is not None and issubclass(err[0], test.failureException)
        self._record(
            GateOutcome(
                subtest.id(), "failed" if failed else "error", detail=described(err)
            )
        )

    def addSkip(self, test: unittest.TestCase, reason: str) -> None:
        super().addSkip(test, reason)
        self._record(
            GateOutcome(
                test.id(),
                "skipped",
                declared_skip=declared_skip(test, self.engine),
                detail=reason,
            )
        )

    def addExpectedFailure(self, test: unittest.TestCase, err: ExcInfo) -> None:
        super().addExpectedFailure(test, err)
        self._record(GateOutcome(test.id(), "failed", detail=described(err)))

    def addUnexpectedSuccess(self, test: unittest.TestCase) -> None:
        super().addUnexpectedSuccess(test)
        self._record(GateOutcome(test.id(), "failed", detail="passed unexpectedly"))


def run_engine_suite(pattern: str, report: Path) -> int:
    result = GateResult(os.environ.get(ENGINE_ENV, DEFAULT_ENGINE.value))
    result.startTestRun()
    try:
        gate_suite(pattern).run(result)
    finally:
        result.stopTestRun()
    for test, trace in (*result.errors, *result.failures):
        print(f"\n{test}\n{trace}", file=sys.stderr)
    report.write_text(
        json.dumps([asdict(entry) for entry in result.outcomes]), encoding="utf-8"
    )
    return 0 if result.wasSuccessful() else 1


def gate_engine(
    engine: str,
    pattern: str,
    environ: Mapping[str, str] = os.environ,
    output: int | None = None,
) -> EngineResult:
    with tempfile.TemporaryDirectory() as scratch:
        report = Path(scratch) / "report.json"
        completed = subprocess.run(
            [
                sys.executable,
                "-m",
                "tests.live_gate",
                "--pattern",
                pattern,
                "--report",
                str(report),
            ],
            cwd=TESTS_DIR.parent,
            env={**environ, ENGINE_ENV: engine},
            stderr=output,
            check=False,
        )
        result = EngineResult(engine, exit_code=completed.returncode)
        if report.is_file():
            result.outcomes = [
                GateOutcome(**entry)
                for entry in json.loads(report.read_text(encoding="utf-8"))
            ]
        return result


def print_result(result: EngineResult) -> None:
    print(result.summary())
    for entry in result.problems:
        label = "undeclared skip" if entry.outcome == "skipped" else entry.outcome
        print(f"  {label}: {entry.test}")
    if not result.outcomes:
        print(f"  the suite reported nothing (exit {result.exit_code})")


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m tests.live_gate")
    parser.add_argument("engines", nargs="*", default=[e.value for e in Engine])
    parser.add_argument("--pattern", default=LIVE_PATTERN)
    parser.add_argument("--report", type=Path)
    arguments = parser.parse_args(argv)
    if arguments.report is not None:
        return run_engine_suite(arguments.pattern, arguments.report)
    results = [gate_engine(engine, arguments.pattern) for engine in arguments.engines]
    for result in results:
        print_result(result)
    return 0 if all(result.passed_gate for result in results) else 1


if __name__ == "__main__":
    sys.exit(main())
