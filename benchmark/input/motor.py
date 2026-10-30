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


@dataclass(frozen=True, slots=True)
class HumanFit:
    name: str
    scale: float
    ms_per_bit: float = 140.0
    persona_sigma: float = 0.25
    movement_sigma: float = 0.3
    profile_sigma: float = 0.2
    profile_spread: float = 0.5
    correction_dwell_ms: tuple[float, float] = (0.0, 90.0)
    dwell_probability: float = 0.0
    primary_gain: tuple[float, float] = (0.9, 0.12)
    primary_lateral: float = 0.03
    correction_ms: tuple[float, float] = (80.0, 220.0)
    correction_probability: float = 0.75
    bend_sigma: float = 0.25
    tremor_px: float = 0.1
    clock_ms: float = 8.0
    settle_ms: float = 60.0
    settle_sigma: float = 1.0
    settle_cap_ms: float = 600.0
    hold_ms: float = 80.0
    key_hold_ms: float = 96.0
    key_interval_ms: float = 160.0
    key_interval_sigma: float = 0.5
    word_pause_probability: float = 0.12
    word_pause_ms: tuple[float, float] = WORD_PAUSE_MS
    shift_lead_ms: float = 150.0
    key_hold_sigma: float = 0.24
    key_hold_memory: float = 0.1
    persona_timing_sigma: tuple[float, float, float] = (0.15, 0.2, 0.2)
    profile_sigma_cap: float = 0.9


@dataclass(frozen=True, slots=True)
class Persona:
    ms_per_bit: float
    hold_ms: float
    key_hold_ms: float
    key_interval_ms: float


def human_fit(scale: float) -> HumanFit:
    return HumanFit(f"hf-{scale:.2f}", scale)


def new_persona(fit: HumanFit, rng: random.Random) -> Persona:
    def vary(value: float, sigma: float = fit.persona_sigma) -> float:
        return value * math.exp(rng.gauss(0, sigma))

    hold_sigma, key_hold_sigma, key_interval_sigma = fit.persona_timing_sigma
    return Persona(
        vary(fit.ms_per_bit) * fit.scale,
        vary(fit.hold_ms, hold_sigma),
        vary(fit.key_hold_ms, key_hold_sigma),
        vary(fit.key_interval_ms, key_interval_sigma) * fit.scale,
    )


def lognormal_progress(fraction: float, sigma: float) -> float:
    if fraction <= 0:
        return 0.0
    centre = -2.33 * sigma
    full = 0.5 * (1 + math.erf((0 - centre) / (sigma * math.sqrt(2))))
    value = 0.5 * (1 + math.erf((math.log(fraction) - centre) / (sigma * math.sqrt(2))))
    return min(1.0, value / full)


def _stroke(
    start: tuple[float, float],
    end: tuple[float, float],
    duration_ms: float,
    offset_ms: float,
    fit: HumanFit,
    rng: random.Random,
    tremor: list[float],
) -> list[Sample]:
    dx, dy = end[0] - start[0], end[1] - start[1]
    distance = math.hypot(dx, dy)
    normal = (0.0, 0.0) if distance == 0 else (-dy / distance, dx / distance)
    bend = rng.gauss(0, fit.bend_sigma) * distance
    sigma = min(
        max(fit.profile_sigma * math.exp(rng.gauss(0, fit.profile_spread)), 0.12),
        fit.profile_sigma_cap,
    )
    samples: list[Sample] = []
    elapsed = 0.0
    while elapsed < duration_ms:
        elapsed = min(
            duration_ms,
            elapsed + fit.clock_ms * (1 + rng.uniform(-CLOCK_JITTER, CLOCK_JITTER)),
        )
        progress = lognormal_progress(elapsed / duration_ms, sigma)
        lateral = bend * 4 * progress * (1 - progress)
        fade = 1 - progress if elapsed < duration_ms else 0.0
        tremor[0] = TREMOR_MEMORY * tremor[0] + rng.gauss(0, fit.tremor_px)
        tremor[1] = TREMOR_MEMORY * tremor[1] + rng.gauss(0, fit.tremor_px)
        samples.append(
            Sample(
                offset_ms + elapsed,
                start[0] + dx * progress + normal[0] * lateral + tremor[0] * fade,
                start[1] + dy * progress + normal[1] * lateral + tremor[1] * fade,
            )
        )
    return samples


