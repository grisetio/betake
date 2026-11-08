from __future__ import annotations

import math
import statistics
from collections import defaultdict
from collections.abc import Callable, Iterable, Mapping, Sequence
from dataclasses import dataclass
from enum import StrEnum
from typing import Any, Final

RESULTS_SCHEMA: Final = 1
CANDIDATE: Final = "candidate"
BASELINE: Final = "baseline"
REFERENCE: Final = "reference"
CAMOUFOX: Final = "camoufox"
OBJECTIVE: Final = (
    "memory_20",
    "memory_1",
    "cpu_idle_1",
    "cpu_idle_20",
    "cold_start_fresh",
    "stream_cpu_streaming",
    "stream_down_to_frame_p50",
)
UNITS: Final[Mapping[str, str]] = {
    "memory_20": "MiB",
    "memory_1": "MiB",
    "processes_20": "processes",
    "processes_1": "processes",
    "cpu_idle_1": "% of a core",
    "cpu_idle_1_late": "% of a core",
    "cpu_idle_20": "% of a core",
    "cpu_anim_1": "% of a core",
    "cold_start_fresh": "s",
    "cold_start_reused": "s",
    "stream_fps": "fps",
    "stream_page_fps_idle": "fps",
    "stream_page_fps_streaming": "fps",
    "stream_down_to_frame_p50": "ms",
    "stream_down_to_frame_p95": "ms",
    "stream_cpu_idle": "% of a core",
    "stream_cpu_streaming": "% of a core",
    "stream_cost": "% of a core",
    "stream_receiver_cpu": "% of a core",
    "stream_frame_kb": "KB",
    "stream_unseen_clicks": "clicks",
    "cadence_idle_raf_p50": "ms",
    "cadence_idle_raf_p95": "ms",
    "cadence_idle_raf_near": "share",
    "cadence_idle_raf_jitter": "ms",
    "cadence_pointermove": "events",
    "cadence_one_move_frames": "share",
    "cadence_coalesced_over_one": "share",
    "cadence_rawupdate_gap_p95": "ms",
    "cadence_plan_span": "ms",
    "cadence_timer_p50": "ms",
}
CADENCE_MOVES: Final = 71
CADENCE_MOVE_SPACING_MS: Final = 8.0
CADENCE_PLAN_SPAN_MS: Final = 1300.0
CADENCE_TIMER_MS: Final = 10.0


class DisplayState(StrEnum):
    ASLEEP = "asleep"
    AWAKE = "awake"
    MIXED = "mixed"
    UNKNOWN = "unknown"


class Verdict(StrEnum):
    BETTER = "better"
    WORSE = "worse"
    WITHIN_NOISE = "within noise"
    UNMEASURED = "unmeasured"


class ScoreError(ValueError):
    pass


@dataclass(frozen=True)
class Summary:
    median: float
    low: float
    high: float
    n: int

    def overlaps(self, other: Summary) -> bool:
        return self.low <= other.high and other.low <= self.high

    def text(self, digits: int = 2) -> str:
        if self.n == 1:
            return f"{self.median:.{digits}f}"
        return (
            f"{self.median:.{digits}f} ({self.low:.{digits}f}–{self.high:.{digits}f},"
            f" n={self.n})"
        )


def summary(values: Sequence[float]) -> Summary:
    if not values:
        raise ScoreError("no samples")
    return Summary(statistics.median(values), min(values), max(values), len(values))


def percentile(values: Sequence[float], fraction: float) -> float:
    ordered = sorted(values)
    if not ordered:
        return math.nan
    position = fraction * (len(ordered) - 1)
    low = math.floor(position)
    high = math.ceil(position)
    return ordered[low] + (ordered[high] - ordered[low]) * (position - low)


def samples(results: Mapping[str, Any]) -> dict[str, dict[str, list[float]]]:
    found: dict[str, dict[str, list[float]]] = defaultdict(lambda: defaultdict(list))
    for record in results.get("records", ()):
        value = record.get("value")
        if (
            isinstance(value, int | float)
            and not isinstance(value, bool)
            and math.isfinite(value)
        ):
            found[record["role"]][record["metric"]].append(float(value))
    return {role: dict(metrics) for role, metrics in found.items()}


def summaries(results: Mapping[str, Any]) -> dict[str, dict[str, Summary]]:
    return {
        role: {metric: summary(values) for metric, values in metrics.items()}
        for role, metrics in samples(results).items()
    }


def measured_conditions(results: Mapping[str, Any]) -> list[Mapping[str, Any]]:
    return [
        *(record.get("conditions", {}) for record in results.get("records", ())),
        *results.get("tells_conditions", ()),
    ]


