from __future__ import annotations

import asyncio
import json
import math
import os
import random
import unittest
import unittest.mock
from collections import deque
from collections.abc import Callable, Coroutine, Iterator, Mapping, Sequence
from dataclasses import dataclass
from functools import partial
from pathlib import Path
from statistics import NormalDist
from typing import cast

from betake.challenge_input import (
    APPROACH_DISTANCE,
    PRESS_DELAY_SECONDS,
    SETTLE_DELAY_SECONDS,
    TARGET_MARGIN,
    WIDGET_CHECKBOX_INSET,
    WIDGET_CHECKBOX_SIDE,
    WIDGET_FRAME_URL,
    WIDGET_READY_DELAY_SECONDS,
    Point,
    widget_checkbox_box,
)
from betake.deadlines import (
    Deadline,
    DeadlineExpired,
    engine_deadline,
    engine_timeout_ms,
)
from betake.driver import (
    UNREADY_DETAILS,
    DriverBox,
    DriverPoint,
    ForwardedInput,
    PanGesture,
    PanPhase,
    PathPoint,
    PointerAim,
    PointerButton,
    PointerMove,
    PointerPath,
    PointerPress,
    PointerTap,
    WheelTurn,
)
from betake.firefox_handoff import (
    NATIVE_BUTTONS,
    SNAPSHOT_SOURCE,
    TYPED_BUDGET_SHARE,
    VIEWER_SETTLE_SECONDS,
    FirefoxHandoffOperations,
    PlanStep,
    StreamState,
    clamped,
    paced_plans,
    stroke_steps,
    typed_steps,
)
from betake.firefox_input import (
    CHOICE_AVOID_MARGIN_PX,
    CHOICE_MIN_SIDE_PX,
    DOUBLE_CLICK_JITTER_SECONDS,
    DOUBLE_CLICK_RADIUS_PX,
    DOUBLE_CLICK_SECONDS,
    DRAG_DROP_PAUSE_SECONDS,
    DRAG_HOLD_SECONDS,
    GLIDE_AIM_WIDTH_PX,
    GLIDE_BASE_SECONDS,
    GLIDE_BEND,
    GLIDE_BEND_LIMIT_PX,
    GLIDE_LIMITS_SECONDS,
    GLIDE_SECONDS_PER_BIT,
    GLIDE_TEMPO,
    NAMED_KEYS,
    PASTE_SETTLE_MS,
    POINTER_SPACING_MS,
    PRINTABLE_KEYS,
    SAME_POINT_PX,
    SCROLL_EVENT_GAP_SECONDS,
    SCROLL_EVENTS_PER_BURST,
    SCROLL_FLICK_EVENTS,
    SCROLL_FLICK_PAUSE_SECONDS,
    SCROLL_STEP_JITTER,
    SCROLL_STEP_PX,
    SCROLL_STEP_VIEW_SHARE,
    WHEEL_LEAD_SECONDS,
    WHEEL_TRANSACTION_SECONDS,
    Box,
    InputState,
    Key,
    LeadingSegment,
    Plan,
    ReadyGrace,
    View,
    WheelSpot,
    admitted_ms,
    aim_clear,
    aim_inside,
    approach_from,
    clear_areas,
    editing_keys,
    glide_path,
    glide_seconds,
    key_named,
    minimum_jerk,
    same_point,
)
from betake.firefox_install import LINUX, MACOS, FirefoxPlatform
from betake.input_pace import (
    CHORD_STAGGER,
    KEY_GAP,
    KEY_HOLD,
    PAUSE_BEFORE_KEYS,
    PLAN_ADMIT_FACTOR,
    PLAN_ADMIT_MARGIN_MS,
    Pace,
)
from betake.registry import TARGET_READY_GRACE_MS

VECTORS_DIRECTORY = (
    Path(__file__).resolve().parents[1] / "fixtures" / "firefox" / "input" / "plans"
)
WRITE_VARIABLE = "BETAKE_WRITE_PLAN_VECTORS"
TAB = "tab"
OTHER_TAB = "other-tab"
PLATFORMS: Mapping[str, FirefoxPlatform] = {"macos": MACOS, "linux": LINUX}
WATCHED = DriverBox(0.0, 0.0, 10.0, 10.0)
PACES: Mapping[str, Pace] = {
    "key_hold": KEY_HOLD,
    "key_gap": KEY_GAP,
    "chord_stagger": CHORD_STAGGER,
    "pause_before_keys": PAUSE_BEFORE_KEYS,
}
PACE_MEDIANS: Mapping[float, float] = {
    math.log(pace.median): pace.median for pace in PACES.values()
}
PACE_SAMPLES = 10_000
PACE_SEED = 20261129
PACE_SAMPLE_TOLERANCE = 0.01
PERCENTILES: Mapping[str, float] = {"p5": 0.05, "p50": 0.5, "p95": 0.95}
FLOAT_RELATIVE_TOLERANCE = 1e-9
FLOAT_ABSOLUTE_TOLERANCE = 1e-9
STEP_KINDS = frozenset(
    {
        "move",
        "down",
        "up",
        "keydown",
        "keyup",
        "compose",
        "copy",
        "clear",
        "wheel",
        "pan",
    }
)
DRAW_KINDS = frozenset({"uniform", "log_normal", "integer"})

Json = dict[str, object]
Pair = tuple[float, float]
Quad = tuple[float, float, float, float]


class RecordedDraws(random.Random):
    def __init__(self, name: str) -> None:
        super().__init__(name)
        self.draws: list[Json] = []
        self.forced: deque[float] = deque()
        self._nested = False

    def _record[Drawn: (int, float)](
        self, kind: str, arguments: Mapping[str, object], draw: Callable[[], Drawn]
    ) -> Drawn:
        if self._nested:
            return draw()
        self._nested = True
        try:
            value = draw()
        finally:
            self._nested = False
        self.draws.append({"kind": kind, **arguments, "value": value})
        return value

    def getrandbits(self, k: int, /) -> int:
        return super().getrandbits(k)

    def random(self) -> float:
        return self._record("uniform", {"low": 0.0, "high": 1.0}, super().random)

    def uniform(self, a: float, b: float) -> float:
        return self._record(
            "uniform",
            {"low": float(a), "high": float(b)},
            self.forced.popleft if self.forced else partial(super().uniform, a, b),
        )

    def lognormvariate(self, mu: float, sigma: float) -> float:
        return self._record(
            "log_normal",
            {"median": PACE_MEDIANS[mu], "spread": sigma},
            self.forced.popleft
            if self.forced
            else partial(super().lognormvariate, mu, sigma),
        )

    def randint(self, a: int, b: int) -> int:
        return self._record(
            "integer", {"low": a, "high": b}, partial(super().randint, a, b)
        )


class Instant:
    def __init__(self, now: float = 0.0) -> None:
        self.now = now

    def time(self) -> float:
        return self.now

    async def sleep_until(self, deadline: float) -> None:
        self.now = max(self.now, deadline)


def at_instant[Result](
    instant: Instant, work: Coroutine[object, object, Result]
) -> Result:
    loop = asyncio.new_event_loop()
    try:
        with unittest.mock.patch.object(loop, "time", instant.time):
            return loop.run_until_complete(work)
    finally:
        loop.close()


class Planner(FirefoxHandoffOperations):
    def __init__(self, rng: random.Random, instant: Instant | None = None) -> None:
        self._input = InputState(rng)
        self._streams = StreamState()
        self.instant = instant or Instant()
        self.view: Mapping[str, object] = {}
        self.alike = False
        self.ran_seconds = 0.0
        self.capture_seconds = 0.0
        self.runs: list[list[Json]] = []

    def _handle(self, tab_id: str) -> str:
        return tab_id

    def _stream_source(self) -> str:
        return SNAPSHOT_SOURCE

    async def _call(
        self, method: str, params: Mapping[str, object] | None = None
    ) -> object:
        if method == "input_read":
            return {"value": dict(self.view)}
        if method == "pan_alike":
            return self.alike
        if method == "input_run":
            steps = cast("list[Json]", (params or {})["steps"])
            self.runs.append([dict(step) for step in steps])
            self.instant.now += self.ran_seconds
            return {}
        return None

    async def capture_pixels(self, tab_id: str, box: DriverBox) -> bytes | None:
        self.instant.now += self.capture_seconds
        return b""

    def know(self, pointer: Pair | None) -> None:
        if pointer is None:
            self._input.pointers.pop(TAB, None)
        else:
            self._input.pointers[TAB] = Point(*pointer)

    def taken_runs(self) -> list[list[Json]]:
        runs, self.runs = self.runs, []
        return runs


def xy(point: Point | DriverPoint) -> list[float]:
    return [point.x, point.y]


def quad(box: Box) -> list[float]:
    return [box.x, box.y, box.width, box.height]


def optional_quad(box: Box | None) -> list[float] | None:
    return None if box is None else quad(box)


