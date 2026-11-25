from __future__ import annotations

import difflib
import itertools
import json
import re
from collections.abc import Mapping
from datetime import UTC, datetime, timedelta
from typing import Final, cast

UUID: Final = r"[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}"
TIME: Final = r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}\.[0-9]{6}Z"
INTEGER: Final = r"0|[1-9][0-9]*"
SHAPES: Final[Mapping[str, str]] = {"uuid": UUID, "time": TIME, "int": INTEGER}
NAME: Final = r"[a-z0-9_]+(?:-[0-9]+)?"
PLACEHOLDER: Final = re.compile(
    rf'"<int:(?P<number>{NAME})>"|<(?P<kind>uuid|time|int):(?P<name>{NAME})>'
)
VARYING: Final = re.compile(
    rf"(?<![0-9a-f])(?P<uuid>{UUID})(?![0-9a-f])|(?P<time>{TIME})|(?P<int>[0-9]+)"
)
EMBEDDED_KEY: Final = re.compile(r'"([a-z_]+)\\?":$')
SHOWN_DIFF_LINES: Final = 14
TIME_FORMAT: Final = "%Y-%m-%dT%H:%M:%S.%fZ"
EPOCH: Final = datetime(1970, 1, 1, tzinfo=UTC)
MICROSECOND: Final = timedelta(microseconds=1)


def timed_key(key: str) -> bool:
    return key.endswith(("_us", "_ms")) or key == "record_bytes"


def shares_name(kind: str, hint: str, first: object, second: object) -> bool:
    if kind == "int":
        return hint.endswith("_us") and first != second
    return True


class Unpinned(ValueError):
    pass