def display_state(results: Mapping[str, Any]) -> DisplayState:
    states = {
        conditions.get("displays_asleep") for conditions in measured_conditions(results)
    }
    if not states:
        return DisplayState.UNKNOWN
    if len(states) > 1:
        return DisplayState.MIXED
    state = states.pop()
    if state is True:
        return DisplayState.ASLEEP
    if state is False:
        return DisplayState.AWAKE
    return DisplayState.UNKNOWN


HIGHER_IS_BETTER: Final = frozenset(
    {"stream_fps", "stream_page_fps_idle", "stream_page_fps_streaming"}
)


def cadence_badness(refresh_rate: int) -> dict[str, Callable[[float], float]]:
    period = 1000 / refresh_rate
    return {
        "cadence_idle_raf_p50": lambda value: abs(value - period),
        "cadence_idle_raf_p95": lambda value: abs(value - period),
        "cadence_idle_raf_near": lambda value: 1 - value,
        "cadence_idle_raf_jitter": lambda value: value,
        "cadence_pointermove": lambda value: abs(value - CADENCE_MOVES),
        "cadence_one_move_frames": lambda value: 1 - value,
        "cadence_coalesced_over_one": lambda value: value,
        "cadence_rawupdate_gap_p95": lambda value: max(
            0.0, value - CADENCE_MOVE_SPACING_MS
        ),
        "cadence_plan_span": lambda value: abs(value - CADENCE_PLAN_SPAN_MS),
        "cadence_timer_p50": lambda value: abs(value - CADENCE_TIMER_MS),
    }


def badness(metric: str, refresh_rate: int) -> Callable[[float], float]:
    targeted = cadence_badness(refresh_rate).get(metric)
    if targeted is not None:
        return targeted
    if metric in HIGHER_IS_BETTER:
        return lambda value: -value
    return lambda value: value


def verdict(
    baseline: Sequence[float],
    current: Sequence[float],
    worse: Callable[[float], float] = lambda value: value,
) -> Verdict:
    if not baseline or not current:
        return Verdict.UNMEASURED
    before = summary([worse(value) for value in baseline])
    after = summary([worse(value) for value in current])
    if before.overlaps(after):
        return Verdict.WITHIN_NOISE
    return Verdict.BETTER if after.median < before.median else Verdict.WORSE


@dataclass(frozen=True)
class Term:
    metric: str
    baseline_values: tuple[float, ...]
    current_values: tuple[float, ...]
    refresh_rate: int = 120

    @property
    def baseline(self) -> Summary | None:
        return summary(self.baseline_values) if self.baseline_values else None

    @property
    def current(self) -> Summary | None:
        return summary(self.current_values) if self.current_values else None

    @property
    def ratio(self) -> float | None:
        baseline, current = self.baseline, self.current
        if baseline is None or current is None:
            return None
        if baseline.median <= 0 or current.median <= 0:
            return None
        return baseline.median / current.median

    @property
    def verdict(self) -> Verdict:
        return verdict(
            self.baseline_values,
            self.current_values,
            badness(self.metric, self.refresh_rate),
        )


def terms_for(
    baseline: Mapping[str, Sequence[float]],
    current: Mapping[str, Sequence[float]],
    metrics: Iterable[str],
    refresh_rate: int,
) -> list[Term]:
    return [
        Term(
            name,
            tuple(baseline.get(name, ())),
            tuple(current.get(name, ())),
            refresh_rate,
        )
        for name in metrics
    ]


def geometric_score(terms: Sequence[Term]) -> float | None:
    ratios = [term.ratio for term in terms]
    if not ratios or any(ratio is None for ratio in ratios):
        return None
    return math.exp(statistics.fmean(math.log(r) for r in ratios if r is not None))


def partial_score(terms: Sequence[Term]) -> tuple[float, int] | None:
    ratios = [term.ratio for term in terms if term.ratio is not None]
    if not ratios:
        return None
    return math.exp(statistics.fmean(math.log(r) for r in ratios)), len(ratios)


@dataclass(frozen=True)
class Constraint:
    name: str
    holds: bool | None
    detail: str


def refresh_rate_of(results: Mapping[str, Any]) -> int:
    return int(results.get("identity", {}).get("refresh_rate", 120))


def cadence_regressions(
    baseline: Mapping[str, Sequence[float]],
    current: Mapping[str, Sequence[float]],
    refresh_rate: int,
) -> list[str]:
    regressions: list[str] = []
    for term in terms_for(
        baseline, current, cadence_badness(refresh_rate), refresh_rate
    ):
        if term.current is None:
            regressions.append(f"{term.metric} unmeasured")
        elif term.verdict is Verdict.WORSE:
            regressions.append(
                f"{term.metric} {term.current.text() if term.current else ''} against"
                f" {term.baseline.text() if term.baseline else ''}"
            )
    return regressions