def optional_xy(point: Point | None) -> list[float] | None:
    return None if point is None else xy(point)


def key_json(key: Key) -> Json:
    return {
        "key": key.key,
        "code": key.code,
        "key_code": key.key_code,
        "location": key.location,
        "shift": key.shift,
    }


def view_reply(view: Json) -> Json:
    scroll = cast("list[float]", view["scroll"])
    screen = cast("list[float]", view["screen"])
    return {
        "clientWidth": view["width"],
        "clientHeight": view["height"],
        "scrollX": scroll[0],
        "scrollY": scroll[1],
        "screenX": screen[0],
        "screenY": screen[1],
    }


def view_json(width: float, height: float, scroll: Pair, screen: Pair) -> Json:
    return {
        "width": width,
        "height": height,
        "scroll": list(scroll),
        "screen": list(screen),
    }


def view_of(view: Json) -> View:
    return View.of(view_reply(view))


def plan_json(plan: Plan) -> Json:
    return {
        "steps": [dict(step) for step in plan.steps],
        "elapsed_ms": plan.elapsed_ms,
        "pointer": optional_xy(plan.pointer),
        "admitted_ms": admitted_ms(plan),
    }


DESKTOP = view_json(1280.0, 720.0, (0.0, 0.0), (0.0, 85.0))
SCROLLED = view_json(800.0, 600.0, (0.0, 120.0), (100.0, 40.5))
CRAMPED = view_json(2.0, 2.0, (0.0, 0.0), (10.0, 10.0))


@dataclass(frozen=True)
class Op:
    recorded: Json
    apply: Callable[[Plan, Planner], None]


def wait(seconds: float) -> Op:
    return Op({"op": "wait", "seconds": seconds}, lambda plan, _: plan.wait(seconds))


def wait_uniform(limits: Pair) -> Op:
    return Op(
        {"op": "wait_uniform", "low": limits[0], "high": limits[1]},
        lambda plan, _: plan.wait(plan.rng.uniform(*limits)),
    )


def wait_pace(name: str) -> Op:
    return Op(
        {"op": "wait_pace", "pace": name},
        lambda plan, _: plan.wait(PACES[name].sample(plan.rng)),
    )


def shift(seconds: float) -> Op:
    return Op({"op": "shift", "seconds": seconds}, lambda plan, _: plan.shift(seconds))


def move(point: Pair) -> Op:
    return Op(
        {"op": "move", "point": list(point)}, lambda plan, _: plan.move(Point(*point))
    )


def glide(start: Pair, end: Pair, aim_width: float = GLIDE_AIM_WIDTH_PX) -> Op:
    return Op(
        {
            "op": "glide",
            "start": list(start),
            "end": list(end),
            "aim_width": aim_width,
        },
        lambda plan, _: plan.glide(Point(*start), Point(*end), aim_width),
    )


def press(point: Pair, hold: Pair = PRESS_DELAY_SECONDS) -> Op:
    return Op(
        {"op": "press", "point": list(point), "hold": list(hold)},
        lambda plan, _: plan.press(Point(*point), hold),
    )


def button(kind: str, point: Pair, native: int | None = None) -> Op:
    def apply(plan: Plan, _: Planner) -> None:
        if native is None:
            plan.add(kind, x=point[0], y=point[1])
        else:
            plan.add(kind, x=point[0], y=point[1], button=native)

    return Op({"op": kind, "point": list(point), "button": native}, apply)


def key(kind: str, name: str) -> Op:
    named = key_named(name)
    return Op(
        {"op": "key", "kind": kind, "key": key_json(named)},
        lambda plan, _: plan.key(kind, named),
    )


def chord(*names: str) -> Op:
    keys = tuple(key_named(name) for name in names)
    return Op(
        {"op": "chord", "keys": [key_json(each) for each in keys]},
        lambda plan, _: plan.chord(keys),
    )


def character(each: str) -> Op:
    return Op(
        {"op": "character", "character": each}, lambda plan, _: plan.character(each)
    )


def typed(text: str) -> Op:
    return Op({"op": "type", "text": text}, lambda plan, _: plan.type(text))


def copy(text: str, frame: int | None) -> Op:
    return Op(
        {"op": "copy", "text": text, "frame": frame},
        lambda plan, _: plan.copy(text, frame),
    )


def paste(frame: int | None, *names: str) -> Op:
    return Op(
        {
            "op": "paste",
            "frame": frame,
            "keys": [key_json(key_named(name)) for name in names],
        },
        lambda plan, _: plan.paste(frame, names),
    )


def default_paste(frame: int | None, platform: str) -> Op:
    def apply(plan: Plan, _: Planner) -> None:
        editing = editing_keys(PLATFORMS[platform])
        with unittest.mock.patch("betake.firefox_input.EDITING", editing):
            plan.paste(frame, ())

    return Op({"op": "paste", "frame": frame, "keys": [], "platform": platform}, apply)


def wheel(point: Pair, dx: float, dy: float) -> Op:
    return Op(
        {"op": "wheel", "point": list(point), "dx": dx, "dy": dy},
        lambda plan, _: plan.add("wheel", x=point[0], y=point[1], dx=dx, dy=dy),
    )


def pan(phase: PanPhase, point: Pair, dx: float, dy: float) -> Op:
    return Op(
        {"op": "pan", "phase": phase.value, "point": list(point), "dx": dx, "dy": dy},
        lambda plan, _: plan.add(
            "pan", phase=phase.value, x=point[0], y=point[1], dx=dx, dy=dy
        ),
    )


def glide_to(
    end: Pair,
    view: Json,
    known: Pair | None = None,
    aim_width: float = GLIDE_AIM_WIDTH_PX,
) -> Op:
    def apply(plan: Plan, planner: Planner) -> None:
        planner.know(known)
        planner._plan_glide(TAB, plan, Point(*end), view_of(view), aim_width)

    return Op(
        {
            "op": "glide_to",
            "known": None if known is None else list(known),
            "end": list(end),
            "view": view,
            "aim_width": aim_width,
        },
        apply,
    )


def click(
    point: Pair,
    view: Json,
    known: Pair | None = None,
    aim_width: float = GLIDE_AIM_WIDTH_PX,
) -> Op:
    def apply(plan: Plan, planner: Planner) -> None:
        planner.know(known)
        planner._plan_click(TAB, plan, Point(*point), view_of(view), aim_width)

    return Op(
        {
            "op": "click",
            "known": None if known is None else list(known),
            "point": list(point),
            "view": view,
            "aim_width": aim_width,
        },
        apply,
    )


def drag(
    start: Pair, end: Pair, view: Json, *, hold: bool, known: Pair | None = None
) -> Op:
    def apply(plan: Plan, planner: Planner) -> None:
        planner.know(known)
        planner._plan_drag(
            TAB, plan, Point(*start), Point(*end), view_of(view), hold=hold
        )

    return Op(
        {
            "op": "drag",
            "known": None if known is None else list(known),
            "start": list(start),
            "end": list(end),
            "view": view,
            "hold": hold,
        },
        apply,
    )


def drag_along(start: Pair, end: Pair, *, hold: bool) -> Op:
    return Op(
        {"op": "drag_along", "start": list(start), "end": list(end), "hold": hold},
        lambda plan, planner: planner._plan_drag_along(
            plan, Point(*start), Point(*end), hold=hold
        ),
    )


def reach(point: Pair, known: Pair | None, settle: Pair = SETTLE_DELAY_SECONDS) -> Op:
    def apply(plan: Plan, planner: Planner) -> None:
        planner.know(known)
        planner._plan_reach(TAB, plan, Point(*point), settle)

    return Op(
        {
            "op": "reach",
            "known": None if known is None else list(known),
            "point": list(point),
            "settle": list(settle),
        },
        apply,
    )


PACES_OUTSIDE_THEIR_LIMITS = "a-pace-drawn-outside-its-limits-is-held-at-them"
FORCED_DRAWS: Mapping[str, tuple[float, ...]] = {
    PACES_OUTSIDE_THEIR_LIMITS: tuple(
        drawn for pace in PACES.values() for drawn in (pace.low / 2, pace.high * 2)
    )
}


def scripted(name: str, ops: Sequence[Op]) -> tuple[RecordedDraws, Planner, Plan]:
    rng = RecordedDraws(name)
    rng.forced.extend(FORCED_DRAWS.get(name, ()))
    planner = Planner(rng)
    plan = Plan(rng)
    for op in ops:
        op.apply(plan, planner)
    return rng, planner, plan


