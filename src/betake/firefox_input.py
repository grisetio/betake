from __future__ import annotations

import asyncio
import contextlib
import functools
import itertools
import math
import random
import time
from collections.abc import AsyncIterator, Awaitable, Callable, Mapping, Sequence
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Final, NamedTuple, cast

from .challenge_input import (
    APPROACH_DISTANCE,
    PRESS_DELAY_SECONDS,
    SETTLE_DELAY_SECONDS,
    TARGET_MARGIN,
    WIDGET_FRAME_URL,
    WIDGET_READY_DELAY_SECONDS,
    Point,
    widget_checkbox_box,
)
from .date_keys import SEGMENTED_TYPES, SegmentFacts, segment_keys
from .deadlines import (
    DeadlineClock,
    DeadlineExpired,
    EventLoopClock,
    engine_deadline_paused,
    engine_timeout_ms,
)
from .driver import (
    COVERED_REF_DETAIL,
    FIXED_OUT_OF_VIEW_DETAIL,
    UNREADY_DETAILS,
    UNROUTED_SCROLL_DETAIL,
    DriverBox,
    DriverPoint,
    DriverScroll,
    ScrollDirection,
    ScrollStop,
    VisibleInputMarker,
    drop_outside_after_scroll,
    invalid_target,
    unready_target,
)
from .firefox_channel import DROPDOWN_CLOSED_DETAIL
from .firefox_install import MACOS, FirefoxPlatform, firefox_platform
from .firefox_page import FirefoxTarget
from .protocol import ProtocolError
from .protocol.errors import BROWSER_CRASHED, STALE_REF
from .registry import TARGET_READY_GRACE_MS

POINTER_SPACING_MS: Final = 8.0
GLIDE_BASE_SECONDS: Final = 0.1
GLIDE_SECONDS_PER_BIT: Final = 0.1
GLIDE_LIMITS_SECONDS: Final = (0.12, 1.2)
GLIDE_TEMPO: Final = (0.85, 1.15)
GLIDE_BEND: Final = 0.2
GLIDE_BEND_LIMIT_PX: Final = 80.0
GLIDE_AIM_WIDTH_PX: Final = 20.0
DRAG_HOLD_SECONDS: Final = (0.55, 0.75)
DRAG_DROP_PAUSE_SECONDS: Final = (0.2, 0.35)
DROPDOWN_OPEN_SECONDS: Final = 2.0
DROPDOWN_COMMIT_SECONDS: Final = 2.0
DROPDOWN_KEY_BURST: Final = 40
DROPDOWN_EDGE_SAVING: Final = 8
DROPDOWN_TYPEAHEAD_SAVING: Final = 4
WAIT_POLL_SECONDS: Final = 0.05
COVERED_KIND: Final = "uncovered"
REVEAL_ROUNDS: Final = 8
TAB_LIMIT: Final = 24
DOUBLE_CLICK_SECONDS: Final = 0.5
DOUBLE_CLICK_JITTER_SECONDS: Final = (0.05, 0.3)
DOUBLE_CLICK_RADIUS_PX: Final = 12.0
SAME_POINT_PX: Final = 0.5
SCROLL_BUDGET_SECONDS: Final = 4.0
SCROLL_EVENTS_PER_BURST: Final = 24
SCROLL_STEP_PX: Final = 100.0
SCROLL_STEP_VIEW_SHARE: Final = 0.8
SCROLL_STEP_JITTER: Final = (0.75, 1.25)
SCROLL_EVENT_GAP_SECONDS: Final = (0.016, 0.045)
SCROLL_FLICK_EVENTS: Final = (5, 9)
SCROLL_FLICK_PAUSE_SECONDS: Final = (0.12, 0.26)
SCROLL_POLL_SECONDS: Final = 0.025
SCROLL_QUIET_SECONDS: Final = 0.12
SCROLL_PATIENCE_SECONDS: Final = 1.0
SCROLL_SETTLE_MAX_SECONDS: Final = 2.0
SCROLL_ROOM_TOLERANCE_PX: Final = 1.0
SCROLL_TOLERANCE_PX: Final = 1.0
WHEEL_LEAD_SECONDS: Final = (0.12, 0.25)
WHEEL_TRANSACTION_SECONDS: Final = 1.5
PLAN_ADMIT_FACTOR: Final = 1.1
PLAN_ADMIT_MARGIN_MS: Final = 250.0
PASTE_SETTLE_MS: Final = 2000.0
FRAME_STATES: Final = frozenset({"stable"})
POINTER_STATES: Final = ("visible", "enabled", "stable")
HOVER_STATES: Final = ("visible", "stable")
ENABLED_STATES: Final = ("visible", "enabled")
EDITABLE_STATES: Final = ("visible", "enabled", "editable", "stable")
INVALID_CHECK_DETAIL: Final = "check and uncheck require a checkbox or radio button"
INVALID_SELECT_DETAIL: Final = "select requires a native <select> element"
UNCHANGED_CHOICE_DETAIL: Final = "the choice did not change"
MISSING_OPTION_DETAIL: Final = (
    "the select has no enabled option with this value or label"
)
DROPDOWN_UNOPENED_DETAIL: Final = "the select's dropdown did not open"
DROPDOWN_MISSED_DETAIL: Final = (
    "the dropdown highlighted a different option, so it was closed without choosing"
)
NO_PAGE_SCROLL_POINT: Final = (
    "page has no visible point routed to the document scroller"
)
UNREACHABLE_DETAIL: Final = "the element cannot be reached by keyboard; click it first"
UNTYPABLE_TARGET_DETAIL: Final = (
    "type and fill need a text field, text area, editable element, "
    "or date or time input"
)
FOCUS_LEFT_PAGE_DETAIL: Final = (
    "Tab moved focus out of the page before reaching the element"
)
FOCUS_MISSED_DETAIL: Final = (
    "the click did not focus the field, so no keys were sent; "
    "run look again and click the field itself"
)
FOCUS_KEPT_DETAIL: Final = (
    "the click left focus on a field that already had it, so no keys were sent; "
    "run look again and act on the focused field"
)
BROWSER_CHORD_DETAIL: Final = (
    "{key} is not an editing or caret key; the browser would handle it, not the page"
)
SHIFTED_CHORD_DETAIL: Final = (
    "{key} needs Shift on a US keyboard; "
    "add Shift to the chord, as in {command}+Shift+z"
)
POINT_OUTSIDE_DETAIL: Final = "the point is outside the ref"
OUTSIDE_VIEW_DETAIL: Final = (
    "the click point is outside the viewport even with the ref scrolled into view; "
    "choose a point in the part of the ref that fits on screen"
)
SCROLLED_SINCE_LOOK_DETAIL: Final = "the page scrolled since look; run look again"
OUTSIDE_LOOK_DETAIL: Final = "the point is outside the look image"
NOTHING_HELD_DETAIL: Final = "no drag holds the button; drag --hold starts one"
LEAVES_VIEW_DETAIL: Final = "the drag would leave the viewport"
PAGE_WHEEL_MISROUTED: Final = "page wheel did not reach the document scroller"
CROWDED_LABEL_DETAIL: Final = (
    "the control's label is covered by links or other controls inside it, "
    "so pressing the label would press one of them instead"
)
CHOICE_AVOID_MARGIN_PX: Final = 2.0
CHOICE_MIN_SIDE_PX: Final = 2.0


@dataclass(frozen=True, slots=True)
class Pace:
    median: float
    spread: float
    low: float
    high: float

    def sample(self, rng: random.Random) -> float:
        drawn = rng.lognormvariate(math.log(self.median), self.spread)
        return min(self.high, max(self.low, drawn))


KEY_HOLD: Final = Pace(median=0.085, spread=0.25, low=0.045, high=0.16)
KEY_GAP: Final = Pace(median=0.07, spread=0.5, low=0.02, high=0.4)
CHORD_STAGGER: Final = Pace(median=0.05, spread=0.3, low=0.025, high=0.1)
PAUSE_BEFORE_KEYS: Final = Pace(median=0.25, spread=0.3, low=0.12, high=0.5)
CLEAR_KEY: Final = "Backspace"
MODIFIER_KEYS: Final = frozenset({"Shift", "Control", "Alt", "Meta"})
ARROW_KEYS: Final = frozenset({"ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"})
PAGE_KEYS: Final = frozenset({"Home", "End", "PageUp", "PageDown"})
LINE_END_KEYS: Final = frozenset({"Home", "End"})
DELETE_KEYS: Final = frozenset({"Backspace", "Delete"})
VERTICAL_KEYS: Final = frozenset({"ArrowUp", "ArrowDown"})
EDIT_COMMANDS: Final = frozenset({"a", "z", "c", "x"})
UNMODIFIED_SAFE_KEYS: Final[Mapping[frozenset[str], frozenset[str]]] = {
    frozenset(): frozenset({"Tab", "Enter", "Escape", " "})
    | ARROW_KEYS
    | PAGE_KEYS
    | DELETE_KEYS,
    frozenset({"Shift"}): frozenset({"Tab", "Enter", " "})
    | ARROW_KEYS
    | PAGE_KEYS
    | DELETE_KEYS,
}


@dataclass(frozen=True)
class EditingKeys:
    command: str
    to_end: tuple[str, str]
    page_safe: Mapping[frozenset[str], frozenset[str]]

    @property
    def select_all(self) -> tuple[str, str]:
        return (self.command, "a")

    @property
    def paste(self) -> tuple[str, str]:
        return (self.command, "v")

    @property
    def clear_segments(self) -> tuple[str, str]:
        return (self.command, CLEAR_KEY)

    @property
    def shift_named_with(self) -> frozenset[str]:
        return frozenset({self.command, "Alt"})


