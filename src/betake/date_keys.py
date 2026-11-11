from __future__ import annotations

import re
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from decimal import Decimal, InvalidOperation
from typing import Final

from .driver import invalid_target

SEGMENTED_TYPES: Final = frozenset({"date", "time", "datetime-local"})
VALUE_REPORTED_TYPES: Final = SEGMENTED_TYPES | {"month", "week"}
SEGMENT_PARTS: Final = frozenset(
    {"year", "month", "day", "hour", "minute", "second", "dayPeriod"}
)
REQUIRED_SEGMENTS: Final[Mapping[str, frozenset[str]]] = {
    "date": frozenset({"year", "month", "day"}),
    "time": frozenset({"hour", "minute"}),
    "datetime-local": frozenset({"year", "month", "day", "hour", "minute"}),
}
EXAMPLES: Final[Mapping[str, str]] = {
    "date": "2026-11-02",
    "time": "14:30",
    "datetime-local": "2026-11-02T14:30",
}
WIDTHS: Final[Mapping[str, int]] = {
    "year": 4,
    "month": 2,
    "day": 2,
    "hour": 2,
    "minute": 2,
    "second": 2,
    "millisecond": 3,
}
LIMITS: Final[Mapping[str, tuple[int, int]]] = {
    "year": (1, 9999),
    "month": (1, 12),
    "day": (1, 31),
    "hour": (0, 23),
    "minute": (0, 59),
    "second": (0, 59),
    "millisecond": (0, 999),
}
DEFAULT_STEP_MS: Final = Decimal(60_000)
MS_PER_MINUTE: Final = Decimal(60_000)
MS_PER_SECOND: Final = Decimal(1_000)
ANY_STEP: Final = "any"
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
MALFORMED_DETAIL: Final = "a {kind} input takes its value as {example}"
OUT_OF_RANGE_DETAIL: Final = "the {segment} {value} is outside {low} to {high}"
NO_FIELD_DETAIL: Final = "the {kind} input has no {segment} field; leave {segment}s out"
LAYOUT_DETAIL: Final = "the browser did not lay out the input's date and time fields"


@dataclass(frozen=True)
class SegmentFacts:
    kind: str
    value: str
    minimum: str | None
    default: str | None
    step: str | None
    minutes: tuple[str, ...]
    seconds: tuple[str, ...]

    @classmethod
    def of(cls, value: object) -> SegmentFacts | None:
        if value is None:
            return None
        if not isinstance(value, Mapping):
            raise invalid_target(LAYOUT_DETAIL)
        kind = value.get("type")
        if kind not in SEGMENTED_TYPES:
            raise invalid_target(LAYOUT_DETAIL)
        current = value.get("value")
        if not isinstance(current, str):
            raise invalid_target(LAYOUT_DETAIL)
        return cls(
            kind=str(kind),
            value=current,
            minimum=_optional_text(value.get("min")),
            default=_optional_text(value.get("defaultValue")),
            step=_optional_text(value.get("step")),
            minutes=_order(value.get("minutes")),
            seconds=_order(value.get("seconds")),
        )

    def segments(self) -> tuple[str, ...]:
        if self.kind == "date":
            order = self.minutes
        elif self._shows("second", MS_PER_MINUTE):
            order = self.seconds
            if self._shows("millisecond", MS_PER_SECOND):
                index = order.index("second") + 1
                order = (*order[:index], "millisecond", *order[index:])
        else:
            order = self.minutes
        if not REQUIRED_SEGMENTS[self.kind] <= set(order):
            raise invalid_target(LAYOUT_DETAIL)
        return order

    def _shows(self, segment: str, unit: Decimal) -> bool:
        current = _time_parts(self.kind, self.value)
        if current is not None and current.get(segment) is not None:
            return True
        base = next(
            (
                parts
                for parts in (
                    _time_parts(self.kind, text)
                    for text in (self.minimum, self.default)
                )
                if parts is not None
            ),
            None,
        )
        if base is not None and _milliseconds(base) % unit:
            return True
        return bool(_step_ms(self.step) % unit)


def segment_keys(kind: str, text: str, segments: Sequence[str]) -> str:
    match = PATTERNS[kind].fullmatch(text.strip())
    if match is None:
        raise invalid_target(MALFORMED_DETAIL.format(kind=kind, example=EXAMPLES[kind]))
    parts = {
        name: _number(name, digits)
        for name, digits in match.groupdict().items()
        if digits is not None
    }
    for name, number in parts.items():
        low, high = LIMITS[name]
        if not low <= number <= high:
            raise invalid_target(
                OUT_OF_RANGE_DETAIL.format(
                    segment=name, value=number, low=low, high=high
                )
            )
    for name in ("second", "millisecond"):
        if parts.get(name) and name not in segments:
            raise invalid_target(NO_FIELD_DETAIL.format(kind=kind, segment=name))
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


def _order(value: object) -> tuple[str, ...]:
    if not isinstance(value, list) or not all(isinstance(part, str) for part in value):
        raise invalid_target(LAYOUT_DETAIL)
    return tuple(part for part in value if part in SEGMENT_PARTS)


def _optional_text(value: object) -> str | None:
    if value is None or isinstance(value, str):
        return value
    raise invalid_target(LAYOUT_DETAIL)


def _time_parts(kind: str, text: str | None) -> dict[str, str | None] | None:
    if text is None or kind == "date":
        return None
    match = PATTERNS[kind].fullmatch(text.strip())
    if match is None:
        return None
    return {name: match.group(name) for name in ("second", "millisecond")}


def _milliseconds(parts: Mapping[str, str | None]) -> int:
    second = int(parts["second"] or 0)
    fraction = parts["millisecond"]
    return second * 1000 + (_number("millisecond", fraction) if fraction else 0)


def _step_ms(step: str | None) -> Decimal:
    if step is None:
        return DEFAULT_STEP_MS
    if step.strip().lower() == ANY_STEP:
        return Decimal(0)
    try:
        seconds = Decimal(step)
    except InvalidOperation:
        return DEFAULT_STEP_MS
    if not seconds.is_finite() or seconds <= 0:
        return DEFAULT_STEP_MS
    return seconds * MS_PER_SECOND
