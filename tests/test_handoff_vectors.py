from __future__ import annotations

import asyncio
import dataclasses
import json
import os
import random
import threading
import unittest
from collections.abc import Callable
from enum import StrEnum
from pathlib import Path
from typing import cast

from betake.device_identity import (
    SCREEN_HEIGHT,
    STOCK_MACOS_RESERVED_SCREEN_HEIGHT,
    WINDOW_HEIGHT,
    WINDOW_WIDTH,
)
from betake.driver import (
    NO_FOCUSED_FIELD,
    DriverBox,
    FilledLogin,
    FocusedField,
    ForwardedInput,
    HistoryDirection,
    KeyPress,
    KeyStroke,
    LoadState,
    LoginRole,
    PanGesture,
    PastedText,
    PointerAim,
    PointerMove,
    PointerPath,
    PointerPress,
    PointerTap,
    SemanticDriver,
    TextEntry,
    WheelTurn,
    WindowRoom,
    WindowSize,
)
from betake.handoff import (
    FAST_POINTER_GAP_MS,
    MAX_CLICKS,
    MAX_FILL_CHARS,
    MAX_KEY_STROKES,
    MAX_PASTE_CHARS,
    MAX_PATH_POINTS,
    MAX_PATH_SPAN_MS,
    MAX_TEXT_CHARS,
    NAMED_KEYS,
    Handoff,
    HistoryStep,
    PasteMiss,
    ViewerEvent,
    _is_ping,
    answers_press,
    field_message,
    forward_viewer_input,
    moves_focus,
    parse_viewer_message,
    paste_miss_message,
)
from betake.handoff_window import (
    MAX_VIEWER_SIDE,
    MIN_VIEWER_SIDE,
    MIN_WINDOW_HEIGHT,
    MIN_WINDOW_WIDTH,
    WINDOW_STEP,
    ViewerArea,
    parse_viewer_report,
    window_size,
)
from betake.registry import POINTER_COORDINATE_LIMIT

VECTORS_DIRECTORY = (
    Path(__file__).resolve().parents[1] / "fixtures" / "core" / "handoff"
)
WRITE_VARIABLE = "BETAKE_WRITE_HANDOFF_VECTORS"
SEED = 20261120
RANDOM_QUEUES = 100
RANDOM_AREAS = 150
RANDOM_PATH_POINTS = 24
HUGE_INTEGER = str(2**1024 - 2**970)
LARGEST_ROUNDING_INTEGER = str(2**1024 - 2**970 - 1)
NESTING_PREFIX = '{"type":"move","x":1,"y":2,"z":'
KINDS: dict[type, str] = {
    PointerMove: "pointer_move",
    PointerPath: "pointer_path",
    PointerPress: "pointer_press",
    PointerAim: "pointer_aim",
    PointerTap: "pointer_tap",
    WheelTurn: "wheel_turn",
    PanGesture: "pan_gesture",
    KeyPress: "key_press",
    KeyStroke: "key_stroke",
    TextEntry: "text_entry",
    PastedText: "pasted_text",
    FilledLogin: "filled_login",
}
LIMIT = POINTER_COORDINATE_LIMIT


def nested(depth: int, inner: str = "", *, closed: bool = True) -> str:
    opened = NESTING_PREFIX + "[" * (depth - 1) + inner
    return opened + "]" * (depth - 1) + "}" if closed else opened


def message(**fields: object) -> str:
    return json.dumps(fields)


def moves(*points: tuple[object, object, object]) -> str:
    return message(
        type="moves", points=[{"x": x, "y": y, "t": t} for x, y, t in points]
    )


