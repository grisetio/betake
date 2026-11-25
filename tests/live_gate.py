from __future__ import annotations

import argparse
import dataclasses
import json
import math
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from collections import Counter
from collections.abc import Callable, Iterator, Mapping, Sequence
from concurrent.futures import ThreadPoolExecutor
from dataclasses import asdict, dataclass, field
from pathlib import Path
from traceback import format_exception_only
from types import TracebackType
from typing import Literal, cast

from tests.live_engines import (
    APP_COPY_HOME_ENV,
    DEFAULT_ENGINE,
    ENGINE_ENV,
    LIVE_ALTERNATIVES,
    LIVE_DISPLAY_AWAKE,
    LIVE_PATTERN,
    LIVE_QUARANTINES,
    TESTS_DIR,
    Engine,
    EngineSpecific,
    LiveEngineCase,
    ParallelLane,
    PlatformSpecific,
    PublicTarget,
    declaration_of,
    kill_browsers_launched_under,
    known_engine,
    lane_of,
    live_modules,
    method_of,
    platforms_of,
    release_tree_acls,
)

Outcome = Literal["passed", "failed", "error", "skipped"]
SubtestOutcome = Literal["failed", "error"]
ISSUE_REPOSITORY = "grisetio/betake"
GH_TIMEOUT_SECONDS = 30
REPORT_SCHEMA_VERSION = 1
CLIPBOARD_CLASSES = frozenset(
    {
        "tests.test_live_firefox_paste.FirefoxPasteTests",
        "tests.test_live_firefox_input.FirefoxInputClipboardTests",
    }
)
LIVE_WORKERS_ENV = "BETAKE_LIVE_WORKERS"
SHORT_TMPDIR_THRESHOLD = 40
DEFAULT_TEST_WEIGHT = 12.0
CLASS_WEIGHTS: Mapping[str, float] = {
    "tests.test_live_choices.LiveChoiceTests": 210.0,
    "tests.test_live_firefox_input.FirefoxInputLiveTests": 184.0,
    "tests.test_live_actions.LiveActionTests": 119.0,
    "tests.test_live_firefox_driver.FirefoxChannelLiveTests": 116.0,
    "tests.test_live_pointer.LivePointerTests": 107.0,
    "tests.test_live_modals.LiveModalTests": 78.0,
    "tests.test_live_challenges.LiveChallengeTests": 67.0,
    "tests.test_live_loopback_only.LoopbackOnlyTests": 67.0,
    "tests.test_live_recovery.LiveRecoveryTests": 66.0,
    "tests.test_live_handoff.LiveHandoffTests": 65.0,
    "tests.test_live_firefox_private.FirefoxPrivateBrowserTests": 64.0,
    "tests.test_live_read_refs.LiveReadRefTests": 60.0,
    "tests.test_live_dialogs_uploads.LiveDialogUploadTests": 57.0,
    "tests.test_live_real_input.LiveRealInputTests": 56.0,
    "tests.test_live_acceptance.LiveAcceptanceTests": 55.0,
    "tests.test_live_late_reads.LiveLateReadTests": 45.0,
    "tests.test_live_search_fetch.LiveSearchFetchTests": 44.0,
    "tests.test_live_action_changes.LiveActionChangeTests": 39.0,
    "tests.test_live_frame_changes.LiveFrameChangeTests": 39.0,
    "tests.test_live_save.LiveSaveTests": 33.0,
    "tests.test_live_swapped_input.FirefoxSwappedInputRefusalTests": 27.0,
    "tests.test_live_look.LiveLookTests": 25.0,
    "tests.test_live_downloads.LiveDownloadTests": 22.0,
    "tests.test_live_page_data.LivePageDataTests": 21.0,
    "tests.test_live_repeated_names.LiveRepeatedNameTests": 19.0,
    "tests.test_live_scroll.LiveScrollTests": 19.0,
    "tests.test_live_swapped_input.LiveSwappedInputTests": 18.0,
    "tests.test_live_shown_documents.LiveShownDocumentTests": 16.0,
    "tests.test_live_pdf_viewer.LivePdfViewerTests": 11.0,
}


VALID_OUTCOMES = frozenset({"passed", "failed", "error", "skipped"})
VALID_SUBTEST_OUTCOMES = frozenset({"failed", "error"})