LONG_TEXT = "The quick brown fox jumps over the lazy dog, 42 times!"
PLAN_SCRIPTS: tuple[tuple[str, tuple[Op, ...]], ...] = (
    ("glide-ends-on-its-target", (glide((150.0, 150.0), (380.0, 230.0)),)),
    (
        "glide-in-place-moves-nothing",
        (glide((10.0, 10.0), (10.0, 10.0)), move((10.0, 10.0))),
    ),
    (
        "settle-move-onto-the-glide-end-adds-no-step",
        (glide((10.0, 10.0), (200.0, 90.0)), wait(0.1), move((200.0, 90.0))),
    ),
    (
        "glide-within-half-a-pixel-keeps-the-pointer-at-its-start",
        (glide((5.0, 5.0), (5.2, 5.0)), move((5.4, 5.0)), move((30.0, 5.0))),
    ),
    (
        "glide-to-a-narrow-target-takes-longer",
        (glide((40.0, 600.0), (900.0, 120.0), 4.0),),
    ),
    (
        "glide-to-a-wide-target-is-quick",
        (glide((40.0, 600.0), (900.0, 120.0), 240.0),),
    ),
    (
        "glide-over-a-long-way-is-capped-in-time-and-bend",
        (glide((2.0, 2.0), (2600.0, 1400.0), 0.25),),
    ),
    (
        "glide-over-three-pixels-takes-the-shortest-time",
        (glide((7.0, 7.0), (9.0, 9.5)),),
    ),
    (
        "near-move-rewrites-the-last-move",
        (move((10.0, 10.0)), wait(0.008), move((10.2, 10.1)), wait(0.008)),
    ),
    (
        "near-move-after-a-press-adds-nothing",
        (press((10.0, 10.0)), move((10.2, 10.0)), wait(0.05), move((60.0, 10.0))),
    ),
    ("press-holds-for-a-human-interval", (press((10.0, 10.0)),)),
    ("press-holds-as-long-as-asked", (press((33.25, 71.5), DRAG_HOLD_SECONDS),)),
    ("typing-shifts-capitals-and-composes-the-rest", (typed("aB é"),)),
    ("typing-enters-tabs-and-line-breaks-as-keys", (typed("a\tb\nc\rd"),)),
    (
        "typing-punctuation-shares-the-physical-key",
        (typed("-_=+[{;:'\",<.>/?`~\\|1!0)"),),
    ),
    ("typing-outside-the-keyboard-composes", (character("😀"), character("中"))),
    ("typing-a-sentence-is-admitted-for-its-length", (typed(LONG_TEXT),)),
    (
        "paste-presses-command-v-then-clears",
        (copy("secret", 0), wait(0.2), paste(0, "Meta", "v")),
    ),
    (
        "paste-presses-control-v-then-clears",
        (copy("secret", 3), wait(0.2), paste(3, "Control", "v")),
    ),
    (
        "paste-without-keys-presses-command-v-on-macos",
        (copy("secret", 1), wait(0.2), default_paste(1, "macos")),
    ),
    (
        "paste-without-keys-presses-control-v-on-linux",
        (copy("secret", 1), wait(0.2), default_paste(1, "linux")),
    ),
    (
        "paste-on-a-held-command-presses-only-v",
        (
            key("keyup", "Shift"),
            wait_pace("key_gap"),
            copy("x", None),
            paste(None, "v"),
        ),
    ),
    (
        "fill-replaces-the-text-on-macos",
        (
            copy("new value", 2),
            wait_pace("pause_before_keys"),
            chord("Meta", "a"),
            wait_pace("key_gap"),
            paste(2, "Meta", "v"),
        ),
    ),
    (
        "fill-clears-the-text-on-linux",
        (
            wait_pace("pause_before_keys"),
            chord("Control", "a"),
            wait_pace("key_gap"),
            chord("Backspace"),
        ),
    ),
    (
        "type-appends-at-the-end-of-the-text",
        (
            wait_pace("pause_before_keys"),
            chord("Meta", "ArrowDown"),
            wait_pace("key_gap"),
            typed("Hello, World!"),
        ),
    ),
    ("chord-staggers-its-keys-down-and-back-up", (chord("Meta", "Shift", "z"),)),
    (
        "keys-go-down-and-up-one-at-a-time",
        (
            key("keydown", "Shift"),
            wait(0.03),
            key("keydown", "a"),
            wait(0.07),
            key("keyup", "a"),
            key("keyup", "Shift"),
        ),
    ),
    (
        "radio-arrows-are-spaced-as-keys",
        tuple(
            op for _ in range(3) for op in (wait_pace("key_gap"), chord("ArrowDown"))
        ),
    ),
    (
        "click-approaches-from-nowhere",
        (click((640.0, 400.0), DESKTOP, None, 24.0),),
    ),
    (
        "click-near-the-view-corner-approaches-from-inside",
        (click((2.0, 87.0), DESKTOP, None, 12.0),),
    ),
    (
        "click-in-a-view-too-small-to-approach-in",
        (click((11.0, 11.0), CRAMPED, None, 1.0),),
    ),
    (
        "click-glides-from-the-known-pointer",
        (click((301.5, 222.25), SCROLLED, (640.0, 90.0), 40.0),),
    ),
    (
        "click-at-the-known-pointer-only-settles-and-presses",
        (click((301.5, 222.25), SCROLLED, (301.5, 222.25), 40.0),),
    ),
    (
        "second-click-starts-where-the-plan-left-the-pointer",
        (
            click((200.0, 200.0), DESKTOP, (900.0, 500.0), 30.0),
            click((260.0, 210.0), DESKTOP, (900.0, 500.0), 30.0),
        ),
    ),
    ("hover-glides-without-pressing", (glide_to((512.0, 300.0), DESKTOP, None, 18.0),)),
    (
        "hover-glides-from-the-known-pointer",
        (glide_to((512.0, 300.0), DESKTOP, (20.0, 700.0), 18.0),),
    ),
    (
        "drag-presses-holds-carries-and-drops",
        (drag((200.0, 300.0), (640.0, 420.0), DESKTOP, hold=False),),
    ),
    (
        "drag-that-holds-ends-with-the-button-down",
        (drag((200.0, 300.0), (640.0, 420.0), DESKTOP, hold=True, known=(90.0, 90.0)),),
    ),
    (
        "held-drag-carries-on-and-keeps-holding",
        (drag_along((640.0, 420.0), (300.0, 500.0), hold=True),),
    ),
    (
        "held-drag-carries-on-and-drops",
        (drag_along((640.0, 420.0), (300.0, 500.0), hold=False),),
    ),
    (
        "held-drag-dropped-in-place-still-wiggles",
        (drag_along((640.0, 420.0), (640.0, 420.0), hold=False),),
    ),
    (
        "release-is-one-step",
        (button("up", (640.0, 420.0)),),
    ),
    (
        "reach-glides-then-settles",
        (reach((400.0, 300.0), (120.0, 500.0)), button("down", (400.0, 300.0), 0)),
    ),
    (
        "reach-settles-briefly-for-the-viewer",
        (
            reach((400.0, 300.0), (120.0, 500.0), VIEWER_SETTLE_SECONDS),
            button("down", (400.0, 300.0), 2),
            wait_uniform(PRESS_DELAY_SECONDS),
            button("up", (400.0, 300.0), 2),
        ),
    ),
    (
        "reach-at-the-pointer-adds-nothing",
        (reach((400.0, 300.0), (400.2, 300.1)), button("down", (400.0, 300.0), 1)),
    ),
    (
        "reach-without-a-pointer-adds-nothing",
        (reach((400.0, 300.0), None), button("down", (400.0, 300.0), 0)),
    ),
    (
        "wheel-and-pan-steps-move-the-pointer",
        (
            wheel((300.0, 200.0), 0.0, 120.0),
            wait(0.016),
            wheel((300.0, 200.0), -40.5, 0.0),
            wait(0.016),
            pan(PanPhase.BEGIN, (310.0, 220.0), 0.0, 0.0),
            wait(0.016),
            pan(PanPhase.UPDATE, (310.0, 220.0), 3.5, -12.25),
            wait(0.016),
            pan(PanPhase.END, (310.0, 220.0), 0.0, 0.0),
        ),
    ),
    (
        "shift-delays-every-step-and-the-plan",
        (press((10.0, 10.0)), wait(0.25), key("keydown", "Enter"), shift(0.4321)),
    ),
    (
        PACES_OUTSIDE_THEIR_LIMITS,
        tuple(
            op
            for name in PACES
            for op in (
                wait_pace(name),
                move((1.0, 1.0)),
                wait_pace(name),
                move((9.0, 9.0)),
            )
        ),
    ),
    (
        "step-times-round-ties-to-even",
        (
            wait(1 / 128),
            key("keydown", "a"),
            wait(2 / 128),
            key("keyup", "a"),
            wait(2 / 128),
            key("keydown", "b"),
            wait(1.0005 / 1000),
            key("keyup", "b"),
        ),
    ),
    (
        "shifted-step-times-round-ties-to-even",
        (
            key("keydown", "a"),
            wait(0.016),
            key("keyup", "a"),
            shift(1 / 128),
        ),
    ),
)