PARSED: tuple[tuple[str, str], ...] = (
    ("move", '{"type": "move", "x": 10.5, "y": 20}'),
    ("down-right-double", message(type="down", x=1, y=2, button="right", clicks=2)),
    ("up-defaults", '{"type": "up", "x": 1, "y": 2}'),
    ("down-middle", message(type="down", x=1, y=2, button="middle")),
    ("wheel", message(type="wheel", x=5, y=6, dx=0, dy=-120)),
    ("keydown-named", message(type="keydown", key="Enter")),
    ("keyup-printable", message(type="keyup", key="a")),
    ("keydown-escaped-printable", '{"type":"keydown","key":"\\u0041"}'),
    ("keydown-space", message(type="keydown", key=" ")),
    ("keydown-tilde", message(type="keydown", key="~")),
    ("keydown-f12", message(type="keydown", key="F12")),
    ("keydown-f13", message(type="keydown", key="F13")),
    ("keydown-delete-char", message(type="keydown", key="\x7f")),
    ("keydown-lone-surrogate", '{"type":"keydown","key":"\\ud800"}'),
    ("text", message(type="text", text="code 1234 é")),
    *((f"ending-{word}", message(type=word)) for word in ("done", "cancel", "close")),
    ("moves", moves((1, 2, 1000), (3, 4, 1004.25), (5, 6, 1008))),
    ("tap-defaults", message(type="tap", x=10, y=20)),
    ("tap-right-double", message(type="tap", x=10, y=20, button="right", clicks=2)),
    ("pan-update", message(type="pan", phase="update", x=1, y=2, dx=-3.5, dy=40)),
    ("pan-begin", message(type="pan", phase="begin", x=1, y=2, dx=0, dy=0)),
    ("key-count", message(type="key", key="Backspace", count=3)),
    ("key-default-count", message(type="key", key="Enter")),
    ("key-max-count", message(type="key", key="Tab", count=MAX_KEY_STROKES)),
    ("history-back", message(type="history", direction="back")),
    ("history-forward", message(type="history", direction="forward")),
    ("aim", message(type="aim", x=10.5, y=20)),
    ("not-json", "not json"),
    ("array", "[]"),
    ("string", '"ping"'),
    ("move-negative-x", message(type="move", x=-1, y=2)),
    ("move-negative-zero-float", '{"type":"move","x":-0.0,"y":2}'),
    ("move-negative-zero-integer", '{"type":"move","x":-0,"y":2}'),
    ("move-bool-x", message(type="move", x=True, y=2)),
    ("move-string-x", message(type="move", x="1", y=2)),
    ("move-float-overflow", '{"type": "move", "x": 1e309, "y": 2}'),
    ("move-over-limit", message(type="move", x=LIMIT + 1, y=2)),
    ("move-at-limit", message(type="move", x=LIMIT, y=LIMIT)),
    ("move-just-over-limit", message(type="move", x=100000.00000000001, y=2)),
    ("move-null-y", message(type="move", x=1, y=None)),
    ("down-unknown-button", message(type="down", x=1, y=2, button="back")),
    ("down-null-button", message(type="down", x=1, y=2, button=None)),
    ("down-list-button", message(type="down", x=1, y=2, button=["left"])),
    ("down-four-clicks", message(type="down", x=1, y=2, clicks=4)),
    ("down-zero-clicks", message(type="down", x=1, y=2, clicks=0)),
    ("down-float-clicks", message(type="down", x=1, y=2, clicks=2.0)),
    ("down-bool-clicks", message(type="down", x=1, y=2, clicks=True)),
    ("down-huge-clicks", '{"type":"down","x":1,"y":2,"clicks":' + HUGE_INTEGER + "}"),
    ("wheel-missing-dy", message(type="wheel", x=1, y=2, dx=0)),
    ("wheel-delta-at-limit", message(type="wheel", x=1, y=2, dx=-LIMIT, dy=LIMIT)),
    ("keydown-unidentified", message(type="keydown", key="Unidentified")),
    ("keydown-non-ascii", message(type="keydown", key="é")),
    ("keydown-two-chars", message(type="keydown", key="ab")),
    ("keydown-number", message(type="keydown", key=1)),
    ("text-empty", message(type="text", text="")),
    ("text-newline", message(type="text", text="line\nbreak")),
    ("text-delete", message(type="text", text="rub\x7fout")),
    ("text-at-bound", message(type="text", text="x" * MAX_TEXT_CHARS)),
    ("text-over-bound", message(type="text", text="x" * (MAX_TEXT_CHARS + 1))),
    ("text-pairs-at-bound", message(type="text", text="🔑" * MAX_TEXT_CHARS)),
    ("text-c1-control", message(type="text", text="a\x85b")),
    ("text-lone-surrogate", '{"type":"text","text":"lone\\ud800"}'),
    ("text-reversed-surrogates", '{"type":"text","text":"\\udfff\\ud83d"}'),
    ("text-number", message(type="text", text=12)),
    ("unknown-type", message(type="evaluate", script="1")),
    ("unknown-type-with-point", message(type="evaluate", x=1, y=2)),
    ("missing-type", message(x=1, y=2)),
    ("moves-empty", message(type="moves", points=[])),
    ("moves-object", message(type="moves", points={"x": 1, "y": 2, "t": 0})),
    ("moves-list-entry", message(type="moves", points=[[1, 2, 0]])),
    ("moves-missing-t", message(type="moves", points=[{"x": 1, "y": 2}])),
    ("moves-string-t", message(type="moves", points=[{"x": 1, "y": 2, "t": "0"}])),
    ("moves-overflowing-t", moves((1, 2, 1e309))),
    ("moves-negative-x", moves((-1, 2, 0))),
    ("moves-t-at-limit", moves((1, 2, -1e12), (1, 2, 1e12))),
    ("moves-t-over-limit", moves((1, 2, 1e12 + 1))),
    ("moves-integer-t", moves((1, 2, 7))),
    ("moves-at-bound", moves(*[(1, 1, index) for index in range(MAX_PATH_POINTS)])),
    (
        "moves-over-bound",
        moves(*[(1, 1, index) for index in range(MAX_PATH_POINTS + 1)]),
    ),
    ("tap-negative-x", message(type="tap", x=-1, y=2)),
    ("tap-over-limit", message(type="tap", x=1, y=100001)),
    ("tap-unknown-button", message(type="tap", x=1, y=2, button="back")),
    ("tap-zero-clicks", message(type="tap", x=1, y=2, clicks=0)),
    ("tap-four-clicks", message(type="tap", x=1, y=2, clicks=4)),
    ("tap-fractional-clicks", message(type="tap", x=1, y=2, clicks=1.5)),
    ("tap-bool-clicks", message(type="tap", x=1, y=2, clicks=True)),
    ("tap-max-clicks", message(type="tap", x=1, y=2, clicks=MAX_CLICKS)),
    ("aim-no-point", message(type="aim")),
    ("aim-no-y", message(type="aim", x=1)),
    ("aim-negative-x", message(type="aim", x=-1, y=2)),
    ("aim-string-x", message(type="aim", x="1", y=2)),
    ("aim-bool-x", message(type="aim", x=False, y=2)),
    ("pan-no-phase", message(type="pan", x=1, y=2, dx=0, dy=0)),
    ("pan-fling", message(type="pan", phase="fling", x=1, y=2, dx=0, dy=0)),
    ("pan-no-dy", message(type="pan", phase="update", x=1, y=2, dx=0)),
    ("pan-string-dy", message(type="pan", phase="update", x=1, y=2, dx=0, dy="4")),
    (
        "pan-dy-over-limit",
        message(type="pan", phase="update", x=1, y=2, dx=0, dy=LIMIT + 1),
    ),
    (
        "pan-dx-under-limit",
        message(type="pan", phase="update", x=1, y=2, dx=-LIMIT - 1, dy=0),
    ),
    ("pan-object-phase", message(type="pan", phase={"a": 1}, x=1, y=2, dx=0, dy=0)),
    ("key-unidentified", message(type="key", key="Unidentified")),
    ("key-missing", message(type="key")),
    ("key-zero-count", message(type="key", key="Backspace", count=0)),
    ("key-over-count", message(type="key", key="Backspace", count=MAX_KEY_STROKES + 1)),
    ("key-string-count", message(type="key", key="Backspace", count="2")),
    ("key-fractional-count", message(type="key", key="Backspace", count=2.5)),
    ("key-null-count", message(type="key", key="Backspace", count=None)),
    ("key-huge-count", '{"type":"key","key":"a","count":' + HUGE_INTEGER + "}"),
    ("history-missing", message(type="history")),
    ("history-up", message(type="history", direction="up")),
    ("history-upper-case", message(type="history", direction="BACK")),
    ("history-number", message(type="history", direction=-1)),
    ("history-list", message(type="history", direction=["back"])),
    ("back", message(type="back")),
    ("paste", message(type="paste", text="first line\nsecond\tcolumn\r\nthird é 🔑")),
    ("paste-at-bound", message(type="paste", text="x" * MAX_PASTE_CHARS)),
    ("paste-pairs-at-bound", message(type="paste", text="🔑" * MAX_PASTE_CHARS)),
    ("paste-over-bound", message(type="paste", text="x" * (MAX_PASTE_CHARS + 1))),
    (
        "paste-pairs-over-bound",
        message(type="paste", text="🔑" * (MAX_PASTE_CHARS + 1)),
    ),
    ("paste-nul", message(type="paste", text="code\x00")),
    ("paste-escape", message(type="paste", text="\x1b[2J")),
    ("paste-form-feed", message(type="paste", text="form\x0cfeed")),
    ("paste-delete", message(type="paste", text="rub\x7fout")),
    ("paste-lone-surrogate", message(type="paste", text="lone\ud800")),
    ("paste-reversed-surrogates", message(type="paste", text="\udfffreversed\ud83d")),
    ("paste-over-bound-with-controls", message(type="paste", text="\x00" * 2049)),
    ("paste-chord", message(type="paste", text="hunter2", chord=True)),
    ("paste-no-chord", message(type="paste", text="hunter2", chord=False)),
    ("paste-null-chord", message(type="paste", text="hunter2", chord=None)),
    ("paste-integer-chord", message(type="paste", text="hunter2", chord=1)),
    ("paste-string-chord", message(type="paste", text="hunter2", chord="true")),
    ("paste-over-bound-with-chord", message(type="paste", text="x" * 2049, chord=True)),
    ("paste-over-bound-null-chord", message(type="paste", text="x" * 2049, chord=None)),
    ("paste-empty", message(type="paste", text="")),
    ("paste-null", message(type="paste", text=None)),
    ("paste-number", message(type="paste", text=12345)),
    ("paste-list", message(type="paste", text=["hunter2"])),
    ("paste-missing", '{"type": "paste"}'),
    (
        "fill-login",
        message(type="fill", username="ada@example.com", password="c0rrect horse é"),
    ),
    ("fill-username", message(type="fill", username="ada")),
    ("fill-password", message(type="fill", password=" spaced 🔑 ")),
    ("fill-code", message(type="fill", code="482193")),
    (
        "fill-at-bound-extra-key",
        message(type="fill", password="x" * MAX_FILL_CHARS, selector="#p"),
    ),
    (
        "fill-over-bound",
        message(type="fill", username="ada", password="x" * (MAX_FILL_CHARS + 1)),
    ),
    ("fill-nothing", message(type="fill")),
    ("fill-only-other-keys", message(type="fill", selector="#password", x=1, y=2)),
    ("fill-empty-password", message(type="fill", username="ada", password="")),
    ("fill-tab", message(type="fill", username="ada", password="tab\tbed")),
    ("fill-newline", message(type="fill", username="line\nbreak")),
    ("fill-nul", message(type="fill", password="nul\x00")),
    ("fill-delete", message(type="fill", password="rub\x7fout")),
    ("fill-c1-control", message(type="fill", password="next\x85line")),
    ("fill-last-c1-control", message(type="fill", password="a\x9fb")),
    ("fill-after-c1", message(type="fill", password="a\xa0b")),
    ("fill-escape", message(type="fill", code="\x1b[2J")),
    ("fill-null", message(type="fill", username=None)),
    ("fill-number", message(type="fill", username="ada", password=12345)),
    ("fill-list", message(type="fill", password=["hunter2"])),
    ("fill-object", message(type="fill", password={"value": "hunter2"})),
    ("fill-lone-surrogate", '{"type":"fill","username":"\\ud800"}'),
    ("ping", message(type="ping")),
    ("ping-duplicated", '{"type":"ping","type":"ping"}'),
    ("ping-with-extra-key", message(type="ping", at=1)),
    ("area", '{"type":"area","width":411.5,"height":760}'),
    ("area-tap", '{"type":"tap","width":400,"height":800}'),
    ("area-no-height", '{"type":"area","width":400}'),
    ("area-string-width", '{"type":"area","width":"400","height":800}'),
    ("area-bool-width", '{"type":"area","width":true,"height":800}'),
    ("area-nan-width", '{"type":"area","width":NaN,"height":800}'),
    ("area-infinite-width", '{"type":"area","width":Infinity,"height":800}'),
    ("area-under-side", message(type="area", width=MIN_VIEWER_SIDE - 1, height=800)),
    (
        "area-at-sides",
        message(type="area", width=MIN_VIEWER_SIDE, height=MAX_VIEWER_SIDE),
    ),
    ("area-over-side", message(type="area", width=400, height=MAX_VIEWER_SIDE + 1)),
    ("area-negative-width", '{"type":"area","width":-400,"height":800}'),
    ("area-invalid-with-point", '{"type":"area","width":1,"height":1,"x":1,"y":2}'),
    ("area-huge-width", '{"type":"area","width":' + HUGE_INTEGER + ',"height":"a"}'),
    (
        "area-invalid-huge-x",
        '{"type":"area","width":1,"height":1,"x":' + HUGE_INTEGER + "}",
    ),
    ("nan-in-extra-key", '{"type":"move","x":1,"y":2,"z":NaN}'),
    (
        "infinities-in-extra-keys",
        '{"type":"move","x":1,"y":2,"a":Infinity,"b":-Infinity}',
    ),
    ("nan-as-x", '{"type":"move","x":NaN,"y":2}'),
    ("negative-nan-literal", '{"type":"move","x":1,"y":2,"z":-NaN}'),
    ("overflowing-float-in-extra-key", '{"type":"move","x":1,"y":2,"z":1e400}'),
    ("duplicate-type-last-wins", '{"type":"aim","type":"move","x":1,"y":2}'),
    ("duplicate-x-last-wins", '{"type":"move","x":-1,"x":3,"y":2}'),
    ("escaped-key-name", '{"\\u0074ype":"move","x":1,"y":2}'),
    ("byte-order-mark", "\ufeff" + message(type="move", x=1, y=2)),
    ("trailing-data", message(type="move", x=1, y=2) + "x"),
    ("surrounding-whitespace", " \t\n" + message(type="move", x=1, y=2) + "\r\n"),
    ("trailing-comma", '{"type":"move","x":1,"y":2,}'),
    ("control-in-string", '{"type":"text","text":"a\tb"}'),
    ("bad-escape", '{"type":"text","text":"\\x41"}'),
    ("short-unicode-escape", '{"type":"text","text":"\\u12"}'),
    ("integer-at-digit-limit", '{"type":"move","x":1,"y":2,"z":' + "9" * 4300 + "}"),
    ("integer-over-digit-limit", '{"type":"move","x":1,"y":2,"z":' + "9" * 4301 + "}"),
    (
        "negative-integer-at-digit-limit",
        '{"type":"move","x":1,"y":2,"z":-' + "9" * 4300 + "}",
    ),
    ("huge-integer-x", '{"type":"move","x":' + HUGE_INTEGER + ',"y":2}'),
    (
        "largest-finite-integer-x",
        '{"type":"move","x":' + LARGEST_ROUNDING_INTEGER + ',"y":2}',
    ),
    (
        "huge-integer-in-extra-key",
        '{"type":"move","x":1,"y":2,"z":' + HUGE_INTEGER + "}",
    ),
    ("huge-integer-y-after-bad-x", '{"type":"zzz","x":"a","y":' + HUGE_INTEGER + "}"),
    ("huge-integer-x-unknown-type", '{"type":"zzz","x":' + HUGE_INTEGER + ',"y":1}'),
    (
        "huge-integer-dx",
        '{"type":"wheel","x":1,"y":2,"dx":' + HUGE_INTEGER + ',"dy":0}',
    ),
    (
        "huge-integer-dx-bad-point",
        '{"type":"wheel","x":-1,"y":2,"dx":' + HUGE_INTEGER + ',"dy":0}',
    ),
    (
        "huge-integer-dy-bad-phase",
        '{"type":"pan","x":1,"y":2,"dx":0,"dy":' + HUGE_INTEGER + "}",
    ),
    (
        "huge-integer-t-after-bad-x",
        '{"type":"moves","points":[{"x":"a","y":1,"t":' + HUGE_INTEGER + "}]}",
    ),
    (
        "huge-integer-t-in-second-entry",
        '{"type":"moves","points":[{"x":-1,"y":1,"t":0},{"x":1,"y":1,"t":'
        + HUGE_INTEGER
        + "}]}",
    ),
    ("huge-integer-x-for-text", '{"type":"text","text":"a","x":' + HUGE_INTEGER + "}"),
    ("list-type", '{"type":[]}'),
    ("object-type", '{"type":{"a":1}}'),
    ("list-type-for-area", '{"type":["area"],"width":400,"height":800}'),
    ("null-type", '{"type":null,"x":1,"y":2}'),
    ("number-type", '{"type":1,"x":1,"y":2}'),
)