def common(kind: str, value: object) -> str:
    if kind == "time":
        instant = datetime.strptime(str(value), TIME_FORMAT).replace(tzinfo=UTC)
        return str((instant - EPOCH) // MICROSECOND)
    return str(value)


class Bindings:
    def __init__(self) -> None:
        self._values: dict[str, tuple[str, str]] = {}

    def bind(self, kind: str, name: str, value: str) -> str | None:
        bound_kind, bound = self._values.setdefault(name, (kind, value))
        if common(bound_kind, bound) != common(kind, value):
            return (
                f"<{kind}:{name}> is {value} here, but <{bound_kind}:{name}> "
                f"was {bound} before"
            )
        return None

    def repeated_uuids(self) -> list[str]:
        names: dict[str, list[str]] = {}
        for name, (kind, value) in self._values.items():
            if kind == "uuid":
                names.setdefault(value, []).append(name)
        return [
            f"<uuid:{a}> and <uuid:{b}> are both {value}"
            for value, shared in names.items()
            for a, b in itertools.pairwise(shared)
        ]


def _pattern(template: str) -> tuple[re.Pattern[str], list[tuple[str, str]]]:
    parts: list[str] = []
    names: list[tuple[str, str]] = []
    position = 0
    for found in PLACEHOLDER.finditer(template):
        parts.append(re.escape(template[position : found.start()]))
        kind = "int" if found["number"] else found["kind"]
        name = found["number"] or found["name"]
        parts.append(f"({SHAPES[kind]})")
        names.append((kind, name))
        position = found.end()
    parts.append(re.escape(template[position:]))
    return re.compile("".join(parts), re.DOTALL), names


def match(template: str, actual: str, bindings: Bindings) -> list[str]:
    pattern, names = _pattern(template)
    found = pattern.fullmatch(actual)
    if found is None:
        return ["differs"]
    problems = [
        problem
        for (kind, name), value in zip(names, found.groups(), strict=True)
        if (problem := bindings.bind(kind, name, value)) is not None
    ]
    return problems


def _lines(value: object) -> list[str]:
    return json.dumps(value, indent=1, ensure_ascii=True).splitlines()


def shown_diff(part: str, expected: object, actual: object) -> str:
    wanted = _lines(expected)
    got = _lines(actual)
    for tag, low, high, other_low, other_high in difflib.SequenceMatcher(
        a=wanted, b=got, autojunk=False
    ).get_opcodes():
        if tag == "replace" and high - low == other_high - other_low:
            for offset in range(high - low):
                pattern, _ = _pattern(wanted[low + offset])
                if pattern.fullmatch(got[other_low + offset]):
                    got[other_low + offset] = wanted[low + offset]
    lines = list(difflib.unified_diff(wanted, got, n=1, lineterm=""))[2:]
    if not lines:
        lines = [f"-{json.dumps(expected)}", f"+{json.dumps(actual)}"]
    hidden = len(lines) - SHOWN_DIFF_LINES
    shown = lines[:SHOWN_DIFF_LINES]
    if hidden > 0:
        shown.append(f"... {hidden} more diff lines")
    return "\n".join([f"{part} differs (- expected, + actual):", *shown])


class Namer:
    def __init__(self) -> None:
        self._names: dict[tuple[str, str], str] = {}
        self._taken: set[str] = set()

    def name(self, kind: str, hint: str, first: object, second: object) -> str:
        key = (common(kind, first), common(kind, second))
        if key in self._names and shares_name(kind, hint, first, second):
            return self._names[key]
        base = re.sub(r"[^a-z0-9_]", "_", hint.lower()) or kind
        name = base
        number = 1
        while name in self._taken:
            number += 1
            name = f"{base}-{number}"
        self._taken.add(name)
        self._names[key] = name
        return name


class Template:
    def __init__(self, timed: bool) -> None:
        self._timed = timed
        self._namer = Namer()

    def value(self, first: object, second: object, key: str, where: str) -> object:
        if type(first) is not type(second):
            raise Unpinned(
                f"{where} is a {type(first).__name__} once and a {type(second).__name__} once"
            )
        if isinstance(first, dict):
            left = cast("dict[str, object]", first)
            right = cast("dict[str, object]", second)
            if list(left) != list(right):
                raise Unpinned(
                    f"{where} has keys {list(left)} once and {list(right)} once"
                )
            return {
                name: self.value(left[name], right[name], name, f"{where}.{name}")
                for name in left
            }
        if isinstance(first, list):
            left_items = cast("list[object]", first)
            right_items = cast("list[object]", second)
            if len(left_items) != len(right_items):
                raise Unpinned(
                    f"{where} has {len(left_items)} items once and {len(right_items)} once"
                )
            return [
                self.value(a, b, key, f"{where}[{number}]")
                for number, (a, b) in enumerate(
                    zip(left_items, right_items, strict=True)
                )
            ]
        if type(first) is int:
            if first != second or (self._timed and timed_key(key)):
                return f"<int:{self._namer.name('int', key, first, second)}>"
            return first
        if isinstance(first, str):
            return self.text(first, cast("str", second), key, where)
        if first != second:
            raise Unpinned(f"{where} is {first!r} once and {second!r} once")
        return first

    def text(self, first: str, second: str, key: str, where: str) -> str:
        left = list(VARYING.finditer(first))
        right = list(VARYING.finditer(second))
        literal_left = VARYING.split(first)[:: len(VARYING.groupindex) + 1]
        literal_right = VARYING.split(second)[:: len(VARYING.groupindex) + 1]
        if literal_left != literal_right or [m.lastgroup for m in left] != [
            m.lastgroup for m in right
        ]:
            raise Unpinned(f"{where} reads {first!r} once and {second!r} once")
        built = [literal_left[0]]
        for number, (a, b) in enumerate(zip(left, right, strict=True)):
            kind = cast("str", a.lastgroup)
            before = literal_left[number]
            embedded = EMBEDDED_KEY.search(before)
            hint = embedded[1] if embedded else key
            varies = a[0] != b[0]
            if kind == "uuid" or (kind == "time" and self._timed):
                built.append(f"<{kind}:{self._namer.name(kind, hint, a[0], b[0])}>")
            elif kind == "int" and (varies or (self._timed and timed_key(hint))):
                built.append(f"<int:{self._namer.name('int', hint, a[0], b[0])}>")
            elif varies:
                raise Unpinned(f"{where} reads {first!r} once and {second!r} once")
            else:
                built.append(a[0])
            built.append(literal_left[number + 1])
        return "".join(built)