def constraints(results: Mapping[str, Any]) -> list[Constraint]:
    found = samples(results)
    checks: list[Constraint] = []
    gate = results.get("gate")
    if gate is None:
        checks.append(Constraint("gate", None, "the gate suite was not run"))
    else:
        checks.append(Constraint("gate", bool(gate.get("passed")), gate["summary"]))
    tells = results.get("tells", {})
    current_tells = tells.get(CANDIDATE, {}).get("count")
    baseline_tells = tells.get(BASELINE, {}).get("count")
    if current_tells is None or baseline_tells is None:
        undriven = results.get("undriven", {})
        checks.append(
            Constraint(
                "tells",
                None,
                "the baseline cannot be driven"
                if "tells" in undriven.get(BASELINE, ())
                else "tells were not measured on both builds",
            )
        )
    else:
        checks.append(
            Constraint(
                "tells",
                current_tells <= baseline_tells,
                f"{current_tells} against the baseline's {baseline_tells}",
            )
        )
    regressions = cadence_regressions(
        found.get(BASELINE, {}), found.get(CANDIDATE, {}), refresh_rate_of(results)
    )
    checks.append(
        Constraint(
            "cadence",
            not regressions,
            "; ".join(regressions) or "no indicator is worse beyond the noise",
        )
    )
    state = display_state(results)
    checks.append(
        Constraint(
            "display",
            state in {DisplayState.ASLEEP, DisplayState.AWAKE},
            f"display {state} throughout"
            if state in {DisplayState.ASLEEP, DisplayState.AWAKE}
            else f"display {state}",
        )
    )
    return checks


@dataclass(frozen=True)
class Scored:
    score: float | None
    objective: list[Term]
    measured: list[Term]
    constraints: list[Constraint]
    partial: tuple[float, int] | None = None

    @property
    def counts(self) -> bool:
        return self.score is not None and all(
            check.holds is True for check in self.constraints
        )


def checked_results(results: Mapping[str, Any]) -> Mapping[str, Any]:
    if results.get("schema") != RESULTS_SCHEMA:
        raise ScoreError("the file is not a benchmark.engine result")
    return results


def score(results: Mapping[str, Any]) -> Scored:
    found = samples(checked_results(results))
    refresh_rate = refresh_rate_of(results)
    baseline, current = found.get(BASELINE, {}), found.get(CANDIDATE, {})
    objective = terms_for(baseline, current, OBJECTIVE, refresh_rate)
    measured = terms_for(
        baseline, current, sorted(set(baseline) | set(current)), refresh_rate
    )
    return Scored(
        geometric_score(objective),
        objective,
        measured,
        constraints(results),
        partial_score(objective),
    )


class IncomparableError(ValueError):
    pass


def comparable(left: Mapping[str, Any], right: Mapping[str, Any]) -> None:
    left_state, right_state = display_state(left), display_state(right)
    if left_state != right_state or left_state not in {
        DisplayState.ASLEEP,
        DisplayState.AWAKE,
    }:
        raise IncomparableError(
            f"the runs were measured with the display {left_state} and"
            f" {right_state}; only runs with one display state compare"
        )
    if left.get("identity") != right.get("identity"):
        raise IncomparableError("the runs present different identities")


@dataclass(frozen=True)
class Comparison:
    score: float | None
    terms: list[Term]
    tells: tuple[int | None, int | None]


def compare(
    before: Mapping[str, Any], after: Mapping[str, Any], role: str = CANDIDATE
) -> Comparison:
    comparable(checked_results(before), checked_results(after))
    earlier = samples(before).get(role, {})
    later = samples(after).get(role, {})
    refresh_rate = refresh_rate_of(after)
    objective = terms_for(earlier, later, OBJECTIVE, refresh_rate)
    terms = terms_for(earlier, later, sorted(set(earlier) | set(later)), refresh_rate)
    return Comparison(
        geometric_score(objective),
        terms,
        (
            before.get("tells", {}).get(role, {}).get("count"),
            after.get("tells", {}).get(role, {}).get("count"),
        ),
    )


def term_rows(terms: Sequence[Term]) -> list[str]:
    rows = []
    for term in terms:
        unit = UNITS.get(term.metric, "")
        current = term.current.text() if term.current else "—"
        baseline = term.baseline.text() if term.baseline else "—"
        ratio = f"{term.ratio:.3f}" if term.ratio is not None else "—"
        rows.append(
            f"{term.metric:27} {current:>28} vs {baseline:>28} {unit:12}"
            f" ratio {ratio:>6}  {term.verdict}"
        )
    return rows
