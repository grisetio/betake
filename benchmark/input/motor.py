from __future__ import annotations

import math
import random
from dataclasses import dataclass, replace
from typing import Final

from benchmark.input.layout import Digraph, digraph, needs_shift, row_distance

FITTS_INTERCEPT_MS: Final = 80.0
FITTS_SLOPE_MS_PER_BIT: Final = 120.0
SESSION_FITTS_SPREAD: Final = 0.15
MOVEMENT_NOISE_SIGMA: Final = 0.12
BEND_SIGMA: Final = 0.06
TREMOR_PX: Final = 0.35
TREMOR_MEMORY: Final = 0.7
CORRECTION_PROBABILITY: Final = 0.3
CORRECTION_MIN_DISTANCE: Final = 100.0
CORRECTION_FRACTION: Final = (0.03, 0.08)
CORRECTION_MS: Final = (60.0, 150.0)
PRIMARY_SHARE: Final = 0.85
AIM_SIGMA_OF_SIDE: Final = 1 / 6
HOLD_SIGMA: Final = 0.3
SETTLE_SIGMA: Final = 0.5
KEY_HOLD_SIGMA: Final = 0.25
KEY_INTERVAL_SIGMA: Final = 0.35
CLOCK_JITTER: Final = 0.05
DIGRAPH_SCALE: Final = {
    Digraph.ALTERNATE: 0.85,
    Digraph.SAME_HAND: 1.1,
    Digraph.SAME_FINGER: 1.45,
    Digraph.SPACE: 1.15,
    Digraph.OTHER: 1.2,
}
ROW_STEP_SCALE: Final = 0.08
WORD_PAUSE_PROBABILITY: Final = 0.08
WORD_PAUSE_MS: Final = (300.0, 900.0)
SHIFT_LEAD_SHARE: Final = (0.25, 0.5)


@dataclass(frozen=True, slots=True)
class MotorSpeed:
    name: str
    movement_scale: float
    clock_ms: float
    settle_ms: float
    hold_ms: float
    key_interval_ms: float
    key_hold_ms: float


MJ_HUMAN: Final = MotorSpeed("mj-human", 1.0, 8.0, 80.0, 95.0, 155.0, 85.0)
MJ_FAST: Final = MotorSpeed("mj-fast", 0.5, 8.0, 40.0, 30.0, 75.0, 40.0)
MJ_FLOOR: Final = MotorSpeed("mj-floor", 0.25, 6.0, 20.0, 14.0, 45.0, 20.0)
MJ_ULTRA: Final = MotorSpeed("mj-ultra", 0.1, 2.0, 10.0, 10.0, 37.0, 14.0)
NAMED_SPEEDS: Final = (MJ_HUMAN, MJ_FAST, MJ_FLOOR, MJ_ULTRA)


def sweep_speed(fraction: float, *, clock_ms: float = MJ_HUMAN.clock_ms) -> MotorSpeed:
    if not 0.0 <= fraction <= 1.0:
        raise ValueError("a sweep fraction lies in [0, 1]")

    def between(slow: float, fast: float) -> float:
        return math.exp((1 - fraction) * math.log(slow) + fraction * math.log(fast))

    speed = MotorSpeed(
        f"mj-sweep-{fraction:.2f}",
        between(MJ_HUMAN.movement_scale, MJ_ULTRA.movement_scale),
        clock_ms,
        between(MJ_HUMAN.settle_ms, MJ_ULTRA.settle_ms),
        between(MJ_HUMAN.hold_ms, MJ_ULTRA.hold_ms),
        between(MJ_HUMAN.key_interval_ms, MJ_ULTRA.key_interval_ms),
        between(MJ_HUMAN.key_hold_ms, MJ_ULTRA.key_hold_ms),
    )
    return speed if clock_ms == MJ_HUMAN.clock_ms else with_clock(speed, clock_ms)


def with_clock(speed: MotorSpeed, clock_ms: float) -> MotorSpeed:
    return replace(speed, name=f"{speed.name}@{clock_ms:g}ms", clock_ms=clock_ms)


@dataclass(frozen=True, slots=True)
class Box:
    x: float
    y: float
    width: float
    height: float

    @property
    def centre(self) -> tuple[float, float]:
        return self.x + self.width / 2, self.y + self.height / 2


@dataclass(frozen=True, slots=True)
class Sample:
    at_ms: float
    x: float
    y: float


@dataclass(frozen=True, slots=True)
class PointerPlan:
    samples: tuple[Sample, ...]
    settle_ms: float
    hold_ms: float

    @property
    def movement_ms(self) -> float:
        return self.samples[-1].at_ms if self.samples else 0.0

    @property
    def total_ms(self) -> float:
        return self.movement_ms + self.settle_ms + self.hold_ms


@dataclass(frozen=True, slots=True)
class FittsSession:
    intercept_ms: float
    slope_ms_per_bit: float


def new_session(rng: random.Random) -> FittsSession:
    return FittsSession(
        FITTS_INTERCEPT_MS * math.exp(rng.gauss(0, SESSION_FITTS_SPREAD)),
        FITTS_SLOPE_MS_PER_BIT * math.exp(rng.gauss(0, SESSION_FITTS_SPREAD)),
    )


def lognormal(rng: random.Random, median: float, sigma: float) -> float:
    return median * math.exp(rng.gauss(0, sigma))


def aim(box: Box, rng: random.Random) -> tuple[float, float]:
    cx, cy = box.centre

    def axis(centre: float, side: float) -> float:
        half = side / 2
        offset = rng.gauss(0, side * AIM_SIGMA_OF_SIDE)
        return centre + max(-half * 0.95, min(half * 0.95, offset))

    return axis(cx, box.width), axis(cy, box.height)