def _number(value: object, field_name: str) -> float:
    if isinstance(value, bool) or not isinstance(value, int | float):
        raise TypeError(f"{field_name} must be a number")
    try:
        numeric = float(value)
    except OverflowError as error:
        raise ValueError(f"{field_name} overflows float") from error
    if not math.isfinite(numeric):
        raise ValueError(f"{field_name} must be finite")
    return numeric


def _bool(value: object, field_name: str) -> bool:
    if not isinstance(value, bool):
        raise TypeError(f"{field_name} must be a boolean")
    return value


def _str(value: object, field_name: str) -> str:
    if not isinstance(value, str):
        raise TypeError(f"{field_name} must be a string")
    return value


@dataclass(frozen=True)
class SubtestProblem:
    subtest: str
    outcome: SubtestOutcome
    detail: str = ""

    @classmethod
    def from_dict(cls, raw: object) -> SubtestProblem:
        if not isinstance(raw, Mapping):
            raise TypeError("subtest problem must be an object")
        subtest = _str(raw.get("subtest"), "subtest")
        if not subtest:
            raise ValueError("subtest name must be a non-empty string")
        outcome = raw.get("outcome")
        if not isinstance(outcome, str) or outcome not in VALID_SUBTEST_OUTCOMES:
            raise ValueError(f"invalid subtest outcome: {outcome!r}")
        detail = _str(raw.get("detail", ""), "detail")
        return cls(
            subtest=subtest,
            outcome=cast("SubtestOutcome", outcome),
            detail=detail,
        )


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
    duration_seconds: float = 0.0
    setup_seconds: float = 0.0
    teardown_seconds: float = 0.0
    subtests: tuple[SubtestProblem, ...] = ()
    fixture_error: bool = False
    undeclared_subtest_skip: bool = False

    @classmethod
    def from_dict(cls, raw: object) -> GateOutcome:
        if not isinstance(raw, Mapping):
            raise TypeError("gate outcome must be an object")
        test = _str(raw.get("test"), "test")
        if not test:
            raise ValueError("outcome test must be a non-empty string")
        outcome = raw.get("outcome")
        if not isinstance(outcome, str) or outcome not in VALID_OUTCOMES:
            raise ValueError(f"invalid outcome: {outcome!r}")
        raw_subtests = raw.get("subtests", ())
        if not isinstance(raw_subtests, list | tuple):
            raise TypeError("subtests must be a list")
        subtests = tuple(SubtestProblem.from_dict(item) for item in raw_subtests)
        quarantine_raw = raw.get("quarantine")
        if quarantine_raw is not None and (
            isinstance(quarantine_raw, bool) or not isinstance(quarantine_raw, int)
        ):
            raise TypeError("quarantine must be an integer or null")
        return cls(
            test=test,
            outcome=cast("Outcome", outcome),
            declared_skip=_bool(raw.get("declared_skip", False), "declared_skip"),
            detail=_str(raw.get("detail", ""), "detail"),
            quarantine=quarantine_raw,
            alternative=_str(raw.get("alternative", ""), "alternative"),
            platforms=_str(raw.get("platforms", ""), "platforms"),
            display_asleep=_bool(raw.get("display_asleep", False), "display_asleep"),
            duration_seconds=_number(
                raw.get("duration_seconds", 0.0), "duration_seconds"
            ),
            setup_seconds=_number(raw.get("setup_seconds", 0.0), "setup_seconds"),
            teardown_seconds=_number(
                raw.get("teardown_seconds", 0.0), "teardown_seconds"
            ),
            subtests=subtests,
            fixture_error=_bool(raw.get("fixture_error", False), "fixture_error"),
            undeclared_subtest_skip=_bool(
                raw.get("undeclared_subtest_skip", False), "undeclared_subtest_skip"
            ),
        )