def _pixels(samples: list[Sample]) -> tuple[Sample, ...]:
    kept: list[Sample] = []
    for sample in samples:
        point = Sample(sample.at_ms, float(round(sample.x)), float(round(sample.y)))
        if not kept or (point.x, point.y) != (kept[-1].x, kept[-1].y):
            kept.append(point)
    if samples and kept[-1].at_ms != samples[-1].at_ms:
        kept[-1] = Sample(samples[-1].at_ms, kept[-1].x, kept[-1].y)
    return tuple(kept)


def fitted_pointer_plan(
    start: tuple[float, float],
    box: Box,
    fit: HumanFit,
    persona: Persona,
    rng: random.Random,
) -> PointerPlan:
    end = aim(box, rng)
    distance = math.hypot(end[0] - start[0], end[1] - start[1])
    bits = math.log2(distance / 32 + 1)
    duration = max(
        persona.ms_per_bit * bits * math.exp(rng.gauss(0, fit.movement_sigma)),
        4 * fit.clock_ms,
    )
    gain = rng.gauss(*fit.primary_gain)
    normal = (
        (0.0, 0.0)
        if distance == 0
        else (-(end[1] - start[1]) / distance, (end[0] - start[0]) / distance)
    )
    lateral = rng.gauss(0, fit.primary_lateral) * distance
    primary = (
        start[0] + (end[0] - start[0]) * gain + normal[0] * lateral,
        start[1] + (end[1] - start[1]) * gain + normal[1] * lateral,
    )
    tremor = [0.0, 0.0]
    miss = math.hypot(primary[0] - end[0], primary[1] - end[1])
    corrected = (
        miss > min(box.width, box.height) / 3
        or rng.random() < fit.correction_probability
    )
    if corrected:
        samples = _stroke(start, primary, duration, 0.0, fit, rng, tremor)
        correction = rng.uniform(*fit.correction_ms) * fit.scale
        dwell = (
            rng.uniform(*fit.correction_dwell_ms) * fit.scale
            if fit.dwell_probability > 0 and rng.random() < fit.dwell_probability
            else 0.0
        )
        samples += _stroke(
            primary,
            end,
            max(correction, 3 * fit.clock_ms),
            samples[-1].at_ms + dwell,
            fit,
            rng,
            tremor,
        )
    else:
        samples = _stroke(start, end, duration, 0.0, fit, rng, tremor)
    settle = (
        min(lognormal(rng, fit.settle_ms, fit.settle_sigma), fit.settle_cap_ms)
        * fit.scale
    )
    return PointerPlan(
        _pixels(samples), settle, lognormal(rng, persona.hold_ms, HOLD_SIGMA)
    )


FITTED_DIGRAPH_SCALE: Final = {
    Digraph.ALTERNATE: 0.85,
    Digraph.SAME_HAND: 1.0,
    Digraph.SAME_FINGER: 1.0,
    Digraph.SPACE: 1.1,
    Digraph.OTHER: 1.1,
}


def fitted_key_plan(
    text: str, fit: HumanFit, persona: Persona, rng: random.Random
) -> tuple[KeyEvent, ...]:
    events: list[KeyEvent] = []
    clock = 0.0
    previous: str | None = None
    released: dict[str, float] = {}
    drift = 0.0
    for position, character in enumerate(text):
        if previous is not None:
            scale = FITTED_DIGRAPH_SCALE[digraph(previous, character)]
            clock += lognormal(
                rng, persona.key_interval_ms * scale, fit.key_interval_sigma
            )
            if previous == " " and rng.random() < fit.word_pause_probability:
                clock += rng.uniform(*fit.word_pause_ms) * fit.scale
        key = "Space" if character == " " else character
        shifted = needs_shift(character)
        lead = lognormal(rng, fit.shift_lead_ms * fit.scale, 0.4) if shifted else 0.0
        clock = max(
            clock,
            released.get(key, -math.inf) + 1,
            released.get("Shift", -math.inf) + lead + 1,
        )
        drift = fit.key_hold_memory * drift + rng.gauss(0, fit.key_hold_sigma)
        hold = persona.key_hold_ms * math.exp(drift)
        if shifted:
            events.append(KeyEvent(clock - lead, True, "Shift", position))
            release = clock + hold + rng.uniform(10, 60)
            events.append(KeyEvent(release, False, "Shift", position))
            released["Shift"] = release
        events.append(KeyEvent(clock, True, key, position))
        events.append(KeyEvent(clock + hold, False, key, position))
        released[key] = clock + hold
        previous = character
    origin = min(event.at_ms for event in events) if events else 0.0
    aligned = (replace(event, at_ms=event.at_ms - origin) for event in events)
    return tuple(sorted(aligned, key=lambda event: (event.at_ms, event.down)))