def plans() -> Json:
    cases: list[Json] = []
    for name, ops in PLAN_SCRIPTS:
        rng, _, plan = scripted(name, ops)
        cases.append(
            {
                "name": name,
                "script": [op.recorded for op in ops],
                "draws": rng.draws,
                **plan_json(plan),
            }
        )
    return {
        "keyboard": {
            "shift": key_json(NAMED_KEYS["Shift"]),
            "printable": {
                each: key_json(named) for each, named in PRINTABLE_KEYS.items()
            },
            "paste": {
                name: [
                    key_json(key_named(each)) for each in editing_keys(platform).paste
                ]
                for name, platform in PLATFORMS.items()
            },
        },
        "cases": cases,
    }


BOXES: tuple[Quad, ...] = (
    (10.0, 20.0, 30.0, 40.0),
    (0.0, 85.5, 800.0, 600.0),
    (100.0, 100.0, 0.5, 0.5),
    (-20.0, -10.0, 50.0, 30.0),
    (100.0, 100.0, 300.0, 24.0),
)
OTHER_BOXES: tuple[Quad, ...] = (
    (25.0, 40.0, 100.0, 100.0),
    (40.0, 20.0, 10.0, 10.0),
    (39.999, 59.999, 5.0, 5.0),
    (0.0, 0.0, 2000.0, 2000.0),
    (15.0, 25.0, 1.0, 1.0),
    (-100.0, -100.0, 50.0, 50.0),
)
VIEWS: tuple[Json, ...] = (
    DESKTOP,
    SCROLLED,
    CRAMPED,
    view_json(0.0, 0.0, (0.0, 0.0), (5.0, 5.0)),
)
CLIENT_POINTS: tuple[Pair, ...] = (
    (10.0, 20.0),
    (0.0, 0.0),
    (-5.0, -0.5),
    (799.0, 599.0),
    (799.5, 599.5),
    (4000.0, 3000.0),
    (1279.0, 719.0),
)
POINT_PAIRS: tuple[tuple[Pair, Pair], ...] = (
    ((0.0, 0.0), (0.0, 0.0)),
    ((0.0, 0.0), (0.3, 0.3)),
    ((0.0, 0.0), (0.3, 0.4)),
    ((0.0, 0.0), (0.5, 0.0)),
    ((10.0, 10.0), (10.2, 10.1)),
    ((100.0, 100.0), (104.0, 103.0)),
)
LABEL: Quad = (100.0, 100.0, 300.0, 24.0)
LINK: Quad = (220.0, 104.0, 170.0, 16.0)
CLEAR_AREAS: tuple[tuple[str, Quad, tuple[Quad, ...]], ...] = (
    ("a-label-without-links-is-aimed-whole", LABEL, ()),
    ("a-link-inside-the-label-splits-it", LABEL, (LINK,)),
    ("links-that-fill-the-label-leave-nothing", LABEL, ((101.0, 99.0, 298.0, 26.0),)),
    (
        "two-links-leave-the-gaps-between-them",
        LABEL,
        ((130.0, 102.0, 60.0, 20.0), (250.0, 96.0, 40.0, 40.0)),
    ),
    ("a-link-outside-the-label-changes-nothing", LABEL, ((500.0, 300.0, 40.0, 40.0),)),
    (
        "a-sliver-beside-a-link-is-too-thin-to-aim-at",
        LABEL,
        ((103.5, 90.0, 290.0, 60.0),),
    ),
)
LEADING_SEGMENTS: tuple[tuple[Quad, float, bool, Quad], ...] = (
    ((3.0, 2.0, 5.0, 2.0), 12.0, False, (100.0, 100.0, 150.0, 24.0)),
    ((3.0, 2.0, 5.0, 2.0), 12.0, True, (100.0, 100.0, 150.0, 24.0)),
    ((3.0, 2.0, 3.0, 2.0), 40.0, False, (100.0, 100.0, 20.0, 24.0)),
    ((3.0, 2.0, 3.0, 2.0), 0.25, True, (100.0, 100.0, 20.0, 24.0)),
    ((30.0, 20.0, 30.0, 20.0), 12.0, False, (100.0, 100.0, 20.0, 24.0)),
)
WIDGET_FRAMES: tuple[Quad, ...] = (
    (8.0, 100.0, 300.0, 65.0),
    (8.0, 100.0, WIDGET_CHECKBOX_INSET + WIDGET_CHECKBOX_SIDE, WIDGET_CHECKBOX_SIDE),
    (8.0, 100.0, WIDGET_CHECKBOX_INSET + WIDGET_CHECKBOX_SIDE - 1, 65.0),
    (8.0, 100.0, 300.0, WIDGET_CHECKBOX_SIDE - 1),
)


def probes(box: Quad) -> list[Pair]:
    x, y, width, height = box
    return [
        (x, y),
        (x + width / 2, y + height / 2),
        (x + width - 1, y + height - 1),
        (x + width - 0.999, y + height - 1),
        (x + width, y + height - 1),
        (x + width - 1, y + height),
        (x - 0.001, y),
        (x, y - 0.001),
    ]


def widget_checkbox(frame: Quad) -> list[float] | None:
    found = widget_checkbox_box(dict(zip(("x", "y", "width", "height"), frame)))
    if found is None:
        return None
    return [found["x"], found["y"], found["width"], found["height"]]


def constants() -> Json:
    return {
        "pointer_spacing_ms": POINTER_SPACING_MS,
        "glide_base_seconds": GLIDE_BASE_SECONDS,
        "glide_seconds_per_bit": GLIDE_SECONDS_PER_BIT,
        "glide_limits_seconds": list(GLIDE_LIMITS_SECONDS),
        "glide_tempo": list(GLIDE_TEMPO),
        "glide_bend": GLIDE_BEND,
        "glide_bend_limit_px": GLIDE_BEND_LIMIT_PX,
        "glide_aim_width_px": GLIDE_AIM_WIDTH_PX,
        "same_point_px": SAME_POINT_PX,
        "drag_hold_seconds": list(DRAG_HOLD_SECONDS),
        "drag_drop_pause_seconds": list(DRAG_DROP_PAUSE_SECONDS),
        "double_click_seconds": DOUBLE_CLICK_SECONDS,
        "double_click_jitter_seconds": list(DOUBLE_CLICK_JITTER_SECONDS),
        "double_click_radius_px": DOUBLE_CLICK_RADIUS_PX,
        "scroll_events_per_burst": SCROLL_EVENTS_PER_BURST,
        "scroll_step_px": SCROLL_STEP_PX,
        "scroll_step_view_share": SCROLL_STEP_VIEW_SHARE,
        "scroll_step_jitter": list(SCROLL_STEP_JITTER),
        "scroll_event_gap_seconds": list(SCROLL_EVENT_GAP_SECONDS),
        "scroll_flick_events": list(SCROLL_FLICK_EVENTS),
        "scroll_flick_pause_seconds": list(SCROLL_FLICK_PAUSE_SECONDS),
        "wheel_lead_seconds": list(WHEEL_LEAD_SECONDS),
        "wheel_transaction_seconds": WHEEL_TRANSACTION_SECONDS,
        "paste_settle_ms": PASTE_SETTLE_MS,
        "choice_avoid_margin_px": CHOICE_AVOID_MARGIN_PX,
        "choice_min_side_px": CHOICE_MIN_SIDE_PX,
        "settle_delay_seconds": list(SETTLE_DELAY_SECONDS),
        "press_delay_seconds": list(PRESS_DELAY_SECONDS),
        "approach_distance": list(APPROACH_DISTANCE),
        "target_margin": TARGET_MARGIN,
        "widget_checkbox_inset": WIDGET_CHECKBOX_INSET,
        "widget_checkbox_side": WIDGET_CHECKBOX_SIDE,
        "widget_ready_delay_seconds": list(WIDGET_READY_DELAY_SECONDS),
        "widget_frame_url": WIDGET_FRAME_URL.pattern,
        "viewer_settle_seconds": list(VIEWER_SETTLE_SECONDS),
        "typed_budget_share": TYPED_BUDGET_SHARE,
        "plan_admit_factor": PLAN_ADMIT_FACTOR,
        "plan_admit_margin_ms": PLAN_ADMIT_MARGIN_MS,
        "target_ready_grace_ms": TARGET_READY_GRACE_MS,
        "native_buttons": {
            each.value: native for each, native in NATIVE_BUTTONS.items()
        },
        "pan_phases": [phase.value for phase in PanPhase],
    }


