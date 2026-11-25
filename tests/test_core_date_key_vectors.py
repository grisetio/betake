from __future__ import annotations

import unittest
from collections.abc import Callable, Mapping, Sequence

from betake.date_keys import SegmentFacts, segment_keys
from betake.protocol import ProtocolError
from tests.core_vectors import assert_recorded

MODULE = "tests.test_core_date_key_vectors"
LAYOUT = "the browser did not lay out the input's date and time fields"
US_DATE = ["month", "literal", "day", "literal", "year"]
ISO_DATE = ["year", "literal", "month", "literal", "day"]
US_TIME = ["hour", "literal", "minute", "literal", "dayPeriod"]
US_SECONDS = ["hour", "literal", "minute", "literal", "second", "literal", "dayPeriod"]
PERIOD_FIRST = ["dayPeriod", "literal", "hour", "literal", "minute"]
DAY_TIME = ["hour", "literal", "minute"]
DAY_SECONDS = ["hour", "literal", "minute", "literal", "second"]
US_DATE_TIME = [*US_DATE, "literal", *US_TIME]
US_DATE_SECONDS = [*US_DATE, "literal", *US_SECONDS]
US_DATE_TIME_FIELDS = ["month", "day", "year", "hour", "minute", "dayPeriod"]
US_DATE_SECOND_FIELDS = [
    "month",
    "day",
    "year",
    "hour",
    "minute",
    "second",
    "dayPeriod",
]
STEPS = (
    None,
    "60",
    "120",
    "any",
    " ANY\n",
    "0",
    "-0",
    "-5",
    "bogus",
    "",
    "inf",
    "-Infinity",
    "nan",
    "sNaN",
    "1",
    "90",
    "0.5",
    "0.25",
    "0.001",
    "0.0005",
    "1.5",
    "6e1",
    "6E+1",
    "0.06e3",
    "1.e3",
    ".5",
    "+30",
    "1_0",
    "_6_0_",
    "1e1_0",
    "1e_5",
    " _1_ ",
    "_ 1",
    "1 _",
    "١٢",
    "１.５",
    "6e١",
    "\x1c5\x1f",
    " 1　",
    "١٫5",
    "1\u200b",
    "１ｅ５",
    "e5",
    ".e5",
    "1e",
    "1e+",
    "+-1",
    "1.2.3",
    "0.0000000000000000000000000000000000001",
    "1.0000000000000000000000000001",
    "60.0000000000000000000000000001",
    "59.99999999999999999999999999995",
    "59.99999999999999999999999999985",
    "0.99999999999999999999999999995",
    "1e-999999",
    "1e-1000023",
    "1e-1000030",
    "123e999999999999999999",
    "1e9223372036854775808",
    "1e-9223372036854775809",
    "6e28",
)
STEP_CRASHES: Mapping[str, list[str]] = {
    "1e30": ["hour", "minute", "second"],
    "6e29": ["hour", "minute"],
    "123456787e25": ["hour", "minute", "second"],
    "1e999998": ["hour", "minute", "second"],
    "6e999996": ["hour", "minute"],
    "1e999999999999999996": ["hour", "minute", "second"],
    "0.001e1000000000000000000": ["hour", "minute", "second"],
}
BASES = (
    ("time", "10:00:30", None, None, None),
    ("time", None, "10:00:30", None, None),
    ("time", "10:00", "10:00:30", None, None),
    ("time", "bogus", "10:00:30", None, None),
    ("time", None, "10:00:00", None, None),
    ("time", None, "10:00:00.000", None, None),
    ("time", None, "10:00:00.5", None, None),
    ("time", None, " 10:00:07 ", None, None),
    ("time", None, "١٠:00:٠٧", None, None),
    ("time", None, "10:00", None, "1"),
    ("time", "10:00:00", None, None, "0.5"),
    ("datetime-local", "2026-11-02T10:00:30", None, None, None),
    ("datetime-local", "10:00:30", None, None, None),
    ("datetime-local", None, "2026-11-02 10:00:00.250", None, None),
    ("date", "2026-11-02", None, None, "0.5"),
)
VALUES = (
    ("time", "10:00:00"),
    ("time", "10:00:00.5"),
    ("time", "10:00"),
    ("time", " 10:00:00\t"),
    ("time", "10:00:0"),
    ("datetime-local", "2026-11-02T10:00:00"),
    ("datetime-local", "2026-11-02T10:00"),
)
REPLIES: tuple[object, ...] = (
    None,
    ["date"],
    "date",
    5,
    {"type": "date", "value": "", "minutes": ["month"], "seconds": ["month"]},
    {"type": "month", "value": "", "minutes": [], "seconds": []},
    {"type": 5, "value": "", "minutes": DAY_TIME, "seconds": DAY_SECONDS},
    {"type": None, "value": "", "minutes": DAY_TIME, "seconds": DAY_SECONDS},
    {"value": "", "minutes": DAY_TIME, "seconds": DAY_SECONDS},
    {"type": "Time", "value": "", "minutes": DAY_TIME, "seconds": DAY_SECONDS},
    {"type": "time", "minutes": DAY_TIME, "seconds": DAY_SECONDS},
    {"type": "time", "value": 5, "minutes": DAY_TIME, "seconds": DAY_SECONDS},
    {"type": "time", "value": None, "minutes": DAY_TIME, "seconds": DAY_SECONDS},
    {
        "type": "time",
        "value": "",
        "min": 5,
        "minutes": DAY_TIME,
        "seconds": DAY_SECONDS,
    },
    {
        "type": "time",
        "value": "",
        "step": 1,
        "minutes": DAY_TIME,
        "seconds": DAY_SECONDS,
    },
    {
        "type": "time",
        "value": "",
        "defaultValue": [],
        "minutes": DAY_TIME,
        "seconds": DAY_SECONDS,
    },
    {"type": "time", "value": "", "seconds": DAY_SECONDS},
    {"type": "time", "value": "", "minutes": "hour", "seconds": DAY_SECONDS},
    {
        "type": "time",
        "value": "",
        "minutes": ["hour", 5, "minute"],
        "seconds": DAY_SECONDS,
    },
    {"type": "time", "value": "", "minutes": DAY_TIME, "seconds": None},
    {"type": "time", "value": "", "minutes": ["minute"], "seconds": DAY_SECONDS},
    {
        "type": "time",
        "value": "",
        "minutes": ["Hour", "minute"],
        "seconds": DAY_SECONDS,
    },
    {"type": "time", "value": "", "minutes": ["minute", "hour", "hour"], "seconds": []},
    {
        "type": "time",
        "value": "",
        "step": "1",
        "minutes": DAY_TIME,
        "seconds": ["minute"],
    },
    {
        "type": "time",
        "value": "",
        "step": "1",
        "minutes": DAY_TIME,
        "seconds": ["hour", "minute"],
    },
    {
        "type": "datetime-local",
        "value": "",
        "minutes": DAY_TIME,
        "seconds": DAY_SECONDS,
    },
    {
        "type": "datetime-local",
        "value": "",
        "minutes": US_DATE_TIME,
        "seconds": US_DATE_SECONDS,
    },
    {"type": "date", "value": "", "minutes": US_DATE, "seconds": []},
    {
        "type": "date",
        "value": "",
        "minutes": [*ISO_DATE, "hour", "dayPeriod"],
        "seconds": [],
    },
    {"type": "time", "value": "", "minutes": [*DAY_TIME, "year"], "seconds": []},
    {"type": "time", "value": "", "minutes": PERIOD_FIRST, "seconds": PERIOD_FIRST},
    {
        "type": "time",
        "value": "",
        "step": "0.25",
        "minutes": US_TIME,
        "seconds": US_SECONDS,
    },
)
REPLY_CRASHES: tuple[tuple[object, Mapping[str, object]], ...] = (
    (
        {"type": ["time"], "value": "", "minutes": DAY_TIME, "seconds": DAY_SECONDS},
        {"code": "invalid_target", "detail": LAYOUT},
    ),
    (
        {"type": {"time": 1}, "value": "", "minutes": DAY_TIME, "seconds": DAY_SECONDS},
        {"code": "invalid_target", "detail": LAYOUT},
    ),
    (
        {
            "type": "time",
            "value": "",
            "step": "0.5",
            "minutes": DAY_TIME,
            "seconds": DAY_TIME,
        },
        {"code": "invalid_target", "detail": LAYOUT},
    ),
)
KEYS: tuple[tuple[str, str, Sequence[str]], ...] = (
    ("date", "2026-11-02", ["month", "day", "year"]),
    ("date", "2026-11-02", ["year", "month", "day"]),
    ("date", "0005-03-04", ["year", "month", "day"]),
    ("date", " 2026-11-02\n", ["year", "month", "day"]),
    ("date", "２０２６-11-02", ["year", "month", "day"]),
    ("date", "٢٠٢٦-١١-٠٢", ["day", "month", "year"]),
    ("date", "11/02/2026", ["month", "day", "year"]),
    ("date", "2026-13-02", ["month", "day", "year"]),
    ("date", "2026-11-32", ["month", "day", "year"]),
    ("date", "2026-00-00", ["month", "day", "year"]),
    ("date", "0000-01-01", ["month", "day", "year"]),
    ("date", "9999-12-31", ["month", "day", "year"]),
    ("date", "", ["month", "day", "year"]),
    ("date", "2026-1-02", ["month", "day", "year"]),
    ("date", "02026-11-02", ["month", "day", "year"]),
    ("date", "2026-11-02T10:00", ["month", "day", "year"]),
    ("date", "2026-11-02\u200b", ["month", "day", "year"]),
    ("date", "2026-11-02", ["month", "year"]),
    ("date", "2026-11-02", ["year", "month", "day", "hour", "minute", "second"]),
    ("time", "14:30", ["hour", "minute", "dayPeriod"]),
    ("time", "09:05", ["hour", "minute", "dayPeriod"]),
    ("time", "12:00", ["hour", "minute", "dayPeriod"]),
    ("time", "00:15", ["hour", "minute", "dayPeriod"]),
    ("time", "23:59", ["hour", "minute", "dayPeriod"]),
    ("time", "00:15", ["dayPeriod", "hour", "minute"]),
    ("time", "14:30", ["dayPeriod", "hour", "minute"]),
    ("time", "00:15", ["hour", "dayPeriod", "hour", "minute"]),
    ("time", "14:30", ["hour", "minute", "second"]),
    ("time", "14:30:07", ["hour", "minute", "second"]),
    ("time", "14:30:00", ["hour", "minute"]),
    ("time", "14:30:07", ["hour", "minute"]),
    ("time", "14:30:00.000", ["hour", "minute"]),
    ("time", "14:30:00.1", ["hour", "minute"]),
    ("time", "14:30:00.1", ["hour", "minute", "second"]),
    ("time", "14:30:07.5", ["hour", "minute", "second", "millisecond"]),
    ("time", "14:30:07.05", ["hour", "minute", "second", "millisecond"]),
    ("time", "14:30:07.123", ["hour", "minute", "second", "millisecond", "dayPeriod"]),
    ("time", "14:30:07.1234", ["hour", "minute", "second", "millisecond"]),
    ("time", "14:30:07.", ["hour", "minute", "second"]),
    ("time", "14:30", ["hour", "minute", "second", "millisecond"]),
    ("time", "14:30", ["minute", "minute", "hour"]),
    ("time", "14:30", ["year", "hour", "minute"]),
    ("time", "14:30", []),
    ("time", "24:00", ["hour", "minute"]),
    ("time", "14:60", ["hour", "minute"]),
    ("time", "14:30:60", ["hour", "minute", "second"]),
    ("time", "99:99:99", ["hour", "minute", "second"]),
    ("time", "1:30", ["hour", "minute"]),
    ("time", "14:30:7", ["hour", "minute", "second"]),
    ("time", "١٤:٣٠", ["hour", "minute", "dayPeriod"]),
    ("time", "2026-11-02T14:30", ["hour", "minute"]),
    ("datetime-local", "2026-11-02T09:05", US_DATE_TIME_FIELDS),
    ("datetime-local", "2026-11-02 09:05", US_DATE_TIME_FIELDS),
    ("datetime-local", "2026-11-02t09:05", US_DATE_TIME_FIELDS),
    ("datetime-local", "2026-11-02  09:05", US_DATE_TIME_FIELDS),
    (
        "datetime-local",
        "2026-11-02T21:05:09.9",
        [*US_DATE_SECOND_FIELDS[:-1], "millisecond", "dayPeriod"],
    ),
    ("datetime-local", "2026-13-02T25:05", US_DATE_TIME_FIELDS),
    ("datetime-local", "2026-11-02T25:05:07", US_DATE_TIME_FIELDS),
    ("datetime-local", "2026-11-02", US_DATE_TIME_FIELDS),
)
KEY_CRASHES: tuple[tuple[str, str, Sequence[str], str], ...] = (
    ("date", "2026-11-02", ["month", "day", "year", "dayPeriod"], "11022026a"),
    (
        "date",
        "2026-11-02",
        ["month", "day", "year", "hour", "dayPeriod"],
        "1102202612a",
    ),
    (
        "date",
        "2026-11-02",
        ["dayPeriod", "hour", "year", "month", "day"],
        "a0020261102",
    ),
)


