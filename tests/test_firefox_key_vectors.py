from __future__ import annotations

import asyncio
import contextlib
import functools
import itertools
import json
import os
import unicodedata
import unittest
import unittest.mock
from collections.abc import Callable, Iterator, Mapping, Sequence
from pathlib import Path
from typing import cast

from betake.date_keys import (
    SEGMENT_PARTS,
    SEGMENTED_TYPES,
    SegmentFacts,
    segment_keys,
)
from betake.driver import KeyPress, PastedText
from betake.firefox_handoff import (
    HANDOFF_KEYS,
    browser_shortcut,
    handoff_key,
    held_modifiers,
)
from betake.firefox_input import (
    BROWSER_CHORD_DETAIL,
    COMMAND_ALIASES,
    KEY_ALIASES,
    LINUX_EDITING,
    MACOS_EDITING,
    NAMED_KEYS,
    PRINTABLE_KEYS,
    EditingKeys,
    Key,
    chord_named,
    dropdown_keys,
    key_named,
    page_safe,
    typeahead_prefix,
)
from betake.protocol import ProtocolError
from tests.test_firefox_handoff import TAB, Handoff

VECTORS_DIR = (
    Path(__file__).resolve().parents[1] / "fixtures" / "firefox" / "input" / "keys"
)
WRITE_VARIABLE = "BETAKE_WRITE_FIREFOX_KEY_VECTORS"
PLATFORMS: tuple[tuple[str, EditingKeys], ...] = (
    ("macos", MACOS_EDITING),
    ("linux", LINUX_EDITING),
)
FAULTS = (KeyError, ValueError, ArithmeticError)
CODE_POINTS = range(0x110000)
ASCII = range(0x80)
MODIFIERS = ("Shift", "Control", "Alt", "Meta")
MODIFIER_SETS: tuple[tuple[str, ...], ...] = tuple(
    held
    for size in range(len(MODIFIERS) + 1)
    for held in itertools.combinations(MODIFIERS, size)
)
TYPED_CHARACTERS = tuple(chr(code) for code in range(0x20, 0x7F))
KEY_NAMES = (*NAMED_KEYS, *TYPED_CHARACTERS)
NAMES = (
    *NAMED_KEYS,
    *KEY_ALIASES,
    *sorted(COMMAND_ALIASES),
    *HANDOFF_KEYS,
    *(chr(code) for code in ASCII),
    "",
    "Hyper",
    "enter",
    "SPACE",
    "Space ",
    "space",
    "ctrl",
    "F0",
    "F13",
    "ab",
    "AB",
    "é",
    "É",
    "K",
    "İ",
    "ſ",
    "Ａ",
    "\U0001d41a",
)
CHORD_PREFIXES = ("", "Shift+", "Meta+", "Control+", "Alt+")
STACKED_PREFIXES = (
    "Meta+Shift+",
    "Control+Shift+",
    "Alt+Shift+",
    "Control+Alt+",
    "Cmd+",
    "Shift+Meta+",
)
STACKED_LASTS = (
    "a",
    "A",
    "z",
    "Z",
    "1",
    "!",
    "/",
    "?",
    "+",
    "=",
    "Tab",
    "Enter",
    "Backspace",
    "Delete",
    "ArrowLeft",
    "ArrowUp",
    "Home",
    "End",
    "PageDown",
    "Escape",
    "Space",
    "F5",
    "Shift",
    "Meta",
)
WORDED_CHORDS = (
    "",
    "+",
    "++",
    "+++",
    "Shift++",
    "Meta++",
    "Alt++",
    "a++",
    "+a",
    "a+",
    "Meta+",
    "Meta++a",
    "Meta+Shift+",
    "Hyper",
    "Meta+Hyper",
    "Hyper+a",
    "Hyper+Nope",
    "Shift+Shift",
    "Shift+Shift+a",
    "a+b",
    "a+B",
    "a+Shift+b",
    "Enter+a",
    "Meta+Meta",
    "Esc",
    "Return",
    "Up",
    "Shift+Down",
    "Option+Left",
    "Option+Shift+Right",
    "Ctrl+a",
    "Ctrl+A",
    "Cmd+a",
    "Cmd+A",
    "Cmd+v",
    "Command+Shift+z",
    "Command+Shift+Z",
    "ControlOrMeta+z",
    "ControlOrMeta+Z",
    "Cmd+Backspace",
    "Cmd+Option+a",
    "Meta+Control+a",
    "Control+Alt+@",
    "Control+Alt+Shift+2",
    "Meta+Control+Alt+@",
    "Alt+@",
    " ",
    "Shift+ ",
    "Meta+ ",
    "\n",
    "\t",
    "Shift+\t",
    "K",
    "Shift+K",
    "Meta+K",
    "é",
    "Meta+é",
    "CapsLock",
    "meta+a",
    "Meta + a",
    "Meta+a ",
)
TESTED_CHORDS = (
    "Meta+a",
    "Shift++",
    "Meta+Shift+z",
    "Meta+A",
    "Alt+A",
    "Meta+?",
    "Meta+Z",
    "Control+a",
    "Control+Shift+z",
    "Control+A",
    "Control+Z",
    "a",
    "Shift+A",
    "Enter",
    "Control+z",
    "Control+c",
    "Control+x",
    "Control+ArrowLeft",
    "Control+Shift+ArrowRight",
    "Control+End",
    "Control+Shift+Home",
    "Control+Backspace",
    "Control+Delete",
    "Control+q",
    "Control+w",
    "Control+t",
    "Control+n",
    "Control+l",
    "Control+o",
    "Control+s",
    "Control+p",
    "Control+v",
    "Control+PageDown",
    "Control+Tab",
    "Control+Shift+Delete",
    "Control+1",
    "Control+=",
    "Alt+ArrowLeft",
    "Alt+ArrowRight",
    "Alt+Home",
    "Meta+z",
    "Control",
    "?",
    "Tab",
    "Shift+Tab",
    "Escape",
    "Space",
    "Meta+c",
    "Meta+x",
    "Meta+ArrowDown",
    "Meta+Shift+ArrowUp",
    "Meta+Backspace",
    "Alt+Shift+ArrowRight",
    "Alt+Delete",
    "Shift+End",
    "PageDown",
    "Meta+q",
    "Meta+w",
    "Meta+t",
    "Meta+n",
    "Meta+l",
    "Meta+o",
    "Meta+s",
    "Meta+p",
    "Meta+v",
    "Meta+ArrowLeft",
    "Meta+ArrowRight",
    "Meta+Shift+Backspace",
    "Meta+Shift+Delete",
    "Meta+1",
    "Meta+=",
    "Meta+Enter",
    "Shift+Escape",
    "Control+Shift+Tab",
    "F5",
    "F6",
    "F11",
    "Insert",
    "Meta",
    "Shift",
    "A",
    "!",
    "Shift+a",
    "Shift+/",
    "Shift+1",
)
HELD_WITH_OTHER_KEYS: tuple[tuple[str, ...], ...] = (
    ("a",),
    ("Enter",),
    ("Shift", "a"),
    ("a", "Shift"),
    ("Shift", "Shift"),
    ("Meta", "Meta", "Shift"),
)
ROOMS = (1, 2, 4, 5)
DROPDOWN_ORDERS: tuple[tuple[tuple[int, ...], tuple[int | None, ...]], ...] = (
    (ROOMS, (None, *range(-1, 8))),
    (tuple(range(24)), (None, *range(-1, 25))),
    ((7,), (None, 0, 7, 9)),
    ((3, 1, 2), (None, 0, 1, 2, 3, 4)),
    ((1, 1, 2), (None, 0, 1, 2)),
)
LONG_ORDER = tuple(range(200))
LONG_DROPDOWN_MOVES: tuple[tuple[int | None, int], ...] = (
    (150, 3),
    (10, 197),
    (190, 197),
    (185, 197),
    (None, 199),
    (None, 0),
    (None, 99),
    (None, 100),
    (0, 199),
    (199, 0),
    (100, 150),
    (100, 50),
)
MISSING_GOALS: tuple[tuple[tuple[int, ...], int | None, int], ...] = (
    (ROOMS, 1, 3),
    ((), None, 0),
)
FLOORS = tuple((index, f"Floor {index}") for index in range(1, 121))
TYPEAHEAD_CASES: tuple[tuple[tuple[tuple[int, str], ...], int], ...] = (
    (FLOORS, 60),
    (FLOORS, 120),
    (FLOORS, 12),
    (FLOORS, 1),
    (FLOORS, 121),
    (((1, "Single"), (2, "Double"), (4, "Single"), (5, "Double")), 5),
    (((1, "Single"), (2, "garden")), 2),
    (((1, "Single"), (2, "garden")), 1),
    (((1, "Café"), (2, "Bar")), 1),
    (((1, "Café"), (2, "Bar")), 2),
    (((1, "Bar"), (2, "Éclair")), 1),
    (((1, "bar"), (2, "BARN")), 1),
    (((1, "BAR"), (2, "barn")), 1),
    (((1, "Bar"), (2, "bar")), 1),
    (((1, "Barn"), (2, "bar")), 1),
    (((1, "A b"), (2, "a c")), 1),
    (((1, "Tab\there"), (2, "x")), 1),
    (((1, "Line\nbreak"), (2, "x")), 1),
    (((1, ""), (2, "x")), 1),
    (((1, "x"), (2, "")), 1),
    (((1, "x"),), 1),
    ((), 1),
    (((1, "first"), (1, "second"), (2, "fir")), 1),
    (((1, "first"), (1, "second"), (2, "sec")), 1),
    (((1, "A+b"), (2, "a-b")), 1),
    (((1, "x~"), (2, "Xé")), 1),
)
ISO_DATE = ("year", "month", "day")
US_DATE = ("month", "day", "year")
DAY_TIME = ("hour", "minute")
DAY_SECONDS = ("hour", "minute", "second")
DAY_MILLISECONDS = ("hour", "minute", "second", "millisecond")
US_TIME = ("hour", "minute", "dayPeriod")
US_SECONDS = ("hour", "minute", "second", "dayPeriod")
PERIOD_FIRST = ("dayPeriod", "hour", "minute")
US_DATETIME = (*US_DATE, *US_TIME)
SEGMENT_KEY_CASES: tuple[tuple[str, str, tuple[str, ...]], ...] = (
    ("date", "2026-11-02", US_DATE),
    ("date", "2026-11-02", ISO_DATE),
    ("date", "0005-03-04", ISO_DATE),
    ("date", "  2026-11-02\n", ISO_DATE),
    ("date", "9999-12-31", ISO_DATE),
    ("date", "0001-01-01", ISO_DATE),
    ("date", "2026-11-02", (*ISO_DATE, "hour")),
    ("date", "2026-11-02", (*ISO_DATE, "dayPeriod")),
    ("date", "2026-11-02", ("dayPeriod", "hour", *ISO_DATE)),
    ("date", "2026-11-02", ()),
    ("date", "11/02/2026", US_DATE),
    ("date", "2026-13-02", US_DATE),
    ("date", "2026-11-32", US_DATE),
    ("date", "2026-00-02", US_DATE),
    ("date", "2026-11-00", US_DATE),
    ("date", "0000-01-01", US_DATE),
    ("date", "0000-13-32", US_DATE),
    ("date", "", US_DATE),
    ("date", "   ", US_DATE),
    ("date", "2026-11-2", US_DATE),
    ("date", "02026-11-02", US_DATE),
    ("date", "2026-11-021", US_DATE),
    ("date", "2026-11-02T", US_DATE),
    ("date", "2026-11-02T09:05", US_DATE),
    ("date", "2026 -11-02", US_DATE),
    ("date", "+026-11-02", US_DATE),
    ("time", "14:30", US_TIME),
    ("time", "09:05", US_TIME),
    ("time", "12:00", US_TIME),
    ("time", "00:15", US_TIME),
    ("time", "23:59", US_TIME),
    ("time", "13:00", US_TIME),
    ("time", "11:59", US_TIME),
    ("time", "00:15", PERIOD_FIRST),
    ("time", "14:30", PERIOD_FIRST),
    ("time", "12:30", PERIOD_FIRST),
    ("time", "00:15", ("hour", "dayPeriod", "hour")),
    ("time", "00:15", ("dayPeriod", "dayPeriod")),
    ("time", "14:30", DAY_TIME),
    ("time", "14:30", DAY_SECONDS),
    ("time", "14:30:07", DAY_SECONDS),
    ("time", "14:30:07", US_SECONDS),
    ("time", "14:30:00", DAY_TIME),
    ("time", "14:30:07", DAY_TIME),
    ("time", "14:30:00.000", DAY_TIME),
    ("time", "14:30:00.5", DAY_TIME),
    ("time", "14:30:00.5", DAY_SECONDS),
    ("time", "14:30:07.5", DAY_TIME),
    ("time", "14:30:00.5", DAY_MILLISECONDS),
    ("time", "14:30:07.05", DAY_MILLISECONDS),
    ("time", "14:30:07.005", DAY_MILLISECONDS),
    ("time", "14:30:07.123", DAY_MILLISECONDS),
    ("time", "14:30", DAY_MILLISECONDS),
    ("time", "14:30:07.1234", DAY_MILLISECONDS),
    ("time", "14:30:07.", DAY_MILLISECONDS),
    ("time", "14:30:", DAY_SECONDS),
    ("time", "14:30:7", DAY_SECONDS),
    ("time", "14:3", DAY_TIME),
    ("time", "1430", DAY_TIME),
    ("time", "14:300", DAY_TIME),
    ("time", "24:00", DAY_TIME),
    ("time", "23:60", DAY_TIME),
    ("time", "23:59:60", DAY_SECONDS),
    ("time", "24:60:60", DAY_SECONDS),
    ("time", "14.30", DAY_TIME),
    ("time", " 14:30 ", DAY_TIME),
    ("time", "14:30", ("minute", "hour")),
    ("time", "14:30", ("year", "month", "day", "hour", "minute")),
    ("time", "2026-11-02T14:30", DAY_TIME),
    ("datetime-local", "2026-11-02T09:05", US_DATETIME),
    ("datetime-local", "2026-11-02 09:05", US_DATETIME),
    ("datetime-local", "2026-11-02t09:05", US_DATETIME),
    ("datetime-local", "2026-11-02  09:05", US_DATETIME),
    ("datetime-local", "2026-11-02T00:00", US_DATETIME),
    ("datetime-local", "2026-11-02T14:30:07.5", (*ISO_DATE, *DAY_MILLISECONDS)),
    ("datetime-local", "2026-11-02T14:30:07", (*ISO_DATE, *DAY_TIME)),
    ("datetime-local", "2026-11-02", US_DATETIME),
    ("datetime-local", "09:05", US_DATETIME),
    ("datetime-local", "2026-11-02T", US_DATETIME),
    ("datetime-local", "2026-13-02T25:61", US_DATETIME),
    ("datetime-local", "2026-11-02T25:61", US_DATETIME),
)
STEPS: tuple[str | None, ...] = (
    None,
    "60",
    "120",
    "any",
    "ANY",
    " Any ",
    "0",
    "-5",
    "bogus",
    "",
    "1",
    "90",
    "0.5",
    "0.25",
    "0.001",
    "0.0001",
    "1.5",
    "30",
    "59.999",
    "60.0",
    "6e1",
    "6E1",
    "6e+1",
    "600e-1",
    "1e2",
    "1e-3",
    "1e-4",
    "+1",
    "+.5",
    "5.",
    ".5",
    ".",
    "+",
    "1e",
    "1e+",
    "e5",
    ".e5",
    "1e5e3",
    "1.2.3",
    "+-1",
    "1e+-5",
    " 1 ",
    "\t1\x1f",
    "\u30001\u3000",
    "1 0",
    "1\u30000",
    "1_0",
    "_",
    "1_",
    "_1",
    "1__0",
    "1_e_0",
    "0x10",
    "1,5",
    "inf",
    "Infinity",
    "-inf",
    "nan",
    "NaN123",
    "snan",
    "00060",
    "0.0",
    "0e99999999999999999999",
    "١",
    "１２",
    "０.５",
    "1e٣",
    "²",
    "½",
    "1\x00",
    "1e25",
    "1e26",
    "1e27",
    "1e28",
    "1e29",
    "1e30",
    "5.99999e29",
    "6e29",
    "9.99e27",
    "599999999999999999999999999999999",
    "1.0000000000000000000000000005",
    "1.0000000000000000000000000015",
    "1.00000000000000000000000000051",
    "1.0000000000000000000000000004",
    "0.9999999999999999999999999999",
    "0.99999999999999999999999999999",
    "59.99999999999999999999999999",
    "59.999999999999999999999999995",
    "1e999996",
    "1e999997",
    "1e999999",
    "9.999999999999999999999999999e999996",
    "9.9999999999999999999999999995e999996",
    "1e999999999999999999",
    "1e1000000000000000000",
    "1e99999999999999999999999999999999999999999",
    "1e-999999",
    "1e-1000028",
    "1e-1000029",
    "5e-1000030",
    "5.1e-1000030",
    "1.5e-1000029",
    "2.5e-1000029",
    "1e-1000030",
    "1e-1000031",
    "1e-999999999",
    "1e-1999999999999999997",
    "1e-1999999999999999998",
    "1e-99999999999999999999999999999999999999999",
)
LAYOUT_CASES: tuple[Mapping[str, object], ...] = (
    {"kind": "date", "minutes": US_DATE, "seconds": US_DATE},
    {"kind": "date", "minutes": ISO_DATE, "seconds": ()},
    {"kind": "date", "minutes": ("month",), "seconds": ("month",)},
    {"kind": "date", "minutes": (), "seconds": ISO_DATE},
    {"kind": "date", "minutes": (*ISO_DATE, "dayPeriod"), "step": "1"},
    {"kind": "date", "value": "10:00:30", "minutes": ISO_DATE, "step": "1e30"},
    {"minimum": "10:00:30"},
    {"default": "10:00:30"},
    {"minimum": "10:00", "default": "10:00:30"},
    {"minimum": "bogus", "default": "10:00:30"},
    {"minimum": "10:00:30.5"},
    {"minimum": "10:00:00.5"},
    {"minimum": "10:01:00.000"},
    {"minimum": " 10:00:30 "},
    {"minimum": "2026-11-02T10:00:30"},
    {"value": "10:00:00"},
    {"value": "10:00:00.5"},
    {"value": "10:00:00.000"},
    {"value": "10:00"},
    {"value": "bogus", "step": "1"},
    {"value": "10:00:00", "step": "1e30"},
    {"value": "10:00:00.5", "step": "1e999999"},
    {"minimum": "10:00:30", "step": "1e30"},
    {"minimum": "10:00:30.5", "step": "1e999999"},
    {"minimum": "10:00", "step": "1e30"},
    {"step": "0.25", "minutes": US_TIME, "seconds": US_SECONDS},
    {"step": "1", "minutes": US_TIME, "seconds": US_SECONDS},
    {"step": "60", "minutes": US_TIME, "seconds": US_SECONDS},
    {"step": "1", "seconds": DAY_TIME},
    {"step": "0.5", "seconds": DAY_TIME},
    {"step": "0.5", "seconds": ()},
    {"step": "0.5", "seconds": ("second", "second")},
    {"step": "1", "seconds": ("second",)},
    {"minutes": ("hour",)},
    {"minutes": ()},
    {
        "kind": "datetime-local",
        "minutes": US_DATETIME,
        "seconds": (*US_DATE, *US_SECONDS),
    },
    {
        "kind": "datetime-local",
        "step": "0.5",
        "minutes": US_DATETIME,
        "seconds": (*US_DATE, *US_SECONDS),
    },
    {
        "kind": "datetime-local",
        "value": "2026-11-02T10:00:00",
        "minutes": US_DATETIME,
        "seconds": (*US_DATE, *US_SECONDS),
    },
    {
        "kind": "datetime-local",
        "value": "10:00:00",
        "minimum": "2026-11-02 10:00:30",
        "minutes": US_DATETIME,
        "seconds": (*US_DATE, *US_SECONDS),
    },
    {"kind": "datetime-local", "minutes": DAY_TIME, "seconds": DAY_SECONDS},
)
PRESS_SEQUENCES: tuple[tuple[tuple[str, bool], ...], ...] = (
    (
        ("Shift", True),
        ("A", True),
        ("A", False),
        ("CapsLock", True),
        ("Shift", False),
    ),
    (
        ("Shift", True),
        ("A", True),
        ("Shift", False),
        ("a", False),
        ("Enter", False),
    ),
    (("Meta", True), ("w", True), ("w", False), ("Meta", False)),
    (("Meta", True), ("a", True), ("a", False), ("Meta", False)),
    (("Meta", True), ("Shift", True), ("Z", True), ("Z", False)),
    (("Meta", True), ("Shift", True), ("A", True), ("A", False)),
    (("Control", True), ("w", True), ("w", False), ("Control", False)),
    (("Control", True), ("a", True), ("a", False), ("Control", False)),
    (("Control", True), ("Tab", True), ("Tab", False)),
    (("Control", True), ("Alt", True), ("@", True), ("@", False)),
    (("Alt", True), ("@", True), ("@", False), ("Alt", False)),
    (
        ("Control", True),
        ("Meta", True),
        ("Alt", True),
        ("@", True),
        ("Meta", False),
        ("@", True),
    ),
    (("Cmd", True), ("a", True), ("Command", False), ("a", False)),
    (("a", True), ("a", True), ("a", False), ("a", False)),
    (("a", True), ("A", True), ("a", False), ("A", False)),
    (("Meta", True), ("Meta", True), ("Meta", False), ("Meta", False)),
    (("Meta", True), ("l", True), ("Meta", False), ("l", False), ("l", True)),
    (("Shift", True), ("Meta", True), ("Shift", False), ("Shift", True)),
    (("Meta", True), ("Control", True), ("Meta", False), ("Control", False)),
    (("Hyper", True), ("", False), ("a", True)),
    (("Esc", True), ("Escape", False), ("Return", True), ("Enter", False)),
    (("F5", True), ("F5", False), ("Meta", True), ("F5", True)),
    (("Meta", True), ("CapsLock", True), ("CapsLock", False)),
)
PASTE_HOLDS: tuple[tuple[str, ...], ...] = (
    (),
    ("Meta",),
    ("Control",),
    ("Shift",),
    ("Alt",),
    ("Meta", "Shift"),
    ("Shift", "Meta"),
    ("Control", "Shift"),
    ("Control", "Meta"),
    ("Alt", "Shift", "Control"),
    ("Shift", "a"),
    ("Cmd",),
)