def geometry() -> Json:
    return {
        "constants": constants(),
        "boxes": [
            {
                "box": list(box),
                "center": xy(Box(*box).center),
                "contains": [
                    {"point": list(probe), "inside": Box(*box).contains(Point(*probe))}
                    for probe in probes(box)
                ],
                "clips": [
                    {
                        "other": list(other),
                        "clipped": optional_quad(Box(*box).clip(Box(*other))),
                    }
                    for other in (*BOXES, *OTHER_BOXES)
                ],
            }
            for box in BOXES
        ],
        "views": [
            {
                "view": view,
                "box": quad(view_of(view).box),
                "points": [
                    {
                        "point": list(point),
                        "on_screen": xy(view_of(view).on_screen(DriverPoint(*point))),
                        "clamped": xy(clamped(view_of(view), DriverPoint(*point))),
                    }
                    for point in CLIENT_POINTS
                ],
            }
            for view in VIEWS
        ],
        "same_point": [
            {
                "first": list(first),
                "second": list(second),
                "same": same_point(Point(*first), Point(*second)),
            }
            for first, second in POINT_PAIRS
        ],
        "clear_areas": [
            {
                "name": name,
                "box": list(box),
                "avoid": [list(item) for item in avoid],
                "areas": [
                    quad(area)
                    for area in clear_areas(Box(*box), [Box(*item) for item in avoid])
                ],
            }
            for name, box, avoid in CLEAR_AREAS
        ],
        "leading_segments": [
            {
                "insets": list(insets),
                "lead": lead,
                "rtl": rtl,
                "box": list(box),
                "within": quad(
                    LeadingSegment.of(
                        {"insets": list(insets), "lead": lead, "rtl": rtl}
                    ).within(Box(*box))
                ),
            }
            for insets, lead, rtl, box in LEADING_SEGMENTS
        ],
        "widget_checkboxes": [
            {"frame": list(frame), "checkbox": widget_checkbox(frame)}
            for frame in WIDGET_FRAMES
        ],
        "minimum_jerk": [
            {"fraction": index / 20, "value": minimum_jerk(index / 20)}
            for index in range(21)
        ],
    }


AIMED_BOXES: tuple[Quad, ...] = (
    (100.0, 100.0, 80.0, 40.0),
    (0.0, 0.0, 1.0, 1.0),
    (417.25, 903.5, 13.0, 220.75),
)
APPROACHES: tuple[tuple[Pair, Quad], ...] = (
    ((5.0, 85.0), (0.0, 80.0, 400.0, 300.0)),
    ((640.0, 400.0), (0.0, 85.0, 1280.0, 720.0)),
    ((11.0, 11.0), (10.0, 10.0, 2.0, 2.0)),
    ((1279.0, 804.0), (0.0, 85.0, 1280.0, 720.0)),
)
GLIDE_TIMES: tuple[Pair, ...] = (
    (1.0, 20.0),
    (50.0, 20.0),
    (400.0, 20.0),
    (5000.0, 20.0),
    (400.0, 0.5),
    (400.0, 300.0),
)
GLIDE_PATHS: tuple[tuple[Pair, Pair, float], ...] = (
    ((150.0, 150.0), (380.0, 230.0), GLIDE_AIM_WIDTH_PX),
    ((5.0, 5.0), (5.2, 5.0), GLIDE_AIM_WIDTH_PX),
    ((900.0, 40.0), (20.0, 700.0), 8.0),
    ((300.0, 300.0), (300.0, 301.0), 60.0),
    ((0.0, 0.0), (3000.0, 0.0), 2.0),
)
GLIDE_TIE: tuple[Pair, Pair, float] = ((0.0, 0.0), (60.0, 0.0), GLIDE_AIM_WIDTH_PX)
GLIDE_TIE_TEMPO = 0.973333333333333
GLIDE_TIE_MOVES = 36.5
REPEATS = 3


def repeated[Case](cases: Sequence[Case]) -> Iterator[tuple[str, Case]]:
    for index, case in enumerate(cases):
        for repeat in range(REPEATS):
            yield f"{index}-{repeat}", case


def aims() -> Json:
    inside: list[Json] = []
    for name, box in repeated(AIMED_BOXES):
        rng = RecordedDraws(f"aim-inside-{name}")
        point = aim_inside(Box(*box), rng)
        inside.append({"box": list(box), "draws": rng.draws, "point": xy(point)})
    clear: list[Json] = []
    for name, (_, box, avoid) in repeated(CLEAR_AREAS):
        areas = clear_areas(Box(*box), [Box(*item) for item in avoid])
        if not areas:
            continue
        rng = RecordedDraws(f"aim-clear-{name}")
        point = aim_clear(areas, rng)
        clear.append(
            {
                "areas": [quad(area) for area in areas],
                "draws": rng.draws,
                "point": xy(point),
            }
        )
    approaches: list[Json] = []
    for name, (target, view) in repeated(APPROACHES):
        rng = RecordedDraws(f"approach-{name}")
        point = approach_from(Point(*target), Box(*view), rng)
        approaches.append(
            {
                "target": list(target),
                "view": list(view),
                "draws": rng.draws,
                "point": xy(point),
            }
        )
    seconds: list[Json] = []
    for name, (distance, aim_width) in repeated(GLIDE_TIMES):
        rng = RecordedDraws(f"glide-seconds-{name}")
        took = glide_seconds(distance, aim_width, rng)
        seconds.append(
            {
                "distance": distance,
                "aim_width": aim_width,
                "draws": rng.draws,
                "seconds": took,
            }
        )
    paths: list[Json] = []
    for name, (start, end, aim_width) in (*repeated(GLIDE_PATHS), ("tie", GLIDE_TIE)):
        rng = RecordedDraws(f"glide-path-{name}")
        if name == "tie":
            rng.forced.append(GLIDE_TIE_TEMPO)
        path = glide_path(Point(*start), Point(*end), rng, aim_width)
        paths.append(
            {
                "start": list(start),
                "end": list(end),
                "aim_width": aim_width,
                "draws": rng.draws,
                "path": [xy(point) for point in path],
            }
        )
    return {
        "aim_inside": inside,
        "aim_clear": clear,
        "approach_from": approaches,
        "glide_seconds": seconds,
        "glide_path": paths,
    }


WHEEL_BURSTS: tuple[tuple[Pair, bool, int, int, float, float], ...] = (
    ((10.0, 10.0), False, 1, 900, 600.0, 0.0),
    ((10.0, 10.0), False, -1, 37, 200.0, 0.0),
    ((10.0, 10.0), True, 1, 300, 500.0, 0.0),
    ((1.25, 2.5), False, 1, 50, 500.0, 0.2),
    ((640.0, 400.0), True, -1, 3000, 800.0, 0.1873),
    ((640.0, 400.0), False, 1, 1, 800.0, 0.0),
    ((640.0, 400.0), False, 1, 0, 800.0, 0.15),
    ((640.0, 400.0), False, 1, 12, 0.0, 0.0),
    ((640.0, 400.0), False, -1, 600, 90.0, 0.0),
)
WHEEL_LEADS: tuple[tuple[bool, bool, float | None, float], ...] = (
    (False, False, 100.0, 100.0),
    (True, True, 100.0, 100.0),
    (True, False, 99.6, 100.0),
    (True, False, 97.5, 100.0),
    (True, False, None, 100.0),
    (False, True, 99.9, 100.0),
)


def wheels() -> Json:
    bursts: list[Json] = []
    for name, (point, horizontal, sign, distance, view_size, lead) in repeated(
        WHEEL_BURSTS
    ):
        rng = RecordedDraws(f"wheel-burst-{name}")
        plan = Planner(rng)._wheel_burst(
            Point(*point), horizontal, sign, distance, view_size, lead=lead
        )
        bursts.append(
            {
                "point": list(point),
                "horizontal": horizontal,
                "sign": sign,
                "distance": distance,
                "view_size": view_size,
                "lead": lead,
                "draws": rng.draws,
                **plan_json(plan),
            }
        )
    leads: list[Json] = []
    for name, (still, same, wheeled, now) in repeated(WHEEL_LEADS):
        rng = RecordedDraws(f"wheel-lead-{name}")
        instant = Instant(now)
        planner = Planner(rng, instant)
        if wheeled is not None:
            planner._input.wheeled[TAB] = wheeled
        spot = WheelSpot(Point(1.0, 1.0), still=still, same=same)

        async def led(planner: Planner = planner, spot: WheelSpot = spot) -> float:
            return planner._wheel_lead(TAB, spot)

        leads.append(
            {
                "still": still,
                "same": same,
                "wheeled": wheeled,
                "now": now,
                "draws": rng.draws,
                "lead": at_instant(instant, led()),
            }
        )
    aimed: list[Json] = []
    for repeat in range(REPEATS):
        rng = RecordedDraws(f"wheel-aim-{repeat}")
        aim = Planner(rng)._wheel_aim(TAB)
        aimed.append({"draws": rng.draws, "aim": aim["aim"]})
    return {"bursts": bursts, "leads": leads, "aims": aimed}


@dataclass(frozen=True)
class Sent:
    tab: str
    now: float
    ran_seconds: float
    ops: tuple[Op, ...]


