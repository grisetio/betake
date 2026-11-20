from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
import unittest
from collections.abc import Callable, Iterator, Mapping, Sequence
from dataclasses import asdict, dataclass, field
from pathlib import Path
from traceback import format_exception_only
from types import TracebackType
from typing import Literal, cast

from tests.live_engines import (
    DEFAULT_ENGINE,
    ENGINE_ENV,
    LIVE_ALTERNATIVES,
    LIVE_DISPLAY_AWAKE,
    LIVE_PATTERN,
    LIVE_QUARANTINES,
    TESTS_DIR,
    Engine,
    EngineSpecific,
    PlatformSpecific,
    PublicTarget,
    declaration_of,
    known_engine,
    live_modules,
    method_of,
    platforms_of,
)

Outcome = Literal["passed", "failed", "error", "skipped"]
ISSUE_REPOSITORY = "grisetio/betake"
GH_TIMEOUT_SECONDS = 30


@dataclass(frozen=True)
class GateOutcome:
    test: str
    outcome: Outcome
    declared_skip: bool = False
    detail: str = ""
    quarantine: int | None = None
    alternative: str = ""
    platforms: str = ""
    display_asleep: bool = False


@dataclass
class EngineResult:
    engine: str
    outcomes: list[GateOutcome] = field(default_factory=list)
    exit_code: int = 0

    def count(self, outcome: Outcome) -> int:
        return sum(
            1
            for entry in self.outcomes
            if entry.outcome == outcome and entry.quarantine is None
        )

    def skip_declared(self, skip: GateOutcome) -> bool:
        return skip.declared_skip or any(
            entry.test == skip.alternative and entry.outcome != "skipped"
            for entry in self.outcomes
        )

    @property
    def undeclared_skips(self) -> list[GateOutcome]:
        return [
            entry
            for entry in self.outcomes
            if entry.outcome == "skipped" and not self.skip_declared(entry)
        ]

    @property
    def quarantined(self) -> list[GateOutcome]:
        return [
            entry
            for entry in self.outcomes
            if entry.quarantine is not None and entry.outcome != "skipped"
        ]

    @property
    def platform_skips(self) -> list[GateOutcome]:
        return [entry for entry in self.outcomes if entry.platforms]

    @property
    def alternative_skips(self) -> list[GateOutcome]:
        return [
            entry
            for entry in self.outcomes
            if entry.outcome == "skipped"
            and not entry.declared_skip
            and self.skip_declared(entry)
        ]

    @property
    def display_skips(self) -> list[GateOutcome]:
        return [entry for entry in self.outcomes if entry.display_asleep]

    @property
    def problems(self) -> list[GateOutcome]:
        return [
            entry
            for entry in self.outcomes
            if (entry.outcome in {"failed", "error"} and entry.quarantine is None)
            or (entry.outcome == "skipped" and not self.skip_declared(entry))
        ]

    @property
    def passed_gate(self) -> bool:
        return (
            self.exit_code in {0, 1}
            and not self.problems
            and any(entry.outcome != "skipped" for entry in self.outcomes)
        )

    def summary(self) -> str:
        skipped = sum(1 for entry in self.outcomes if entry.outcome == "skipped")
        undeclared = len(self.undeclared_skips)
        failed = self.count("failed") + self.count("error")
        return (
            f"{self.engine}: {self.count('passed')} passed, {failed} failed, "
            f"{skipped} skipped ({skipped - undeclared} declared, "
            f"{undeclared} undeclared), {len(self.quarantined)} quarantined"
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


def quarantine_issue(test: unittest.TestCase, platform: str) -> int | None:
    for quarantine in LIVE_QUARANTINES.get(method_of(test), ()):
        if platform in quarantine.platforms:
            return quarantine.issue
    return None


def alternative_of(test: unittest.TestCase) -> str:
    alternative = LIVE_ALTERNATIVES.get(method_of(test))
    if alternative is None:
        return ""
    case = getattr(test, "test_case", test)
    return f"{case.id().rsplit('.', 1)[0]}.{alternative}"


def declared_skip(test: unittest.TestCase, engine: str) -> bool:
    declaration = declaration_of(type(getattr(test, "test_case", test)))
    known = known_engine(engine)
    return (
        isinstance(declaration, EngineSpecific)
        and known is not None
        and known not in declaration.engines
    )


def display_skip(test: unittest.TestCase, reason: str) -> bool:
    declared = LIVE_DISPLAY_AWAKE.get(method_of(test))
    return declared is not None and declared == reason


def platform_skip(test: unittest.TestCase, platform: str) -> PlatformSpecific | None:
    declaration = platforms_of(test)
    if declaration is None or platform in declaration.platforms:
        return None
    return declaration


ExcInfo = (
    tuple[type[BaseException], BaseException, TracebackType] | tuple[None, None, None]
)


def described(err: ExcInfo) -> str:
    error = err[1]
    return "" if error is None else "".join(format_exception_only(error)).strip()


class GateResult(unittest.TestResult):
    def __init__(self, engine: str, platform: str = sys.platform) -> None:
        super().__init__()
        self.engine = engine
        self.platform = platform
        self.outcomes: list[GateOutcome] = []

    def _record(
        self, test: unittest.TestCase, outcome: Outcome, detail: str = ""
    ) -> None:
        entry = GateOutcome(
            test.id(),
            outcome,
            detail=detail,
            quarantine=quarantine_issue(test, self.platform),
        )
        self.outcomes.append(entry)
        self._print(entry)

    def _print(self, entry: GateOutcome) -> None:
        line = f"{entry.test} ... {entry.outcome}"
        if entry.quarantine is not None:
            line = f"{line} (quarantined #{entry.quarantine})"
        print(f"{line}: {entry.detail}" if entry.detail else line, file=sys.stderr)

    def addSuccess(self, test: unittest.TestCase) -> None:
        super().addSuccess(test)
        self._record(test, "passed")

    def addFailure(self, test: unittest.TestCase, err: ExcInfo) -> None:
        super().addFailure(test, err)
        self._record(test, "failed", described(err))

    def addError(self, test: unittest.TestCase, err: ExcInfo) -> None:
        super().addError(test, err)
        self._record(test, "error", described(err))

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
        self._record(subtest, "failed" if failed else "error", described(err))

    def addSkip(self, test: unittest.TestCase, reason: str) -> None:
        super().addSkip(test, reason)
        outside = platform_skip(test, self.platform)
        asleep = display_skip(test, reason)
        entry = GateOutcome(
            test.id(),
            "skipped",
            declared_skip=(
                declared_skip(test, self.engine) or outside is not None or asleep
            ),
            detail=reason,
            alternative=alternative_of(test),
            platforms="" if outside is None else ", ".join(sorted(outside.platforms)),
            display_asleep=asleep,
        )
        self.outcomes.append(entry)
        self._print(entry)

    def addExpectedFailure(self, test: unittest.TestCase, err: ExcInfo) -> None:
        super().addExpectedFailure(test, err)
        self._record(test, "failed", described(err))

    def addUnexpectedSuccess(self, test: unittest.TestCase) -> None:
        super().addUnexpectedSuccess(test)
        self._record(test, "failed", "passed unexpectedly")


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
    for entry in result.quarantined:
        print(f"  quarantined #{entry.quarantine}, {entry.outcome}: {entry.test}")
    for entry in result.platform_skips:
        print(f"  declared for {entry.platforms}: {entry.test}")
    for entry in result.alternative_skips:
        print(f"  skipped while {entry.alternative} ran: {entry.test}")
    for entry in result.display_skips:
        print(f"  skipped while the display sleeps: {entry.test}")
    if not result.outcomes:
        print(f"  the suite reported nothing (exit {result.exit_code})")


def declared_quarantines(pattern: str) -> dict[int, list[str]]:
    declared: dict[int, list[str]] = {}
    for case in _cases(gate_suite(pattern)):
        for quarantine in LIVE_QUARANTINES.get(method_of(case), ()):
            declared.setdefault(quarantine.issue, []).append(case.id())
    return declared


@dataclass(frozen=True)
class Unread:
    reason: str


def read_issue_state(issue: int) -> str | Unread:
    try:
        completed = subprocess.run(
            [
                "gh",
                "issue",
                "view",
                str(issue),
                "--repo",
                ISSUE_REPOSITORY,
                "--json",
                "state",
                "--jq",
                ".state",
            ],
            capture_output=True,
            text=True,
            timeout=GH_TIMEOUT_SECONDS,
            check=False,
        )
    except FileNotFoundError:
        return Unread("gh is not on PATH")
    except OSError as error:
        return Unread(f"gh did not start: {error.strerror or error}")
    except subprocess.TimeoutExpired:
        return Unread(f"gh gave no answer in {GH_TIMEOUT_SECONDS} s")
    if completed.returncode == 0:
        return completed.stdout.strip()
    said = [line.strip() for line in completed.stderr.splitlines() if line.strip()]
    return Unread(said[0] if said else f"gh exited {completed.returncode}")


@dataclass(frozen=True)
class QuarantineCheck:
    closed: Mapping[int, Sequence[str]]
    unread: Mapping[int, str]

    @property
    def passed(self) -> bool:
        return not self.closed

    def lines(self) -> list[str]:
        lines = [
            f"quarantine #{issue} is closed; remove it from {', '.join(tests)}"
            for issue, tests in self.closed.items()
        ]
        reasons: dict[str, list[int]] = {}
        for issue, reason in self.unread.items():
            reasons.setdefault(reason, []).append(issue)
        for reason, issues in reasons.items():
            listed = ", ".join(f"#{issue}" for issue in issues)
            lines.append(f"quarantine issues unchecked ({reason}): {listed}")
        return lines


def check_quarantines(
    declared: Mapping[int, Sequence[str]],
    state: Callable[[int], str | Unread] = read_issue_state,
) -> QuarantineCheck:
    states = {issue: state(issue) for issue in sorted(declared)}
    return QuarantineCheck(
        closed={
            issue: declared[issue]
            for issue, value in states.items()
            if isinstance(value, str) and value != "OPEN"
        },
        unread={
            issue: value.reason
            for issue, value in states.items()
            if isinstance(value, Unread)
        },
    )


def gate_parser(
    engines: Sequence[str] = tuple(engine.value for engine in Engine),
) -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="python -m tests.live_gate")
    parser.add_argument("engines", nargs="*", default=list(engines))
    parser.add_argument("--pattern", default=LIVE_PATTERN)
    parser.add_argument("--report", type=Path)
    return parser


def failing(results: Sequence[EngineResult], quarantines: QuarantineCheck) -> list[str]:
    failed = [result.engine for result in results if not result.passed_gate]
    return failed if quarantines.passed else [*failed, "closed quarantines"]


def verdict(results: Sequence[EngineResult], quarantines: QuarantineCheck) -> str:
    failed = failing(results, quarantines)
    if failed:
        return f"live gate failed: {', '.join(failed)}"
    return f"live gate passed: {', '.join(result.engine for result in results)}"


def main(argv: Sequence[str] | None = None) -> int:
    arguments = gate_parser().parse_args(argv)
    if arguments.report is not None:
        return run_engine_suite(arguments.pattern, arguments.report)
    results = [gate_engine(engine, arguments.pattern) for engine in arguments.engines]
    for result in results:
        print_result(result)
    quarantines = check_quarantines(declared_quarantines(arguments.pattern))
    for line in quarantines.lines():
        print(line)
    print(verdict(results, quarantines))
    return 1 if failing(results, quarantines) else 0


if __name__ == "__main__":
    sys.exit(main())