@contextlib.contextmanager
def editing_on(editing: EditingKeys) -> Iterator[None]:
    with (
        unittest.mock.patch("betake.firefox_input.EDITING", editing),
        unittest.mock.patch("betake.firefox_handoff.EDITING", editing),
    ):
        yield


def outcome[**Arguments](
    name: str,
    compute: Callable[Arguments, object],
    *arguments: Arguments.args,
    **named: Arguments.kwargs,
) -> dict[str, object]:
    try:
        return {name: compute(*arguments, **named)}
    except ProtocolError as refused:
        return {"error": refused.detail}
    except FAULTS as fault:
        return {"raises": type(fault).__name__}


def key_fields(key: Key) -> dict[str, object]:
    return {
        "key": key.key,
        "code": key.code,
        "key_code": key.key_code,
        "location": key.location,
        "shift": key.shift,
    }


def named_key(name: str) -> dict[str, object]:
    return key_fields(key_named(name))


def viewer_key(name: str) -> dict[str, object]:
    return key_fields(handoff_key(name))


def pressed_keys(keys: Sequence[Key]) -> list[str]:
    return [key.key for key in keys]


def tables() -> dict[str, Sequence[object]]:
    names: list[object] = []
    editing_chords: list[object] = []
    for platform, editing in PLATFORMS:
        with editing_on(editing):
            names.extend(
                {
                    "platform": platform,
                    "name": name,
                    "named": outcome("key", named_key, name),
                    "handoff": outcome("key", viewer_key, name),
                }
                for name in NAMES
            )
            editing_chords.append(
                {
                    "platform": platform,
                    "command": key_fields(key_named(editing.command)),
                    **{
                        use: [key_fields(key_named(name)) for name in chord]
                        for use, chord in (
                            ("select_all", editing.select_all),
                            ("paste", editing.paste),
                            ("to_end", editing.to_end),
                            ("clear_segments", editing.clear_segments),
                        )
                    },
                }
            )
    return {
        "printable": [
            {"character": character, **key_fields(key)}
            for character, key in PRINTABLE_KEYS.items()
        ],
        "names": names,
        "other_characters": [
            {"character": character, **named}
            for character in (chr(code) for code in CODE_POINTS if code not in ASCII)
            for named in (outcome("key", named_key, character),)
            if "key" in named
        ],
        "editing": editing_chords,
    }