PRESS_SPACINGS: tuple[tuple[str, tuple[Sent, ...]], ...] = (
    (
        "a-press-near-the-last-one-waits-out-the-double-click-interval",
        (
            Sent(TAB, 10.0, 0.09, (press((100.0, 100.0)),)),
            Sent(TAB, 10.2, 0.6, (press((104.0, 103.0)),)),
            Sent(TAB, 10.9, 0.1, (press((104.0, 103.0)),)),
        ),
    ),
    (
        "a-press-elsewhere-is-not-delayed",
        (
            Sent(TAB, 10.0, 0.09, (press((100.0, 100.0)),)),
            Sent(TAB, 10.2, 0.09, (press((300.0, 100.0)),)),
        ),
    ),
    (
        "a-press-just-outside-the-radius-is-not-delayed",
        (
            Sent(TAB, 10.0, 0.09, (press((100.0, 100.0)),)),
            Sent(TAB, 10.2, 0.09, (press((112.0, 100.5)),)),
        ),
    ),
    (
        "a-press-exactly-at-the-radius-is-delayed",
        (
            Sent(TAB, 10.0, 0.09, (press((100.0, 100.0)),)),
            Sent(TAB, 10.2, 0.6, (press((100.0 + DOUBLE_CLICK_RADIUS_PX, 100.0)),)),
        ),
    ),
    (
        "a-press-long-after-the-last-one-is-not-delayed",
        (
            Sent(TAB, 10.0, 0.09, (press((100.0, 100.0)),)),
            Sent(TAB, 12.0, 0.09, (press((100.0, 100.0)),)),
        ),
    ),
    (
        "a-press-in-another-tab-at-the-same-screen-point-is-delayed",
        (
            Sent(TAB, 10.0, 0.09, (press((100.0, 100.0)),)),
            Sent(OTHER_TAB, 10.1, 0.5, (press((100.0, 100.0)),)),
        ),
    ),
    (
        "keys-alone-neither-wait-nor-forget-the-last-press",
        (
            Sent(TAB, 10.0, 0.09, (press((100.0, 100.0)),)),
            Sent(TAB, 10.1, 0.2, (chord("Enter"),)),
            Sent(TAB, 10.3, 0.5, (press((100.0, 100.0)),)),
        ),
    ),
    (
        "a-click-that-glides-first-is-delayed-by-what-its-glide-leaves",
        (
            Sent(
                TAB, 20.0, 0.4, (click((300.0, 300.0), DESKTOP, (500.0, 400.0), 30.0),)
            ),
            Sent(
                TAB, 20.4, 0.9, (click((302.0, 301.0), DESKTOP, (300.0, 300.0), 30.0),)
            ),
        ),
    ),
    (
        "time-planned-after-the-release-dates-the-press-earlier",
        (
            Sent(TAB, 30.0, 0.5, (press((50.0, 50.0)), wait(0.3), chord("Tab"))),
            Sent(TAB, 30.5, 0.6, (press((50.0, 50.0)),)),
        ),
    ),
    (
        "a-held-drag-is-spaced-but-records-no-press",
        (
            Sent(TAB, 40.0, 0.09, (press((200.0, 300.0)),)),
            Sent(
                TAB,
                40.1,
                1.6,
                (
                    drag(
                        (200.0, 300.0),
                        (640.0, 420.0),
                        DESKTOP,
                        hold=True,
                        known=(200.0, 300.0),
                    ),
                ),
            ),
            Sent(TAB, 41.8, 0.2, (press((203.0, 300.0)),)),
        ),
    ),
)


def press_spacings() -> list[Json]:
    cases: list[Json] = []
    for name, sends in PRESS_SPACINGS:
        rng = RecordedDraws(name)
        instant = Instant()
        planner = Planner(rng, instant)
        events: list[Json] = []
        for sent in sends:
            instant.now = sent.now
            planner.ran_seconds = sent.ran_seconds
            plan = Plan(rng)
            for op in sent.ops:
                op.apply(plan, planner)
            at_instant(instant, planner._send(sent.tab, plan))
            (steps,) = planner.taken_runs()
            pressed = planner._input.pressed
            events.append(
                {
                    "tab": sent.tab,
                    "now": sent.now,
                    "ran_seconds": sent.ran_seconds,
                    "script": [op.recorded for op in sent.ops],
                    "draws": rng.draws,
                    "steps": steps,
                    "elapsed_ms": plan.elapsed_ms,
                    "pressed": None
                    if pressed is None
                    else {"at": pressed[0], "point": xy(pressed[1])},
                }
            )
            rng.draws = []
        cases.append({"name": name, "events": events})
    return cases


Noted = tuple[str | None, str | None]
Graced = float | Noted
HIDDEN: Noted = ("visible", UNREADY_DETAILS["visible"])
DISABLED: Noted = ("enabled", UNREADY_DETAILS["enabled"])
MOVING: Noted = ("stable", UNREADY_DETAILS["stable"])
COVERED: Noted = ("uncovered", "the ref is covered by another element: div")
READY: Noted = (None, None)
READY_GRACES: tuple[tuple[str, int | None, tuple[Graced, ...]], ...] = (
    (
        "a-target-that-stays-disabled-fails-after-the-grace-with-the-reason",
        20_000,
        (DISABLED, 1.0, DISABLED, 1.95, DISABLED, 0.05, DISABLED, 0.05, DISABLED),
    ),
    (
        "a-new-unready-state-gets-a-new-grace",
        20_000,
        (HIDDEN, 2.4, HIDDEN, DISABLED, 2.4, DISABLED, 0.7, MOVING, 2.9, 0.2),
    ),
    (
        "a-state-seen-before-does-not-renew-the-grace",
        20_000,
        (HIDDEN, 1.0, DISABLED, 1.0, HIDDEN, 1.0, DISABLED, 1.5),
    ),
    (
        "a-target-that-turned-ready-keeps-no-reason",
        20_000,
        (MOVING, 1.0, READY, 2.5),
    ),
    (
        "a-covered-target-names-what-covers-it",
        20_000,
        (COVERED, 3.0),
    ),
    (
        "a-request-deadline-inside-the-grace-is-a-deadline",
        1_500,
        (DISABLED, 1.0, DISABLED, 0.6),
    ),
    (
        "a-request-deadline-as-long-as-the-grace-is-not-short",
        TARGET_READY_GRACE_MS,
        (DISABLED, 2.9, 0.1),
    ),
    (
        "a-deadline-that-shortens-a-later-grace-is-a-deadline",
        4_000,
        (HIDDEN, 2.0, DISABLED, 2.5),
    ),
    (
        "nothing-noted-expires-as-a-deadline",
        20_000,
        (3.0,),
    ),
    (
        "a-request-without-a-deadline-gets-the-whole-grace",
        None,
        (DISABLED, 2.9, 0.1),
    ),
)


def grace_state(grace: ReadyGrace, instant: Instant) -> Json:
    failure = grace.failure()
    return {
        "now": instant.now,
        "remaining_ms": engine_timeout_ms(),
        "ends_at": grace.ends_at,
        "short": grace.short,
        "expired": grace.expired(),
        "failure": None if isinstance(failure, DeadlineExpired) else grace.reason,
    }


def ready_graces() -> list[Json]:
    cases: list[Json] = []
    for name, budget_ms, graced in READY_GRACES:
        instant = Instant(50.0)
        deadline = None if budget_ms is None else Deadline(instant, budget_ms)
        with engine_deadline(deadline):
            grace = ReadyGrace(instant)
            events: list[Json] = [{"event": "begin", **grace_state(grace, instant)}]
            for each in graced:
                if isinstance(each, tuple):
                    kind, reason = each
                    grace.note(kind, reason)
                    events.append(
                        {
                            "event": "note",
                            "kind": kind,
                            "reason": reason,
                            **grace_state(grace, instant),
                        }
                    )
                else:
                    instant.now += each
                    events.append(
                        {
                            "event": "advance",
                            "seconds": each,
                            **grace_state(grace, instant),
                        }
                    )
        cases.append({"name": name, "events": events})
    return cases


@dataclass(frozen=True)
class Stroked:
    recorded: Json
    step: PlanStep


def stroked_text(text: str) -> list[Stroked]:
    return [
        Stroked({"character": each}, step)
        for each, step in zip(text, typed_steps(text), strict=True)
    ]


def stroked_key(name: str, count: int) -> list[Stroked]:
    named = key_named(name)
    return [
        Stroked({"chord": [key_json(named)]}, step)
        for step in stroke_steps(named, count)
    ]


@dataclass(frozen=True)
class FilledBy:
    strokes: int