def fitts_ms(session: FittsSession, distance: float, width: float) -> float:
    bits = math.log2(distance / max(width, 1.0) + 1)
    return session.intercept_ms + session.slope_ms_per_bit * bits


def minimum_jerk(fraction: float) -> float:
    return fraction**3 * (10 - 15 * fraction + 6 * fraction**2)


def _submovement(
    start: tuple[float, float],
    end: tuple[float, float],
    duration_ms: float,
    offset_ms: float,
    clock_ms: float,
    rng: random.Random,
    tremor: list[float],
) -> list[Sample]:
    dx, dy = end[0] - start[0], end[1] - start[1]
    distance = math.hypot(dx, dy)
    normal = (0.0, 0.0) if distance == 0 else (-dy / distance, dx / distance)
    bend = rng.gauss(0, BEND_SIGMA) * distance
    samples: list[Sample] = []
    elapsed = 0.0
    while elapsed < duration_ms:
        elapsed = min(
            duration_ms,
            elapsed + clock_ms * (1 + rng.uniform(-CLOCK_JITTER, CLOCK_JITTER)),
        )
        progress = minimum_jerk(elapsed / duration_ms)
        lateral = bend * 4 * progress * (1 - progress)
        settle = 1 - progress if elapsed < duration_ms else 0.0
        tremor[0] = TREMOR_MEMORY * tremor[0] + rng.gauss(0, TREMOR_PX)
        tremor[1] = TREMOR_MEMORY * tremor[1] + rng.gauss(0, TREMOR_PX)
        samples.append(
            Sample(
                offset_ms + elapsed,
                start[0] + dx * progress + normal[0] * lateral + tremor[0] * settle,
                start[1] + dy * progress + normal[1] * lateral + tremor[1] * settle,
            )
        )
    return samples


def pointer_plan(
    start: tuple[float, float],
    box: Box,
    speed: MotorSpeed,
    session: FittsSession,
    rng: random.Random,
) -> PointerPlan:
    end = aim(box, rng)
    distance = math.hypot(end[0] - start[0], end[1] - start[1])
    duration = (
        fitts_ms(session, distance, min(box.width, box.height))
        * math.exp(rng.gauss(0, MOVEMENT_NOISE_SIGMA))
        * speed.movement_scale
    )
    duration = max(duration, 2 * speed.clock_ms)
    tremor = [0.0, 0.0]
    corrected = (
        distance >= CORRECTION_MIN_DISTANCE and rng.random() < CORRECTION_PROBABILITY
    )
    if corrected:
        miss = rng.uniform(*CORRECTION_FRACTION) * (1 if rng.random() < 0.5 else -1)
        primary = (
            end[0] + (end[0] - start[0]) * miss + rng.gauss(0, 0.01 * distance),
            end[1] + (end[1] - start[1]) * miss + rng.gauss(0, 0.01 * distance),
        )
        first = _submovement(
            start, primary, duration * PRIMARY_SHARE, 0.0, speed.clock_ms, rng, tremor
        )
        correction = rng.uniform(*CORRECTION_MS) * math.sqrt(speed.movement_scale)
        samples = first + _submovement(
            primary,
            end,
            max(correction, 2 * speed.clock_ms),
            first[-1].at_ms,
            speed.clock_ms,
            rng,
            tremor,
        )
    else:
        samples = _submovement(start, end, duration, 0.0, speed.clock_ms, rng, tremor)
    return PointerPlan(
        tuple(samples),
        lognormal(rng, speed.settle_ms, SETTLE_SIGMA),
        lognormal(rng, speed.hold_ms, HOLD_SIGMA),
    )


@dataclass(frozen=True, slots=True)
class KeyEvent:
    at_ms: float
    down: bool
    key: str
    position: int


def key_plan(text: str, speed: MotorSpeed, rng: random.Random) -> tuple[KeyEvent, ...]:
    events: list[KeyEvent] = []
    clock = 0.0
    previous: str | None = None
    released: dict[str, float] = {}
    for position, character in enumerate(text):
        if previous is not None:
            pair = digraph(previous, character)
            scale = DIGRAPH_SCALE[pair] * (
                1 + ROW_STEP_SCALE * row_distance(previous, character)
            )
            clock += lognormal(rng, speed.key_interval_ms * scale, KEY_INTERVAL_SIGMA)
            if previous == " " and rng.random() < WORD_PAUSE_PROBABILITY:
                clock += rng.uniform(*WORD_PAUSE_MS)
        key = "Space" if character == " " else character
        shifted = needs_shift(character)
        lead = (
            speed.key_interval_ms * rng.uniform(*SHIFT_LEAD_SHARE) if shifted else 0.0
        )
        clock = max(
            clock,
            released.get(key, -math.inf) + 1,
            released.get("Shift", -math.inf) + lead + 1,
        )
        hold = lognormal(rng, speed.key_hold_ms, KEY_HOLD_SIGMA)
        if shifted:
            events.append(KeyEvent(clock - lead, True, "Shift", position))
            events.append(KeyEvent(clock + hold + lead / 2, False, "Shift", position))
            released["Shift"] = clock + hold + lead / 2
        events.append(KeyEvent(clock, True, key, position))
        events.append(KeyEvent(clock + hold, False, key, position))
        released[key] = clock + hold
        previous = character
    origin = min(event.at_ms for event in events) if events else 0.0
    aligned = (replace(event, at_ms=event.at_ms - origin) for event in events)
    return tuple(sorted(aligned, key=lambda event: (event.at_ms, event.down)))