NESTED: tuple[tuple[str, int, str, bool], ...] = (
    ("nesting-in-extra-key", 8000, "", True),
    ("nesting-python-always-reads", 9900, "", True),
    ("nesting-python-never-reads", 10000, "", True),
    ("nesting-read-past-9900", 9902, "", True),
    ("nesting-deepest-the-broker-reads", 9993, "", True),
    ("nesting-shallowest-the-broker-refuses", 9994, "", True),
    ("nesting-cut-off-past-9900", 9902, "", False),
    ("nesting-cut-off-deepest-malformed", 9992, "", False),
    ("nesting-cut-off-shallowest-refused", 9993, "", False),
    ("nesting-cut-off-near-10000", 9997, "", False),
    ("nesting-cut-off-after-value-deepest-malformed", 9989, "1", False),
    ("nesting-cut-off-after-value-shallowest-refused", 9990, "1", False),
    ("nesting-cut-off-after-brace-deepest-malformed", 9988, "{", False),
    ("nesting-cut-off-after-brace-shallowest-refused", 9989, "{", False),
    ("nesting-nan-deepest-read", 9992, "NaN", True),
    ("nesting-nan-shallowest-refused", 9993, "NaN", True),
    ("nesting-long-integer-deepest-malformed", 9992, "9" * 4301, True),
    ("nesting-long-integer-shallowest-refused", 9993, "9" * 4301, True),
)