def chord_outcome(combination: str, *, worded: bool) -> dict[str, object]:
    try:
        keys = chord_named(combination)
    except ProtocolError as refused:
        return {"error": refused.detail}
    safe = page_safe(keys)
    refusal = (
        {"refusal": BROWSER_CHORD_DETAIL.format(key=combination)}
        if worded and not safe
        else {}
    )
    return {"keys": pressed_keys(keys), "page_safe": safe, **refusal}


def chords() -> dict[str, Sequence[object]]:
    swept = (
        prefix + last
        for prefix, last in (
            *itertools.product(CHORD_PREFIXES, KEY_NAMES),
            *itertools.product(STACKED_PREFIXES, STACKED_LASTS),
        )
    )
    combinations = dict.fromkeys(swept, False) | dict.fromkeys(
        (*WORDED_CHORDS, *TESTED_CHORDS), True
    )
    named: list[object] = []
    safe: list[object] = []
    for platform, editing in PLATFORMS:
        with editing_on(editing):
            named.extend(
                {
                    "platform": platform,
                    "combination": combination,
                    **chord_outcome(combination, worded=worded),
                }
                for combination, worded in combinations.items()
            )
            safe.extend(
                {
                    "platform": platform,
                    "held": list(held),
                    "safe": [
                        last
                        for last in KEY_NAMES
                        if page_safe(
                            (*(key_named(name) for name in held), key_named(last))
                        )
                    ],
                }
                for held in (*MODIFIER_SETS, *HELD_WITH_OTHER_KEYS)
            )
    return {"candidates": list(KEY_NAMES), "chords": named, "page_safe": safe}


