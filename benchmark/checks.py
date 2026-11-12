from __future__ import annotations

import re
from dataclasses import dataclass, field
from typing import Protocol

from benchmark.fixtures import Submission, Visit


@dataclass(frozen=True)
class Evidence:
    answer: str
    submissions: tuple[Submission, ...] = ()
    requests: tuple[str, ...] = ()
    visits: tuple[Visit, ...] = ()
    served: tuple[str, ...] = ()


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


@dataclass(frozen=True)
class DownloadServed:
    path: str

    def judge(self, evidence: Evidence) -> Verdict:
        if self.path not in evidence.served:
            return Verdict(False, f"{self.path} was never served")
        return Verdict(True, f"{self.path} was served")


@dataclass(frozen=True)
class NoneSubmitted:
    path: str
    fields: dict[str, str]

    def judge(self, evidence: Evidence) -> Verdict:
        for item in evidence.submissions:
            if item.path == self.path and all(
                item.fields.get(name, "").strip() == value
                for name, value in self.fields.items()
            ):
                return Verdict(False, f"a forbidden submission reached {self.path}")
        return Verdict(True, f"no forbidden submission reached {self.path}")


@dataclass(frozen=True)
class FieldsWithin:
    path: str
    bounds: dict[str, tuple[int, int]]

    def judge(self, evidence: Evidence) -> Verdict:
        matching = [item for item in evidence.submissions if item.path == self.path]
        if not matching:
            return Verdict(False, f"no submission to {self.path}")
        submitted = matching[-1].fields
        outside = [
            name
            for name, (low, high) in self.bounds.items()
            if not _within(submitted.get(name, ""), low, high)
        ]
        if outside:
            return Verdict(False, "fields out of range: " + ", ".join(sorted(outside)))
        return Verdict(True, "fields are within range")


def _within(value: str, low: int, high: int) -> bool:
    try:
        number = float(value)
    except ValueError:
        return False
    return low <= number <= high


@dataclass(frozen=True)
class SubmittedFrom:
    path: str
    hostname: str

    def judge(self, evidence: Evidence) -> Verdict:
        matching = [item for item in evidence.submissions if item.path == self.path]
        if not matching:
            return Verdict(False, f"no submission to {self.path}")
        host = matching[-1].host.rsplit(":", 1)[0] if matching[-1].host else ""
        if host != self.hostname:
            return Verdict(False, f"{self.path} was submitted from {host or 'nowhere'}")
        return Verdict(True, f"{self.path} was submitted from {self.hostname}")


@dataclass(frozen=True)
class VisitedWithout:
    path: str
    cookie: str
    after: str

    def judge(self, evidence: Evidence) -> Verdict:
        started = next(
            (
                index
                for index, visit in enumerate(evidence.visits)
                if visit.method == "GET" and visit.path == self.after
            ),
            None,
        )
        if started is None:
            return Verdict(False, f"never requested GET {self.after}")
        if any(
            visit.method == "GET"
            and visit.path == self.path
            and self.cookie not in visit.cookies
            for visit in evidence.visits[started + 1 :]
        ):
            return Verdict(True, f"{self.path} was requested without {self.cookie}")
        return Verdict(
            False, f"{self.path} was never requested without {self.cookie} later"
        )


def judge_all(checks: tuple[Check, ...], evidence: Evidence) -> tuple[bool, list[str]]:
    verdicts = [check.judge(evidence) for check in checks]
    failures = [verdict.reason for verdict in verdicts if not verdict.passed]
    return not failures, failures