def plain(value: object) -> object:
    if isinstance(value, StrEnum):
        return value.value
    if dataclasses.is_dataclass(value) and not isinstance(value, type):
        return {
            field.name: plain(getattr(value, field.name))
            for field in dataclasses.fields(value)
        }
    if isinstance(value, tuple):
        return [plain(item) for item in value]
    return value


def forwarded(event: ForwardedInput) -> dict[str, object]:
    encoded = plain(event)
    assert isinstance(encoded, dict)
    return {"kind": KINDS[type(event)], **encoded}


def event_outcome(event: ViewerEvent) -> object:
    if event is None:
        return None
    if isinstance(event, HistoryStep):
        return {"history": event.direction.value}
    if isinstance(event, PasteMiss):
        return {"paste_missed": event.value}
    return {"forward": forwarded(event)}


def area_outcome(area: ViewerArea | None) -> object:
    return None if area is None else {"area": plain(area)}


def loopback(payload: str) -> object:
    if _is_ping(payload):
        return {"ping": True}
    area = parse_viewer_report(payload)
    if area is not None:
        return area_outcome(area)
    return event_outcome(parse_viewer_message(payload))


def outcome(read: Callable[[], object]) -> object:
    try:
        return read()
    except Exception as error:  # noqa: BLE001
        return {"raises": type(error).__name__}