def dropdown_runs(
    order: Sequence[int], active: int | None, goal: int
) -> list[list[object]]:
    return [
        [name, len(list(run))]
        for name, run in itertools.groupby(dropdown_keys(order, active, goal))
    ]


def dropdown() -> dict[str, Sequence[object]]:
    moves = (
        *(
            (order, active, goal)
            for order, actives in DROPDOWN_ORDERS
            for active in actives
            for goal in dict.fromkeys(order)
        ),
        *((LONG_ORDER, active, goal) for active, goal in LONG_DROPDOWN_MOVES),
        *MISSING_GOALS,
    )
    return {
        "keys": [
            {
                "order": list(order),
                "active": active,
                "goal": goal,
                **outcome("keys", dropdown_runs, order, active, goal),
            }
            for order, active, goal in moves
        ],
        "typeahead": [
            {
                "choices": [list(choice) for choice in choices],
                "goal": goal,
                "prefix": typeahead_prefix(choices, goal),
            }
            for choices, goal in (
                *TYPEAHEAD_CASES,
                *(
                    (((1, f"{ascii_start(fold)}~"), (2, chr(code))), 1)
                    for code, fold in ascii_folds()
                ),
            )
        ],
    }


def ascii_start(text: str) -> str:
    return "".join(itertools.takewhile(str.isascii, text))


