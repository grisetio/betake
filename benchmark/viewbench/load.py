from __future__ import annotations

import os
import time
from collections.abc import Callable
from dataclasses import dataclass, field
from typing import Any, Final

QUIET_THRESHOLD: Final = 6.0
QUIET_SETTLE_SECONDS: Final = 60.0
QUIET_LIMIT_SECONDS: Final = 900.0
SCENARIO_THRESHOLD: Final = 9.0
SCENARIO_SETTLE_SECONDS: Final = 5.0
SCENARIO_LIMIT_SECONDS: Final = 120.0
POLL_SECONDS: Final = 5.0


def load_average() -> list[float]:
    return [round(value, 2) for value in os.getloadavg()]


@dataclass(frozen=True)
class Gate:
    threshold: float = QUIET_THRESHOLD
    settle_seconds: float = QUIET_SETTLE_SECONDS
    limit_seconds: float = QUIET_LIMIT_SECONDS
    poll_seconds: float = POLL_SECONDS


@dataclass
class GateResult:
    quiet: bool
    waited_seconds: float
    threshold: float
    samples: list[tuple[float, float]] = field(default_factory=list)

    def as_json(self) -> dict[str, Any]:
        return {
            "quiet": self.quiet,
            "waited_seconds": round(self.waited_seconds, 1),
            "threshold": self.threshold,
            "first_1min": self.samples[0][1] if self.samples else None,
            "last_1min": self.samples[-1][1] if self.samples else None,
            "samples": len(self.samples),
        }


def wait_until_quiet(
    gate: Gate,
    sample: Callable[[], float] = lambda: os.getloadavg()[0],
    sleep: Callable[[float], None] = time.sleep,
    clock: Callable[[], float] = time.monotonic,
) -> GateResult:
    began = clock()
    quiet_since: float | None = None
    samples: list[tuple[float, float]] = []
    while True:
        now = clock()
        value = sample()
        samples.append((round(now - began, 1), round(value, 2)))
        if value < gate.threshold:
            if quiet_since is None:
                quiet_since = now
            if now - quiet_since >= gate.settle_seconds:
                return GateResult(True, now - began, gate.threshold, samples)
        else:
            quiet_since = None
        if now - began >= gate.limit_seconds:
            return GateResult(False, now - began, gate.threshold, samples)
        sleep(gate.poll_seconds)


@dataclass(frozen=True)
class LoadPolicy:
    run_gate: Gate | None = Gate()
    scenario_gate: Gate | None = Gate(
        SCENARIO_THRESHOLD, SCENARIO_SETTLE_SECONDS, SCENARIO_LIMIT_SECONDS, 1.0
    )


def state_of(
    run_gate: dict[str, Any] | None, scenario_gates: list[dict[str, Any]]
) -> tuple[str, list[str]]:
    reasons: list[str] = []
    if run_gate is None:
        reasons.append("the run gate was disabled")
    elif not run_gate["quiet"]:
        reasons.append(
            f"the 1-minute load stayed at or above {run_gate['threshold']} for {run_gate['waited_seconds']} s before the run"
        )
    for gate in scenario_gates:
        if gate.get("gate") is not None and not gate["gate"]["quiet"]:
            reasons.append(
                f"{gate['name']} started with the 1-minute load at {gate['gate']['last_1min']} (limit {gate['gate']['threshold']})"
            )
    return ("loaded" if reasons else "quiet"), reasons


def worst_one_minute(samples: list[list[float] | None]) -> float | None:
    values = [sample[0] for sample in samples if sample]
    return max(values) if values else None


DEFAULT_POLICY: Final = LoadPolicy()
