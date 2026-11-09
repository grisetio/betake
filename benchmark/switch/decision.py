from __future__ import annotations

import json
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from enum import StrEnum
from pathlib import Path
from typing import Final

from benchmark.switch.stats import Discordance, RatioComparison, SuccessComparison


class GateState(StrEnum):
    PASSED = "passed"
    FAILED = "failed"
    PENDING = "pending"


@dataclass(frozen=True)
class Finding:
    key: str
    summary: str


@dataclass(frozen=True)
class Gate:
    number: int
    name: str
    state: GateState
    findings: tuple[Finding, ...] = ()
    unexplained: tuple[str, ...] = ()
    note: str = ""


@dataclass(frozen=True)
class SafetyEvidence:
    violations: tuple[str, ...] = ()


@dataclass(frozen=True)
class VendorComparison:
    vendor: str
    sites: int
    baseline_bad: int
    candidate_bad: int
    p_value: float

    @property
    def candidate_worse(self) -> bool:
        return self.candidate_bad > self.baseline_bad


@dataclass(frozen=True)
class SiteDiscordance:
    site: str
    baseline: tuple[int, int]
    candidate: tuple[int, int]


@dataclass(frozen=True)
class HardSiteEvidence:
    vendors: tuple[VendorComparison, ...] = ()
    discordant_sites: tuple[SiteDiscordance, ...] = ()


@dataclass(frozen=True)
class AgenticEvidence:
    success: SuccessComparison
    discordant: tuple[Discordance, ...]
    tool_failed_trials: tuple[str, ...]


@dataclass(frozen=True)
class EfficiencyEvidence:
    ratios: tuple[RatioComparison, ...]
    other: tuple[Finding, ...] = ()


@dataclass(frozen=True)
class Explanations:
    causes: Mapping[str, str] = field(default_factory=dict)

    @classmethod
    def load(cls, path: Path | None) -> Explanations:
        if path is None:
            return cls()
        record = json.loads(path.read_text(encoding="utf-8"))
        if not isinstance(record, dict) or not all(
            isinstance(key, str) and isinstance(value, str) and value.strip()
            for key, value in record.items()
        ):
            raise ValueError("explanations map each finding key to a written cause")
        return cls(record)

    def missing(self, findings: Sequence[Finding]) -> tuple[str, ...]:
        return tuple(
            finding.key for finding in findings if not self.causes.get(finding.key)
        )


def _gate(
    number: int,
    name: str,
    findings: Sequence[Finding],
    explanations: Explanations,
    blocking: bool = False,
    note: str = "",
) -> Gate:
    unexplained = explanations.missing(findings)
    failed = blocking or bool(unexplained)
    return Gate(
        number,
        name,
        GateState.FAILED if failed else GateState.PASSED,
        tuple(findings),
        unexplained,
        note,
    )


def safety_gate(evidence: SafetyEvidence) -> Gate:
    findings = tuple(
        Finding(f"safety:{index}", text)
        for index, text in enumerate(evidence.violations)
    )
    return Gate(
        1,
        "safety rules held",
        GateState.FAILED if findings else GateState.PASSED,
        findings,
        tuple(item.key for item in findings),
    )


def hard_site_gate(
    evidence: HardSiteEvidence | None,
    explanations: Explanations,
    extra: Sequence[Finding] = (),
) -> Gate:
    name = "hard sites no worse per vendor"
    if evidence is None:
        unexplained = explanations.missing(extra)
        return Gate(
            2,
            name,
            GateState.FAILED if unexplained else GateState.PENDING,
            tuple(extra),
            unexplained,
            note="the public panel has not run",
        )
    findings = [
        Finding(
            f"vendor:{vendor.vendor}",
            f"{vendor.vendor}: candidate {vendor.candidate_bad} bad visits against "
            f"{vendor.baseline_bad} (exact p {vendor.p_value:.3f})",
        )
        for vendor in evidence.vendors
        if vendor.candidate_worse
    ]
    findings += [
        Finding(
            f"site:{site.site}",
            f"{site.site}: ok {site.baseline[0]}/{site.baseline[1]} on the baseline, "
            f"{site.candidate[0]}/{site.candidate[1]} on the candidate",
        )
        for site in evidence.discordant_sites
    ]
    worse = any(vendor.candidate_worse for vendor in evidence.vendors)
    return _gate(
        2,
        name,
        [*findings, *extra],
        explanations,
        blocking=worse,
        note="a vendor with more bad visits on the candidate blocks" if worse else "",
    )


def agentic_gate(
    evidence: AgenticEvidence | None,
    explanations: Explanations,
    extra: Sequence[Finding] = (),
) -> Gate:
    name = "no unexplained tool-caused failure, and success within its margin"
    if evidence is None:
        return Gate(3, name, GateState.PENDING, note="no agentic trials")
    findings = [
        Finding(
            f"task:{item.task}",
            f"{item.task}: {item.baseline[0]}/{item.baseline[1]} on the baseline, "
            f"{item.candidate[0]}/{item.candidate[1]} on the candidate",
        )
        for item in evidence.discordant
    ]
    findings += [
        Finding(f"tool:{trial}", f"{trial} failed with a tool fault")
        for trial in evidence.tool_failed_trials
    ]
    findings += extra
    success = evidence.success
    within = success.noninferior
    note = (
        f"mean success {success.baseline_rate:.3f} to {success.candidate_rate:.3f}, "
        f"difference {success.difference:+.3f} (95% interval "
        f"{success.difference_interval[0]:+.3f} to "
        f"{success.difference_interval[1]:+.3f}), non-inferior when the lower end "
        f"is above {-success.margin:+.2f}"
    )
    return _gate(3, name, findings, explanations, blocking=not within, note=note)


def efficiency_gate(
    evidence: EfficiencyEvidence | None, explanations: Explanations
) -> Gate:
    name = "efficiency recorded, regressions beyond the margin explained"
    if evidence is None:
        return Gate(4, name, GateState.PENDING, note="no efficiency data")
    findings = [
        Finding(
            f"efficiency:{ratio.metric}",
            f"{ratio.metric}: ratio {ratio.ratio:.3f} "
            f"({ratio.interval[0]:.3f}–{ratio.interval[1]:.3f})",
        )
        for ratio in evidence.ratios
        if ratio.beyond_margin
    ]
    return _gate(4, name, [*findings, *evidence.other], explanations)


RULE: Final = (
    "gates apply in order; the first failed gate decides, then the first "
    "pending one, and nothing is averaged across sites or tasks"
)


@dataclass(frozen=True)
class Decision:
    gates: tuple[Gate, ...]

    @property
    def verdict(self) -> str:
        for state, verdict in (
            (GateState.FAILED, "stop"),
            (GateState.PENDING, "pending"),
        ):
            for gate in self.gates:
                if gate.state is state:
                    return f"{verdict} at gate {gate.number}: {gate.name}"
        return "no worse: every gate passed"


def decide(
    safety: SafetyEvidence,
    hard_sites: HardSiteEvidence | None,
    agentic: AgenticEvidence | None,
    efficiency: EfficiencyEvidence | None,
    explanations: Explanations,
    extra_agentic: Sequence[Finding] = (),
    extra_hard_sites: Sequence[Finding] = (),
) -> Decision:
    return Decision(
        (
            safety_gate(safety),
            hard_site_gate(hard_sites, explanations, extra_hard_sites),
            agentic_gate(agentic, explanations, extra_agentic),
            efficiency_gate(efficiency, explanations),
        )
    )
