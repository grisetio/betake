from __future__ import annotations

import contextlib
import math
import time
from collections.abc import Callable, Iterator
from dataclasses import dataclass, field
from typing import Any, Final

from benchmark.viewbench import strips
from benchmark.viewbench.analysis import SEQ_MODULUS, targets_of
from benchmark.viewbench.fixture_server import PageLog
from benchmark.viewbench.load import Gate, load_average, wait_until_quiet
from benchmark.viewbench.metrics import decode_levels
from benchmark.viewbench.stack import Stack
from benchmark.viewbench.viewer import Viewer, eased_path, linear_path

TAP_PAIRS: Final = (
    ("link16", "link16b"),
    ("item1", "item2"),
    ("button36", "button36b"),
    ("icon44", "icon44b"),
    ("check16", "check16b"),
)
TAP_ROUNDS: Final = 2
DRAGS: Final = 10
FLINGS: Final = 5
DRAG_PX: Final = 300.0
DRAG_SECONDS: Final = 0.4
DRAG_HOLD_SECONDS: Final = 0.3
FLING_SECONDS: Final = 0.12
GESTURE_HZ: Final = 90.0
TYPED: Final = "viewbenchtypingsampl"
PHONE_KEYS_PER_SECOND: Final = 5.0
DESKTOP_KEYS_PER_SECOND: Final = 8.0
SHIFTED_INDEX: Final = 4
IDLE_SECONDS: Final = 15.0
RELOADS: Final = 4
SHARPNESS_ROUNDS: Final = 5
WHEEL_BURSTS: Final = 5
NOTCH_BURSTS: Final = 5
QUIET_MS: Final = 700.0


@dataclass
class Pace:
    completion_seconds: float
    settle_seconds: float

    @classmethod
    def of(cls, network: str) -> Pace:
        if network == "horrible":
            return cls(40.0, 3.0)
        if network == "mobile":
            return cls(15.0, 1.5)
        return cls(10.0, 1.0)


@dataclass
class Session:
    stack: Stack
    viewer: Viewer
    layout: dict[str, Any]
    pace: Pace
    navigations: list[float] = field(default_factory=list)
    marks: dict[str, list[dict[str, Any]]] = field(default_factory=dict)
    notes: list[str] = field(default_factory=list)
    scenario_gate: Gate | None = None
    scenarios: list[dict[str, Any]] = field(default_factory=list)

    @contextlib.contextmanager
    def scenario(self, name: str) -> Iterator[None]:
        gate = (
            wait_until_quiet(self.scenario_gate, self._sample_while_waiting)
            if self.scenario_gate
            else None
        )
        entry: dict[str, Any] = {
            "name": name,
            "gate": gate.as_json() if gate else None,
            "start": now_ms(),
            "load_start": load_average(),
        }
        self.scenarios.append(entry)
        try:
            yield
        finally:
            entry["end"] = now_ms()
            entry["load_end"] = load_average()

    def _sample_while_waiting(self) -> float:
        self.viewer.drain()
        return load_average()[0]

    @property
    def log(self) -> PageLog:
        return self.stack.fixture.log

    def mark(self, group: str, **values: Any) -> dict[str, Any]:
        entry = dict(values)
        self.marks.setdefault(group, []).append(entry)
        return entry


def now_ms() -> float:
    return time.time() * 1000


def wait_for(test: Callable[[], bool], seconds: float, poll: float = 0.05) -> bool:
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if test():
            return True
        time.sleep(poll)
    return test()


def wait_quiet(log: PageLog, kinds: set[str], quiet_ms: float, seconds: float) -> bool:
    def quiet() -> bool:
        latest = max(
            (
                float(entry["t"])
                for entry in log.entries()[-400:]
                if entry.get("k") in kinds
            ),
            default=0.0,
        )
        return now_ms() - latest > quiet_ms

    return wait_for(quiet, seconds, 0.1)


def latest_event_value(viewer: Viewer) -> int | None:
    viewer.drain()
    frames = viewer.recording.data["frames"][-20:]
    for record in reversed(frames):
        value = decode_levels(record.get("lv"), 3, strips.CELLS)[2]
        if value is not None:
            return value
    return None


