from __future__ import annotations

from typing import Final

START: Final = (150.0, 150.0)
TARGET: Final = (380.0, 230.0)
FIELD: Final = (420.0, 332.0)
MOVE_SPACING_MS: Final = 8.0
HOLD_MS: Final = 70.0
RELEASE_GAP_MS: Final = 300.0
SETTLE_MS: Final = 200.0
TARGET_MOVES: Final = 40
FIELD_MOVES: Final = 30

Step = dict[str, object]


def minimum_jerk(
    start: tuple[float, float], end: tuple[float, float], moves: int
) -> list[tuple[float, float]]:
    points = []
    for index in range(1, moves + 1):
        t = index / moves
        share = 10 * t**3 - 15 * t**4 + 6 * t**5
        points.append(
            (
                round(start[0] + (end[0] - start[0]) * share, 2),
                round(start[1] + (end[1] - start[1]) * share, 2),
            )
        )
    return points


def step(kind: str, point: tuple[float, float], delay_ms: float) -> Step:
    return {"type": kind, "x": point[0], "y": point[1], "delayMs": delay_ms}


def path(
    start: tuple[float, float], end: tuple[float, float], moves: int
) -> list[Step]:
    return [
        step("move", point, MOVE_SPACING_MS)
        for point in minimum_jerk(start, end, moves)
    ]


def click(point: tuple[float, float]) -> list[Step]:
    return [step("down", point, HOLD_MS), step("up", point, RELEASE_GAP_MS)]


def mouse_plan() -> list[Step]:
    return [
        step("move", START, SETTLE_MS),
        *path(START, TARGET, TARGET_MOVES),
        *click(TARGET),
        *path(TARGET, FIELD, FIELD_MOVES),
        *click(FIELD),
    ]