def spelled(text: str, zero: int) -> str:
    return "".join(
        chr(zero + int(character))
        if character.isascii() and character.isdigit()
        else character
        for character in text
    )


def layout(case: Mapping[str, object]) -> dict[str, object]:
    facts = SegmentFacts(
        kind=cast("str", case.get("kind", "time")),
        value=cast("str", case.get("value", "")),
        minimum=cast("str | None", case.get("minimum")),
        default=cast("str | None", case.get("default")),
        step=cast("str | None", case.get("step")),
        minutes=cast("tuple[str, ...]", case.get("minutes", DAY_TIME)),
        seconds=cast("tuple[str, ...]", case.get("seconds", DAY_SECONDS)),
    )
    return {
        "kind": facts.kind,
        "value": facts.value,
        "minimum": facts.minimum,
        "default": facts.default,
        "step": facts.step,
        "minutes": list(facts.minutes),
        "seconds": list(facts.seconds),
        **outcome("segments", facts.segments),
    }


def segments() -> dict[str, Sequence[object]]:
    cases = (
        *SEGMENT_KEY_CASES,
        *(("date", spelled("2026-11-02", zero), ISO_DATE) for zero in decimal_zeros()),
        *(
            ("time", spelled("14:30:07.045", zero), DAY_MILLISECONDS)
            for zero in decimal_zeros()
        ),
        *(("date", f"{chr(code)}2026-11-02{chr(code)}", ISO_DATE) for code in spaces()),
        *(
            ("date", f"{character}2026-11-02", ISO_DATE)
            for character in ("\u200b", "\ufeff", "\x00", "\x1b", "\u180e")
        ),
    )
    return {
        "kinds": sorted(SEGMENTED_TYPES),
        "laid_out": sorted(SEGMENT_PARTS),
        "keys": [
            {
                "kind": kind,
                "text": text,
                "segments": list(order),
                **outcome("keys", segment_keys, kind, text, order),
            }
            for kind, text, order in cases
        ],
        "layouts": [
            layout(case)
            for case in (
                *LAYOUT_CASES,
                *(
                    {"step": step, "seconds": DAY_SECONDS, "minutes": DAY_TIME}
                    for step in STEPS
                ),
                *(
                    {"step": spelled("0.5", zero)}
                    for zero in decimal_zeros()
                    if zero not in ASCII
                ),
                *(
                    {"step": f"{chr(code)}0.5{chr(code)}"}
                    for code in spaces()
                    if code not in ASCII
                ),
            )
        ],
    }


