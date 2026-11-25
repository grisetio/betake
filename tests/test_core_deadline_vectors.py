from __future__ import annotations

import math
import random
import unittest

from betake.deadlines import Deadline, DeadlineExpired
from tests.core_vectors import assert_recorded

MODULE = "tests.test_core_deadline_vectors"
MICROS = 1_000_000
SEED = 20261120
SEEDED_SCENARIOS = 100

type Step = tuple[str, int]

SCENARIOS: tuple[tuple[str, int, int, tuple[Step, ...]], ...] = (
    (
        "paused-wait-does-not-consume-the-budget",
        0,
        10,
        (
            ("observe", 5_000),
            ("pause", 5_000),
            ("observe", 10_000_000),
            ("resume", 10_000_000),
            ("observe", 10_004_999),
            ("observe", 10_005_000),
            ("observe", 10_005_001),
        ),
    ),
    (
        "expiry-is-strictly-after-the-deadline",
        0,
        10,
        (("observe", 0), ("observe", 9_999), ("observe", 10_000), ("observe", 10_001)),
    ),
    (
        "awkward-decimal-times",
        100_000,
        200,
        (
            ("observe", 299_999),
            ("observe", 300_000),
            ("observe", 300_001),
            ("pause", 200_000),
            ("observe", 700_000),
            ("resume", 700_000),
            ("observe", 800_000),
            ("observe", 800_001),
        ),
    ),
    (
        "two-pauses",
        1_234_567,
        1_000,
        (
            ("pause", 1_500_000),
            ("resume", 2_600_000),
            ("observe", 2_600_000),
            ("pause", 2_700_000),
            ("observe", 9_000_000),
            ("resume", 9_100_000),
            ("observe", 4_334_567),
            ("observe", 4_334_568),
        ),
    ),
    (
        "a-day-into-the-clock",
        86_400_000_000_123,
        7,
        (
            ("observe", 86_400_007_000_122),
            ("observe", 86_400_007_000_123),
            ("observe", 86_400_007_000_124),
        ),
    ),
    (
        "overdue-leaves-one-millisecond",
        0,
        120_000,
        (("observe", 119_999_001), ("observe", 500_000_000)),
    ),
)


class _Clock:
    def __init__(self, micros: int) -> None:
        self.micros = micros

    def time(self) -> float:
        return self.micros / MICROS

    async def sleep_until(self, deadline: float) -> None:
        raise AssertionError("vectors do not sleep")


def wake_at(deadline: Deadline) -> int | None:
    if deadline.paused:
        return None
    expires_at = deadline._expires_at
    candidate = max(0, math.ceil(expires_at * MICROS))
    while candidate > 0 and (candidate - 1) / MICROS >= expires_at:
        candidate -= 1
    while candidate / MICROS < expires_at:
        candidate += 1
    return candidate


def observed(deadline: Deadline) -> dict[str, object]:
    try:
        deadline.check()
    except DeadlineExpired:
        expired = True
    else:
        expired = False
    return {
        "expired": expired,
        "remaining_ms": deadline.remaining_ms(),
        "wake_at_us": wake_at(deadline),
    }


def played(
    start: int, timeout_ms: int, steps: tuple[Step, ...]
) -> list[dict[str, object]]:
    clock = _Clock(start)
    deadline = Deadline(clock, timeout_ms)
    played_steps: list[dict[str, object]] = []
    for operation, at in steps:
        clock.micros = at
        step: dict[str, object] = {"op": operation, "at_us": at}
        if operation == "pause":
            deadline.pause()
        elif operation == "resume":
            deadline.resume()
        else:
            step.update(observed(deadline))
        played_steps.append(step)
    return played_steps


def seeded() -> list[tuple[str, int, int, tuple[Step, ...]]]:
    rng = random.Random(SEED)
    scenarios = []
    for number in range(SEEDED_SCENARIOS):
        now = rng.randrange(0, 10**12)
        timeout_ms = rng.choice((1, 7, 10, 250, 1_000, 30_000, rng.randrange(1, 10**6)))
        steps: list[Step] = []
        for _ in range(rng.randrange(1, 4)):
            pause_at = now + rng.randrange(0, timeout_ms * 1_000 + 1)
            now = pause_at + rng.randrange(0, 10**7)
            steps.extend((("pause", pause_at), ("observe", now), ("resume", now)))
        start = steps[0][1] - rng.randrange(0, 10**6)
        for _ in range(3):
            now += rng.randrange(0, timeout_ms * 1_000 + 2)
            steps.append(("observe", now))
        scenarios.append((f"seeded-{number}", max(0, start), timeout_ms, tuple(steps)))
    return scenarios


def vectors() -> dict[str, object]:
    return {
        "scenarios": [
            {
                "name": name,
                "start_us": start,
                "timeout_ms": timeout_ms,
                "steps": played(start, timeout_ms, steps),
            }
            for name, start, timeout_ms, steps in (*SCENARIOS, *seeded())
        ]
    }


class CoreDeadlineVectorTests(unittest.TestCase):
    def test_the_recorded_deadlines_are_what_python_computes(self) -> None:
        assert_recorded(self, "deadlines.json", MODULE, vectors())


if __name__ == "__main__":
    unittest.main()
