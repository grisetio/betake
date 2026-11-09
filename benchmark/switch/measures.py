from __future__ import annotations

from collections.abc import Iterable, Mapping
from dataclasses import dataclass
from typing import Final

from benchmark.switch.arms import BASELINE, CANDIDATE
from benchmark.switch.decision import Finding
from benchmark.switch.handoff import handoff_findings
from benchmark.switch.soak import soak_findings

REQUIRED_MEASURES: Final = ("soak", "handoff")
EFFICIENCY_KEYS: Final = frozenset(
    {
        "soak:p95_drift",
        "soak:growth",
        "handoff:first_frame_seconds",
        "handoff:click_latency_median",
    }
)


@dataclass(frozen=True)
class MeasureFindings:
    agentic: tuple[Finding, ...]
    efficiency: tuple[Finding, ...]


def latest_soak(
    records: Iterable[Mapping[str, object]], engine: str
) -> Mapping[str, object] | None:
    found = None
    for record in records:
        if record.get("measure") == "soak" and record.get("engine") == engine:
            found = record
    return found


def measure_findings(records: Iterable[Mapping[str, object]]) -> MeasureFindings:
    measures = list(records)
    found: list[Finding] = []
    for measure in REQUIRED_MEASURES:
        engines = {
            record.get("engine")
            for record in measures
            if record.get("measure") == measure
        }
        if not {BASELINE.value, CANDIDATE.value} <= engines:
            found.append(Finding(f"{measure}:missing", f"no {measure} on both engines"))
    baseline = latest_soak(measures, BASELINE.value)
    candidate = latest_soak(measures, CANDIDATE.value)
    if baseline is not None and candidate is not None:
        found += soak_findings(baseline, candidate)
    handoffs = [record for record in measures if record.get("measure") == "handoff"]
    if handoffs:
        found += handoff_findings(handoffs, BASELINE.value, CANDIDATE.value)
    return MeasureFindings(
        tuple(finding for finding in found if finding.key not in EFFICIENCY_KEYS),
        tuple(finding for finding in found if finding.key in EFFICIENCY_KEYS),
    )