MACOS_EDITING: Final = EditingKeys(
    command="Meta",
    to_end=("Meta", "ArrowDown"),
    page_safe={
        **UNMODIFIED_SAFE_KEYS,
        frozenset({"Meta"}): EDIT_COMMANDS | VERTICAL_KEYS | DELETE_KEYS,
        frozenset({"Meta", "Shift"}): frozenset({"z"}) | VERTICAL_KEYS,
        frozenset({"Alt"}): ARROW_KEYS | DELETE_KEYS,
        frozenset({"Alt", "Shift"}): ARROW_KEYS,
    },
)
LINUX_EDITING: Final = EditingKeys(
    command="Control",
    to_end=("Control", "End"),
    page_safe={
        **UNMODIFIED_SAFE_KEYS,
        frozenset({"Control"}): EDIT_COMMANDS
        | ARROW_KEYS
        | LINE_END_KEYS
        | DELETE_KEYS,
        frozenset({"Control", "Shift"}): frozenset({"z"}) | ARROW_KEYS | LINE_END_KEYS,
    },
)


def editing_keys(platform: FirefoxPlatform) -> EditingKeys:
    return MACOS_EDITING if platform is MACOS else LINUX_EDITING


EDITING: Final = editing_keys(firefox_platform())
TYPABLE_MODIFIERS: Final = (frozenset(), frozenset({"Shift"}))


class Key(NamedTuple):
    key: str
    code: str
    key_code: int
    location: int = 0
    shift: bool = False


NAMED_KEYS: Final[Mapping[str, Key]] = {
    "Enter": Key("Enter", "Enter", 13),
    "Tab": Key("Tab", "Tab", 9),
    "Escape": Key("Escape", "Escape", 27),
    "Backspace": Key("Backspace", "Backspace", 8),
    "Delete": Key("Delete", "Delete", 46),
    "Insert": Key("Insert", "Insert", 45),
    "Home": Key("Home", "Home", 36),
    "End": Key("End", "End", 35),
    "PageUp": Key("PageUp", "PageUp", 33),
    "PageDown": Key("PageDown", "PageDown", 34),
    "ArrowLeft": Key("ArrowLeft", "ArrowLeft", 37),
    "ArrowUp": Key("ArrowUp", "ArrowUp", 38),
    "ArrowRight": Key("ArrowRight", "ArrowRight", 39),
    "ArrowDown": Key("ArrowDown", "ArrowDown", 40),
    "Space": Key(" ", "Space", 32),
    "Shift": Key("Shift", "ShiftLeft", 16, 1),
    "Control": Key("Control", "ControlLeft", 17, 1),
    "Alt": Key("Alt", "AltLeft", 18, 1),
    "Meta": Key("Meta", "MetaLeft", 224, 1),
    **{
        f"F{number}": Key(f"F{number}", f"F{number}", 111 + number)
        for number in range(1, 13)
    },
}
KEY_ALIASES: Final[Mapping[str, str]] = {
    "Esc": "Escape",
    "Return": "Enter",
    "Up": "ArrowUp",
    "Down": "ArrowDown",
    "Left": "ArrowLeft",
    "Right": "ArrowRight",
    "Ctrl": "Control",
    "Option": "Alt",
}
PUNCTUATION: Final[Mapping[str, tuple[str, str, int]]] = {
    "-": ("_", "Minus", 173),
    "=": ("+", "Equal", 61),
    "[": ("{", "BracketLeft", 219),
    "]": ("}", "BracketRight", 221),
    "\\": ("|", "Backslash", 220),
    ";": (":", "Semicolon", 59),
    "'": ('"', "Quote", 222),
    ",": ("<", "Comma", 188),
    ".": (">", "Period", 190),
    "/": ("?", "Slash", 191),
    "`": ("~", "Backquote", 192),
}
SHIFTED_DIGITS: Final = ")!@#$%^&*("
SHIFTED: Final[Mapping[str, str]] = {
    **{letter: letter.upper() for letter in "abcdefghijklmnopqrstuvwxyz"},
    **{str(digit): SHIFTED_DIGITS[digit] for digit in range(10)},
    **{plain: shifted for plain, (shifted, _, _) in PUNCTUATION.items()},
}
COMMAND_ALIASES: Final = frozenset({"Cmd", "Command", "ControlOrMeta"})


def _printable_keys() -> dict[str, Key]:
    keys: dict[str, Key] = {" ": NAMED_KEYS["Space"]}
    for letter in "abcdefghijklmnopqrstuvwxyz":
        upper = letter.upper()
        keys[letter] = Key(letter, f"Key{upper}", ord(upper))
        keys[upper] = Key(upper, f"Key{upper}", ord(upper), shift=True)
    for digit in range(10):
        keys[str(digit)] = Key(str(digit), f"Digit{digit}", 48 + digit)
        keys[SHIFTED_DIGITS[digit]] = Key(
            SHIFTED_DIGITS[digit], f"Digit{digit}", 48 + digit, shift=True
        )
    for plain, (shifted, code, key_code) in PUNCTUATION.items():
        keys[plain] = Key(plain, code, key_code)
        keys[shifted] = Key(shifted, code, key_code, shift=True)
    keys["\n"] = NAMED_KEYS["Enter"]
    keys["\r"] = NAMED_KEYS["Enter"]
    keys["\t"] = NAMED_KEYS["Tab"]
    return keys


PRINTABLE_KEYS: Final[Mapping[str, Key]] = _printable_keys()


def key_named(name: str) -> Key:
    named = EDITING.command if name in COMMAND_ALIASES else KEY_ALIASES.get(name, name)
    if named in NAMED_KEYS:
        return NAMED_KEYS[named]
    if named in PRINTABLE_KEYS:
        return PRINTABLE_KEYS[named]
    if len(named) == 1 and named.lower() in PRINTABLE_KEYS:
        return PRINTABLE_KEYS[named.lower()]
    raise invalid_target(f"unknown key: {name}")


def page_safe(keys: Sequence[Key]) -> bool:
    *held, last = keys
    modifiers = frozenset(key.key for key in held)
    if last.key in MODIFIER_KEYS or not modifiers <= MODIFIER_KEYS:
        return False
    if (
        modifiers in TYPABLE_MODIFIERS
        and len(last.key) == 1
        and last.key in PRINTABLE_KEYS
        and last.key not in "\t\n\r"
        and last.key != " "
    ):
        return True
    name = last.key.lower() if len(last.key) == 1 and last.key != " " else last.key
    return name in EDITING.page_safe.get(modifiers, frozenset())


def chord_named(combination: str) -> tuple[Key, ...]:
    if not combination:
        raise invalid_target("the key is empty")
    parts = combination.split("+")
    if combination == "+":
        parts = ["+"]
    elif combination.endswith("++"):
        parts = [*combination[:-2].split("+"), "+"]
    if any(not part for part in parts):
        raise invalid_target(f"unknown key: {combination}")
    *held, last = (key_named(part) for part in parts)
    modifiers = frozenset(key.key for key in held)
    if last.shift and "Shift" not in modifiers:
        if modifiers & EDITING.shift_named_with:
            raise invalid_target(
                SHIFTED_CHORD_DETAIL.format(key=combination, command=EDITING.command)
            )
        held.append(NAMED_KEYS["Shift"])
    elif "Shift" in modifiers and last.key in SHIFTED:
        last = PRINTABLE_KEYS[SHIFTED[last.key]]
    return (*held, last)


@dataclass(frozen=True)
class Box:
    x: float
    y: float
    width: float
    height: float

    @classmethod
    def of(cls, value: object) -> Box:
        if (
            not isinstance(value, list)
            or len(value) != 4
            or not all(isinstance(item, (int, float)) for item in value)
        ):
            raise ProtocolError(STALE_REF, "element is detached")
        return cls(*(float(item) for item in value))

    @property
    def center(self) -> Point:
        return Point(self.x + self.width / 2, self.y + self.height / 2)

    def contains(self, point: Point) -> bool:
        return (
            self.x <= point.x <= self.x + self.width - 1
            and self.y <= point.y <= self.y + self.height - 1
        )

    def clip(self, other: Box) -> Box | None:
        left, top = max(self.x, other.x), max(self.y, other.y)
        right = min(self.x + self.width, other.x + other.width)
        bottom = min(self.y + self.height, other.y + other.height)
        if right <= left or bottom <= top:
            return None
        return Box(left, top, right - left, bottom - top)


@dataclass(frozen=True)
class View:
    width: float
    height: float
    scroll: DriverPoint
    screen: Point

    @classmethod
    def of(cls, value: object) -> View:
        if not isinstance(value, Mapping):
            raise ProtocolError(STALE_REF, "element is detached")
        return cls(
            float(value["clientWidth"]),
            float(value["clientHeight"]),
            DriverPoint(float(value["scrollX"]), float(value["scrollY"])),
            Point(float(value["screenX"]), float(value["screenY"])),
        )

    @property
    def box(self) -> Box:
        return Box(self.screen.x, self.screen.y, self.width, self.height)

    def on_screen(self, point: DriverPoint) -> Point:
        return Point(self.screen.x + point.x, self.screen.y + point.y)


def minimum_jerk(fraction: float) -> float:
    return fraction**3 * (10 - 15 * fraction + 6 * fraction * fraction)


def glide_seconds(distance: float, aim_width: float, rng: random.Random) -> float:
    bits = math.log2(1 + distance / max(1.0, aim_width))
    nominal = GLIDE_BASE_SECONDS + GLIDE_SECONDS_PER_BIT * bits
    low, high = GLIDE_LIMITS_SECONDS
    return min(high, max(low, nominal * rng.uniform(*GLIDE_TEMPO)))