async def forwarded_presses(events: Sequence[tuple[str, bool]]) -> dict[str, object]:
    handoff = Handoff()
    forwarded: list[object] = []
    for name, pressed in events:
        sent = len(handoff.steps())
        try:
            await handoff.forward_input(TAB, KeyPress(name, pressed=pressed))
        except ProtocolError as refused:
            forwarded.append(refused.detail)
            continue
        forwarded.append(
            [[step["kind"], step["key"], step["code"]] for step in handoff.steps()][
                sent:
            ]
        )
    held = handoff._streams.keys.get(TAB, {})
    return {
        "events": [list(event) for event in events],
        "forwarded": forwarded,
        "modifiers": pressed_keys(held_modifiers(held)),
    }


async def paste_chord(held: Sequence[str]) -> dict[str, object]:
    handoff = Handoff()
    for name in held:
        await handoff.forward_input(TAB, KeyPress(name, pressed=True))
    runs = len(handoff.runs())
    await handoff.forward_input(TAB, PastedText("text", chord=True))
    pasted, *restored = (
        cast("list[dict[str, object]]", run["steps"]) for run in handoff.runs()[runs:]
    )
    kinds = [step["kind"] for step in pasted]
    copied, cleared = kinds.index("copy"), kinds.index("clear")
    return {
        "held": list(held),
        "lifted": [step["key"] for step in pasted[:copied]],
        "keys": [
            step["key"]
            for step in pasted[copied + 1 : cleared]
            if step["kind"] == "keydown"
        ],
        "restored": [step["key"] for steps in restored for step in steps],
    }


