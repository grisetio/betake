from __future__ import annotations

import itertools
import math
import random
import statistics
from collections import Counter
from collections.abc import Iterator, Mapping, Sequence
from dataclasses import dataclass
from typing import Any

MOVE_GAP_CEILING_MS = 100.0
STEP_MS = 8.0
TARGET_WIDTH = 40.0
TARGET_SECTION = "targets"

KIND, STAMP, CLIENT_X, CLIENT_Y, BUTTONS, COALESCED = 0, 1, 2, 3, 4, 5
PRESSURE, WIDTH, HEIGHT, POINTER_TYPE = 6, 7, 8, 9
TRUSTED, SCREEN_DX, SCREEN_DY, SECTION = 11, 12, 13, 15


@dataclass(frozen=True)
class Step:
    at_ms: float
    kind: str
    x: float
    y: float


def minimum_jerk(
    start: tuple[float, float], end: tuple[float, float], duration_ms: float
) -> Iterator[tuple[float, float, float]]:
    steps = max(1, math.ceil(duration_ms / STEP_MS))
    for index in range(1, steps + 1):
        tau = index / steps
        share = 10 * tau**3 - 15 * tau**4 + 6 * tau**5
        yield (
            index * STEP_MS,
            start[0] + (end[0] - start[0]) * share,
            start[1] + (end[1] - start[1]) * share,
        )


def fitts_ms(distance: float) -> float:
    return 200.0 + 150.0 * math.log2(1.0 + distance / TARGET_WIDTH)


def pointer_plan(
    seed: int,
    targets: int,
    bounds: tuple[float, float, float, float],
    hold_ms: float = 60.0,
    dwell_ms: float = 120.0,
) -> list[Step]:
    draws = random.Random(seed)
    left, top, right, bottom = bounds
    position = ((left + right) / 2, (top + bottom) / 2)
    clock = 0.0
    plan = [Step(clock, "move", *position)]
    for _ in range(targets):
        goal = (draws.uniform(left, right), draws.uniform(top, bottom))
        distance = math.dist(position, goal)
        for offset, x, y in minimum_jerk(position, goal, fitts_ms(distance)):
            plan.append(Step(clock + offset, "move", x, y))
        clock = plan[-1].at_ms + dwell_ms
        plan.append(Step(clock, "press", *goal))
        clock += hold_ms
        plan.append(Step(clock, "release", *goal))
        clock += dwell_ms
        position = goal
    return plan


def drag_plan(
    start: tuple[float, float], end: tuple[float, float], hold_ms: float = 120.0
) -> list[Step]:
    plan = [Step(0.0, "move", *start), Step(STEP_MS * 4, "press", *start)]
    clock = STEP_MS * 4 + hold_ms
    for offset, x, y in minimum_jerk(start, end, 600.0):
        plan.append(Step(clock + offset, "move", x, y))
    plan.append(Step(plan[-1].at_ms + hold_ms, "release", *end))
    return plan


def _quartiles(values: Sequence[float]) -> list[float] | None:
    if len(values) < 5:
        return None
    return [round(value, 2) for value in statistics.quantiles(values, n=4)]


def _fractional_share(values: Sequence[float]) -> float | None:
    if not values:
        return None
    return round(sum(1 for value in values if value != int(value)) / len(values), 4)


