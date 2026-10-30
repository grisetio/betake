from __future__ import annotations

import itertools
import math
import random
import statistics
from collections.abc import Sequence
from dataclasses import dataclass
from typing import Final

from benchmark.input.layout import Digraph, digraph
from benchmark.input.traces import SHIFT, Hop, Keystroke, KeyWindow

FRAME_MS: Final = 1000 / 60
KEY_GRID_MS: Final = 16.0
SEQUENCE_STEPS: Final = 48
KEY_SEQUENCE_STEPS: Final = 32
PAUSE_MS: Final = 50.0
SUBMOVEMENT_SHARE: Final = 0.2


@dataclass(frozen=True, slots=True)
class Track:
    times: tuple[float, ...]
    xs: tuple[float, ...]
    ys: tuple[float, ...]


def resample(hop: Hop, frame_ms: float = FRAME_MS) -> Track:
    origin, end = hop.times[0], hop.times[-1]
    stamps = [
        origin + step * frame_ms for step in range(int((end - origin) // frame_ms) + 1)
    ]
    if end - stamps[-1] > 1e-6:
        stamps.append(end)
    xs: list[float] = []
    ys: list[float] = []
    cursor = 0
    last = len(hop.times) - 1
    for at in stamps:
        while cursor < last and hop.times[cursor + 1] <= at:
            cursor += 1
        if cursor == last:
            xs.append(hop.xs[last])
            ys.append(hop.ys[last])
            continue
        before, after = hop.times[cursor], hop.times[cursor + 1]
        share = (at - before) / (after - before) if after > before else 1.0
        xs.append(hop.xs[cursor] + share * (hop.xs[cursor + 1] - hop.xs[cursor]))
        ys.append(hop.ys[cursor] + share * (hop.ys[cursor + 1] - hop.ys[cursor]))
    return Track(tuple(stamps), tuple(xs), tuple(ys))


def _quantiles(values: Sequence[float]) -> tuple[float, float, float]:
    ordered = sorted(values)
    if not ordered:
        return 0.0, 0.0, 0.0

    def at(share: float) -> float:
        return ordered[min(len(ordered) - 1, int(share * len(ordered)))]

    return at(0.1), at(0.5), at(0.9)


def _cv(values: Sequence[float]) -> float:
    if len(values) < 2:
        return 0.0
    mean = statistics.fmean(values)
    return statistics.pstdev(values) / mean if mean else 0.0


def _frame(track: Track) -> tuple[list[float], list[float], float]:
    x0, y0 = track.xs[0], track.ys[0]
    dx, dy = track.xs[-1] - x0, track.ys[-1] - y0
    distance = math.hypot(dx, dy) or 1.0
    ux, uy = dx / distance, dy / distance
    along = [
        ((x - x0) * ux + (y - y0) * uy) / distance for x, y in zip(track.xs, track.ys)
    ]
    across = [
        (-(x - x0) * uy + (y - y0) * ux) / distance for x, y in zip(track.xs, track.ys)
    ]
    return along, across, distance


def _speeds(track: Track) -> tuple[list[float], list[float]]:
    speeds: list[float] = []
    mids: list[float] = []
    for index in range(1, len(track.times)):
        dt = max(track.times[index] - track.times[index - 1], 1.0)
        step = math.hypot(
            track.xs[index] - track.xs[index - 1], track.ys[index] - track.ys[index - 1]
        )
        speeds.append(step / dt)
        mids.append((track.times[index] + track.times[index - 1]) / 2)
    return speeds, mids


def _smooth(values: Sequence[float]) -> list[float]:
    if len(values) < 3:
        return list(values)
    return [
        (values[max(0, i - 1)] + 2 * values[i] + values[min(len(values) - 1, i + 1)])
        / 4
        for i in range(len(values))
    ]


def _peaks(values: Sequence[float], floor: float) -> int:
    return sum(
        1
        for i in range(1, len(values) - 1)
        if values[i] > floor
        and values[i] >= values[i - 1]
        and values[i] > values[i + 1]
    ) + (1 if len(values) > 1 and values[-1] > floor and values[-1] > values[-2] else 0)


def _turning(track: Track) -> list[float]:
    angles: list[float] = []
    for i in range(1, len(track.xs) - 1):
        ax, ay = track.xs[i] - track.xs[i - 1], track.ys[i] - track.ys[i - 1]
        bx, by = track.xs[i + 1] - track.xs[i], track.ys[i + 1] - track.ys[i]
        if math.hypot(ax, ay) < 0.5 or math.hypot(bx, by) < 0.5:
            continue
        angles.append(abs(math.atan2(ax * by - ay * bx, ax * bx + ay * by)))
    return angles


POINTER_FEATURES: Final = (
    "log_distance",
    "movement_ms",
    "log_movement_ms",
    "ms_per_bit",
    "settle_ms",
    "hold_ms",
    "mean_speed",
    "peak_speed",
    "peak_time_share",
    "end_speed_share",
    "start_speed_share",
    "speed_cv",
    "submovements",
    "straightness",
    "max_deviation",
    "signed_deviation",
    "overshoot",
    "undershoot_end",
    "final_quarter_path",
    "turning_mean",
    "turning_sd",
    "pauses",
    "deceleration_share",
    "acceleration_peak",
    "jitter",
)
SAMPLING_FEATURES: Final = (
    "raw_dt_median",
    "raw_dt_cv",
    "raw_dt_short_share",
    "raw_events_per_100ms",
    "raw_steps_per_100px",
)


def pointer_features(hop: Hop) -> dict[str, float]:
    track = resample(hop)
    along, across, distance = _frame(track)
    movement = track.times[-1] - track.times[0]
    speeds, _ = _speeds(track)
    smooth = _smooth(speeds)
    peak = max(smooth) if smooth else 0.0
    peak_index = smooth.index(peak) if smooth else 0
    path = sum(
        math.hypot(track.xs[i] - track.xs[i - 1], track.ys[i] - track.ys[i - 1])
        for i in range(1, len(track.xs))
    )
    cut = track.times[0] + 0.75 * movement
    last_quarter = sum(
        math.hypot(track.xs[i] - track.xs[i - 1], track.ys[i] - track.ys[i - 1])
        for i in range(1, len(track.xs))
        if track.times[i] > cut
    )
    accelerations = [
        (smooth[i] - smooth[i - 1]) / max(track.times[i + 1] - track.times[i], 1.0)
        for i in range(1, len(smooth))
    ]
    turning = _turning(track)
    residual = [
        abs(across[i] - (across[i - 1] + across[i + 1]) / 2) * distance
        for i in range(1, len(across) - 1)
    ]
    hold = hop.hold_ms
    return {
        "log_distance": math.log(distance),
        "movement_ms": movement,
        "log_movement_ms": math.log(max(movement, 1.0)),
        "ms_per_bit": movement / math.log2(distance / 32 + 1),
        "settle_ms": hop.press_at - hop.times[-1]
        if hop.times[-1] < hop.press_at
        else 0.0,
        "hold_ms": -1.0 if hold is None else hold,
        "mean_speed": distance / max(movement, 1.0),
        "peak_speed": peak,
        "peak_time_share": (peak_index + 0.5) / max(len(smooth), 1),
        "end_speed_share": (smooth[-1] / peak) if peak else 0.0,
        "start_speed_share": (smooth[0] / peak) if peak else 0.0,
        "speed_cv": _cv(speeds),
        "submovements": float(_peaks(smooth, SUBMOVEMENT_SHARE * peak)),
        "straightness": distance / path if path else 1.0,
        "max_deviation": max(abs(value) for value in across),
        "signed_deviation": statistics.fmean(across),
        "overshoot": max(0.0, max(along) - 1.0),
        "undershoot_end": 1.0 - along[-2] if len(along) > 1 else 0.0,
        "final_quarter_path": last_quarter / distance,
        "turning_mean": statistics.fmean(turning) if turning else 0.0,
        "turning_sd": statistics.pstdev(turning) if len(turning) > 1 else 0.0,
        "pauses": float(
            sum(1 for a, b in zip(hop.times, hop.times[1:]) if b - a > PAUSE_MS)
        ),
        "deceleration_share": 1.0 - (peak_index + 0.5) / max(len(smooth), 1),
        "acceleration_peak": (max(accelerations) / peak)
        if accelerations and peak
        else 0.0,
        "jitter": statistics.fmean(residual) if residual else 0.0,
    }


def sampling_features(hop: Hop) -> dict[str, float]:
    gaps = [b - a for a, b in zip(hop.times, hop.times[1:])]
    movement = hop.times[-1] - hop.times[0]
    return {
        "raw_dt_median": statistics.median(gaps),
        "raw_dt_cv": _cv(gaps),
        "raw_dt_short_share": sum(1 for gap in gaps if gap <= 3) / len(gaps),
        "raw_events_per_100ms": 100 * len(gaps) / max(movement, 1.0),
        "raw_steps_per_100px": 100 * len(gaps) / max(hop.distance, 1.0),
    }


def landing(hop: Hop) -> tuple[float, float] | None:
    if hop.target is None:
        return None
    cx, cy = hop.target.centre
    return (hop.xs[-1] - cx) / hop.target.width, (hop.ys[-1] - cy) / hop.target.height


def pointer_sequence(hop: Hop) -> list[list[float]]:
    track = resample(hop)
    along, across, _distance = _frame(track)
    rows: list[list[float]] = []
    for i in range(1, min(len(track.times), SEQUENCE_STEPS + 1)):
        dt = track.times[i] - track.times[i - 1]
        rows.append(
            [
                along[i] - along[i - 1],
                (across[i] - across[i - 1]) * 10,
                along[i],
                across[i] * 10,
                dt / FRAME_MS,
                (track.times[i] - track.times[0]) / 1000,
            ]
        )
    return rows


def grid(
    strokes: Sequence[Keystroke], rng: random.Random, step: float = KEY_GRID_MS
) -> list[Keystroke]:
    phase = rng.uniform(0, step)

    def snap(at: float) -> float:
        return round((at + phase) / step) * step

    return [
        Keystroke(
            stroke.char, snap(stroke.down), max(snap(stroke.up), snap(stroke.down))
        )
        for stroke in strokes
    ]


KEY_FEATURES: Final = (
    "hold_p10",
    "hold_p50",
    "hold_p90",
    "hold_cv",
    "dd_p10",
    "dd_p50",
    "dd_p90",
    "dd_cv",
    "ud_p50",
    "rollover_share",
    "log_dd_sd",
    "log_dd_skew",
    "dd_lag1",
    "hold_dd_corr",
    "alternate_ratio",
    "same_finger_ratio",
    "space_ratio",
    "pause_share",
    "shift_lead",
    "hold_lag1",
)
KEY_SAMPLING_FEATURES: Final = (
    "raw_grid8_share",
    "raw_hold_distinct",
    "raw_dd_distinct",
)


def _corr(a: Sequence[float], b: Sequence[float]) -> float:
    if len(a) < 3 or len(set(a)) < 2 or len(set(b)) < 2:
        return 0.0
    return statistics.correlation(a, b)


def _skew(values: Sequence[float]) -> float:
    if len(values) < 3:
        return 0.0
    mean = statistics.fmean(values)
    sd = statistics.pstdev(values)
    return (
        statistics.fmean([((value - mean) / sd) ** 3 for value in values])
        if sd
        else 0.0
    )


def _pairs(strokes: Sequence[Keystroke]) -> list[tuple[Keystroke, Keystroke]]:
    letters = [stroke for stroke in strokes if stroke.char != SHIFT]
    return list(itertools.pairwise(letters))


def key_features(
    window: KeyWindow, rng: random.Random | None = None
) -> dict[str, float]:
    strokes = grid(window.strokes, rng) if rng is not None else list(window.strokes)
    letters = [stroke for stroke in strokes if stroke.char != SHIFT]
    holds = [stroke.up - stroke.down for stroke in letters]
    pairs = _pairs(strokes)
    dd = [max(b.down - a.down, 1.0) for a, b in pairs]
    ud = [b.down - a.up for a, b in pairs]
    classes = [digraph(a.char, b.char) for a, b in pairs]
    log_dd = [math.log(value) for value in dd]

    def median_for(kind: Digraph) -> float | None:
        chosen = [value for value, cls in zip(dd, classes) if cls is kind]
        return statistics.median(chosen) if chosen else None

    def ratio(numerator: float | None, denominator: float | None) -> float:
        return numerator / denominator if numerator and denominator else 0.0

    shifts = [stroke for stroke in strokes if stroke.char == SHIFT]
    leads = []
    for shift in shifts:
        following = [stroke for stroke in letters if stroke.down >= shift.down]
        if following:
            leads.append(following[0].down - shift.down)
    hold_q = _quantiles(holds)
    dd_q = _quantiles(dd)
    same_hand = median_for(Digraph.SAME_HAND)
    return {
        "hold_p10": hold_q[0],
        "hold_p50": hold_q[1],
        "hold_p90": hold_q[2],
        "hold_cv": _cv(holds),
        "dd_p10": dd_q[0],
        "dd_p50": dd_q[1],
        "dd_p90": dd_q[2],
        "dd_cv": _cv(dd),
        "ud_p50": statistics.median(ud) if ud else 0.0,
        "rollover_share": sum(1 for value in ud if value < 0) / max(len(ud), 1),
        "log_dd_sd": statistics.pstdev(log_dd) if len(log_dd) > 1 else 0.0,
        "log_dd_skew": _skew(log_dd),
        "dd_lag1": _corr(log_dd[:-1], log_dd[1:]),
        "hold_dd_corr": _corr(holds[: len(dd)], dd),
        "alternate_ratio": ratio(median_for(Digraph.ALTERNATE), same_hand),
        "same_finger_ratio": ratio(median_for(Digraph.SAME_FINGER), same_hand),
        "space_ratio": ratio(median_for(Digraph.SPACE), same_hand),
        "pause_share": sum(1 for value in dd if value > 500) / max(len(dd), 1),
        "shift_lead": statistics.median(leads) if leads else -1.0,
        "hold_lag1": _corr(holds[:-1], holds[1:]),
    }


def key_sampling_features(window: KeyWindow) -> dict[str, float]:
    letters = [stroke for stroke in window.strokes if stroke.char != SHIFT]
    holds = [stroke.up - stroke.down for stroke in letters]
    dd = [b.down - a.down for a, b in _pairs(window.strokes)]
    values = holds + dd
    return {
        "raw_grid8_share": sum(1 for value in values if round(value) % 8 in (0, 7, 1))
        / max(len(values), 1),
        "raw_hold_distinct": len({round(value) for value in holds})
        / max(len(holds), 1),
        "raw_dd_distinct": len({round(value) for value in dd}) / max(len(dd), 1),
    }


_CLASS_ORDER: Final = (
    Digraph.ALTERNATE,
    Digraph.SAME_HAND,
    Digraph.SAME_FINGER,
    Digraph.SPACE,
    Digraph.OTHER,
)


def key_sequence(window: KeyWindow, rng: random.Random) -> list[list[float]]:
    strokes = grid(window.strokes, rng)
    rows: list[list[float]] = []
    previous: Keystroke | None = None
    for stroke in strokes[:KEY_SEQUENCE_STEPS]:
        is_shift = stroke.char == SHIFT
        hold = math.log1p(max(stroke.up - stroke.down, 0.0))
        if previous is None:
            dd, ud, cls = 0.0, 0.0, Digraph.OTHER
        else:
            dd = math.log1p(max(stroke.down - previous.down, 0.0))
            gap = stroke.down - previous.up
            ud = math.copysign(math.log1p(abs(gap)), gap)
            cls = (
                Digraph.OTHER
                if is_shift or previous.char == SHIFT
                else digraph(previous.char, stroke.char)
            )
        rows.append(
            [
                hold,
                dd,
                ud,
                1.0 if is_shift else 0.0,
                *(1.0 if cls is kind else 0.0 for kind in _CLASS_ORDER),
            ]
        )
        previous = stroke
    return rows