def wait_photon_seq(session: Session, seq: int, seconds: float) -> bool:
    def shown() -> bool:
        value = latest_event_value(session.viewer)
        return (
            value is not None
            and (strips.event_fields(value)[0] - seq) % SEQ_MODULUS < SEQ_MODULUS // 2
        )

    return wait_for(shown, seconds, 0.15)


def wait_connected(session: Session, seconds: float) -> bool:
    frames = session.viewer.recording.data["frames"]
    known = len(frames)

    def connected() -> bool:
        session.viewer.drain()
        return (
            session.viewer.status_text().startswith("Connected") and len(frames) > known
        )

    return wait_for(connected, seconds, 0.2) and wait_for(
        lambda: session.viewer.geometry() is not None, seconds, 0.2
    )


def connect(session: Session, link: str, reloads: int = RELOADS) -> None:
    session.navigations.append(session.viewer.open(link))
    if not wait_connected(session, session.pace.completion_seconds * 3):
        session.notes.append("the first connect did not reach Connected with video")
    for _ in range(reloads):
        time.sleep(1.0)
        session.navigations.append(session.viewer.reload())
        if not wait_connected(session, session.pace.completion_seconds * 3):
            session.notes.append("a reload did not reach Connected with video")
    time.sleep(1.0)


def idle(session: Session, seconds: float = IDLE_SECONDS) -> None:
    session.viewer.drain()
    start = now_ms()
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        time.sleep(1.0)
        session.viewer.drain()
    session.mark("idle", start=start, end=now_ms())


def tap_order() -> list[tuple[str, bool]]:
    order: list[tuple[str, bool]] = []
    for round_index in range(TAP_ROUNDS):
        for far, near in TAP_PAIRS if round_index % 2 == 0 else reversed(TAP_PAIRS):
            order += [(far, False), (near, True)]
    return order


def _last_click_seq(log: PageLog, after: float) -> int | None:
    for entry in reversed(log.entries()):
        if float(entry.get("t", 0)) < after:
            return None
        if entry.get("k") == "click":
            return int(entry["seq"])
    return None


def _current_pointer(session: Session) -> tuple[float, float]:
    stage = session.viewer.stage()
    return session.marks.get(
        "_pointer",
        [{"at": (stage.left + stage.width / 2, stage.top + stage.height / 2)}],
    )[-1]["at"]


def _move_mouse_to(
    session: Session, point: tuple[float, float], seconds: float
) -> None:
    start = _current_pointer(session)
    steps = max(2, round(seconds * GESTURE_HZ))
    session.viewer.mouse_path(eased_path(start, point, steps), GESTURE_HZ)
    session.marks.setdefault("_pointer", []).append({"at": point})


def tap_targets(
    session: Session, order: list[tuple[str, bool]] | None = None, group: str = "taps"
) -> None:
    targets = targets_of(session.layout)
    touch = session.viewer.device.touch
    for index, (name, near) in enumerate(order or tap_order()):
        target = targets[name]
        intended = target.centre
        point = session.viewer.page_to_viewer(*intended)
        session.viewer.drain()
        start = now_ms()
        if touch:
            session.viewer.tap(point)
        else:
            _move_mouse_to(session, point, 0.2 + 0.2 * ((index * 7919) % 100) / 100)
            session.viewer.click(point)
        entry = session.mark(
            group,
            target=name,
            target_id=target.ident,
            near=near,
            intended=intended,
            viewer_point=point,
            start=start,
            end=start,
        )
        clicked = wait_for(
            lambda start=start: _last_click_seq(session.log, start) is not None,
            session.pace.completion_seconds,
            0.05,
        )
        seq = _last_click_seq(session.log, start)
        if clicked and seq is not None:
            wait_photon_seq(session, seq, session.pace.completion_seconds)
        else:
            entry["timed_out"] = True
        time.sleep(0.3)
        entry["end"] = now_ms()
        session.viewer.drain()


def _surface_point(session: Session, fx: float, fy: float) -> tuple[float, float]:
    box = session.viewer.page.evaluate(
        "() => { const b = document.getElementById('surface').getBoundingClientRect(); return [b.left, b.top, b.width, b.height]; }"
    )
    return box[0] + box[2] * fx, box[1] + box[3] * fy


