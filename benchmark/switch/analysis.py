from __future__ import annotations

from collections import defaultdict
from collections.abc import Iterable, Mapping, Sequence
from dataclasses import dataclass
from typing import Final, cast

from benchmark.switch.arms import BASELINE, CANDIDATE
from benchmark.switch.decision import (
    AgenticEvidence,
    Decision,
    EfficiencyEvidence,
    Explanations,
    Finding,
    HardSiteEvidence,
    SafetyEvidence,
    decide,
)
from benchmark.switch.stats import (
    RatioComparison,
    SuccessComparison,
    compare_ratio,
    compare_success,
    discordant_tasks,
    wilson,
)
from benchmark.switch.trace import Attribution

GATED_HARNESS: Final = "pi"
EFFICIENCY_METRICS: Final = (
    "prompt_tokens",
    "tool_calls",
    "model_calls",
    "tool_seconds",
)
GATED_METRICS: Final = ("prompt_tokens", "tool_calls", "model_calls")

Outcomes = dict[str, dict[str, list[bool]]]
Values = dict[str, dict[str, list[float]]]


def outcomes_by_task(trials: Iterable[Mapping[str, object]], harness: str) -> Outcomes:
    found: Outcomes = defaultdict(lambda: defaultdict(list))
    for trial in trials:
        if trial["harness"] == harness:
            found[str(trial["task"])][str(trial["engine"])].append(
                bool(trial["success"])
            )
    return {task: dict(engines) for task, engines in found.items()}


def values_by_task(
    trials: Iterable[Mapping[str, object]],
    harness: str,
    metric: str,
    passed_only: bool = True,
) -> Values:
    found: Values = defaultdict(lambda: defaultdict(list))
    for trial in trials:
        if trial["harness"] != harness or (passed_only and not trial["success"]):
            continue
        found[str(trial["task"])][str(trial["engine"])].append(
            float(cast("float", trial[metric]))
        )
    return {task: dict(engines) for task, engines in found.items()}


def harnesses(trials: Sequence[Mapping[str, object]]) -> list[str]:
    return sorted({str(trial["harness"]) for trial in trials})


@dataclass(frozen=True)
class Analysis:
    decision: Decision
    harness_rows: Mapping[str, Mapping[str, object]]
    successes: Mapping[str, SuccessComparison]
    ratios: Mapping[str, tuple[RatioComparison, ...]]


def tool_failed(trials: Iterable[Mapping[str, object]]) -> list[str]:
    return [
        f"{trial['harness']}:{trial['task']}:{trial['engine']}:{trial['trial']}"
        for trial in trials
        if trial.get("attribution") == Attribution.TOOL.value
    ]


def analyse(
    trials: Sequence[Mapping[str, object]],
    explanations: Explanations,
    safety: SafetyEvidence | None = None,
    hard_sites: HardSiteEvidence | None = None,
    extra_agentic: Sequence[Finding] = (),
    extra_efficiency: Sequence[Finding] = (),
    extra_hard_sites: Sequence[Finding] = (),
) -> Analysis:
    rows: dict[str, dict[str, object]] = {}
    successes: dict[str, SuccessComparison] = {}
    ratios: dict[str, tuple[RatioComparison, ...]] = {}
    discordant = []
    for harness in harnesses(trials):
        outcomes = outcomes_by_task(trials, harness)
        success = compare_success(outcomes, BASELINE.value, CANDIDATE.value)
        successes[harness] = success
        rows[harness] = _rates(trials, harness)
        for item in discordant_tasks(outcomes, BASELINE.value, CANDIDATE.value):
            discordant.append(
                type(item)(f"{harness}:{item.task}", item.baseline, item.candidate)
            )
        ratios[harness] = tuple(
            compare_ratio(
                metric,
                values_by_task(trials, harness, metric),
                BASELINE.value,
                CANDIDATE.value,
            )
            for metric in EFFICIENCY_METRICS
        )
    gated = successes.get(GATED_HARNESS)
    agentic = (
        AgenticEvidence(
            success=gated,
            discordant=tuple(discordant),
            tool_failed_trials=tuple(tool_failed(trials)),
        )
        if gated is not None
        else None
    )
    efficiency = (
        EfficiencyEvidence(
            tuple(
                ratio
                for ratio in ratios.get(GATED_HARNESS, ())
                if ratio.metric in GATED_METRICS
            ),
            tuple(extra_efficiency),
        )
        if trials
        else None
    )
    return Analysis(
        decide(
            safety or SafetyEvidence(),
            hard_sites,
            agentic,
            efficiency,
            explanations,
            extra_agentic,
            extra_hard_sites,
        ),
        rows,
        successes,
        ratios,
    )


def _rates(trials: Sequence[Mapping[str, object]], harness: str) -> dict[str, object]:
    found: dict[str, object] = {}
    for engine in (BASELINE.value, CANDIDATE.value):
        mine = [
            trial
            for trial in trials
            if trial["harness"] == harness and trial["engine"] == engine
        ]
        passed = sum(1 for trial in mine if trial["success"])
        found[engine] = {
            "trials": len(mine),
            "passed": passed,
            "interval": wilson(passed, len(mine)),
            "tool_failures": sum(
                1
                for trial in mine
                if trial.get("attribution") == Attribution.TOOL.value
            ),
            "tool_faults": sum(
                int(cast("int", trial.get("tool_faults", 0))) for trial in mine
            ),
        }
    return found
