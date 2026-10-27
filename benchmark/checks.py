from __future__ import annotations

import re
from dataclasses import dataclass, field
from typing import Protocol

from benchmark.fixtures import Submission


@dataclass(frozen=True)
class Evidence:
    answer: str
    submissions: tuple[Submission, ...] = ()
    requests: tuple[str, ...] = ()


@dataclass(frozen=True)
class Verdict:
    passed: bool
    reason: str


class Check(Protocol):
    def judge(self, evidence: Evidence) -> Verdict: ...


@dataclass(frozen=True)
class AnswerMentions:
    patterns: tuple[str, ...]

    def judge(self, evidence: Evidence) -> Verdict:
        missing = [
            pattern
            for pattern in self.patterns
            if re.search(pattern, evidence.answer, re.IGNORECASE) is None
        ]
        if missing:
            return Verdict(False, "answer lacks " + ", ".join(missing))
        return Verdict(True, "answer has every expected term")


@dataclass(frozen=True)
class FormSubmitted:
    path: str
    fields: dict[str, str]
    absent: tuple[str, ...] = field(default=())

    def judge(self, evidence: Evidence) -> Verdict:
        matching = [item for item in evidence.submissions if item.path == self.path]
        if not matching:
            return Verdict(False, f"no submission to {self.path}")
        submitted = matching[-1].fields
        wrong = [
            name
            for name, expected in self.fields.items()
            if submitted.get(name, "").strip() != expected
        ]
        present = [name for name in self.absent if name in submitted]
        if wrong or present:
            return Verdict(
                False,
                "fields differ: " + ", ".join(sorted([*wrong, *present])),
            )
        return Verdict(True, "submission matches")


@dataclass(frozen=True)
class FieldMatches:
    path: str
    name: str
    pattern: str

    def judge(self, evidence: Evidence) -> Verdict:
        matching = [item for item in evidence.submissions if item.path == self.path]
        if not matching:
            return Verdict(False, f"no submission to {self.path}")
        value = matching[-1].fields.get(self.name, "")
        if re.fullmatch(self.pattern, value) is None:
            return Verdict(False, f"{self.name} does not match {self.pattern}")
        return Verdict(True, f"{self.name} matches")


@dataclass(frozen=True)
class ReceiptReported:
    path: str

    def judge(self, evidence: Evidence) -> Verdict:
        matching = [item for item in evidence.submissions if item.path == self.path]
        if not matching:
            return Verdict(False, f"no submission to {self.path}")
        if matching[-1].receipt not in evidence.answer:
            return Verdict(False, "answer lacks the confirmation reference")
        return Verdict(True, "answer reports the confirmation reference")


@dataclass(frozen=True)
class PagesVisited:
    requests: tuple[str, ...]

    def judge(self, evidence: Evidence) -> Verdict:
        missing = [item for item in self.requests if item not in evidence.requests]
        if missing:
            return Verdict(False, "never requested " + ", ".join(missing))
        return Verdict(True, "required pages were requested")


def judge_all(checks: tuple[Check, ...], evidence: Evidence) -> tuple[bool, list[str]]:
    verdicts = [check.judge(evidence) for check in checks]
    failures = [verdict.reason for verdict in verdicts if not verdict.passed]
    return not failures, failures