def pans(session: Session, drags: int = DRAGS, flings: int = FLINGS) -> None:
    for index in range(drags + flings):
        kind = "drag" if index < drags else "fling"
        seconds = DRAG_SECONDS if kind == "drag" else FLING_SECONDS
        start_point = _surface_point(session, 0.5, 0.85)
        steps = max(2, round(seconds * GESTURE_HZ))
        path = linear_path(
            start_point, (start_point[0], start_point[1] - DRAG_PX), steps
        )
        session.viewer.drain()
        start = now_ms()
        hold = DRAG_HOLD_SECONDS if kind == "drag" else 0.0
        session.viewer.drag(path, GESTURE_HZ, hold)
        lift = now_ms()
        wait_quiet(
            session.log, {"scroll", "wheel"}, QUIET_MS, session.pace.completion_seconds
        )
        time.sleep(session.pace.settle_seconds)
        session.mark(
            "pans", kind=kind, start=start, lift=lift, end=now_ms(), hold_ms=hold * 1000
        )
        session.viewer.drain()


def sharpness(session: Session, rounds: int = SHARPNESS_ROUNDS) -> None:
    touch = session.viewer.device.touch
    session.stack.fixture.animate = False
    time.sleep(1.0)
    try:
        _sharpness_rounds(session, touch, rounds)
    finally:
        session.stack.fixture.animate = True


def _sharpness_rounds(session: Session, touch: bool, rounds: int) -> None:
    for _ in range(rounds):
        session.viewer.drain()
        start = now_ms()
        if touch:
            start_point = _surface_point(session, 0.5, 0.85)
            path = linear_path(
                start_point,
                (start_point[0], start_point[1] - DRAG_PX / 2),
                round(DRAG_SECONDS * GESTURE_HZ),
            )
            session.viewer.drag(path, GESTURE_HZ, DRAG_HOLD_SECONDS)
        else:
            point = _surface_point(session, 0.5, 0.5)
            session.viewer.wheel_burst(point, [12.0] * 20, 60.0)
        lift = now_ms()
        time.sleep(0.05)
        tap_point = _surface_point(session, 0.3, 0.6)
        if touch:
            session.viewer.tap(tap_point)
        else:
            session.viewer.mouse("mouseMoved", tap_point)
            session.viewer.click(tap_point)
        wait_quiet(
            session.log,
            {"scroll", "wheel", "click"},
            QUIET_MS,
            session.pace.completion_seconds,
        )
        time.sleep(session.pace.settle_seconds + 1.0)
        session.mark("sharpness", start=start, lift=lift, end=now_ms())
        session.viewer.drain()


def typing(session: Session) -> None:
    targets = targets_of(session.layout)
    field_point = session.viewer.page_to_viewer(*targets["field"].centre)
    touch = session.viewer.device.touch
    before = session.log.latest("input")
    length = int(before.get("length", 0)) if before else 0
    if touch:
        session.viewer.tap(field_point)
        wait_for(
            lambda: session.log.latest("click") is not None,
            session.pace.completion_seconds,
        )
        time.sleep(1.0)
        keyboard = session.viewer.page.evaluate(
            "() => { const b = document.getElementById('keyboard').getBoundingClientRect(); return [b.left + b.width / 2, b.top + b.height / 2]; }"
        )
        session.viewer.tap((keyboard[0], keyboard[1]))
        time.sleep(0.5)
        if not session.viewer.page.evaluate("document.activeElement.id === 'keys'"):
            session.notes.append(
                "the Keyboard button did not focus the key field; focused it directly"
            )
            session.viewer.page.evaluate("document.getElementById('keys').focus()")
        time.sleep(1.0)
    else:
        _move_mouse_to(session, field_point, 0.3)
        session.viewer.click(field_point)
        wait_for(
            lambda: session.log.latest("click") is not None,
            session.pace.completion_seconds,
        )
        time.sleep(1.0)
    rate = PHONE_KEYS_PER_SECOND if touch else DESKTOP_KEYS_PER_SECOND
    began = time.perf_counter()
    for index, character in enumerate(TYPED):
        target = began + index / rate
        while time.perf_counter() < target:
            time.sleep(0.001)
        start = now_ms()
        shifted = not touch and index == SHIFTED_INDEX
        typed = character.upper() if shifted else character
        if touch:
            session.viewer.android_type(typed)
        else:
            session.viewer.type_key(typed, shift=shifted)
        session.mark(
            "typing",
            char=typed,
            length=length + index + 1,
            start=start,
            end=start + 1000 / rate + 5,
        )
    wait_for(
        lambda: (
            (session.log.latest("input") or {}).get("length", 0) >= length + len(TYPED)
        ),
        session.pace.completion_seconds * 2,
    )
    time.sleep(session.pace.settle_seconds + 1.0)
    for entry in session.marks.get("typing", []):
        entry["end"] = max(entry["end"], entry["start"] + 1000 / rate)
    session.viewer.drain()
    blur = _surface_point(session, 0.5, 0.97)
    if touch:
        session.viewer.page.evaluate("document.getElementById('keys').blur()")
    else:
        session.viewer.click(blur)
    time.sleep(0.5)


