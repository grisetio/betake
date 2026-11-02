from __future__ import annotations

import unittest

from live_web.date_keys import SegmentFacts, segment_keys
from live_web.protocol import ProtocolError
from live_web.protocol.errors import INVALID_TARGET

US_DATE = ("month", "literal", "day", "literal", "year")
ISO_DATE = ("year", "literal", "month", "literal", "day")
US_TIME = ("hour", "literal", "minute", "literal", "dayPeriod")
US_SECONDS = (
    "hour",
    "literal",
    "minute",
    "literal",
    "second",
    "literal",
    "dayPeriod",
)
PERIOD_FIRST = ("dayPeriod", "literal", "hour", "literal", "minute")
DAY_TIME = ("hour", "literal", "minute")
DAY_SECONDS = ("hour", "literal", "minute", "literal", "second")


def named(order: tuple[str, ...]) -> tuple[str, ...]:
    return tuple(part for part in order if part != "literal")


def facts(
    kind: str = "time",
    *,
    value: str = "",
    minimum: str | None = None,
    default: str | None = None,
    step: str | None = None,
    minutes: tuple[str, ...] = DAY_TIME,
    seconds: tuple[str, ...] = DAY_SECONDS,
) -> SegmentFacts:
    found = SegmentFacts.of(
        {
            "type": kind,
            "value": value,
            "min": minimum,
            "defaultValue": default,
            "step": step,
            "minutes": list(minutes),
            "seconds": list(seconds),
        }
    )
    assert found is not None
    return found


class SegmentKeyTests(unittest.TestCase):
    def test_dates_are_keyed_in_the_locale_order_of_their_segments(self) -> None:
        us = facts("date", minutes=US_DATE, seconds=US_DATE).segments()
        iso = facts("date", minutes=ISO_DATE, seconds=ISO_DATE).segments()
        self.assertEqual("11022026", segment_keys("date", "2026-11-02", us))
        self.assertEqual("20261102", segment_keys("date", "2026-11-02", iso))

    def test_each_segment_is_padded_so_it_fills_and_moves_on(self) -> None:
        iso = facts("date", minutes=ISO_DATE, seconds=ISO_DATE).segments()
        self.assertEqual("00050304", segment_keys("date", "0005-03-04", iso))

    def test_twelve_hour_times_key_the_hour_then_the_day_period(self) -> None:
        segments = facts(minutes=US_TIME, seconds=US_SECONDS).segments()
        for text, keys in (
            ("14:30", "0230p"),
            ("09:05", "0905a"),
            ("12:00", "1200p"),
            ("00:15", "1215a"),
        ):
            with self.subTest(text=text):
                self.assertEqual(keys, segment_keys("time", text, segments))

    def test_midnight_keys_zero_hours_when_the_period_comes_first(self) -> None:
        segments = facts(minutes=PERIOD_FIRST, seconds=PERIOD_FIRST).segments()
        self.assertEqual("a0015", segment_keys("time", "00:15", segments))
        self.assertEqual("p0230", segment_keys("time", "14:30", segments))

    def test_datetimes_take_either_separator(self) -> None:
        order = (*US_DATE, "literal", *US_TIME)
        segments = facts("datetime-local", minutes=order, seconds=order).segments()
        for text in ("2026-11-02T09:05", "2026-11-02 09:05"):
            with self.subTest(text=text):
                self.assertEqual(
                    "110220260905a",
                    segment_keys("datetime-local", text, segments),
                )

    def test_a_shown_seconds_field_is_keyed_even_when_the_text_has_none(self) -> None:
        segments = facts(step="1").segments()
        self.assertEqual("143000", segment_keys("time", "14:30", segments))
        self.assertEqual("143007", segment_keys("time", "14:30:07", segments))

    def test_seconds_without_a_field_are_refused_unless_zero(self) -> None:
        segments = facts().segments()
        self.assertEqual("1430", segment_keys("time", "14:30:00", segments))
        with self.assertRaises(ProtocolError) as refused:
            segment_keys("time", "14:30:07", segments)
        self.assertEqual(INVALID_TARGET, refused.exception.code)

    def test_malformed_or_out_of_range_text_is_refused_before_any_key(self) -> None:
        dates = facts("date", minutes=US_DATE, seconds=US_DATE).segments()
        for text in ("11/02/2026", "2026-13-02", "2026-11-32", "0000-01-01", ""):
            with self.subTest(text=text), self.assertRaises(ProtocolError) as refused:
                segment_keys("date", text, dates)
            self.assertEqual(INVALID_TARGET, refused.exception.code)
        with self.assertRaises(ProtocolError):
            segment_keys("time", "24:00", facts().segments())


class SegmentLayoutTests(unittest.TestCase):
    def test_a_minute_step_shows_hours_and_minutes(self) -> None:
        for step in (None, "60", "120", "any", "0", "-5", "bogus"):
            with self.subTest(step=step):
                self.assertEqual(named(DAY_TIME), facts(step=step).segments())

    def test_a_step_off_the_minute_shows_seconds(self) -> None:
        self.assertEqual(named(DAY_SECONDS), facts(step="1").segments())
        self.assertEqual(named(DAY_SECONDS), facts(step="90").segments())

    def test_a_step_off_the_second_also_shows_milliseconds(self) -> None:
        self.assertEqual(
            (*named(DAY_SECONDS), "millisecond"), facts(step="0.5").segments()
        )

    def test_the_step_base_and_the_value_can_show_seconds(self) -> None:
        seconds = named(DAY_SECONDS)
        self.assertEqual(seconds, facts(minimum="10:00:30").segments())
        self.assertEqual(seconds, facts(default="10:00:30").segments())
        self.assertEqual(
            named(DAY_TIME), facts(minimum="10:00", default="10:00:30").segments()
        )
        self.assertEqual(seconds, facts(value="10:00:00").segments())
        self.assertEqual(
            (*seconds, "millisecond"), facts(value="10:00:00.5").segments()
        )

    def test_the_millisecond_field_follows_seconds_before_the_period(self) -> None:
        self.assertEqual(
            ("hour", "minute", "second", "millisecond", "dayPeriod"),
            facts(step="0.25", minutes=US_TIME, seconds=US_SECONDS).segments(),
        )

    def test_other_inputs_have_no_segments(self) -> None:
        self.assertIsNone(SegmentFacts.of(None))

    def test_a_layout_missing_a_segment_is_refused(self) -> None:
        for reply in (
            {"type": "date", "value": "", "minutes": ["month"], "seconds": ["month"]},
            {"type": "month", "value": "", "minutes": [], "seconds": []},
            ["date"],
        ):
            with self.subTest(reply=reply), self.assertRaises(ProtocolError):
                found = SegmentFacts.of(reply)
                assert found is not None
                found.segments()


if __name__ == "__main__":
    unittest.main()