def glide_path(
    start: Point, end: Point, rng: random.Random, aim_width: float = GLIDE_AIM_WIDTH_PX
) -> list[Point]:
    dx, dy = end.x - start.x, end.y - start.y
    distance = math.hypot(dx, dy)
    if distance < 0.5:
        return [end]
    seconds = glide_seconds(distance, aim_width, rng)
    count = max(2, round(seconds * 1000 / POINTER_SPACING_MS))
    bend = max(
        -GLIDE_BEND_LIMIT_PX,
        min(GLIDE_BEND_LIMIT_PX, distance * rng.uniform(-GLIDE_BEND, GLIDE_BEND)),
    )
    control = Point(
        (start.x + end.x) / 2 - dy / distance * bend,
        (start.y + end.y) / 2 + dx / distance * bend,
    )
    path: list[Point] = []
    for index in range(1, count):
        fraction = minimum_jerk(index / count)
        rest = 1 - fraction
        path.append(
            Point(
                rest * rest * start.x
                + 2 * rest * fraction * control.x
                + fraction * fraction * end.x,
                rest * rest * start.y
                + 2 * rest * fraction * control.y
                + fraction * fraction * end.y,
            )
        )
    return [*path, end]


def same_point(first: Point, second: Point) -> bool:
    return math.hypot(first.x - second.x, first.y - second.y) < SAME_POINT_PX


def aim_inside(box: Box, rng: random.Random) -> Point:
    return Point(
        box.x + box.width * rng.uniform(TARGET_MARGIN, 1 - TARGET_MARGIN),
        box.y + box.height * rng.uniform(TARGET_MARGIN, 1 - TARGET_MARGIN),
    )


def _cuts(low: float, high: float, edges: Sequence[float]) -> list[float]:
    return sorted({low, high, *(min(max(edge, low), high) for edge in edges)})


def clear_areas(
    box: Box, avoid: Sequence[Box], margin: float = CHOICE_AVOID_MARGIN_PX
) -> list[Box]:
    grown = [
        Box(
            item.x - margin,
            item.y - margin,
            item.width + 2 * margin,
            item.height + 2 * margin,
        )
        for item in avoid
    ]
    xs = _cuts(
        box.x,
        box.x + box.width,
        [edge for item in grown for edge in (item.x, item.x + item.width)],
    )
    ys = _cuts(
        box.y,
        box.y + box.height,
        [edge for item in grown for edge in (item.y, item.y + item.height)],
    )
    cells = (
        Box(left, top, right - left, bottom - top)
        for left, right in itertools.pairwise(xs)
        for top, bottom in itertools.pairwise(ys)
    )
    return [
        cell
        for cell in cells
        if min(cell.width, cell.height) >= CHOICE_MIN_SIDE_PX
        and all(cell.clip(item) is None for item in grown)
    ]


def aim_clear(areas: Sequence[Box], rng: random.Random) -> Point:
    pick = rng.uniform(0, sum(area.width * area.height for area in areas))
    for area in areas:
        pick -= area.width * area.height
        if pick <= 0:
            return aim_inside(area, rng)
    return aim_inside(areas[-1], rng)


def choice_area(value: object) -> tuple[Box, tuple[Box, ...]]:
    if not isinstance(value, Mapping) or not isinstance(value.get("avoid"), list):
        raise ProtocolError(STALE_REF, "element is detached")
    return Box.of(value["box"]), tuple(Box.of(item) for item in value["avoid"])


def approach_from(target: Point, view: Box, rng: random.Random) -> Point:
    angle = rng.uniform(0, math.tau)
    distance = rng.uniform(*APPROACH_DISTANCE)
    return Point(
        min(
            view.x + view.width - 2,
            max(view.x + 1, target.x + distance * math.cos(angle)),
        ),
        min(
            view.y + view.height - 2,
            max(view.y + 1, target.y + distance * math.sin(angle)),
        ),
    )


class Plan:
    def __init__(self, rng: random.Random) -> None:
        self.rng = rng
        self.steps: list[dict[str, object]] = []
        self.elapsed_ms = 0.0
        self.pointer: Point | None = None

    def wait(self, seconds: float) -> None:
        self.elapsed_ms += seconds * 1000

    def shift(self, seconds: float) -> None:
        self.elapsed_ms += seconds * 1000
        for step in self.steps:
            step["at"] = round(float(cast("float", step["at"])) + seconds * 1000, 3)

    def add(self, kind: str, **fields: object) -> None:
        self.steps.append({"kind": kind, "at": round(self.elapsed_ms, 3), **fields})
        x, y = fields.get("x"), fields.get("y")
        if isinstance(x, (int, float)) and isinstance(y, (int, float)):
            self.pointer = Point(float(x), float(y))

    def move(self, point: Point) -> None:
        if self.pointer is not None and same_point(self.pointer, point):
            if self.steps and self.steps[-1]["kind"] == "move":
                self.steps[-1].update(x=point.x, y=point.y)
                self.pointer = point
            return
        self.add("move", x=point.x, y=point.y)

    def glide(
        self, start: Point, end: Point, aim_width: float = GLIDE_AIM_WIDTH_PX
    ) -> None:
        if self.pointer is None:
            self.pointer = start
        if same_point(start, end):
            return
        for point in glide_path(start, end, self.rng, aim_width):
            self.wait(POINTER_SPACING_MS / 1000)
            self.move(point)

    def press(
        self, point: Point, hold: tuple[float, float] = PRESS_DELAY_SECONDS
    ) -> None:
        self.add("down", x=point.x, y=point.y)
        self.wait(self.rng.uniform(*hold))
        self.add("up", x=point.x, y=point.y)

    def key(self, kind: str, key: Key) -> None:
        self.add(
            kind,
            key=key.key,
            code=key.code,
            keyCode=key.key_code,
            location=key.location,
        )

    def chord(self, keys: Sequence[Key]) -> None:
        for index, key in enumerate(keys):
            if index:
                self.wait(CHORD_STAGGER.sample(self.rng))
            self.key("keydown", key)
        self.wait(KEY_HOLD.sample(self.rng))
        for index, key in enumerate(reversed(keys)):
            if index:
                self.wait(CHORD_STAGGER.sample(self.rng))
            self.key("keyup", key)

    def character(self, character: str) -> None:
        key = PRINTABLE_KEYS.get(character)
        if key is None:
            self.add("compose", text=character)
        elif key.shift:
            self.chord((NAMED_KEYS["Shift"], key))
        else:
            self.chord((key,))

    def type(self, text: str) -> None:
        for index, character in enumerate(text):
            if index:
                self.wait(KEY_GAP.sample(self.rng))
            self.character(character)

    def copy(self, text: str, frame: int | None) -> None:
        self.add("copy", text=text, frame=frame)

    def paste(self, frame: int | None, keys: Sequence[str] | None = None) -> None:
        self.chord(tuple(key_named(name) for name in keys or EDITING.paste))
        self.add("clear", frame=frame)

    def last(self, kind: str) -> dict[str, object] | None:
        return next(
            (step for step in reversed(self.steps) if step["kind"] == kind), None
        )


@dataclass(frozen=True)
class WheelSpot:
    point: Point
    still: bool
    same: bool

    @classmethod
    def of(cls, value: object) -> WheelSpot | None:
        if value is None:
            return None
        if not isinstance(value, Mapping):
            raise ProtocolError(STALE_REF, "element is detached")
        return cls(
            Point(*(float(item) for item in value["point"])),
            bool(value["still"]),
            bool(value["same"]),
        )


@dataclass
class InputState:
    rng: random.Random = field(default_factory=random.Random)
    pointers: dict[str, Point] = field(default_factory=dict)
    wheeled: dict[str, float] = field(default_factory=dict)
    pressed: tuple[float, Point] | None = None
    held: dict[str, DriverPoint] = field(default_factory=dict)
    lock: asyncio.Lock = field(default_factory=asyncio.Lock)
    holder: asyncio.Task[object] | None = None
    clock: DeadlineClock = field(default_factory=EventLoopClock)


@dataclass
class ReadyGrace:
    clock: DeadlineClock
    ends_at: float = 0.0
    short: bool = False
    reason: str | None = None
    seen: set[str] = field(default_factory=set)

    def __post_init__(self) -> None:
        self._restart()

    def _restart(self) -> None:
        remaining = engine_timeout_ms() / 1000
        grace = TARGET_READY_GRACE_MS / 1000
        self.short = remaining < grace
        self.ends_at = self.clock.time() + min(remaining, grace)

    def note(self, kind: str | None, reason: str | None) -> None:
        self.reason = reason
        if kind is None or kind in self.seen:
            return
        if self.seen:
            self._restart()
        self.seen.add(kind)

    def expired(self) -> bool:
        return self.clock.time() >= self.ends_at

    def failure(self) -> Exception:
        if self.reason is None or self.short:
            return DeadlineExpired()
        return unready_target(self.reason)


