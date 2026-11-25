from __future__ import annotations

import asyncio
import unittest
from collections.abc import Callable, Mapping
from types import SimpleNamespace
from typing import cast

from betake.broker import Broker, BrowserState
from betake.supervision import SupervisionPolicy
from tests.core_vectors import assert_recorded

MODULE = "tests.test_core_supervision_vectors"
MICROS = 1_000_000
FAILURES = (*range(13), 63, 64, 65, 1_000, 10_000)
WAITS_US = (0, 1, 999_999, 1_000_000, 2_100_000, 59_500_000)
LAUNCH_FAILURES = range(6)
STREAKS = range(5)
RAN_FOR_US = (None, 0, 59_999_999, 60_000_000, 3_600_000_000)
POLICIES: tuple[Mapping[str, float | int], ...] = (
    {},
    {
        "initial_delay": 0.5,
        "backoff_base": 0.25,
        "backoff_factor": 3.0,
        "backoff_cap": 10.0,
    },
    {"backoff_factor": 1.0, "backoff_base": 2.0},
    {"backoff_base": 0.0},
    {"restart_hint": 0.0, "launch_failure_limit": 1},
    {"restart_hint": 2.5, "launch_failure_limit": 5, "stable_after": 0.5},
)
REFUSED: tuple[tuple[str, str], ...] = (
    ("probe_attempts", "0"),
    ("launch_failure_limit", "0"),
    ("backoff_factor", "0.5"),
    ("backoff_cap", "-1.0"),
    ("probe_timeout", "inf"),
    ("watchdog_interval", "nan"),
)
INTEGER_FIELDS = frozenset({"probe_attempts", "launch_failure_limit"})


def micros(seconds: float) -> int:
    whole = round(seconds * MICROS)
    if whole != seconds * MICROS:
        raise AssertionError(f"{seconds} is not a whole number of microseconds")
    return whole


def crashed_streak(
    policy: SupervisionPolicy, streak: int, ran_for_us: int | None
) -> int:
    fake = SimpleNamespace(
        _closing=False,
        _journal_failed=False,
        _browser_state=BrowserState.RUNNING,
        _browser_generation=4,
        _browser_lifecycle_lock=asyncio.Lock(),
        _clock=SimpleNamespace(time=lambda: (ran_for_us or 0) / MICROS),
        _running_since=None if ran_for_us is None else 0.0,
        _supervision=policy,
        _failure_streak=streak,
        _end_handoffs=lambda: None,
        _record_browser_transition=lambda *args, **kwargs: None,
        _schedule_restart=lambda: None,
        _driver_possibly_open=False,
    )
    if not Broker._mark_browser_unhealthy(
        cast("Broker", fake), None, "browser_crashed", 4
    ):
        raise AssertionError("the fake browser was not marked unhealthy")
    return cast("int", fake._failure_streak)


def restart_failed_streak(streak: int) -> int:
    fake = SimpleNamespace(_failure_streak=streak, _schedule_restart=lambda: None)
    Broker._note_restart_failed(cast("Broker", fake))
    return cast("int", fake._failure_streak)


def policy_vectors(overrides: Mapping[str, float | int]) -> dict[str, object]:
    policy = cast("Callable[..., SupervisionPolicy]", SupervisionPolicy)(**overrides)
    return {
        "overrides": dict(overrides),
        "probe_timeout_us": micros(policy.probe_timeout),
        "probe_attempts": policy.probe_attempts,
        "probe_retry_pause_us": micros(policy.probe_retry_pause),
        "watchdog_interval_us": micros(policy.watchdog_interval),
        "drain_timeout_us": micros(policy.drain_timeout),
        "stable_after_us": micros(policy.stable_after),
        "restart_delay_us": [
            {"failures": failures, "delay_us": micros(policy.restart_delay(failures))}
            for failures in FAILURES
        ],
        "retry_hint_seconds": [
            {"wait_us": wait, "seconds": policy.retry_hint_seconds(wait / MICROS)}
            for wait in WAITS_US
        ],
        "needs_user": [
            {"launch_failures": failures, "needs_user": policy.needs_user(failures)}
            for failures in LAUNCH_FAILURES
        ],
        "after_crash": [
            {
                "streak": streak,
                "ran_for_us": ran_for,
                "next_streak": crashed_streak(policy, streak, ran_for),
            }
            for streak in STREAKS
            for ran_for in RAN_FOR_US
        ],
        "after_failed_restart": [
            {"streak": streak, "next_streak": restart_failed_streak(streak)}
            for streak in STREAKS
        ],
    }


def refused(field: str, text: str) -> dict[str, str]:
    value = int(text) if field in INTEGER_FIELDS else float(text)
    try:
        cast("Callable[..., SupervisionPolicy]", SupervisionPolicy)(**{field: value})
    except ValueError:
        return {"field": field, "value": text}
    raise AssertionError(f"{field}={text} was accepted")


def vectors() -> dict[str, object]:
    return {
        "policies": [policy_vectors(overrides) for overrides in POLICIES],
        "refused": [refused(field, text) for field, text in REFUSED],
    }


class CoreSupervisionVectorTests(unittest.TestCase):
    def test_the_recorded_policies_are_what_python_decides(self) -> None:
        assert_recorded(self, "supervision.json", MODULE, vectors())


if __name__ == "__main__":
    unittest.main()