def handoff() -> dict[str, Sequence[object]]:
    shortcuts: list[object] = []
    presses: list[object] = []
    pastes: list[object] = []
    for platform, editing in PLATFORMS:
        with editing_on(editing):
            for names in MODIFIER_SETS:
                held = {key.code: key for key in map(handoff_key, names)}
                shortcuts.append(
                    {
                        "platform": platform,
                        "held": list(names),
                        "shortcuts": [
                            name
                            for name in (*KEY_NAMES, *HANDOFF_KEYS)
                            if browser_shortcut(held, handoff_key(name))
                        ],
                    }
                )
            presses.extend(
                {"platform": platform, **asyncio.run(forwarded_presses(events))}
                for events in PRESS_SEQUENCES
            )
            pastes.extend(
                {"platform": platform, **asyncio.run(paste_chord(held))}
                for held in PASTE_HOLDS
            )
    return {
        "candidates": [*KEY_NAMES, *HANDOFF_KEYS],
        "shortcuts": shortcuts,
        "presses": presses,
        "paste_chords": pastes,
    }


@functools.cache
def decimal_zeros() -> tuple[int, ...]:
    return tuple(
        code
        for code in CODE_POINTS
        if unicodedata.category(chr(code)) == "Nd"
        and unicodedata.decimal(chr(code)) == 0
    )