def read_as_the_broker_does[T](read: Callable[[], T]) -> T:
    read_back: list[T] = []

    async def serve() -> None:
        async def read_input() -> None:
            read_back.append(read())

        await asyncio.ensure_future(read_input())

    reader = threading.Thread(target=asyncio.run, args=(serve(),))
    reader.start()
    reader.join()
    return read_back[0]


def nesting_fields(depth: int, inner: str, closed: bool) -> dict[str, object]:
    return {
        "nested_depth": depth,
        **({"inner": inner} if inner else {}),
        **({} if closed else {"closed": False}),
    }


def parsed(
    name: str, payload: str, nesting: dict[str, object] | None = None
) -> dict[str, object]:
    return {
        "name": name,
        **({"payload": payload} if nesting is None else nesting),
        "input": outcome(lambda: event_outcome(parse_viewer_message(payload))),
        "area": outcome(lambda: area_outcome(parse_viewer_report(payload))),
        "loopback": outcome(lambda: loopback(payload)),
        **focus(payload),
    }


def focus(payload: str) -> dict[str, bool]:
    try:
        event = parse_viewer_message(payload)
    except Exception:  # noqa: BLE001
        return {}
    if isinstance(event, ForwardedInput):
        return {
            "moves_focus": moves_focus(event),
            "answers_press": answers_press(event),
        }
    return {}


