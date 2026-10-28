from __future__ import annotations

import math
from dataclasses import dataclass


@dataclass(frozen=True)
class SupervisionPolicy:
    probe_timeout: float = 5.0
    probe_attempts: int = 2
    probe_retry_pause: float = 0.5
    watchdog_interval: float = 15.0
    drain_timeout: float = 10.0
    initial_delay: float = 0.0
    backoff_base: float = 1.0
    backoff_factor: float = 2.0
    backoff_cap: float = 60.0
    stable_after: float = 60.0
    restart_hint: float = 5.0
    launch_failure_limit: int = 3

    def __post_init__(self) -> None:
        if self.probe_attempts < 1:
            raise ValueError("probe_attempts must be at least 1")
        if self.launch_failure_limit < 1:
            raise ValueError("launch_failure_limit must be at least 1")
        if self.backoff_factor < 1.0:
            raise ValueError("backoff_factor must be at least 1")
        for name in (
            "probe_timeout",
            "probe_retry_pause",
            "watchdog_interval",
            "drain_timeout",
            "initial_delay",
            "backoff_base",
            "backoff_cap",
            "stable_after",
            "restart_hint",
        ):
            value = getattr(self, name)
            if not math.isfinite(value) or value < 0:
                raise ValueError(f"{name} must be a non-negative finite number")

    def restart_delay(self, consecutive_failures: int) -> float:
        if consecutive_failures <= 1:
            return self.initial_delay
        exponent = consecutive_failures - 2
        try:
            delay = self.backoff_base * self.backoff_factor**exponent
        except OverflowError:
            return self.backoff_cap
        return min(self.backoff_cap, delay)

    def retry_hint_seconds(self, wait: float) -> int:
        return max(1, math.ceil(wait + self.restart_hint))

    def needs_operator(self, consecutive_launch_failures: int) -> bool:
        return consecutive_launch_failures >= self.launch_failure_limit