PACED_PLANS: tuple[tuple[str, tuple[Op, ...], list[Stroked], float | FilledBy], ...] = (
    (
        "a-plan-admitted-for-exactly-the-budget-is-full",
        (),
        stroked_text("abcdef"),
        FilledBy(3),
    ),
    (
        "every-character-is-typed-once-across-the-plans",
        (),
        stroked_text("hello world"),
        400.0,
    ),
    (
        "text-that-fits-the-budget-is-one-plan",
        (),
        stroked_text("Hello, World!"),
        15_000.0,
    ),
    (
        "a-budget-nothing-fits-gives-each-stroke-its-own-plan",
        (),
        stroked_text("aB é"),
        0.0,
    ),
    ("no-text-is-no-plan", (), stroked_text(""), 400.0),
    (
        "released-modifiers-lead-the-first-plan",
        (key("keyup", "Shift"), key("keyup", "Meta")),
        stroked_text("ok then"),
        700.0,
    ),
    (
        "released-modifiers-alone-are-still-sent",
        (key("keyup", "Shift"),),
        stroked_text(""),
        700.0,
    ),
    ("a-key-stroke-repeats-its-key", (), stroked_key("ArrowDown", 7), 600.0),
    ("a-backspace-run-is-split-like-text", (), stroked_key("Backspace", 12), 450.0),
    (
        "composed-characters-cost-no-time",
        (),
        stroked_text("é中😀a"),
        300.0,
    ),
)


def paced() -> list[Json]:
    cases: list[Json] = []
    for name, prefix, strokes, budget in PACED_PLANS:
        if isinstance(budget, FilledBy):
            _, _, filled = scripted(name, prefix)
            (filled,) = paced_plans(
                [each.step for each in strokes[: budget.strokes]], filled, math.inf
            )
            budget_ms = admitted_ms(filled)
        else:
            budget_ms = budget
        rng, _, plan = scripted(name, prefix)
        typed_in = list(paced_plans([each.step for each in strokes], plan, budget_ms))
        cases.append(
            {
                "name": name,
                "prefix": [op.recorded for op in prefix],
                "strokes": [each.recorded for each in strokes],
                "budget_ms": budget_ms,
                "draws": rng.draws,
                "plans": [plan_json(each) for each in typed_in],
            }
        )
    return cases


@dataclass(frozen=True)
class WatchedClick:
    view: Json
    known: Pair | None
    point: Pair
    now: float
    ran_seconds: float
    capture_seconds: float


WATCHED_CLICKS: tuple[tuple[str, WatchedClick], ...] = (
    (
        "a-watched-click-presses-once-the-settle-begun-before-the-capture-ends",
        WatchedClick(DESKTOP, None, (640.0, 400.0), 60.0, 0.35, 0.03),
    ),
    (
        "a-capture-longer-than-the-settle-lets-the-press-follow-at-once",
        WatchedClick(SCROLLED, (500.0, 300.0), (301.5, 222.25), 70.0, 0.4, 0.5),
    ),
    (
        "a-watched-click-at-the-pointer-sends-only-the-press",
        WatchedClick(SCROLLED, (401.5, 262.75), (301.5, 222.25), 80.0, 0.4, 0.05),
    ),
)


def watched_clicks() -> list[Json]:
    cases: list[Json] = []
    for name, watched in WATCHED_CLICKS:
        rng = RecordedDraws(name)
        instant = Instant(watched.now)
        planner = Planner(rng, instant)
        planner.view = view_reply(watched.view)
        planner.ran_seconds = watched.ran_seconds
        planner.capture_seconds = watched.capture_seconds
        planner.know(watched.known)
        scroll = cast("list[float]", watched.view["scroll"])
        at_instant(
            instant,
            planner.click_at(
                TAB,
                DriverPoint(*watched.point),
                scroll=DriverPoint(*scroll),
                mark_visible_input=lambda: None,
                watch=WATCHED,
            ),
        )
        cases.append(
            {
                "name": name,
                "view": watched.view,
                "known": None if watched.known is None else list(watched.known),
                "point": list(watched.point),
                "now": watched.now,
                "ran_seconds": watched.ran_seconds,
                "capture_seconds": watched.capture_seconds,
                "draws": rng.draws,
                "runs": planner.taken_runs(),
            }
        )
    return cases


def timing() -> Json:
    return {
        "press_spacing": press_spacings(),
        "watched_click": watched_clicks(),
        "ready_grace": ready_graces(),
        "paced_plans": paced(),
    }


@dataclass(frozen=True)
class Forwarded:
    recorded: Json
    event: ForwardedInput


def moved(point: Pair) -> Forwarded:
    return Forwarded(
        {"kind": "move", "point": list(point)}, PointerMove(DriverPoint(*point))
    )


def pathed(*samples: tuple[Pair, float]) -> Forwarded:
    return Forwarded(
        {
            "kind": "path",
            "points": [
                {"point": list(point), "at_ms": at_ms} for point, at_ms in samples
            ],
        },
        PointerPath(
            tuple(PathPoint(DriverPoint(*point), at_ms) for point, at_ms in samples)
        ),
    )


def pressed(point: Pair, pointer_button: PointerButton, down: bool) -> Forwarded:
    return Forwarded(
        {
            "kind": "press",
            "point": list(point),
            "button": pointer_button.value,
            "pressed": down,
        },
        PointerPress(DriverPoint(*point), pointer_button, down),
    )


def aimed_at(point: Pair) -> Forwarded:
    return Forwarded(
        {"kind": "aim", "point": list(point)}, PointerAim(DriverPoint(*point))
    )


def tapped(
    point: Pair, pointer_button: PointerButton = PointerButton.LEFT, clicks: int = 1
) -> Forwarded:
    return Forwarded(
        {
            "kind": "tap",
            "point": list(point),
            "button": pointer_button.value,
            "clicks": clicks,
        },
        PointerTap(DriverPoint(*point), pointer_button, clicks),
    )


def panned(point: Pair, phase: PanPhase, delta: Pair) -> Forwarded:
    return Forwarded(
        {
            "kind": "pan",
            "point": list(point),
            "phase": phase.value,
            "delta": list(delta),
        },
        PanGesture(DriverPoint(*point), phase, DriverPoint(*delta)),
    )


def wheeled(point: Pair, delta: Pair) -> Forwarded:
    return Forwarded(
        {"kind": "wheel", "point": list(point), "delta": list(delta)},
        WheelTurn(DriverPoint(*point), DriverPoint(*delta)),
    )


VIEWER_SEQUENCES: tuple[tuple[str, Json, bool, tuple[Forwarded, ...]], ...] = (
    (
        "pointer-input-lands-on-the-screen-point-the-viewer-shows",
        SCROLLED,
        False,
        (
            moved((10.0, 20.0)),
            pressed((10.0, 20.0), PointerButton.LEFT, True),
            pressed((10.0, 20.0), PointerButton.LEFT, False),
            wheeled((30.0, 40.0), (0.0, 120.0)),
        ),
    ),
    (
        "a-path-moves-through-every-point-at-its-offset",
        SCROLLED,
        False,
        (
            pathed(
                ((10.0, 20.0), 1000.0),
                ((12.0, 24.5), 1008.0),
                ((12.1, 24.6), 1016.25),
                ((40.0, 60.0), 1012.0),
                ((900.0, 700.0), 1050.5),
            ),
        ),
    ),
    (
        "a-press-away-from-the-pointer-glides-there-first",
        SCROLLED,
        False,
        (
            moved((300.0, 200.0)),
            pressed((40.0, 30.0), PointerButton.RIGHT, True),
            pressed((40.0, 30.0), PointerButton.RIGHT, False),
        ),
    ),
    (
        "a-tap-glides-to-its-point-then-presses-and-releases",
        SCROLLED,
        False,
        (tapped((40.5, 30.0)),),
    ),
    (
        "a-tap-after-its-aim-presses-without-gliding-again",
        SCROLLED,
        False,
        (moved((300.0, 200.0)), aimed_at((40.5, 30.0)), tapped((40.5, 30.0))),
    ),
    (
        "an-aim-at-the-pointer-sends-nothing",
        SCROLLED,
        False,
        (moved((40.0, 30.0)), aimed_at((40.0, 30.0))),
    ),
    (
        "a-double-tap-presses-again-where-the-first-tap-left-off",
        SCROLLED,
        False,
        (
            tapped((40.5, 30.0)),
            tapped((40.5, 30.0), clicks=2),
            tapped((40.5, 30.0), PointerButton.RIGHT, 2),
            tapped((400.0, 300.0), PointerButton.MIDDLE, 3),
        ),
    ),
    (
        "points-past-the-frame-edge-stay-inside-the-viewport",
        SCROLLED,
        False,
        (moved((-5.0, 9000.0)), tapped((5000.0, -1.0))),
    ),
    (
        "a-pan-reaches-its-finger-then-scrolls-there",
        DESKTOP,
        False,
        (
            moved((300.0, 200.0)),
            panned((640.0, 360.0), PanPhase.BEGIN, (0.0, 0.0)),
            panned((640.0, 350.0), PanPhase.UPDATE, (0.0, -10.0)),
            panned((641.5, 320.0), PanPhase.UPDATE, (1.5, -30.0)),
            panned((641.5, 320.0), PanPhase.END, (0.0, 0.0)),
        ),
    ),
    (
        "a-pan-the-page-scrolls-alike-runs-at-the-pointer",
        DESKTOP,
        True,
        (
            moved((300.0, 200.0)),
            panned((640.0, 360.0), PanPhase.BEGIN, (0.0, 0.0)),
            panned((640.0, 350.0), PanPhase.UPDATE, (0.0, -10.0)),
            panned((640.0, 350.0), PanPhase.END, (0.0, 0.0)),
            panned((100.0, 100.0), PanPhase.UPDATE, (0.0, 4.0)),
        ),
    ),
    (
        "a-first-pan-with-no-pointer-runs-at-the-finger",
        DESKTOP,
        True,
        (
            panned((640.0, 360.0), PanPhase.BEGIN, (0.0, 0.0)),
            panned((640.0, 350.0), PanPhase.END, (0.0, -10.0)),
        ),
    ),
)