FIELDS: tuple[FocusedField, ...] = (
    NO_FOCUSED_FIELD,
    FocusedField(
        True, True, DriverBox(1.0, 2.0, 300.0, 40.0), DriverBox(5.0, 6.0, 0.0, 20.0)
    ),
    FocusedField(True, False, DriverBox(0.5, -0.0, 1.25, 1e-7), None),
    *(
        FocusedField(
            True,
            False,
            DriverBox(1.0, 2.0, 3.0, 4.0),
            None,
            role,
            role is not LoginRole.NONE,
        )
        for role in LoginRole
    ),
)


def messages() -> dict[str, object]:
    return {
        "constants": {
            "pointer_coordinate_limit": POINTER_COORDINATE_LIMIT,
            "max_text_chars": MAX_TEXT_CHARS,
            "max_paste_chars": MAX_PASTE_CHARS,
            "max_fill_chars": MAX_FILL_CHARS,
            "max_clicks": MAX_CLICKS,
            "max_key_strokes": MAX_KEY_STROKES,
            "max_path_points": MAX_PATH_POINTS,
            "max_path_span_ms": MAX_PATH_SPAN_MS,
            "fast_pointer_gap_ms": FAST_POINTER_GAP_MS,
            "named_keys": sorted(NAMED_KEYS),
            "min_viewer_side": MIN_VIEWER_SIDE,
            "max_viewer_side": MAX_VIEWER_SIDE,
        },
        "parse": read_as_the_broker_does(
            lambda: (
                [parsed(name, payload) for name, payload in PARSED]
                + [
                    parsed(
                        name,
                        nested(depth, inner, closed=closed),
                        nesting_fields(depth, inner, closed),
                    )
                    for name, depth, inner, closed in NESTED
                ]
            )
        ),
        "field_messages": [
            {"field": plain(field), "message": field_message(field)} for field in FIELDS
        ],
        "paste_miss_messages": [
            {"miss": miss.value, "message": paste_miss_message(miss)}
            for miss in PasteMiss
        ],
    }


class RecordingDriver:
    def __init__(self, steps: list[object]) -> None:
        self.steps = steps

    async def forward_input(self, tab_id: str, event: ForwardedInput) -> None:
        self.steps.append({"forward": forwarded(event)})

    async def traverse_history(
        self, tab_id: str, direction: HistoryDirection, *, wait_until: LoadState
    ) -> None:
        self.steps.append({"history": direction.value})

    async def focused_field(self, tab_id: str) -> FocusedField:
        raise LookupError(tab_id)


async def forwarded_steps(payloads: list[str]) -> list[object]:
    steps: list[object] = []
    pending: asyncio.Queue[ViewerEvent] = asyncio.Queue()
    for payload in payloads:
        event = parse_viewer_message(payload)
        assert event is not None, payload
        pending.put_nowait(event)
    pending.put_nowait(None)

    async def report(sent: dict[str, object]) -> None:
        if sent["type"] == "paste_missed":
            steps.append({"paste_missed": sent["reason"]})

    await forward_viewer_input(
        cast("SemanticDriver", RecordingDriver(steps)),
        Handoff("tab-1", "example.com", "sign in"),
        pending,
        report,
    )
    return steps


def path(*stamps: float, y: float = 1) -> str:
    return moves(*((index, y, stamp) for index, stamp in enumerate(stamps)))


def turn(dy: float, x: float = 5, dx: float = 0) -> str:
    return message(type="wheel", x=x, y=6, dx=dx, dy=dy)


def pan(phase: str, dy: float = 0, x: float = 5) -> str:
    return message(type="pan", phase=phase, x=x, y=6, dx=0, dy=dy)


MOVE = message(type="move", x=1, y=1)
AIM = message(type="aim", x=5, y=6)
TAP = message(type="tap", x=5, y=6)
DOWN = message(type="down", x=5, y=6)
UP = message(type="up", x=5, y=6)