@functools.cache
def spaces() -> tuple[int, ...]:
    return tuple(code for code in CODE_POINTS if chr(code).isspace())


@functools.cache
def ascii_folds() -> tuple[tuple[int, str], ...]:
    return tuple(
        (code, folded)
        for code in CODE_POINTS
        if code not in ASCII
        for folded in (chr(code).casefold(),)
        if folded[:1].isascii() and folded
    )


def unicode_tables() -> dict[str, Sequence[object]]:
    return {
        "spaces": list(spaces()),
        "decimal_digits": list(decimal_zeros()),
        "ascii_folds": [list(fold) for fold in ascii_folds()],
    }


FILES: Mapping[str, Callable[[], dict[str, Sequence[object]]]] = {
    "tables.json": tables,
    "chords.json": chords,
    "dropdown.json": dropdown,
    "segments.json": segments,
    "handoff.json": handoff,
    "unicode.json": unicode_tables,
}


def rendered(document: Mapping[str, Sequence[object]]) -> str:
    sections = (
        f"  {json.dumps(name)}: [\n"
        + ",\n".join(f"    {json.dumps(entry)}" for entry in entries)
        + "\n  ]"
        for name, entries in document.items()
    )
    return "{\n" + ",\n".join(sections) + "\n}\n"


@functools.cache
def recorded(name: str) -> dict[str, Sequence[object]]:
    return FILES[name]()


def entries(name: str, section: str) -> list[Mapping[str, object]]:
    return cast("list[Mapping[str, object]]", recorded(name)[section])


class FirefoxKeyVectorTests(unittest.TestCase):
    def test_the_recorded_vectors_are_what_the_python_key_functions_produce(
        self,
    ) -> None:
        for name in FILES:
            path = VECTORS_DIR / name
            if os.environ.get(WRITE_VARIABLE) == "1":
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(rendered(recorded(name)), encoding="utf-8")
            with self.subTest(name=name):
                self.assertEqual(
                    rendered(recorded(name)),
                    path.read_text(encoding="utf-8"),
                    f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run "
                    "python -m unittest tests.test_firefox_key_vectors",
                )

    def test_every_decimal_digit_sits_in_a_run_of_ten_from_its_zero(self) -> None:
        self.assertEqual(
            {
                chr(zero + digit): digit
                for zero in decimal_zeros()
                for digit in range(10)
            },
            {
                chr(code): unicodedata.decimal(chr(code))
                for code in CODE_POINTS
                if unicodedata.category(chr(code)) == "Nd"
            },
        )

    def test_layouts_python_fails_on_instead_of_refusing_stay_recorded(self) -> None:
        self.assertEqual(
            {"InvalidOperation", "Overflow", "ValueError"},
            {
                entry["raises"]
                for entry in entries("segments.json", "layouts")
                if "raises" in entry
            },
        )
        self.assertEqual(
            {"KeyError"},
            {
                entry["raises"]
                for entry in entries("segments.json", "keys")
                if "raises" in entry
            },
        )

    def test_a_viewer_key_the_tab_does_not_know_is_refused_by_name(self) -> None:
        refused = [
            forwarded
            for entry in entries("handoff.json", "presses")
            for forwarded in cast("list[object]", entry["forwarded"])
            if isinstance(forwarded, str)
        ]
        self.assertEqual({"unknown key: Hyper", "unknown key: "}, set(refused))


if __name__ == "__main__":
    unittest.main()