def pointer_tracking(session: Session, seconds: float = 2.0) -> None:
    stage = session.viewer.stage()
    cx, cy = stage.left + stage.width / 2, stage.top + stage.height * 0.55
    rx, ry = stage.width * 0.25, stage.height * 0.2
    steps = round(seconds * GESTURE_HZ)
    path = [
        (
            cx + rx * math.sin(2 * math.pi * i / steps),
            cy + ry * math.sin(4 * math.pi * i / steps),
        )
        for i in range(steps + 1)
    ]
    _move_mouse_to(session, path[0], 0.2)
    time.sleep(0.5)
    session.viewer.drain()
    start = now_ms()
    session.viewer.mouse_path(path, GESTURE_HZ)
    end = now_ms()
    session.marks.setdefault("_pointer", []).append({"at": path[-1]})
    wait_quiet(session.log, {"mousemove"}, QUIET_MS, session.pace.completion_seconds)
    session.mark("pointer", start=start, end=end)
    session.viewer.drain()


def mouse_drag(session: Session) -> None:
    pad = targets_of(session.layout)["dragpad"]
    a = session.viewer.page_to_viewer(pad.x + 40, pad.y + pad.height / 2)
    b = (a[0] + DRAG_PX, a[1])
    _move_mouse_to(session, a, 0.3)
    time.sleep(0.3)
    session.viewer.drain()
    start = now_ms()
    session.viewer.mouse("mousePressed", a, button="left", buttons=1, clickCount=1)
    session.viewer.mouse_path(
        linear_path(a, b, round(DRAG_SECONDS * GESTURE_HZ)), GESTURE_HZ, buttons=1
    )
    session.viewer.mouse("mouseReleased", b, button="left", buttons=0, clickCount=1)
    end = now_ms()
    session.marks.setdefault("_pointer", []).append({"at": b})
    wait_quiet(
        session.log, {"mousemove", "mouseup"}, QUIET_MS, session.pace.completion_seconds
    )
    time.sleep(session.pace.settle_seconds)
    session.mark("mouse_drag", start=start, end=end)
    session.viewer.drain()


def wheel_scroll(
    session: Session, bursts: int = WHEEL_BURSTS, notches: int = NOTCH_BURSTS
) -> None:
    point = _surface_point(session, 0.5, 0.6)
    session.viewer.mouse("mouseMoved", point)
    for index in range(bursts + notches):
        kind = "trackpad" if index < bursts else "notched"
        session.viewer.drain()
        start = now_ms()
        if kind == "trackpad":
            deltas = [4 + 8 * math.sin(math.pi * step / 60) for step in range(60)]
            session.viewer.wheel_burst(point, deltas, 60.0)
        else:
            session.viewer.wheel_burst(point, [100.0] * 3, 1 / 0.12)
        last = now_ms()
        wait_quiet(
            session.log, {"scroll", "wheel"}, QUIET_MS, session.pace.completion_seconds
        )
        time.sleep(session.pace.settle_seconds)
        session.mark("wheel", kind=kind, start=start, lift=last, end=now_ms())
        session.viewer.drain()