@dataclass
class EngineResult:
    engine: str
    outcomes: list[GateOutcome] = field(default_factory=list)
    exit_code: int = 0
    workers: int = 1
    duration_seconds: float = 0.0
    binary: str = ""
    expected_tests: list[str] = field(default_factory=list)

    @property
    def fixture_errors(self) -> list[GateOutcome]:
        return [entry for entry in self.outcomes if entry.fixture_error]

    @property
    def parent_outcomes(self) -> list[GateOutcome]:
        return [entry for entry in self.outcomes if not entry.fixture_error]

    @property
    def duplicate_tests(self) -> list[str]:
        counted = Counter(entry.test for entry in self.parent_outcomes)
        return sorted(test for test, count in counted.items() if count > 1)

    @property
    def missing_tests(self) -> list[str]:
        if not self.expected_tests:
            return []
        seen = {entry.test for entry in self.parent_outcomes}
        return [test for test in self.expected_tests if test not in seen]

    @property
    def unexpected_tests(self) -> list[str]:
        if not self.expected_tests:
            return []
        expected = set(self.expected_tests)
        return sorted(
            {entry.test for entry in self.parent_outcomes if entry.test not in expected}
        )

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
            or entry.undeclared_subtest_skip
        ]

    @property
    def passed_gate(self) -> bool:
        expected_exit = self.exit_code == 0 or (
            self.exit_code == 1
            and any(
                entry.quarantine is not None and entry.outcome in {"failed", "error"}
                for entry in self.outcomes
            )
        )
        return (
            expected_exit
            and not self.problems
            and not self.fixture_errors
            and not self.missing_tests
            and not self.duplicate_tests
            and not self.unexpected_tests
            and any(entry.outcome != "skipped" for entry in self.parent_outcomes)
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

    def counts(self) -> dict[str, int]:
        skipped = sum(1 for entry in self.outcomes if entry.outcome == "skipped")
        undeclared = len(self.undeclared_skips)
        return {
            "passed": self.count("passed"),
            "failed": self.count("failed") + self.count("error"),
            "skipped": skipped,
            "declared_skips": skipped - undeclared,
            "undeclared_skips": undeclared,
            "quarantined": len(self.quarantined),
            "display_skips": len(self.display_skips),
        }

    def to_report_dict(self) -> dict[str, object]:
        return {
            "engine": self.engine,
            "exit_code": self.exit_code,
            "workers": self.workers,
            "duration_seconds": round(self.duration_seconds, 3),
            "binary": self.binary,
            "passed": self.passed_gate,
            "summary": self.summary(),
            "counts": self.counts(),
            "display_skips": [entry.test for entry in self.display_skips],
            "quarantined": [
                {
                    "test": entry.test,
                    "issue": entry.quarantine,
                    "outcome": entry.outcome,
                }
                for entry in self.quarantined
            ],
            "expected_tests": self.expected_tests,
            "missing_tests": self.missing_tests,
            "duplicate_tests": self.duplicate_tests,
            "unexpected_tests": self.unexpected_tests,
            "fixture_errors": [entry.test for entry in self.fixture_errors],
            "outcomes": [asdict(entry) for entry in self.outcomes],
        }

    @classmethod
    def from_report_payload(
        cls,
        engine: str,
        payload: object,
        *,
        exit_code: int = 0,
        expected_tests: Sequence[str] = (),
    ) -> EngineResult:
        if isinstance(payload, list):
            return cls(
                engine,
                outcomes=[GateOutcome.from_dict(item) for item in payload],
                exit_code=exit_code,
                expected_tests=list(expected_tests),
            )
        if not isinstance(payload, Mapping):
            raise TypeError("engine report payload must be an object or list")
        data = cast("Mapping[str, object]", payload)
        raw_outcomes = data.get("outcomes")
        if not isinstance(raw_outcomes, list):
            raise TypeError("engine report outcomes must be a list")
        outcomes = [GateOutcome.from_dict(item) for item in raw_outcomes]
        raw_expected = data.get("expected_tests")
        if raw_expected is not None and (
            not isinstance(raw_expected, list)
            or not all(isinstance(item, str) for item in raw_expected)
        ):
            raise TypeError("expected_tests must be a list of strings")
        expected = (
            list(raw_expected)
            if isinstance(raw_expected, list) and not expected_tests
            else list(expected_tests)
        )
        workers_raw = data.get("workers", 1)
        if isinstance(workers_raw, bool) or not isinstance(workers_raw, int):
            raise TypeError("workers must be an integer")
        duration = _number(data.get("duration_seconds", 0.0), "duration_seconds")
        engine_name = _str(data.get("engine", engine), "engine")
        binary = _str(data.get("binary", ""), "binary")
        return cls(
            engine=engine_name,
            outcomes=outcomes,
            exit_code=exit_code,
            workers=workers_raw,
            duration_seconds=duration,
            binary=binary,
            expected_tests=expected,
        )


@dataclass(frozen=True)
class LiveClassPlan:
    class_id: str
    tests: tuple[str, ...]
    parallel: bool
    clipboard: bool
    weight: float = 0.0

    def effective_weight(self) -> float:
        if self.weight > 0:
            return self.weight
        return float(max(1, len(self.tests)))


def class_weight(class_id: str, test_count: int) -> float:
    configured = CLASS_WEIGHTS.get(class_id)
    if configured is not None and configured > 0:
        return configured
    return max(1, test_count) * DEFAULT_TEST_WEIGHT


def class_id_of(case_type: type) -> str:
    return f"{case_type.__module__}.{case_type.__qualname__}"


def _cases(suite: unittest.TestSuite) -> Iterator[unittest.TestCase]:
    for test in suite:
        if isinstance(test, unittest.TestSuite):
            yield from _cases(test)
        else:
            yield cast("unittest.TestCase", test)


def is_clipboard_case(case: unittest.TestCase) -> bool:
    return class_id_of(type(case)) in CLIPBOARD_CLASSES


def gate_suite(
    pattern: str, classes: Sequence[str] | None = None
) -> unittest.TestSuite:
    loader = unittest.TestLoader()
    selected = None if classes is None else set(classes)
    clipboard: list[unittest.TestCase] = []
    regular: list[unittest.TestCase] = []
    for module in live_modules(pattern):
        for case in _cases(loader.loadTestsFromModule(module)):
            declaration = declaration_of(type(case))
            if declaration is None or isinstance(declaration, PublicTarget):
                continue
            if selected is not None and class_id_of(type(case)) not in selected:
                continue
            if is_clipboard_case(case):
                clipboard.append(case)
            else:
                regular.append(case)
    return unittest.TestSuite([*clipboard, *regular])


def discover_live_classes(pattern: str) -> list[LiveClassPlan]:
    loader = unittest.TestLoader()
    grouped: dict[str, list[unittest.TestCase]] = {}
    class_types: dict[str, type] = {}
    for module in live_modules(pattern):
        for case in _cases(loader.loadTestsFromModule(module)):
            case_type = type(case)
            declaration = declaration_of(case_type)
            if declaration is None or isinstance(declaration, PublicTarget):
                continue
            cid = class_id_of(case_type)
            grouped.setdefault(cid, []).append(case)
            class_types[cid] = case_type
    plans = [
        LiveClassPlan(
            class_id=cid,
            tests=tuple(case.id() for case in cases),
            parallel=isinstance(lane_of(class_types[cid]), ParallelLane),
            clipboard=cid in CLIPBOARD_CLASSES,
            weight=class_weight(cid, len(cases)),
        )
        for cid, cases in grouped.items()
    ]
    return sorted(plans, key=lambda plan: (not plan.clipboard, plan.class_id))


def default_live_workers(
    platform: str = sys.platform, environ: Mapping[str, str] = os.environ
) -> int:
    configured = environ.get(LIVE_WORKERS_ENV)
    if configured:
        try:
            value = int(configured)
        except ValueError:
            pass
        else:
            if value >= 1:
                return value
    return 4 if platform == "darwin" else 2


def pack_class_shards(
    plans: Sequence[LiveClassPlan], workers: int
) -> list[list[LiveClassPlan]]:
    if not plans:
        return []
    count = max(1, min(workers, len(plans)))
    ordered = sorted(
        plans,
        key=lambda plan: (-plan.effective_weight(), -len(plan.tests), plan.class_id),
    )
    buckets: list[list[LiveClassPlan]] = [[] for _ in range(count)]
    totals = [0.0] * count
    for plan in ordered:
        index = min(range(count), key=lambda i: (totals[i], len(buckets[i]), i))
        buckets[index].append(plan)
        totals[index] += plan.effective_weight()
    return [bucket for bucket in buckets if bucket]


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


def _worse_outcome(current: Outcome | None, incoming: Outcome) -> Outcome:
    order: dict[Outcome, int] = {"passed": 0, "skipped": 0, "failed": 1, "error": 2}
    if current is None or order[incoming] >= order[current]:
        return incoming
    return current


def _join_details(parts: Sequence[str]) -> str:
    unique = [part for part in dict.fromkeys(parts) if part]
    return "; ".join(unique)


class GateResult(unittest.TestResult):
    def __init__(self, engine: str, platform: str = sys.platform) -> None:
        super().__init__()
        self.engine = engine
        self.platform = platform
        self.outcomes: list[GateOutcome] = []
        self._started: dict[str, float] = {}
        self._pending: dict[str, tuple[Outcome, list[str]]] = {}
        self._subtests: dict[str, list[SubtestProblem]] = {}
        self._subtest_undeclared_skips: set[str] = set()
        self._subtest_display_asleep: set[str] = set()
        self._skips: dict[str, GateOutcome] = {}

    def _emit(self, entry: GateOutcome) -> None:
        self.outcomes.append(entry)
        self._print(entry)

    def _print(self, entry: GateOutcome) -> None:
        line = f"{entry.test} ... {entry.outcome}"
        if entry.duration_seconds > 0:
            line = f"{line} ({entry.duration_seconds:.2f}s)"
        if entry.quarantine is not None:
            line = f"{line} (quarantined #{entry.quarantine})"
        print(f"{line}: {entry.detail}" if entry.detail else line, file=sys.stderr)

    def startTest(self, test: unittest.TestCase) -> None:
        super().startTest(test)
        test_id = test.id()
        self._started[test_id] = time.monotonic()
        self._pending.pop(test_id, None)
        self._subtests[test_id] = []
        self._subtest_undeclared_skips.discard(test_id)
        self._subtest_display_asleep.discard(test_id)
        self._skips.pop(test_id, None)
        if isinstance(test, LiveEngineCase):
            test._gate_setup_seconds = 0.0
            test._gate_teardown_seconds = 0.0

    def _record_pending(
        self, test: unittest.TestCase, outcome: Outcome, detail: str = ""
    ) -> None:
        if not isinstance(test, unittest.TestCase):
            self._emit(
                GateOutcome(
                    test.id(),
                    outcome,
                    detail=detail,
                    fixture_error=True,
                )
            )
            return
        test_id = test.id()
        if test_id not in self._started:
            self._emit(
                GateOutcome(
                    test_id,
                    outcome,
                    detail=detail,
                    quarantine=quarantine_issue(test, self.platform),
                )
            )
            return
        previous = self._pending.get(test_id)
        if previous is None:
            self._pending[test_id] = (outcome, [detail] if detail else [])
        else:
            prev_outcome, details = previous
            if detail:
                details.append(detail)
            self._pending[test_id] = (_worse_outcome(prev_outcome, outcome), details)

    def addSuccess(self, test: unittest.TestCase) -> None:
        super().addSuccess(test)
        self._record_pending(test, "passed")

    def addFailure(self, test: unittest.TestCase, err: ExcInfo) -> None:
        super().addFailure(test, err)
        self._record_pending(test, "failed", described(err))

    def addError(self, test: unittest.TestCase, err: ExcInfo) -> None:
        super().addError(test, err)
        self._record_pending(test, "error", described(err))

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
        outcome: SubtestOutcome = "failed" if failed else "error"
        self._subtests.setdefault(test.id(), []).append(
            SubtestProblem(subtest=subtest.id(), outcome=outcome, detail=described(err))
        )

    def addSkip(self, test: unittest.TestCase, reason: str) -> None:
        super().addSkip(test, reason)
        parent = getattr(test, "test_case", None)
        if parent is not None and isinstance(parent, unittest.TestCase):
            outside = platform_skip(parent, self.platform)
            asleep = display_skip(parent, reason)
            if asleep:
                self._subtest_display_asleep.add(parent.id())
            is_declared = (
                declared_skip(parent, self.engine) or outside is not None or asleep
            )
            if not is_declared:
                self._subtest_undeclared_skips.add(parent.id())
                self._subtests.setdefault(parent.id(), []).append(
                    SubtestProblem(
                        subtest=test.id(),
                        outcome="failed",
                        detail=f"undeclared skip: {reason}",
                    )
                )
            return
        if not isinstance(test, unittest.TestCase):
            self._emit(
                GateOutcome(
                    test.id(),
                    "skipped",
                    declared_skip=False,
                    detail=reason,
                    fixture_error=True,
                )
            )
            return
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
        if test.id() in self._started:
            self._skips[test.id()] = entry
        else:
            self._emit(entry)

    def addExpectedFailure(self, test: unittest.TestCase, err: ExcInfo) -> None:
        super().addExpectedFailure(test, err)
        self._record_pending(test, "failed", described(err))

    def addUnexpectedSuccess(self, test: unittest.TestCase) -> None:
        super().addUnexpectedSuccess(test)
        self._record_pending(test, "failed", "passed unexpectedly")

    def stopTest(self, test: unittest.TestCase) -> None:
        super().stopTest(test)
        test_id = test.id()
        started = self._started.pop(test_id, None)
        duration = (
            0.0 if started is None else round(max(0.0, time.monotonic() - started), 3)
        )
        setup = (
            round(test._gate_setup_seconds, 3)
            if isinstance(test, LiveEngineCase)
            else 0.0
        )
        teardown = (
            round(test._gate_teardown_seconds, 3)
            if isinstance(test, LiveEngineCase)
            else 0.0
        )
        skip_entry = self._skips.pop(test_id, None)
        pending = self._pending.pop(test_id, None)
        subtests = tuple(self._subtests.pop(test_id, ()))
        subtest_undeclared_skip = test_id in self._subtest_undeclared_skips
        self._subtest_undeclared_skips.discard(test_id)
        subtest_display_asleep = test_id in self._subtest_display_asleep
        self._subtest_display_asleep.discard(test_id)

        if skip_entry is not None and pending is None and not subtests:
            self._emit(
                dataclasses.replace(
                    skip_entry,
                    display_asleep=skip_entry.display_asleep or subtest_display_asleep,
                    duration_seconds=duration,
                    setup_seconds=setup,
                    teardown_seconds=teardown,
                )
            )
            return

        outcome: Outcome | None = None if pending is None else pending[0]
        details: list[str] = [] if pending is None else list(pending[1])
        for problem in subtests:
            outcome = _worse_outcome(outcome, problem.outcome)
            label = (
                f"{problem.subtest}: {problem.detail}"
                if problem.detail
                else problem.subtest
            )
            details.append(label)
        if outcome is None:
            outcome = "passed"
        self._emit(
            GateOutcome(
                test_id,
                outcome,
                detail=_join_details(details),
                quarantine=quarantine_issue(test, self.platform),
                display_asleep=subtest_display_asleep,
                duration_seconds=duration,
                setup_seconds=setup,
                teardown_seconds=teardown,
                subtests=subtests,
                undeclared_subtest_skip=subtest_undeclared_skip,
            )
        )


def _reported_binary(environ: Mapping[str, str]) -> str:
    return environ.get("BETAKE_BROKER_BIN", "python")


def run_engine_suite(
    pattern: str, report: Path, classes: Sequence[str] | None = None
) -> int:
    engine = os.environ.get(ENGINE_ENV, DEFAULT_ENGINE.value)
    suite = gate_suite(pattern, classes)
    cases = list(_cases(suite))
    expected_tests = [case.id() for case in cases]
    if sys.platform == "darwin" and any(is_clipboard_case(case) for case in cases):
        print(
            "live gate: running clipboard tests first (~1 min quiet window; avoid copying)",
            file=sys.stderr,
            flush=True,
        )
    started = time.monotonic()
    result = GateResult(engine)
    result.startTestRun()
    try:
        suite.run(result)
    finally:
        result.stopTestRun()
    duration = round(max(0.0, time.monotonic() - started), 3)
    for test, trace in (*result.errors, *result.failures):
        print(f"\n{test}\n{trace}", file=sys.stderr)
    engine_result = EngineResult(
        engine=engine,
        outcomes=result.outcomes,
        exit_code=0 if result.wasSuccessful() else 1,
        workers=1,
        duration_seconds=duration,
        binary=_reported_binary(os.environ),
        expected_tests=expected_tests,
    )
    staged = report.with_name(f".{report.name}.tmp")
    staged.write_text(
        json.dumps(engine_result.to_report_dict(), indent=2), encoding="utf-8"
    )
    staged.replace(report)
    return 0 if result.wasSuccessful() else 1


def _cleanup_tree(path: Path) -> None:
    if path.exists():
        release_tree_acls(path)
        shutil.rmtree(path, ignore_errors=True)


def _short_tmp_base(environ: Mapping[str, str]) -> str | None:
    current = environ.get("TMPDIR") or tempfile.gettempdir()
    if sys.platform == "darwin" and len(current) > SHORT_TMPDIR_THRESHOLD:
        return "/tmp"
    return current if Path(current).is_dir() else None


def _run_worker(
    engine: str,
    pattern: str,
    classes: Sequence[str],
    report: Path,
    worker_root: Path,
    base_env: Mapping[str, str],
    output: int | None,
    stderr_lock: threading.Lock,
) -> tuple[int, list[GateOutcome]]:
    worker_tmp = worker_root / "t"
    worker_home = worker_root / "h"
    worker_tmp.mkdir(mode=0o700, parents=True, exist_ok=True)
    worker_home.mkdir(mode=0o700, parents=True, exist_ok=True)
    env = {
        **base_env,
        ENGINE_ENV: engine,
        "TMPDIR": str(worker_tmp),
        "HOME": str(worker_home),
    }
    command = [
        sys.executable,
        "-m",
        "tests.live_gate",
        "--pattern",
        pattern,
        "--report",
        str(report),
        "--classes",
        *classes,
    ]
    if output is not None:
        completed = subprocess.run(
            command,
            cwd=TESTS_DIR.parent,
            env=env,
            stderr=output,
            check=False,
        )
        returncode = completed.returncode
    else:
        with subprocess.Popen(
            command,
            cwd=TESTS_DIR.parent,
            env=env,
            stderr=subprocess.PIPE,
            text=True,
            errors="replace",
        ) as process:
            assert process.stderr is not None
            for line in process.stderr:
                with stderr_lock:
                    sys.stderr.write(line)
                    sys.stderr.flush()
            returncode = process.wait()
    outcomes: list[GateOutcome] = []
    if report.is_file():
        try:
            payload = json.loads(report.read_text(encoding="utf-8"))
            parsed = EngineResult.from_report_payload(
                engine, payload, exit_code=returncode
            )
            outcomes = parsed.outcomes
        except (
            OSError,
            ValueError,
            KeyError,
            TypeError,
            AttributeError,
            OverflowError,
        ):
            returncode = returncode if returncode not in {0, 1} else 2
            outcomes = []
    return returncode, outcomes


def _merge_exit_codes(codes: Sequence[int]) -> int:
    for code in codes:
        if code not in {0, 1}:
            return code
    return 1 if any(code != 0 for code in codes) else 0


def gate_engine(
    engine: str,
    pattern: str,
    environ: Mapping[str, str] = os.environ,
    output: int | None = None,
    workers: int | None = None,
) -> EngineResult:
    started = time.monotonic()
    requested = (
        default_live_workers(environ=environ) if workers is None else max(1, workers)
    )
    plans = discover_live_classes(pattern)
    expected_tests = [test for plan in plans for test in plan.tests]
    if requested == 1:
        serial_plans = plans
        parallel_plans: list[LiveClassPlan] = []
    else:
        serial_plans = [plan for plan in plans if not plan.parallel]
        parallel_plans = [plan for plan in plans if plan.parallel]
        if len(parallel_plans) <= 1:
            serial_plans = [*serial_plans, *parallel_plans]
            parallel_plans = []
    shards = pack_class_shards(parallel_plans, requested)
    effective_workers = max(1, len(shards))

    scratch_base = _short_tmp_base(environ)
    scratch = Path(tempfile.mkdtemp(prefix="bg-", dir=scratch_base))
    app_copy_dir: Path | None = None
    stderr_lock = threading.Lock()
    try:
        base_env = {**environ, ENGINE_ENV: engine}
        if sys.platform == "darwin" and not base_env.get(APP_COPY_HOME_ENV):
            app_copy_dir = scratch / "ac"
            app_copy_dir.mkdir(mode=0o700)
            base_env[APP_COPY_HOME_ENV] = str(app_copy_dir)

        codes: list[int] = []
        outcomes: list[GateOutcome] = []

        if serial_plans:
            code, serial_outcomes = _run_worker(
                engine,
                pattern,
                [plan.class_id for plan in serial_plans],
                scratch / "serial.json",
                scratch / "s",
                base_env,
                output,
                stderr_lock,
            )
            codes.append(code)
            outcomes.extend(serial_outcomes)

        if shards:
            with ThreadPoolExecutor(max_workers=len(shards)) as pool:
                futures = [
                    pool.submit(
                        _run_worker,
                        engine,
                        pattern,
                        [plan.class_id for plan in shard],
                        scratch / f"w{index}.json",
                        scratch / f"w{index}",
                        base_env,
                        output,
                        stderr_lock,
                    )
                    for index, shard in enumerate(shards)
                ]
                for future in futures:
                    code, shard_outcomes = future.result()
                    codes.append(code)
                    outcomes.extend(shard_outcomes)

        return EngineResult(
            engine=engine,
            outcomes=outcomes,
            exit_code=_merge_exit_codes(codes) if codes else 0,
            workers=effective_workers,
            duration_seconds=round(max(0.0, time.monotonic() - started), 3),
            binary=_reported_binary(base_env),
            expected_tests=expected_tests,
        )
    finally:
        kill_browsers_launched_under(scratch)
        if app_copy_dir is not None:
            _cleanup_tree(app_copy_dir)
        _cleanup_tree(scratch)


def print_result(result: EngineResult) -> None:
    print(result.summary())
    for entry in result.problems:
        label = "undeclared skip" if entry.outcome == "skipped" else entry.outcome
        print(f"  {label}: {entry.test}")
    for test in result.missing_tests:
        print(f"  missing: {test}")
    for test in result.duplicate_tests:
        print(f"  duplicate: {test}")
    for test in result.unexpected_tests:
        print(f"  unexpected: {test}")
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

    def to_dict(self) -> dict[str, object]:
        return {
            "passed": self.passed,
            "closed": {str(issue): list(tests) for issue, tests in self.closed.items()},
            "unread": {str(issue): reason for issue, reason in self.unread.items()},
        }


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
    parser.add_argument("--json-report", type=Path)
    parser.add_argument("--workers", type=int)
    parser.add_argument("--classes", nargs="+")
    return parser


def failing(results: Sequence[EngineResult], quarantines: QuarantineCheck) -> list[str]:
    failed = [result.engine for result in results if not result.passed_gate]
    return failed if quarantines.passed else [*failed, "closed quarantines"]


def verdict(results: Sequence[EngineResult], quarantines: QuarantineCheck) -> str:
    failed = failing(results, quarantines)
    if failed:
        return f"live gate failed: {', '.join(failed)}"
    return f"live gate passed: {', '.join(result.engine for result in results)}"


def write_json_report(
    path: Path,
    results: Sequence[EngineResult],
    quarantines: QuarantineCheck,
    duration_seconds: float,
    declared: Mapping[int, Sequence[str]] | None = None,
) -> None:
    quarantine_payload = quarantines.to_dict()
    if declared is not None:
        quarantine_payload["declared"] = {
            str(issue): list(tests) for issue, tests in sorted(declared.items())
        }
    payload = {
        "schema_version": REPORT_SCHEMA_VERSION,
        "platform": sys.platform,
        "duration_seconds": round(duration_seconds, 3),
        "passed": not failing(results, quarantines),
        "verdict": verdict(results, quarantines),
        "engines": [result.to_report_dict() for result in results],
        "quarantines": quarantine_payload,
    }
    path.parent.mkdir(parents=True, exist_ok=True)
    staged = path.with_name(f".{path.name}.tmp")
    staged.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    staged.replace(path)


def main(argv: Sequence[str] | None = None) -> int:
    arguments = gate_parser().parse_args(argv)
    if arguments.report is not None:
        return run_engine_suite(arguments.pattern, arguments.report, arguments.classes)
    started = time.monotonic()
    results = [
        gate_engine(engine, arguments.pattern, workers=arguments.workers)
        for engine in arguments.engines
    ]
    for result in results:
        print_result(result)
    declared = declared_quarantines(arguments.pattern)
    quarantines = check_quarantines(declared)
    for line in quarantines.lines():
        print(line)
    if arguments.json_report is not None:
        write_json_report(
            arguments.json_report,
            results,
            quarantines,
            max(0.0, time.monotonic() - started),
            declared,
        )
    print(verdict(results, quarantines))
    return 1 if failing(results, quarantines) else 0


if __name__ == "__main__":
    sys.exit(main())