def outcome(call: Callable[[], object]) -> dict[str, object]:
    try:
        result = call()
    except ProtocolError as error:
        return {"code": error.code, "detail": error.detail}
    if result is None:
        return {"none": True}
    if isinstance(result, str):
        return {"keys": result}
    if isinstance(result, tuple):
        return {"segments": list(result)}
    raise AssertionError(f"unexpected result {result!r}")


def crash(call: Callable[[], object]) -> str:
    try:
        call()
    except ProtocolError as error:
        raise AssertionError(f"Python now refuses with {error.detail!r}") from error
    except Exception as error:  # noqa: BLE001
        return type(error).__name__
    raise AssertionError("Python no longer raises")


def laid_out(reply: object) -> object:
    found = SegmentFacts.of(reply)
    return None if found is None else found.segments()


LAYOUTS: Mapping[str, tuple[list[str], list[str]]] = {
    "date": (US_DATE, US_DATE),
    "time": (DAY_TIME, DAY_SECONDS),
    "datetime-local": (US_DATE_TIME, US_DATE_SECONDS),
}


def reply(
    kind: str,
    *,
    value: str = "",
    minimum: str | None = None,
    default: str | None = None,
    step: str | None = None,
) -> dict[str, object]:
    minutes, seconds = LAYOUTS[kind]
    return {
        "type": kind,
        "value": value,
        "min": minimum,
        "defaultValue": default,
        "step": step,
        "minutes": list(minutes),
        "seconds": list(seconds),
    }


