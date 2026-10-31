from __future__ import annotations

from dataclasses import dataclass

TARGET = (380.0, 230.0)
FIELD = (420.0, 332.0)
LINK = (330.0, 429.0)
START = (150.0, 150.0)
WHEEL_AT = (700.0, 600.0)
TYPED = "hello"
MOVE_SPACING_MS = 8.0
HOLD_MS = 70.0
KEY_GAP_MS = 80.0


@dataclass(frozen=True)
class Step:
    kind: str
    x: float = 0.0
    y: float = 0.0
    delay_ms: float = 0.0
    key: str = ""
    delta_y: float = 0.0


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


def path(
    start: tuple[float, float], end: tuple[float, float], moves: int
) -> list[Step]:
    return [
        Step("move", x, y, MOVE_SPACING_MS) for x, y in minimum_jerk(start, end, moves)
    ]


def click_at(point: tuple[float, float]) -> list[Step]:
    return [
        Step("down", point[0], point[1], HOLD_MS),
        Step("up", point[0], point[1], 300.0),
    ]


def interaction() -> list[Step]:
    steps = [Step("move", START[0], START[1], 200.0)]
    steps += path(START, TARGET, 40) + click_at(TARGET)
    steps += path(TARGET, FIELD, 30) + click_at(FIELD)
    steps += [Step("key", key=character, delay_ms=KEY_GAP_MS) for character in TYPED]
    steps += [
        Step("wheel", WHEEL_AT[0], WHEEL_AT[1], 16.0, delta_y=100.0) for _ in range(3)
    ]
    steps += [Step("pause", delay_ms=500.0)]
    steps += [
        Step("wheel", WHEEL_AT[0], WHEEL_AT[1], 16.0, delta_y=-100.0) for _ in range(3)
    ]
    steps += [Step("pause", delay_ms=500.0)]
    return steps


def navigation() -> list[Step]:
    return path(FIELD, LINK, 20) + click_at(LINK)


def mouse_steps_for_firefox(steps: list[Step]) -> list[dict[str, object]]:
    out: list[dict[str, object]] = []
    for step in steps:
        if step.kind in ("move", "down", "up"):
            out.append(
                {"type": step.kind, "x": step.x, "y": step.y, "delayMs": step.delay_ms}
            )
    return out


def segments(steps: list[Step]) -> list[tuple[str, list[Step]]]:
    groups: list[tuple[str, list[Step]]] = []
    for step in steps:
        family = {"move": "mouse", "down": "mouse", "up": "mouse"}.get(
            step.kind, step.kind
        )
        if groups and groups[-1][0] == family:
            groups[-1][1].append(step)
        else:
            groups.append((family, [step]))
    return groups
