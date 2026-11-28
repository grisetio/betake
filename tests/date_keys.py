from __future__ import annotations

import re
from collections.abc import Mapping, Sequence
from typing import Final

SEGMENTED_TYPES: Final = frozenset({"date", "time", "datetime-local"})
SEGMENT_PARTS: Final = frozenset(
    {"year", "month", "day", "hour", "minute", "second", "dayPeriod"}
)
WIDTHS: Final[Mapping[str, int]] = {
    "year": 4,
    "month": 2,
    "day": 2,
    "hour": 2,
    "minute": 2,
    "second": 2,
    "millisecond": 3,
}
AM_KEY: Final = "a"
PM_KEY: Final = "p"
NOON: Final = 12
FRACTION_DIGITS: Final = 3
_DATE: Final = r"(?P<year>\d{4})-(?P<month>\d{2})-(?P<day>\d{2})"
_TIME: Final = (
    r"(?P<hour>\d{2}):(?P<minute>\d{2})"
    r"(?::(?P<second>\d{2})(?:\.(?P<millisecond>\d{1,3}))?)?"
)
PATTERNS: Final[Mapping[str, re.Pattern[str]]] = {
    "date": re.compile(_DATE),
    "time": re.compile(_TIME),
    "datetime-local": re.compile(f"{_DATE}[T ]{_TIME}"),
}


def segment_keys(kind: str, text: str, segments: Sequence[str]) -> str:
    match = PATTERNS[kind].fullmatch(text.strip())
    if match is None:
        raise ValueError(f"{text!r} is no {kind} value")
    parts = {
        name: _number(name, digits)
        for name, digits in match.groupdict().items()
        if digits is not None
    }
    return "".join(_segment_key(segment, parts, segments) for segment in segments)


def _segment_key(
    segment: str, parts: Mapping[str, int], segments: Sequence[str]
) -> str:
    if segment == "dayPeriod":
        return AM_KEY if parts["hour"] < NOON else PM_KEY
    if segment == "hour" and "dayPeriod" in segments:
        return _twelve_hour(parts["hour"], segments)
    return str(parts.get(segment, 0)).zfill(WIDTHS[segment])


def _twelve_hour(hour: int, segments: Sequence[str]) -> str:
    if hour == 0:
        period_first = segments.index("dayPeriod") < segments.index("hour")
        return "00" if period_first else str(NOON)
    return str(hour if hour <= NOON else hour - NOON).zfill(WIDTHS["hour"])


def _number(name: str, digits: str) -> int:
    if name == "millisecond":
        return int(digits.ljust(FRACTION_DIGITS, "0"))
    return int(digits)