class FirefoxInputOperations:
    if TYPE_CHECKING:
        _input: InputState

        async def _call(
            self, method: str, params: Mapping[str, object] | None = None
        ) -> object: ...

        def _handle(self, tab_id: str) -> str: ...

        async def capture_pixels(self, tab_id: str, box: DriverBox) -> bytes | None: ...

    @staticmethod
    def _target(target: object) -> FirefoxTarget:
        if not isinstance(target, FirefoxTarget):
            raise ProtocolError(STALE_REF, "element is detached")
        return target

    async def _read(
        self,
        tab_id: str,
        frame: int,
        name: str,
        args: Mapping[str, object] | None = None,
    ) -> object:
        reply = await self._call(
            "input_read",
            {
                "tab": self._handle(tab_id),
                "frame": frame,
                "name": name,
                "args": dict(args or {}),
            },
        )
        return content_value(reply)

    async def _read_frames(
        self, tab_id: str, name: str, args: Mapping[str, object] | None = None
    ) -> list[tuple[int, object]]:
        replies = await self._call(
            "input_frames",
            {"tab": self._handle(tab_id), "name": name, "args": dict(args or {})},
        )
        found: list[tuple[int, object]] = []
        for reply in replies if isinstance(replies, list) else ():
            if not isinstance(reply, Mapping):
                continue
            result = reply.get("result")
            frame = reply.get("frameId")
            if (
                isinstance(frame, int)
                and isinstance(result, Mapping)
                and "value" in result
            ):
                found.append((frame, result["value"]))
        return found

    async def _bring_forward(self, tab_id: str) -> None:
        await self._call(
            "input_activate",
            {
                "tab": self._handle(tab_id),
                "deadline": time.time() * 1000 + engine_timeout_ms(),
            },
        )

    async def _input_allowed(self, tab_id: str, frames: Sequence[int]) -> None:
        with contextlib.suppress(Exception):
            await self._bring_forward(tab_id)
            await asyncio.gather(
                *(
                    self._read(tab_id, frame, "inputAllowed")
                    for frame in sorted({0, *frames})
                )
            )

    async def _view(self, tab_id: str, frame: int = 0) -> View:
        return View.of(await self._read(tab_id, frame, "viewport"))

    @contextlib.asynccontextmanager
    async def _exclusive(self) -> AsyncIterator[None]:
        task = asyncio.current_task()
        if task is not None and self._input.holder is task:
            yield
            return
        with engine_deadline_paused():
            await self._input.lock.acquire()
        self._input.holder = task
        try:
            yield
        finally:
            self._input.holder = None
            self._input.lock.release()

    def _space_from_last_press(self, plan: Plan) -> None:
        down = plan.last("down")
        if down is None or self._input.pressed is None:
            return
        pressed_at, pressed = self._input.pressed
        point = Point(float(cast("float", down["x"])), float(cast("float", down["y"])))
        if (
            math.hypot(point.x - pressed.x, point.y - pressed.y)
            > DOUBLE_CLICK_RADIUS_PX
        ):
            return
        earliest = (
            pressed_at
            + DOUBLE_CLICK_SECONDS
            + plan.rng.uniform(*DOUBLE_CLICK_JITTER_SECONDS)
        )
        delay = earliest - (
            asyncio.get_running_loop().time() + float(cast("float", down["at"])) / 1000
        )
        if delay > 0:
            plan.shift(delay)

    def _record_press(self, plan: Plan) -> None:
        up = plan.last("up")
        if up is None:
            return
        trailing = (plan.elapsed_ms - float(cast("float", up["at"]))) / 1000
        self._input.pressed = (
            asyncio.get_running_loop().time() - max(0.0, trailing),
            Point(float(cast("float", up["x"])), float(cast("float", up["y"]))),
        )

    async def _recover_pointer(self, tab_id: str) -> None:
        with contextlib.suppress(Exception):
            point = await self._call("input_pointer", {"tab": self._handle(tab_id)})
            if isinstance(point, list) and len(point) == 2:
                self._input.pointers[tab_id] = Point(float(point[0]), float(point[1]))

    async def _send(
        self,
        tab_id: str,
        plan: Plan,
        frames: Sequence[int] = (),
        check: Mapping[str, object] | None = None,
        *,
        dropdown: bool = False,
        hold: bool = False,
        note_focus: int | None = None,
        focus: FirefoxTarget | None = None,
    ) -> object:
        if not plan.steps:
            return None
        async with self._exclusive():
            self._space_from_last_press(plan)
            budget_ms = engine_timeout_ms()
            if admitted_ms(plan) >= budget_ms:
                raise DeadlineExpired
            try:
                result = await self._call(
                    "input_run",
                    {
                        "tab": self._handle(tab_id),
                        "frames": sorted(set(frames)),
                        "steps": plan.steps,
                        "deadline": time.time() * 1000 + budget_ms,
                        "check": dict(check) if check is not None else None,
                        "dropdown": dropdown,
                        "hold": hold,
                        "noteFocus": note_focus,
                        "focus": None
                        if focus is None
                        else {"frame": focus.frame, "target": focus.marker()},
                    },
                )
            except Exception as error:
                await self._recover_pointer(tab_id)
                if (
                    not isinstance(error, ProtocolError)
                    or error.code == BROWSER_CRASHED
                ):
                    self._record_press(plan)
                raise
            if plan.pointer is not None:
                self._input.pointers[tab_id] = plan.pointer
            self._record_press(plan)
            return result

    async def _send_holding(
        self,
        tab_id: str,
        plan: Plan,
        frames: Sequence[int] = (),
        *,
        holding: DriverPoint | None,
    ) -> None:
        try:
            await self._send(tab_id, plan, frames, hold=True)
        except BaseException:
            self._input.held.pop(tab_id, None)
            with contextlib.suppress(Exception):
                async with self._exclusive():
                    await self._call("input_release", {"tab": self._handle(tab_id)})
            raise
        if holding is None:
            self._input.held.pop(tab_id, None)
        else:
            self._input.held[tab_id] = holding

    async def _ready(
        self,
        tab_id: str,
        target: FirefoxTarget,
        states: Sequence[str],
        aim: Callable[[Box], Point] | None = None,
        grace: ReadyGrace | None = None,
    ) -> tuple[Box, View, Point | None]:
        clock = self._input.clock
        grace = grace or ReadyGrace(clock)
        if FRAME_STATES.intersection(states):
            await self._bring_forward(tab_id)
        while True:
            state = await self._read(
                tab_id,
                target.frame,
                "actionable",
                {"target": target.marker(), "states": list(states)},
            )
            kind = str(state.get("state")) if isinstance(state, Mapping) else None
            unready = UNREADY_DETAILS.get(kind) if kind is not None else None
            if isinstance(state, Mapping) and state.get("ready"):
                box, view = Box.of(state["box"]), View.of(state["view"])
                if aim is None:
                    return box, view, None
                point = aim(box)
                covering = await self._covering(tab_id, target, point)
                if covering is None:
                    return box, view, point
                kind, unready = COVERED_KIND, f"{COVERED_REF_DETAIL}: {covering}"
            grace.note(kind if unready is not None else None, unready)
            if grace.expired():
                raise grace.failure()
            await clock.sleep_until(clock.time() + WAIT_POLL_SECONDS)

    async def _covering(
        self, tab_id: str, target: FirefoxTarget, point: Point
    ) -> object:
        return await self._call(
            "input_covered",
            {
                "tab": self._handle(tab_id),
                "frame": target.frame,
                "target": target.marker(),
                "point": [point.x, point.y],
            },
        )

    async def _uncovered(
        self, tab_id: str, target: FirefoxTarget, point: Point
    ) -> bool:
        return await self._covering(tab_id, target, point) is None

    async def _reveal(self, tab_id: str, target: FirefoxTarget) -> None:
        for _ in range(REVEAL_ROUNDS):
            route = await self._read(
                tab_id,
                target.frame,
                "revealRoute",
                {"target": target.marker(), **self._wheel_aim(tab_id)},
            )
            if route is None:
                return
            if not isinstance(route, Mapping):
                raise invalid_target("the element cannot be scrolled into view")
            if route.get("stranded"):
                raise invalid_target(FIXED_OUT_OF_VIEW_DETAIL)
            token = route.get("token")
            try:
                spot = WheelSpot.of(route.get("wheel"))
                if spot is None:
                    raise invalid_target("the element cannot be scrolled into view")
                horizontal = bool(route["horizontal"])
                sign = int(route["sign"])
                await self._wheel_scroll(
                    tab_id,
                    target.frame,
                    functools.partial(
                        self._read,
                        tab_id,
                        target.frame,
                        "scrollerState",
                        {"token": token, "horizontal": horizontal},
                    ),
                    spot,
                    horizontal,
                    sign,
                    max(1, math.ceil(float(route["distance"]))),
                )
            finally:
                if token is not None:
                    await self._read(
                        tab_id, target.frame, "forgetScroller", {"token": token}
                    )
        raise invalid_target("the element cannot be scrolled into view")

    def _wheel_aim(self, tab_id: str) -> dict[str, object]:
        pointer = self._input.pointers.get(tab_id)
        rng = self._input.rng
        return {
            "pointer": None if pointer is None else [pointer.x, pointer.y],
            "aim": [rng.random(), rng.random(), rng.random()],
        }

    async def _glide_pointer(
        self,
        tab_id: str,
        end: Point,
        *,
        frames: Sequence[int] = (),
        aim_width: float = GLIDE_AIM_WIDTH_PX,
    ) -> None:
        plan = Plan(self._input.rng)
        self._plan_glide(tab_id, plan, end, await self._view(tab_id), aim_width)
        plan.wait(plan.rng.uniform(*SETTLE_DELAY_SECONDS))
        plan.move(end)
        await self._send(tab_id, plan, frames)

    def _plan_glide(
        self,
        tab_id: str,
        plan: Plan,
        end: Point,
        view: View,
        aim_width: float = GLIDE_AIM_WIDTH_PX,
    ) -> None:
        start = plan.pointer or self._input.pointers.get(tab_id)
        if start is None:
            start = approach_from(end, view.box, plan.rng)
            plan.move(start)
        plan.glide(start, end, aim_width)

    def _plan_click(
        self, tab_id: str, plan: Plan, point: Point, view: View, aim_width: float
    ) -> None:
        self._plan_glide(tab_id, plan, point, view, aim_width)
        plan.wait(plan.rng.uniform(*SETTLE_DELAY_SECONDS))
        plan.press(point)

    async def _pointer_target(
        self,
        tab_id: str,
        target: FirefoxTarget,
        states: Sequence[str],
        point: DriverPoint | None = None,
        aim: Callable[[Box], Point] | None = None,
    ) -> tuple[Box, View, Point, dict[str, object]]:
        rng = self._input.rng
        grace = ReadyGrace(self._input.clock)
        if point is not None:
            box, _, _ = await self._ready(tab_id, target, ("visible",), grace=grace)
            if not (0 <= point.x <= box.width and 0 <= point.y <= box.height):
                raise invalid_target(POINT_OUTSIDE_DETAIL)
            await self._reveal(tab_id, target)
            box, view, _ = await self._ready(tab_id, target, ("visible",), grace=grace)
            spot = Point(box.x + point.x, box.y + point.y)
        else:
            await self._ready(tab_id, target, states, grace=grace)
            await self._reveal(tab_id, target)
            box, view, aimed = await self._ready(
                tab_id,
                target,
                states,
                aim or (lambda box: aim_inside(box, rng)),
                grace=grace,
            )
            assert aimed is not None
            spot = aimed
        top = await self._view(tab_id)
        if not top.box.contains(spot) or not view.box.contains(spot):
            raise invalid_target(OUTSIDE_VIEW_DETAIL)
        check = target_check(target, spot, box, uncovered=point is None)
        return box, view, spot, check

    async def _press_target(
        self,
        tab_id: str,
        target: FirefoxTarget,
        mark_visible_input: VisibleInputMarker,
        states: Sequence[str] = POINTER_STATES,
        point: DriverPoint | None = None,
    ) -> None:
        guard = asyncio.create_task(self._input_allowed(tab_id, (target.frame,)))
        try:
            box, _, spot, check = await self._pointer_target(
                tab_id, target, states, point
            )
            await guard
        finally:
            guard.cancel()
        plan = Plan(self._input.rng)
        self._plan_click(
            tab_id, plan, spot, await self._view(tab_id), min(box.width, box.height)
        )
        mark_visible_input()
        await self._send(tab_id, plan, (target.frame,), check)

    async def _press_choice_point(
        self, tab_id: str, target: FirefoxTarget, mark_visible_input: VisibleInputMarker
    ) -> bool:
        listed = await self._read(
            tab_id, target.frame, "choiceTargets", {"target": target.marker()}
        )
        areas = (
            [choice_area(value) for value in listed] if isinstance(listed, list) else []
        )
        top = await self._view(tab_id)
        crowded = 0
        for box, avoid in areas:
            if not clear_areas(box, avoid):
                crowded += 1
                continue
            shown = box.clip(top.box)
            clear = [] if shown is None else clear_areas(shown, avoid)
            if shown is None or not clear:
                continue
            spot = aim_clear(clear, self._input.rng)
            if not await self._uncovered(tab_id, target, spot):
                continue
            plan = Plan(self._input.rng)
            self._plan_click(tab_id, plan, spot, top, min(shown.width, shown.height))
            mark_visible_input()
            await self._send(
                tab_id,
                plan,
                (target.frame,),
                target_check(target, spot, None, uncovered=True),
            )
            return True
        if areas and crowded == len(areas):
            raise invalid_target(CROWDED_LABEL_DETAIL)
        return False

    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
        point: DriverPoint | None = None,
    ) -> None:
        scoped = self._target(target)
        if point is None:
            choice = await self._choice(tab_id, scoped)
            if choice.get("hidden") is not None and not choice.get("labelled"):
                if not await self._press_choice_point(
                    tab_id, scoped, mark_visible_input
                ):
                    await self._press_hidden_choice(tab_id, scoped, mark_visible_input)
                return
        await self._press_target(tab_id, scoped, mark_visible_input, point=point)

    async def _require_look_view(
        self, tab_id: str, scroll: DriverPoint, points: Sequence[DriverPoint]
    ) -> View:
        view = await self._view(tab_id)
        if (
            abs(view.scroll.x - scroll.x) > SCROLL_TOLERANCE_PX
            or abs(view.scroll.y - scroll.y) > SCROLL_TOLERANCE_PX
        ):
            raise invalid_target(SCROLLED_SINCE_LOOK_DETAIL)
        if not all(
            0 <= point.x <= view.width - 1 and 0 <= point.y <= view.height - 1
            for point in points
        ):
            raise invalid_target(OUTSIDE_LOOK_DETAIL)
        return view

    async def click_at(
        self,
        tab_id: str,
        point: DriverPoint,
        *,
        scroll: DriverPoint,
        mark_visible_input: VisibleInputMarker,
        watch: DriverBox | None = None,
    ) -> bytes | None:
        view = await self._require_look_view(tab_id, scroll, (point,))
        spot = view.on_screen(point)
        plan = Plan(self._input.rng)
        if watch is None:
            self._plan_click(tab_id, plan, spot, view, GLIDE_AIM_WIDTH_PX)
            mark_visible_input()
            await self._send(tab_id, plan)
            return None
        self._plan_glide(tab_id, plan, spot, view)
        mark_visible_input()
        await self._send(tab_id, plan)
        loop = asyncio.get_running_loop()
        settle_until = loop.time() + plan.rng.uniform(*SETTLE_DELAY_SECONDS)
        before = await self.capture_pixels(tab_id, watch)
        press = Plan(self._input.rng)
        press.wait(max(0.0, settle_until - loop.time()))
        press.press(spot)
        await self._send(tab_id, press)
        return before

    def _plan_drag(
        self,
        tab_id: str,
        plan: Plan,
        start: Point,
        end: Point,
        view: View,
        *,
        hold: bool = False,
    ) -> None:
        self._plan_glide(tab_id, plan, start, view)
        plan.wait(plan.rng.uniform(*SETTLE_DELAY_SECONDS))
        plan.add("down", x=start.x, y=start.y)
        plan.wait(plan.rng.uniform(*DRAG_HOLD_SECONDS))
        self._plan_drag_along(plan, start, end, hold=hold)

    @staticmethod
    def _plan_drag_along(plan: Plan, start: Point, end: Point, *, hold: bool) -> None:
        plan.glide(start, end)
        plan.wait(POINTER_SPACING_MS / 1000)
        plan.move(Point(end.x + 1, end.y))
        plan.wait(POINTER_SPACING_MS / 1000)
        plan.move(end)
        if hold:
            return
        plan.wait(plan.rng.uniform(*DRAG_DROP_PAUSE_SECONDS))
        plan.add("up", x=end.x, y=end.y)

    async def drag_at(
        self,
        tab_id: str,
        start: DriverPoint,
        end: DriverPoint,
        *,
        scroll: DriverPoint,
        mark_visible_input: VisibleInputMarker,
        hold: bool = False,
    ) -> None:
        view = await self._require_look_view(tab_id, scroll, (start, end))
        plan = Plan(self._input.rng)
        self._plan_drag(
            tab_id, plan, view.on_screen(start), view.on_screen(end), view, hold=hold
        )
        mark_visible_input()
        if hold:
            await self._send_holding(tab_id, plan, holding=end)
        else:
            await self._send(tab_id, plan)

    def held_pointer(self, tab_id: str) -> DriverPoint | None:
        return self._input.held.get(tab_id)

    async def drag_held(
        self,
        tab_id: str,
        end: DriverPoint,
        *,
        scroll: DriverPoint | None,
        mark_visible_input: VisibleInputMarker,
        hold: bool = False,
    ) -> None:
        start = self.held_pointer(tab_id)
        if start is None:
            raise invalid_target(NOTHING_HELD_DETAIL)
        if scroll is None:
            view = await self._view(tab_id)
            if not (0 <= end.x <= view.width - 1 and 0 <= end.y <= view.height - 1):
                raise invalid_target(LEAVES_VIEW_DETAIL)
        else:
            view = await self._require_look_view(tab_id, scroll, (end,))
        plan = Plan(self._input.rng)
        self._plan_drag_along(
            plan, view.on_screen(start), view.on_screen(end), hold=hold
        )
        mark_visible_input()
        await self._send_holding(tab_id, plan, holding=end if hold else None)

    async def release_drag(
        self,
        tab_id: str,
        *,
        mark_visible_input: VisibleInputMarker,
        watch: DriverBox | None = None,
    ) -> bytes | None:
        held = self.held_pointer(tab_id)
        if held is None:
            raise invalid_target(NOTHING_HELD_DETAIL)
        view = await self._view(tab_id)
        mark_visible_input()
        before = None if watch is None else await self.capture_pixels(tab_id, watch)
        point = view.on_screen(held)
        plan = Plan(self._input.rng)
        plan.add("up", x=point.x, y=point.y)
        await self._send_holding(tab_id, plan, holding=None)
        return before

    async def _drag_ends(
        self,
        tab_id: str,
        source: FirefoxTarget,
        source_point: DriverPoint | None,
        drop: FirefoxTarget | None,
        destination_point: DriverPoint | None,
        offset: DriverPoint | None,
    ) -> tuple[Point, Point, View]:
        rng = self._input.rng
        box, _, _ = await self._ready(tab_id, source, ENABLED_STATES)
        top = await self._view(tab_id)
        if source_point is None:
            start = aim_inside(box.clip(top.box) or box, rng)
        elif 0 <= source_point.x <= box.width and 0 <= source_point.y <= box.height:
            start = Point(box.x + source_point.x, box.y + source_point.y)
        else:
            raise invalid_target(POINT_OUTSIDE_DETAIL)
        if drop is None:
            assert offset is not None
            return start, Point(start.x + offset.x, start.y + offset.y), top
        drop_box, _, _ = await self._ready(tab_id, drop, ("visible",))
        if destination_point is None:
            return start, aim_inside(drop_box, rng), top
        if not (
            0 <= destination_point.x <= drop_box.width
            and 0 <= destination_point.y <= drop_box.height
        ):
            raise invalid_target(POINT_OUTSIDE_DETAIL)
        return (
            start,
            Point(drop_box.x + destination_point.x, drop_box.y + destination_point.y),
            top,
        )

    async def drag(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
        source_point: DriverPoint | None = None,
        destination: object | None = None,
        destination_point: DriverPoint | None = None,
        offset: DriverPoint | None = None,
        hold: bool = False,
    ) -> None:
        source = self._target(target)
        drop = None if destination is None else self._target(destination)
        if (drop is None) == (offset is None):
            raise invalid_target("a drag needs a destination ref or an offset")
        ends = functools.partial(
            self._drag_ends,
            tab_id,
            source,
            source_point,
            drop,
            destination_point,
            offset,
        )
        start, end, top = await ends()
        if not (top.box.contains(start) and top.box.contains(end)):
            before = top.scroll
            await self._reveal(tab_id, source)
            start, end, top = await ends()
            if not top.box.contains(end):
                raise invalid_target(drop_outside_after_scroll(before, top.scroll))
            if not top.box.contains(start):
                raise invalid_target(OUTSIDE_VIEW_DETAIL)
        plan = Plan(self._input.rng)
        self._plan_drag(tab_id, plan, start, end, top, hold=hold)
        mark_visible_input()
        frames = (source.frame,) if drop is None else (source.frame, drop.frame)
        if hold:
            await self._send_holding(
                tab_id,
                plan,
                frames,
                holding=DriverPoint(end.x - top.screen.x, end.y - top.screen.y),
            )
        else:
            await self._send(tab_id, plan, frames)

    async def hover(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        scoped = self._target(target)
        box, _, spot, check = await self._pointer_target(tab_id, scoped, HOVER_STATES)
        plan = Plan(self._input.rng)
        self._plan_glide(
            tab_id, plan, spot, await self._view(tab_id), min(box.width, box.height)
        )
        mark_visible_input()
        await self._send(tab_id, plan, (scoped.frame,), check)

    async def check(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        await self._choose(tab_id, self._target(target), mark_visible_input, True)

    async def uncheck(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        await self._choose(tab_id, self._target(target), mark_visible_input, False)

    async def _choice(self, tab_id: str, target: FirefoxTarget) -> Mapping[str, object]:
        choice = await self._read(
            tab_id, target.frame, "choice", {"target": target.marker()}
        )
        if not isinstance(choice, Mapping):
            raise ProtocolError(STALE_REF, "element is detached")
        return choice

    async def _choose(
        self,
        tab_id: str,
        target: FirefoxTarget,
        mark_visible_input: VisibleInputMarker,
        checked: bool,
    ) -> None:
        choice = await self._choice(tab_id, target)
        if not choice.get("checkable"):
            raise invalid_target(INVALID_CHECK_DETAIL)
        if choice.get("checked") is checked:
            return
        hidden = choice.get("hidden")
        if hidden == "radio" and not checked:
            raise invalid_target(INVALID_CHECK_DETAIL)
        if hidden is None:
            await self._press_target(tab_id, target, mark_visible_input)
        elif not await self._press_choice_point(tab_id, target, mark_visible_input):
            await self._press_hidden_choice(tab_id, target, mark_visible_input)
        if (await self._choice(tab_id, target)).get("checked") is not checked:
            raise invalid_target(UNCHANGED_CHOICE_DETAIL)

    async def _press_hidden_choice(
        self, tab_id: str, target: FirefoxTarget, mark_visible_input: VisibleInputMarker
    ) -> None:
        await self._ready(tab_id, target, ("enabled",))
        async with self._exclusive():
            await self._focus_by_keyboard(tab_id, target, mark_visible_input)
            steps = await self._read(
                tab_id, target.frame, "radioSteps", {"target": target.marker()}
            )
            if not isinstance(steps, int) or abs(steps) > TAB_LIMIT:
                raise invalid_target(UNREACHABLE_DETAIL)
            keys = (NAMED_KEYS["ArrowDown" if steps > 0 else "ArrowUp"],) * abs(
                steps
            ) or (NAMED_KEYS["Space"],)
            plan = Plan(self._input.rng)
            for key in keys:
                plan.wait(KEY_GAP.sample(plan.rng))
                plan.chord((key,))
            mark_visible_input()
            await self._send(tab_id, plan, (target.frame,))

    async def _control(
        self, tab_id: str, target: FirefoxTarget
    ) -> Mapping[str, object]:
        control = await self._read(
            tab_id, target.frame, "control", {"target": target.marker()}
        )
        if not isinstance(control, Mapping):
            raise ProtocolError(STALE_REF, "element is detached")
        return control

    async def _focus_by_keyboard(
        self, tab_id: str, target: FirefoxTarget, mark_visible_input: VisibleInputMarker
    ) -> None:
        distance = await self._read(
            tab_id, target.frame, "tabDistance", {"target": target.marker()}
        )
        if distance == 0:
            return
        if not isinstance(distance, int) or abs(distance) > TAB_LIMIT:
            raise invalid_target(UNREACHABLE_DETAIL)
        forward = distance > 0
        turned = False
        mark_visible_input()
        for _ in range(TAB_LIMIT):
            plan = Plan(self._input.rng)
            plan.wait(KEY_GAP.sample(plan.rng))
            plan.chord(
                (NAMED_KEYS["Tab"],)
                if forward
                else (NAMED_KEYS["Shift"], NAMED_KEYS["Tab"])
            )
            await self._send(tab_id, plan, (target.frame,))
            reached = await self._read(
                tab_id, target.frame, "tabDistance", {"target": target.marker()}
            )
            if reached == 0:
                return
            if not await self._read(tab_id, 0, "focused"):
                raise invalid_target(FOCUS_LEFT_PAGE_DETAIL)
            if isinstance(reached, int) and (reached > 0) != forward:
                if turned:
                    raise invalid_target(UNREACHABLE_DETAIL)
                turned = True
                forward = not forward
        raise invalid_target(UNREACHABLE_DETAIL)

    async def _focus_editable(
        self,
        tab_id: str,
        target: FirefoxTarget,
        mark_visible_input: VisibleInputMarker,
        then: Callable[[Plan, float], None],
        kind: str | None,
        aim: Callable[[Box], Point] | None = None,
    ) -> FirefoxTarget | None:
        loop = asyncio.get_running_loop()
        box, _, spot, check = await self._pointer_target(
            tab_id, target, EDITABLE_STATES, aim=aim
        )
        async with self._exclusive():
            press = Plan(self._input.rng)
            self._plan_click(
                tab_id,
                press,
                spot,
                await self._view(tab_id),
                min(box.width, box.height),
            )
            mark_visible_input()
            ran = await self._send(
                tab_id,
                press,
                (target.frame,),
                check,
                note_focus=None if kind is None else target.frame,
            )
            pressed = loop.time()
            stand_in = (
                {"kind": kind, "before": ran["focusBefore"]}
                if kind is not None
                and isinstance(ran, Mapping)
                and "focusBefore" in ran
                else None
            )
            replacement = await self._typing_focus(tab_id, target, spot, stand_in)
            plan = Plan(self._input.rng)
            then(
                plan,
                max(0.0, PAUSE_BEFORE_KEYS.sample(plan.rng) - (loop.time() - pressed)),
            )
            await self._send(
                tab_id,
                plan,
                (target.frame,),
                focus=target if replacement is None else replacement,
            )
            return replacement

    async def _typing_focus(
        self,
        tab_id: str,
        target: FirefoxTarget,
        spot: Point,
        stand_in: Mapping[str, object] | None,
    ) -> FirefoxTarget | None:
        focus = await self._read(
            tab_id,
            target.frame,
            "typingFocus",
            {
                "target": target.marker(),
                "point": [spot.x, spot.y],
                "standIn": None if stand_in is None else dict(stand_in),
            },
        )
        if not isinstance(focus, Mapping) or focus.get("focused") is not True:
            if isinstance(focus, Mapping) and focus.get("detached") is True:
                raise ProtocolError(STALE_REF, "element is detached")
            if isinstance(focus, Mapping) and focus.get("kept") is True:
                raise invalid_target(FOCUS_KEPT_DETAIL)
            raise invalid_target(FOCUS_MISSED_DETAIL)
        marker = focus.get("replacement")
        if marker is None:
            return None
        if stand_in is None or not isinstance(marker, Mapping):
            raise invalid_target(FOCUS_MISSED_DETAIL)
        handle, document = marker.get("$element"), marker.get("$document")
        if not isinstance(handle, str) or not isinstance(document, str):
            raise invalid_target(FOCUS_MISSED_DETAIL)
        return FirefoxTarget(target.frame, document, handle)

    async def fill(
        self,
        tab_id: str,
        text: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> FirefoxTarget | None:
        scoped = self._target(target)
        kind = await self._typable(tab_id, scoped)
        if kind in SEGMENTED_TYPES:
            return await self._key_segments(
                tab_id, scoped, text, mark_visible_input, kind
            )

        def replace(plan: Plan, pause: float) -> None:
            if text:
                plan.copy(text, scoped.frame)
            plan.wait(pause)
            plan.chord(tuple(key_named(name) for name in EDITING.select_all))
            plan.wait(KEY_GAP.sample(plan.rng))
            if text:
                plan.paste(scoped.frame)
            else:
                plan.chord((key_named(CLEAR_KEY),))

        return await self._focus_editable(
            tab_id, scoped, mark_visible_input, replace, kind
        )

    async def type_text(
        self,
        tab_id: str,
        text: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> FirefoxTarget | None:
        scoped = self._target(target)
        kind = await self._typable(tab_id, scoped)
        if kind in SEGMENTED_TYPES:
            return await self._key_segments(
                tab_id, scoped, text, mark_visible_input, kind
            )

        def append(plan: Plan, pause: float) -> None:
            plan.wait(pause)
            plan.chord(tuple(key_named(name) for name in EDITING.to_end))
            plan.wait(KEY_GAP.sample(plan.rng))
            plan.type(text)

        return await self._focus_editable(
            tab_id, scoped, mark_visible_input, append, kind
        )

    async def _typable(self, tab_id: str, target: FirefoxTarget) -> str:
        kind = await self._read(
            tab_id, target.frame, "typable", {"target": target.marker()}
        )
        if not isinstance(kind, str):
            raise invalid_target(UNTYPABLE_TARGET_DETAIL)
        return kind

    async def _key_segments(
        self,
        tab_id: str,
        target: FirefoxTarget,
        text: str,
        mark_visible_input: VisibleInputMarker,
        kind: str,
    ) -> FirefoxTarget | None:
        reply = content_value(
            await self._call(
                "input_segments",
                {
                    "tab": self._handle(tab_id),
                    "frame": target.frame,
                    "target": target.marker(),
                },
            )
        )
        facts = SegmentFacts.of(reply)
        if facts is None:
            raise invalid_target(UNTYPABLE_TARGET_DETAIL)
        keys = segment_keys(facts.kind, text, facts.segments()) if text else None
        lead = LeadingSegment.of(reply)

        def segments(plan: Plan, pause: float) -> None:
            plan.wait(pause)
            if keys is None:
                plan.chord(tuple(key_named(name) for name in EDITING.clear_segments))
            else:
                plan.type(keys)

        return await self._focus_editable(
            tab_id,
            target,
            mark_visible_input,
            segments,
            kind,
            lambda box: aim_inside(lead.within(box), self._input.rng),
        )

    async def press(
        self,
        tab_id: str,
        key: str,
        *,
        target: object | None,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        keys = chord_named(key)
        if not page_safe(keys):
            raise invalid_target(BROWSER_CHORD_DETAIL.format(key=key))
        if target is None:
            plan = Plan(self._input.rng)
            plan.chord(keys)
            mark_visible_input()
            await self._send(tab_id, plan)
            return
        scoped = self._target(target)
        await self._ready(tab_id, scoped, ENABLED_STATES)
        control = await self._control(tab_id, scoped)
        if control.get("focused") and control.get("documentFocused"):
            plan = Plan(self._input.rng)
            plan.chord(keys)
            mark_visible_input()
            await self._send(tab_id, plan, (scoped.frame,))
            return
        editable = await self._read(
            tab_id,
            scoped.frame,
            "actionable",
            {"target": scoped.marker(), "states": ["editable"]},
        )
        if isinstance(editable, Mapping) and editable.get("ready"):

            def chord(plan: Plan, pause: float) -> None:
                plan.wait(pause)
                plan.chord(keys)

            await self._focus_editable(tab_id, scoped, mark_visible_input, chord, None)
            return
        async with self._exclusive():
            await self._focus_by_keyboard(tab_id, scoped, mark_visible_input)
            plan = Plan(self._input.rng)
            plan.wait(KEY_GAP.sample(plan.rng))
            plan.chord(keys)
            mark_visible_input()
            await self._send(tab_id, plan, (scoped.frame,))

    async def select(
        self,
        tab_id: str,
        value: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        scoped = self._target(target)
        option = await self._read(
            tab_id, scoped.frame, "option", {"target": scoped.marker(), "value": value}
        )
        if not isinstance(option, Mapping) or not option.get("select"):
            raise invalid_target(INVALID_SELECT_DETAIL)
        index = option.get("index")
        if not isinstance(index, int) or index < 0:
            raise invalid_target(MISSING_OPTION_DETAIL)
        await self._ready(tab_id, scoped, ENABLED_STATES)
        if option.get("listbox"):
            await self._reveal(tab_id, scoped)
            refreshed = await self._read(
                tab_id,
                scoped.frame,
                "option",
                {"target": scoped.marker(), "value": value},
            )
            if not isinstance(refreshed, Mapping) or refreshed.get("box") is None:
                raise invalid_target(MISSING_OPTION_DETAIL)
            box = Box.of(refreshed["box"])
            plan = Plan(self._input.rng)
            self._plan_click(
                tab_id,
                plan,
                aim_inside(box, plan.rng),
                await self._view(tab_id),
                box.height,
            )
            mark_visible_input()
            await self._send(tab_id, plan, (scoped.frame,))
            return
        selected = option.get("selectedIndex")
        if selected == index:
            return
        choices = dropdown_choices(option.get("choices"))
        order = tuple(choice for choice, _ in choices)
        if index not in order:
            raise invalid_target(MISSING_OPTION_DETAIL)
        async with self._exclusive():
            await self._focus_by_keyboard(tab_id, scoped, mark_visible_input)
            opener = (
                "ArrowDown"
                if isinstance(selected, int) and index > selected
                else "ArrowUp"
            )
            await self._key_dropdown(
                tab_id, scoped, (opener,), PAUSE_BEFORE_KEYS, mark_visible_input
            )
            active = await self._opened_dropdown(tab_id)
            prefix = typeahead_prefix(choices, index)
            if prefix is not None and len(prefix) + DROPDOWN_TYPEAHEAD_SAVING < len(
                dropdown_keys(order, active, index)
            ):
                plan = Plan(self._input.rng)
                plan.wait(PAUSE_BEFORE_KEYS.sample(plan.rng))
                plan.type(prefix)
                mark_visible_input()
                await self._send(tab_id, plan, (scoped.frame,), dropdown=True)
                active = await self._opened_dropdown(tab_id)
            for burst in itertools.batched(
                dropdown_keys(order, active, index), DROPDOWN_KEY_BURST
            ):
                await self._key_dropdown(
                    tab_id, scoped, burst, KEY_GAP, mark_visible_input, dropdown=True
                )
            opened, active = await self._dropdown(tab_id)
            if not opened:
                raise invalid_target(DROPDOWN_CLOSED_DETAIL)
            await self._key_dropdown(
                tab_id,
                scoped,
                ("Enter" if active == index else "Escape",),
                PAUSE_BEFORE_KEYS,
                mark_visible_input,
                dropdown=True,
            )
            if active != index:
                raise invalid_target(DROPDOWN_MISSED_DETAIL)
        loop = asyncio.get_running_loop()
        until = loop.time() + DROPDOWN_COMMIT_SECONDS
        while True:
            final = await self._read(
                tab_id,
                scoped.frame,
                "option",
                {"target": scoped.marker(), "value": value},
            )
            if isinstance(final, Mapping) and final.get("selectedIndex") == index:
                return
            if loop.time() >= until:
                raise invalid_target(UNCHANGED_CHOICE_DETAIL)
            await asyncio.sleep(WAIT_POLL_SECONDS)

    async def _key_dropdown(
        self,
        tab_id: str,
        target: FirefoxTarget,
        keys: Sequence[str],
        pace: Pace,
        mark_visible_input: VisibleInputMarker,
        *,
        dropdown: bool = False,
    ) -> None:
        plan = Plan(self._input.rng)
        for key in keys:
            plan.wait(pace.sample(plan.rng))
            plan.chord((NAMED_KEYS[key],))
        mark_visible_input()
        await self._send(tab_id, plan, (target.frame,), dropdown=dropdown)

    async def _dropdown(self, tab_id: str) -> tuple[bool, int | None]:
        reply = await self._call("input_dropdown", {"tab": self._handle(tab_id)})
        if not isinstance(reply, Mapping):
            return False, None
        active = reply.get("active")
        return reply.get("open") is True, (
            active if isinstance(active, int) and not isinstance(active, bool) else None
        )

    async def _opened_dropdown(self, tab_id: str) -> int | None:
        loop = asyncio.get_running_loop()
        until = loop.time() + DROPDOWN_OPEN_SECONDS
        while True:
            opened, active = await self._dropdown(tab_id)
            if opened:
                return active
            if loop.time() >= until:
                raise invalid_target(DROPDOWN_UNOPENED_DETAIL)
            await asyncio.sleep(WAIT_POLL_SECONDS)

    async def scroll(
        self,
        tab_id: str,
        direction: ScrollDirection,
        pixels: int,
        *,
        target: object | None = None,
        mark_visible_input: VisibleInputMarker,
    ) -> DriverScroll | None:
        horizontal = direction in (ScrollDirection.LEFT, ScrollDirection.RIGHT)
        sign = 1 if direction in (ScrollDirection.DOWN, ScrollDirection.RIGHT) else -1
        if target is None:
            spot = WheelSpot.of(
                await self._read(
                    tab_id,
                    0,
                    "pageScrollPoint",
                    {
                        "horizontal": horizontal,
                        "sign": sign,
                        "distance": pixels,
                        **self._wheel_aim(tab_id),
                    },
                )
            )
            if spot is None:
                raise RuntimeError(NO_PAGE_SCROLL_POINT)
            mark_visible_input()
            return await self._wheel_scroll(
                tab_id,
                0,
                lambda: self._read(
                    tab_id, 0, "pageScrollState", {"horizontal": horizontal}
                ),
                spot,
                horizontal,
                sign,
                pixels,
                misrouted=PAGE_WHEEL_MISROUTED,
            )
        scoped = self._target(target)
        await self._ready(tab_id, scoped, HOVER_STATES)
        route = await self._scroll_route(tab_id, scoped, horizontal, sign, pixels)
        if route is not None and route.get("wheel") is None:
            await self._read(
                tab_id, scoped.frame, "forgetScroller", {"token": route["token"]}
            )
            await self._reveal(tab_id, scoped)
            route = await self._scroll_route(tab_id, scoped, horizontal, sign, pixels)
        if route is None:
            return DriverScroll(0, ScrollStop.UNSCROLLABLE)
        token = route["token"]
        try:
            spot = WheelSpot.of(route.get("wheel"))
            if spot is None:
                raise invalid_target(UNROUTED_SCROLL_DETAIL)
            mark_visible_input()
            return await self._wheel_scroll(
                tab_id,
                scoped.frame,
                lambda: self._read(
                    tab_id,
                    scoped.frame,
                    "scrollerState",
                    {"token": token, "horizontal": horizontal},
                ),
                spot,
                horizontal,
                sign,
                pixels,
            )
        finally:
            await self._read(tab_id, scoped.frame, "forgetScroller", {"token": token})

    async def _scroll_route(
        self,
        tab_id: str,
        target: FirefoxTarget,
        horizontal: bool,
        sign: int,
        pixels: int,
    ) -> Mapping[str, object] | None:
        route = await self._read(
            tab_id,
            target.frame,
            "scrollRoute",
            {
                "target": target.marker(),
                "horizontal": horizontal,
                "sign": sign,
                "distance": pixels,
                **self._wheel_aim(tab_id),
            },
        )
        if route is None:
            return None
        assert isinstance(route, Mapping)
        return cast("Mapping[str, object]", route)

    async def _settled_scroll(
        self, read: Callable[[], Awaitable[object]], origin: float, *, patient: bool
    ) -> tuple[float, float, float]:
        loop = asyncio.get_running_loop()
        begun = loop.time()
        changed = begun
        state = _scroll_state(await read())
        while True:
            now = loop.time()
            moved = abs(state[0] - origin) >= SCROLL_ROOM_TOLERANCE_PX
            quiet = now - changed >= SCROLL_QUIET_SECONDS
            if now - begun >= SCROLL_SETTLE_MAX_SECONDS or (
                quiet
                and (moved or not patient or now - begun >= SCROLL_PATIENCE_SECONDS)
            ):
                return state
            await asyncio.sleep(SCROLL_POLL_SECONDS)
            current = _scroll_state(await read())
            if current != state:
                changed = loop.time()
            state = current

    async def _wheel_scroll(
        self,
        tab_id: str,
        frame: int,
        read: Callable[[], Awaitable[object]],
        spot: WheelSpot,
        horizontal: bool,
        sign: int,
        pixels: int,
        *,
        misrouted: str | None = None,
    ) -> DriverScroll:
        loop = asyncio.get_running_loop()
        if not spot.still:
            await self._glide_pointer(tab_id, spot.point, frames=(frame,))
        deadline = loop.time() + min(SCROLL_BUDGET_SECONDS, engine_timeout_ms() / 2000)
        position, limit, size = _scroll_state(await read())
        start = position
        sent = 0
        rechecked = False
        while loop.time() < deadline:
            remaining = pixels - sign * (position - start)
            if remaining < SCROLL_ROOM_TOLERANCE_PX:
                break
            room = limit - position if sign > 0 else position
            distance = math.floor(min(pixels - sent, room))
            if distance < 1:
                if sent >= pixels and not rechecked:
                    rechecked = True
                    position, limit, size = await self._settled_scroll(
                        read, position, patient=True
                    )
                    continue
                if sent or misrouted is None:
                    break
                distance = min(math.floor(remaining), round(SCROLL_STEP_PX))
            await self._send(
                tab_id,
                self._wheel_burst(
                    spot.point,
                    horizontal,
                    sign,
                    distance,
                    size,
                    lead=self._wheel_lead(tab_id, spot) if sent == 0 else 0.0,
                ),
                (frame,),
            )
            self._input.wheeled[tab_id] = loop.time()
            first = sent == 0
            sent += distance
            before = position
            position, limit, size = await self._settled_scroll(
                read, before, patient=room >= 1
            )
            if abs(position - before) < SCROLL_ROOM_TOLERANCE_PX:
                if first and room >= 1 and misrouted is not None:
                    raise RuntimeError(misrouted)
                break
        moved = max(0, round(sign * (position - start)))
        if moved >= pixels - SCROLL_ROOM_TOLERANCE_PX:
            return DriverScroll(moved)
        at_edge = (
            limit - position < SCROLL_ROOM_TOLERANCE_PX
            if sign > 0
            else position < SCROLL_ROOM_TOLERANCE_PX
        )
        return DriverScroll(moved, ScrollStop.EDGE if at_edge else ScrollStop.STALLED)

    def _wheel_lead(self, tab_id: str, spot: WheelSpot) -> float:
        lead = self._input.rng.uniform(*WHEEL_LEAD_SECONDS)
        wheeled = self._input.wheeled.get(tab_id)
        if not spot.still or spot.same or wheeled is None:
            return lead
        ends = wheeled + WHEEL_TRANSACTION_SECONDS
        return lead + max(0.0, ends - asyncio.get_running_loop().time())

    def _wheel_burst(
        self,
        point: Point,
        horizontal: bool,
        sign: int,
        distance: int,
        view_size: float,
        *,
        lead: float = 0.0,
    ) -> Plan:
        plan = Plan(self._input.rng)
        rng = plan.rng
        plan.wait(lead)
        cap = max(1.0, view_size * SCROLL_STEP_VIEW_SHARE)
        mean = min(cap, max(SCROLL_STEP_PX, distance / SCROLL_EVENTS_PER_BURST))
        flick = rng.randint(*SCROLL_FLICK_EVENTS)
        sent = 0
        while sent < distance:
            step = max(
                1,
                round(
                    min(cap, distance - sent, mean * rng.uniform(*SCROLL_STEP_JITTER))
                ),
            )
            delta = sign * step
            plan.add(
                "wheel",
                x=point.x,
                y=point.y,
                dx=delta if horizontal else 0,
                dy=0 if horizontal else delta,
            )
            sent += step
            if sent >= distance:
                break
            flick -= 1
            if flick == 0:
                flick = rng.randint(*SCROLL_FLICK_EVENTS)
                plan.wait(rng.uniform(*SCROLL_FLICK_PAUSE_SECONDS))
            else:
                plan.wait(rng.uniform(*SCROLL_EVENT_GAP_SECONDS))
        return plan

    async def click_challenge_checkbox(self, tab_id: str) -> bool:
        rng = self._input.rng
        found = await self._read_frames(tab_id, "checkbox")
        ordered = [item for item in found if item[0] != 0] + [
            item for item in found if item[0] == 0
        ]
        box: Box | None = None
        frame = 0
        for frame, value in ordered:
            if isinstance(value, Mapping):
                box = Box.of(value["box"])
                break
        if box is None:
            widgets = await self._read(
                tab_id, 0, "widgets", {"pattern": WIDGET_FRAME_URL.pattern}
            )
            for widget in widgets if isinstance(widgets, list) else ():
                frame_box = Box.of(widget["box"])
                inner = widget_checkbox_box(
                    {
                        "x": frame_box.x,
                        "y": frame_box.y,
                        "width": frame_box.width,
                        "height": frame_box.height,
                    }
                )
                if inner is not None:
                    await asyncio.sleep(rng.uniform(*WIDGET_READY_DELAY_SECONDS))
                    box = Box(inner["x"], inner["y"], inner["width"], inner["height"])
                    frame = 0
                    break
        if box is None:
            return False
        view = await self._view(tab_id)
        spot = aim_inside(box, rng)
        if not view.box.contains(spot):
            return False
        plan = Plan(rng)
        self._plan_click(tab_id, plan, spot, view, min(box.width, box.height))
        await self._send(tab_id, plan, (frame,))
        return True


@dataclass(frozen=True)
class LeadingSegment:
    insets: tuple[float, float, float, float]
    width: float
    rtl: bool

    @classmethod
    def of(cls, value: object) -> LeadingSegment:
        if not isinstance(value, Mapping):
            raise ProtocolError(STALE_REF, "element is detached")
        insets, width = value.get("insets"), value.get("lead")
        if (
            not isinstance(insets, list)
            or len(insets) != 4
            or not all(isinstance(inset, (int, float)) for inset in insets)
            or not isinstance(width, (int, float))
        ):
            raise ProtocolError(STALE_REF, "element is detached")
        left, top, right, bottom = (float(inset) for inset in insets)
        return cls((left, top, right, bottom), float(width), value.get("rtl") is True)

    def within(self, box: Box) -> Box:
        left, top, right, bottom = self.insets
        room = max(1.0, box.width - left - right)
        width = min(room, max(1.0, self.width))
        x = box.x + box.width - right - width if self.rtl else box.x + left
        return Box(x, box.y + top, width, max(1.0, box.height - top - bottom))


def dropdown_keys(
    order: Sequence[int], active: int | None, goal: int
) -> tuple[str, ...]:
    rank = order.index(goal)
    edge = min(
        ("Home", *("ArrowDown",) * rank),
        ("End", *("ArrowUp",) * (len(order) - 1 - rank)),
        key=len,
    )
    if active is None:
        return edge
    below = sum(1 for index in order if active < index <= goal)
    above = sum(1 for index in order if goal <= index < active)
    direct = ("ArrowDown",) * below + ("ArrowUp",) * above
    return direct if len(direct) <= len(edge) + DROPDOWN_EDGE_SAVING else edge


def dropdown_choices(choices: object) -> tuple[tuple[int, str], ...]:
    if not isinstance(choices, list):
        return ()
    return tuple(
        (index, label)
        for choice in choices
        if isinstance(choice, Mapping)
        and isinstance(index := choice.get("index"), int)
        and not isinstance(index, bool)
        and isinstance(label := choice.get("label"), str)
    )


def typeahead_prefix(choices: Sequence[tuple[int, str]], goal: int) -> str | None:
    label = dict(choices).get(goal, "")
    if any(
        character not in PRINTABLE_KEYS or character in "\t\n\r" for character in label
    ):
        return None
    others = [other.casefold() for index, other in choices if index != goal]
    for end in range(1, len(label) + 1):
        prefix = label[:end]
        if not any(other.startswith(prefix.casefold()) for other in others):
            return prefix
    return None


def content_value(reply: object) -> object:
    if not isinstance(reply, Mapping):
        raise ProtocolError(STALE_REF, "element is detached")
    if reply.get("stale"):
        raise ProtocolError(STALE_REF, "element is detached")
    if "value" not in reply:
        raise invalid_target(f"the page refused the input: {reply.get('thrown')}")
    return reply["value"]


def admitted_ms(plan: Plan) -> float:
    paste = (
        PASTE_SETTLE_MS if any(step["kind"] == "clear" for step in plan.steps) else 0.0
    )
    return plan.elapsed_ms * PLAN_ADMIT_FACTOR + PLAN_ADMIT_MARGIN_MS + paste


def target_check(
    target: FirefoxTarget, point: Point, box: Box | None, *, uncovered: bool
) -> dict[str, object]:
    return {
        "frame": target.frame,
        "target": target.marker(),
        "point": [point.x, point.y],
        "box": None if box is None else [box.x, box.y, box.width, box.height],
        "uncovered": uncovered,
    }


def _scroll_state(value: object) -> tuple[float, float, float]:
    if not isinstance(value, list) or len(value) != 3:
        raise ProtocolError(STALE_REF, "element is detached")
    position, limit, size = (float(item) for item in value)
    return position, limit, size