def forwarded(
    planner: Planner, event: ForwardedInput
) -> Coroutine[object, object, None]:
    async def run() -> None:
        await planner.forward_input(TAB, event)
        aim = planner._streams.aims.get(TAB)
        if aim is not None:
            await aim.run

    return run()


def viewer() -> list[Json]:
    cases: list[Json] = []
    for name, view, alike, sequence in VIEWER_SEQUENCES:
        rng = RecordedDraws(name)
        planner = Planner(rng)
        planner.view = view_reply(view)
        planner.alike = alike
        events: list[Json] = []
        for each in sequence:
            known = planner._input.pointers.get(TAB)
            anchor = planner._streams.pans.get(TAB)
            at_instant(planner.instant, forwarded(planner, each.event))
            if (
                isinstance(each.event, PanGesture)
                and each.event.phase is PanPhase.BEGIN
            ):
                anchor = planner._streams.pans.get(TAB)
            events.append(
                {
                    "event": each.recorded,
                    "known": optional_xy(known),
                    "anchor": optional_xy(anchor),
                    "draws": rng.draws,
                    "runs": planner.taken_runs(),
                    "pointer": optional_xy(planner._input.pointers.get(TAB)),
                }
            )
            rng.draws = []
        cases.append({"name": name, "view": view, "events": events})
    return cases


def percentile(ordered: Sequence[float], share: float) -> float:
    return ordered[math.ceil(share * len(ordered)) - 1]


def paces() -> list[Json]:
    recorded: list[Json] = []
    for name, pace in PACES.items():
        rng = random.Random(f"{PACE_SEED}:{name}")
        drawn = sorted(pace.sample(rng) for _ in range(PACE_SAMPLES))
        shape = NormalDist(math.log(pace.median), pace.spread)
        recorded.append(
            {
                "name": name,
                "median": pace.median,
                "spread": pace.spread,
                "low": pace.low,
                "high": pace.high,
                "drawn": {
                    "count": PACE_SAMPLES,
                    "mean": math.fsum(drawn) / PACE_SAMPLES,
                    **{
                        label: percentile(drawn, share)
                        for label, share in PERCENTILES.items()
                    },
                },
                "exact": {
                    "mean": pace.mean,
                    **{
                        label: min(
                            pace.high, max(pace.low, math.exp(shape.inv_cdf(share)))
                        )
                        for label, share in PERCENTILES.items()
                    },
                },
            }
        )
    return recorded


FILES: Mapping[str, Callable[[], object]] = {
    "geometry.json": geometry,
    "aims.json": aims,
    "plans.json": plans,
    "wheels.json": wheels,
    "timing.json": timing,
    "viewer.json": viewer,
    "paces.json": paces,
}


def rendered(build: Callable[[], object]) -> str:
    return json.dumps(build(), indent=1, ensure_ascii=False) + "\n"


def differences(recorded: object, produced: object, where: str = "") -> Iterator[str]:
    if isinstance(recorded, dict) and isinstance(produced, dict):
        entries = cast("dict[str, object]", recorded)
        others = cast("dict[str, object]", produced)
        if entries.keys() != others.keys():
            yield f"{where}: keys {sorted(entries)} became {sorted(others)}"
            return
        for name, value in entries.items():
            yield from differences(value, others[name], f"{where}/{name}")
    elif isinstance(recorded, list) and isinstance(produced, list):
        items = cast("list[object]", recorded)
        others_listed = cast("list[object]", produced)
        if len(items) != len(others_listed):
            yield f"{where}: {len(items)} entries became {len(others_listed)}"
            return
        for index, (item, other) in enumerate(zip(items, others_listed, strict=True)):
            yield from differences(item, other, f"{where}/{index}")
    elif (
        isinstance(recorded, float)
        and isinstance(produced, float)
        and math.isclose(
            recorded,
            produced,
            rel_tol=FLOAT_RELATIVE_TOLERANCE,
            abs_tol=FLOAT_ABSOLUTE_TOLERANCE,
        )
    ):
        return
    elif type(recorded) is not type(produced) or recorded != produced:
        yield f"{where}: {recorded!r} became {produced!r}"


class PlanVectorTests(unittest.TestCase):
    def test_the_recorded_vectors_are_what_the_python_planner_produces(self) -> None:
        for name, build in FILES.items():
            path = VECTORS_DIRECTORY / name
            with self.subTest(file=name), engine_deadline(None):
                text = rendered(build)
                if os.environ.get(WRITE_VARIABLE) == "1":
                    VECTORS_DIRECTORY.mkdir(parents=True, exist_ok=True)
                    path.write_text(text, encoding="utf-8")
                self.assertEqual(
                    [],
                    list(
                        differences(
                            json.loads(path.read_text(encoding="utf-8")),
                            json.loads(text),
                        )
                    )[:5],
                    f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run "
                    "python -m unittest tests.test_firefox_plan_vectors",
                )

    def test_no_other_file_sits_beside_the_vectors(self) -> None:
        self.assertEqual(
            sorted(FILES), sorted(path.name for path in VECTORS_DIRECTORY.iterdir())
        )

    def test_names_are_unique(self) -> None:
        named = [
            *(name for name, _ in PLAN_SCRIPTS),
            *(name for name, _ in PRESS_SPACINGS),
            *(name for name, _ in WATCHED_CLICKS),
            *(name for name, _, _ in READY_GRACES),
            *(name for name, _, _, _ in PACED_PLANS),
            *(name for name, _, _, _ in VIEWER_SEQUENCES),
            *(name for name, _, _ in CLEAR_AREAS),
        ]
        self.assertEqual(len(named), len(set(named)))

    def test_every_step_and_draw_kind_is_recorded(self) -> None:
        text = "".join(rendered(build) for build in FILES.values())
        for kind in STEP_KINDS | DRAW_KINDS:
            with self.subTest(kind=kind):
                self.assertIn(f'"kind": "{kind}"', text)

    def test_each_recorded_pace_sample_stands_for_its_distribution(self) -> None:
        for pace in cast("list[dict[str, object]]", paces()):
            drawn = cast("dict[str, float]", pace["drawn"])
            for label, exact in cast("dict[str, float]", pace["exact"]).items():
                with self.subTest(pace=pace["name"], figure=label):
                    self.assertLessEqual(
                        abs(drawn[label] - exact) / exact, PACE_SAMPLE_TOLERANCE
                    )

    def test_the_tied_glide_has_half_a_move_to_round(self) -> None:
        (start, end, aim_width) = GLIDE_TIE
        timed, pathed_by = RecordedDraws("timed"), RecordedDraws("pathed")
        timed.forced.append(GLIDE_TIE_TEMPO)
        pathed_by.forced.append(GLIDE_TIE_TEMPO)
        seconds = glide_seconds(math.dist(start, end), aim_width, timed)
        self.assertEqual(GLIDE_TIE_MOVES, seconds * 1000 / POINTER_SPACING_MS)
        path = glide_path(Point(*start), Point(*end), pathed_by, aim_width)
        self.assertEqual(round(GLIDE_TIE_MOVES), len(path))

    def test_the_plan_filled_exactly_is_split_where_it_fills(self) -> None:
        (filled,) = (
            case
            for case in paced()
            if "exactly-the-budget" in cast("str", case["name"])
        )
        first, _ = cast("list[dict[str, float]]", filled["plans"])
        self.assertEqual(filled["budget_ms"], first["admitted_ms"])

    def test_a_float_in_the_last_place_is_no_difference_but_a_step_time_is(
        self,
    ) -> None:
        self.assertEqual([], list(differences({"x": [0.1 + 0.2]}, {"x": [0.3]})))
        self.assertEqual(
            ["/steps/0/at: 7.812 became 7.813"],
            list(differences({"steps": [{"at": 7.812}]}, {"steps": [{"at": 7.813}]})),
        )
        self.assertEqual(
            ["/dy: 0 became 0.0"], list(differences({"dy": 0}, {"dy": 0.0}))
        )


if __name__ == "__main__":
    unittest.main()