def pointer_signals(record: Mapping[str, Any]) -> dict[str, object]:
    frames = [float(value) for value in record["frames"]]
    pointer: list[list[Any]] = record["pointer"]
    coalesced_lists = {index: items for index, items in record.get("coalesced", [])}
    target_rows = [row for row in pointer if row[SECTION] == TARGET_SECTION]
    if target_rows:
        first, last = target_rows[0][STAMP], target_rows[-1][STAMP]
        section_frames = [value for value in frames if first <= value <= last]
    else:
        section_frames = []
    move_gaps: list[float] = []
    coalesced: Counter[int] = Counter()
    coalesced_gaps: list[float] = []
    phases: list[float] = []
    per_frame: Counter[int] = Counter()
    offsets: Counter[tuple[float, float]] = Counter()
    pointer_types: Counter[str] = Counter()
    pressure_down: Counter[float] = Counter()
    buttons_down: Counter[int] = Counter()
    pressure_move: Counter[float] = Counter()
    widths: Counter[tuple[float, float]] = Counter()
    trusted: Counter[int] = Counter()
    stamps: list[float] = []
    coordinates: list[float] = []
    moves = raw_updates = 0
    previous_move: float | None = None
    frame_index = 0
    for index, row in enumerate(pointer):
        trusted[row[TRUSTED]] += 1
        if row[SECTION] != TARGET_SECTION:
            previous_move = None
            continue
        stamps.append(float(row[STAMP]))
        coordinates.extend((float(row[CLIENT_X]), float(row[CLIENT_Y])))
        offsets[(row[SCREEN_DX], row[SCREEN_DY])] += 1
        pointer_types[row[POINTER_TYPE]] += 1
        if row[KIND] == "pointermove":
            moves += 1
            coalesced[min(int(row[COALESCED]), 9)] += 1
            pressure_move[row[PRESSURE]] += 1
            widths[(row[WIDTH], row[HEIGHT])] += 1
            if (
                previous_move is not None
                and 0 < row[STAMP] - previous_move < MOVE_GAP_CEILING_MS
            ):
                move_gaps.append(row[STAMP] - previous_move)
            previous_move = row[STAMP]
            items = coalesced_lists.get(index)
            if items:
                coalesced_gaps.extend(
                    b[0] - a[0] for a, b in itertools.pairwise(items) if b[0] > a[0]
                )
            while (
                frame_index + 1 < len(frames) and frames[frame_index + 1] <= row[STAMP]
            ):
                frame_index += 1
            if frames and frames[frame_index] <= row[STAMP]:
                phases.append(row[STAMP] - frames[frame_index])
                per_frame[frame_index] += 1
        elif row[KIND] == "pointerrawupdate":
            raw_updates += 1
        elif row[KIND] == "pointerdown":
            pressure_down[row[PRESSURE]] += 1
            buttons_down[row[BUTTONS]] += 1
    moves_per_frame = Counter(min(count, 9) for count in per_frame.values())
    return {
        "pointermoves": moves,
        "move_interval_ms_quartiles": _quartiles(move_gaps),
        "coalesced_per_move": dict(sorted(coalesced.items())),
        "coalesced_gt1_share": round(
            sum(count for size, count in coalesced.items() if size > 1) / moves, 3
        )
        if moves
        else None,
        "coalesced_sample_interval_ms_quartiles": _quartiles(coalesced_gaps),
        "pointerrawupdate_per_move": round(raw_updates / moves, 3) if moves else None,
        "raf_interval_ms_quartiles": _quartiles(
            [b - a for a, b in itertools.pairwise(section_frames)]
        ),
        "move_after_frame_ms_quartiles": _quartiles(phases),
        "moves_per_frame": dict(sorted(moves_per_frame.items())),
        "screen_minus_client": [[*key, count] for key, count in offsets.most_common(3)],
        "pointer_type": dict(pointer_types),
        "pressure_on_down": dict(pressure_down.most_common(3)),
        "buttons_on_down": dict(buttons_down.most_common(3)),
        "pressure_on_move": dict(pressure_move.most_common(3)),
        "width_height_on_move": [[*key, count] for key, count in widths.most_common(2)],
        "trusted": dict(trusted),
        "timestamp_fractional_share": _fractional_share(stamps),
        "coordinate_fractional_share": _fractional_share(coordinates),
        "raf_fractional_share": _fractional_share(section_frames),
    }


def idle_frame_signals(frames: Sequence[float]) -> dict[str, object]:
    gaps = [b - a for a, b in itertools.pairwise(frames)]
    return {
        "frames": len(frames),
        "raf_interval_ms_quartiles": _quartiles(gaps),
    }


def drag_signals(record: Mapping[str, Any], section: str) -> dict[str, object]:
    rows = [row for row in record["drag"] if row[-1] == section]
    kinds = Counter(row[0] for row in rows)
    return {
        "events": dict(kinds),
        "trusted": dict(Counter(row[2] for row in rows)),
        "screen_minus_client": [
            [*key, count]
            for key, count in Counter((row[-3], row[-2]) for row in rows).most_common(3)
        ],
        "dropped": section in record.get("dropped_sections", []),
    }


def mouse_signals(record: Mapping[str, Any]) -> dict[str, object]:
    downs = [row for row in record["mouse"] if row[0] == "mousedown"]
    return {
        "mousedown_buttons": dict(Counter(row[3] for row in downs)),
        "mousedown_detail": dict(Counter(row[4] for row in downs)),
        "webkit_force_on_down": dict(Counter(row[8] for row in downs)),
    }