def fact_vectors() -> list[dict[str, object]]:
    replies: list[object] = [*REPLIES]
    replies.extend(reply("time", step=step) for step in STEPS)
    replies.extend(reply("time", step=step) for step in STEP_CRASHES)
    replies.extend(
        reply(kind, minimum=minimum, default=default, value=value or "", step=step)
        for kind, minimum, default, value, step in BASES
    )
    replies.extend(reply(kind, value=value) for kind, value in VALUES)
    vectors = []
    for each in replies:
        step = each.get("step") if isinstance(each, dict) else None
        if isinstance(step, str) and step in STEP_CRASHES:
            vectors.append(
                {
                    "reply": each,
                    "python_raises": crash(lambda each=each: laid_out(each)),
                    "outcome": {"segments": STEP_CRASHES[step]},
                }
            )
        else:
            vectors.append(
                {"reply": each, "outcome": outcome(lambda each=each: laid_out(each))}
            )
    vectors.extend(
        {
            "reply": each,
            "python_raises": crash(lambda each=each: laid_out(each)),
            "outcome": dict(repaired),
        }
        for each, repaired in REPLY_CRASHES
    )
    return vectors


def key_vectors() -> list[dict[str, object]]:
    vectors: list[dict[str, object]] = [
        {
            "kind": kind,
            "text": text,
            "segments": list(segments),
            "outcome": outcome(
                lambda kind=kind, text=text, segments=segments: segment_keys(
                    kind, text, segments
                )
            ),
        }
        for kind, text, segments in KEYS
    ]
    vectors.extend(
        {
            "kind": kind,
            "text": text,
            "segments": list(segments),
            "python_raises": crash(
                lambda kind=kind, text=text, segments=segments: segment_keys(
                    kind, text, segments
                )
            ),
            "outcome": {"keys": repaired},
        }
        for kind, text, segments, repaired in KEY_CRASHES
    )
    return vectors


def vectors() -> dict[str, object]:
    return {"facts": fact_vectors(), "keys": key_vectors()}


class CoreDateKeyVectorTests(unittest.TestCase):
    def test_the_recorded_date_keys_are_what_python_types(self) -> None:
        assert_recorded(self, "date-keys.json", MODULE, vectors())


if __name__ == "__main__":
    unittest.main()
