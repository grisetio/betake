from __future__ import annotations

from dataclasses import dataclass

START = (150.0, 150.0)
TARGET = (380.0, 230.0)
FIELD = (420.0, 332.0)
MOVE_SPACING_MS = 8.0
HOLD_MS = 70.0
RELEASE_GAP_MS = 300.0
SETTLE_MS = 200.0


@dataclass(frozen=True)
class Step:
    kind: str
    x: float
    y: float
    delay_ms: float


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


def click(point: tuple[float, float]) -> list[Step]:
    return [Step("down", *point, HOLD_MS), Step("up", *point, RELEASE_GAP_MS)]


def mouse_plan() -> list[Step]:
    return [
        Step("move", *START, SETTLE_MS),
        *path(START, TARGET, 40),
        *click(TARGET),
        *path(TARGET, FIELD, 30),
        *click(FIELD),
    ]


def firefox_steps(steps: list[Step]) -> list[dict[str, object]]:
    return [{"type": s.kind, "x": s.x, "y": s.y, "delayMs": s.delay_ms} for s in steps]


def cdp_mouse_params(steps: list[Step]) -> list[dict[str, object]]:
    out: list[dict[str, object]] = []
    pressed = False
    for step in steps:
        pressed = step.kind == "down" or (pressed and step.kind != "up")
        params: dict[str, object] = {
            "type": {
                "move": "mouseMoved",
                "down": "mousePressed",
                "up": "mouseReleased",
            }[step.kind],
            "x": step.x,
            "y": step.y,
            "buttons": 1 if pressed else 0,
        }
        if step.kind != "move" or pressed:
            params["button"] = "left"
        if step.kind != "move":
            params["clickCount"] = 1
        if pressed:
            params["force"] = 0.5
        out.append(params)
    return out