MERGED: tuple[tuple[str, list[str]], ...] = (
    ("lone-move", [MOVE]),
    ("one-frame", [path(1000, 1004.25, 1008)]),
    ("one-frame-backwards", [path(50, 56, 52, 59)]),
    ("one-frame-at-span", [path(0, MAX_PATH_SPAN_MS)]),
    ("stalled-frame", [path(0, 0.5, 100, 200)]),
    ("backlog", [MOVE, path(100, 108), MOVE, path(200, 200.4)]),
    ("queued-frames", [path(961, 963), path(966, 968, 970)]),
    ("queued-frames-past-span", [path(0, 0.5), path(100, 200)]),
    ("frames-at-the-stamp-limit", [path(-1e12, 1e12), path(-1e12)]),
    ("tied-thousandths", [path(0, 0.0625, 0.1875, 2.0005)]),
    (
        "tenths-past-span",
        [path(*(index / 10 for index in range(128))) for _ in range(3)],
    ),
    ("wheel-tenths", [turn(0.1, dx=-0.7)] * 10),
    ("lone-wheel", [turn(-120)]),
    ("wheel-other-point", [turn(40), turn(40, x=7)]),
    ("wheel-then-move", [turn(40), MOVE, turn(40)]),
    ("wheel-to-limit", [turn(LIMIT - 1), turn(1), turn(-LIMIT)]),
    ("wheel-past-limit", [turn(LIMIT - 1), turn(2)]),
    ("wheel-negative-past-limit", [turn(0, dx=-LIMIT), turn(0, dx=-1)]),
    ("wheel-negative-zero", [message(type="wheel", x=5, y=6, dx=-0.0, dy=-0.0)]),
    ("wheels-negative-zero", [message(type="wheel", x=5, y=6, dx=-0.0, dy=-0.0)] * 2),
    ("wheel-rounding", [turn(1e-16), turn(1), turn(1e16 / 1e12)]),
    (
        "aim-then-aim",
        [AIM, message(type="aim", x=7, y=8), message(type="aim", x=9, y=9)],
    ),
    ("aim-then-tap", [AIM, TAP]),
    (
        "aim-then-right-tap",
        [AIM, message(type="tap", x=5, y=6, button="right", clicks=2)],
    ),
    ("aim-then-down", [AIM, DOWN]),
    ("aim-then-pan-begin", [AIM, pan("begin"), pan("update", 4)]),
    ("aim-then-up", [AIM, UP]),
    ("aim-then-move", [AIM, MOVE]),
    ("aim-then-pan-update", [AIM, pan("update", 4)]),
    ("aim-then-pan-end", [AIM, pan("end")]),
    ("aim-then-wheel", [AIM, turn(4)]),
    ("aim-then-key", [AIM, message(type="keydown", key="a")]),
    ("aim-then-text", [AIM, message(type="text", text="a")]),
    ("aim-then-paste", [AIM, message(type="paste", text="a")]),
    ("aim-then-fill", [AIM, message(type="fill", password="a")]),
    ("tap-then-tap", [TAP, TAP]),
    ("pan-updates", [pan("update", 0.25)] * 8),
    ("pan-gesture", [pan("begin"), pan("update", 1), pan("update", 2), pan("end")]),
    ("pan-other-point", [pan("update", 1), pan("update", 1, x=7)]),
    ("pan-then-wheel", [pan("update", 1), turn(1)]),
    ("pan-to-limit", [pan("update", LIMIT - 1), pan("update", 1)]),
    ("pan-past-limit", [pan("update", LIMIT - 1), pan("update", 2)]),
    (
        "held-keys",
        [message(type="keydown", key="a"), message(type="keydown", key="Shift")],
    ),
    (
        "pressed-again",
        [
            message(type="keydown", key="a"),
            message(type="keydown", key="b"),
            message(type="keydown", key="a"),
        ],
    ),
    (
        "released-keys",
        [message(type="keydown", key="a"), message(type="keyup", key="a")],
    ),
    (
        "held-buttons",
        [
            DOWN,
            message(type="down", x=1, y=2, button="right"),
            message(type="down", x=3, y=4),
        ],
    ),
    ("released-button", [DOWN, UP]),
    ("history-between-moves", [MOVE, message(type="history", direction="back"), MOVE]),
    (
        "paste-miss-between-wheels",
        [turn(1), message(type="paste", text="x" * 2049), turn(1)],
    ),
    ("pastes", [message(type="paste", text="a\nb")] * 2),
    ("fills", [message(type="fill", username="ada", password="hunter2")] * 2),
    (
        "lone-surrogates",
        [
            message(type="text", text="lone\ud800"),
            message(type="fill", username="\udfff", password="a\ud83d"),
        ],
    ),
    (
        "text-and-keys",
        [
            message(type="text", text="a"),
            message(type="key", key="Enter"),
            message(type="text", text="b"),
        ],
    ),
)


def random_payload(rng: random.Random) -> str:
    x, y = rng.choice([5, 7]), 6
    kind = rng.randrange(12)
    if kind == 0:
        return message(type="move", x=rng.uniform(0, 2000), y=rng.uniform(0, 2000))
    if kind in (1, 2):
        start = rng.choice([0.0, rng.uniform(-1e12, 1e12), rng.uniform(0, 1e6)])
        stamps = [start]
        for _ in range(rng.randrange(RANDOM_PATH_POINTS)):
            stamps.append(
                stamps[-1]
                + rng.choice([0.1, 1 / 3, rng.uniform(-5, 40), 1e-7, 16.6667])
            )
        return moves(
            *((rng.uniform(0, 1000), rng.uniform(0, 1000), stamp) for stamp in stamps)
        )
    if kind in (3, 4):
        return message(
            type="wheel",
            x=x,
            y=y,
            dx=rng.choice([0, rng.uniform(-50, 50)]),
            dy=rng.choice([0.1, -0.7, rng.uniform(-3e4, 3e4), 120]),
        )
    if kind in (5, 6):
        return message(
            type="pan",
            phase=rng.choice(["update", "update", "begin", "end"]),
            x=x,
            y=y,
            dx=rng.uniform(-9, 9),
            dy=rng.choice([0.25, rng.uniform(-4e4, 4e4)]),
        )
    if kind == 7:
        return message(type="aim", x=x, y=y)
    if kind == 8:
        return message(
            type=rng.choice(["down", "up", "tap"]),
            x=x,
            y=y,
            button=rng.choice(["left", "right"]),
        )
    if kind == 9:
        return message(
            type=rng.choice(["keydown", "keyup"]),
            key=rng.choice(["a", "Shift", "Enter"]),
        )
    if kind == 10:
        return message(type="history", direction=rng.choice(["back", "forward"]))
    return message(type="paste", text=rng.choice(["a", "\x00"]))


def random_queues() -> list[tuple[str, list[str]]]:
    rng = random.Random(SEED)
    return [
        (f"random-{index}", [random_payload(rng) for _ in range(rng.randrange(1, 24))])
        for index in range(RANDOM_QUEUES)
    ]


def merges() -> dict[str, object]:
    return {
        "merges": [
            {"name": name, "queue": queue, "steps": asyncio.run(forwarded_steps(queue))}
            for name, queue in (*MERGED, *random_queues())
        ]
    }


ROOM = WindowRoom(
    WindowSize(WINDOW_WIDTH, WINDOW_HEIGHT),
    WindowSize(0, 86),
    SCREEN_HEIGHT - STOCK_MACOS_RESERVED_SCREEN_HEIGHT,
)
ROOMS: tuple[WindowRoom, ...] = (
    ROOM,
    WindowRoom(WindowSize(560, 700), WindowSize(0, 80), 700),
    WindowRoom(WindowSize(1280, 800), WindowSize(16, 91), 777),
    WindowRoom(WindowSize(1440, 900), WindowSize(0, 86), 500),
    WindowRoom(WindowSize(1920, 1200), WindowSize(-8, 0), 1417),
)
AREAS: tuple[tuple[float, float], ...] = (
    (475, 605),
    (840, 700),
    (820, 1180),
    (1180, 820),
    (850, 390),
    (1280, 720),
    (1440, 800),
    (1920, 1000),
    (413, 771),
    (411.5, 760),
    (MIN_VIEWER_SIDE, MAX_VIEWER_SIDE),
    (MAX_VIEWER_SIDE, MIN_VIEWER_SIDE),
    (619.9999999999999, 620),
    (620, 620),
    (1439.9999999999998, MIN_VIEWER_SIDE),
)


def areas() -> list[tuple[float, float]]:
    rng = random.Random(SEED)
    drawn: list[tuple[float, float]] = list(AREAS)
    for _ in range(RANDOM_AREAS):
        side = rng.choice([rng.uniform, rng.randint])
        drawn.append(
            (side(MIN_VIEWER_SIDE, 2000), side(MIN_VIEWER_SIDE, MAX_VIEWER_SIDE))
        )
    return drawn


def window() -> dict[str, object]:
    return {
        "constants": {
            "window_step": WINDOW_STEP,
            "min_window_width": MIN_WINDOW_WIDTH,
            "min_window_height": MIN_WINDOW_HEIGHT,
        },
        "fits": [
            {
                "area": plain(ViewerArea(width, height)),
                "room": plain(room),
                "size": plain(window_size(ViewerArea(width, height), room)),
            }
            for room in ROOMS
            for width, height in areas()
        ],
    }


VECTORS: dict[str, Callable[[], dict[str, object]]] = {
    "messages.json": messages,
    "merges.json": merges,
    "window.json": window,
}


def rendered(vectors: dict[str, object]) -> str:
    sections = [
        f"{json.dumps(name)}: [\n"
        + ",\n".join(json.dumps(entry) for entry in entries)
        + "\n]"
        if isinstance(entries, list)
        else f"{json.dumps(name)}: {json.dumps(entries)}"
        for name, entries in vectors.items()
    ]
    return "{\n" + ",\n".join(sections) + "\n}\n"


class HandoffVectorTests(unittest.TestCase):
    def test_the_recorded_vectors_are_what_python_produces(self) -> None:
        for file_name, vectors in VECTORS.items():
            path = VECTORS_DIRECTORY / file_name
            text = rendered(vectors())
            if os.environ.get(WRITE_VARIABLE) == "1":
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, encoding="utf-8")
            with self.subTest(file=file_name):
                self.assertEqual(
                    text,
                    path.read_text(encoding="utf-8"),
                    f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run "
                    "python -m unittest tests.test_handoff_vectors",
                )

    def test_names_are_unique(self) -> None:
        for name, entries in (
            ("parse", [*PARSED, *NESTED]),
            ("merges", [*MERGED, *random_queues()]),
        ):
            with self.subTest(section=name):
                names = [entry[0] for entry in entries]
                self.assertEqual(len(names), len(set(names)))

    def test_every_way_python_raises_is_recorded(self) -> None:
        recorded = messages()["parse"]
        assert isinstance(recorded, list)
        raised = {
            outcome["raises"]
            for entry in recorded
            for outcome in (entry["input"], entry["area"], entry["loopback"])
            if isinstance(outcome, dict) and "raises" in outcome
        }
        self.assertEqual({"OverflowError", "RecursionError", "TypeError"}, raised)


if __name__ == "__main__":
    unittest.main()
