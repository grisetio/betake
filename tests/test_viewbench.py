from __future__ import annotations

import base64
import json
import math
import random
import subprocess
import sys
import tempfile
import unittest
import urllib.request
from contextlib import redirect_stdout
from dataclasses import dataclass
from io import StringIO
from pathlib import Path
from typing import Any, ClassVar
from unittest import mock

from benchmark.viewbench import (
    analysis,
    cli,
    load,
    recovery,
    report,
    runner,
    sanity,
    scenarios,
    stack,
    strips,
)
from benchmark.viewbench.fixture_server import FixtureServer, PageLog
from benchmark.viewbench.metrics import (
    Frame,
    decode_levels,
    picture_age,
    summary,
    wrapped_ms,
)
from tests.hang_guard import HANG_GUARD_SECONDS


def timeline(
    frames: list[Frame] | None = None,
    page: list[dict[str, Any]] | None = None,
    sends: list[dict[str, Any]] | None = None,
    status: list[dict[str, Any]] | None = None,
) -> analysis.Timeline:
    return analysis.Timeline(
        frames=frames or [],
        page=page or [],
        sends=sends or [],
        events=[],
        stats=[],
        status=status or [],
        stills=[],
        still_draws=[],
        sockets=[],
        controls=[],
    )


def frame(shown: float, clock: int | None) -> Frame:
    return Frame(shown, None, None, clock, None, None, 0, 0)


def sized(
    shown: float, width: int, height: int, stage: tuple[float, float] | None = None
) -> Frame:
    return Frame(
        shown, None, None, None, None, None, width, height, stage or (width, height)
    )


def clock_levels(value: int) -> str:
    cells = [255 * bit for bit in strips.encode(value)] + [0] * (2 * strips.CELLS)
    return base64.b64encode(bytes(cells)).decode()


def send(t: float, message: dict[str, Any]) -> dict[str, Any]:
    return {"t": t, "m": json.dumps(message)}


class StripTests(unittest.TestCase):
    def test_every_value_survives_a_round_trip_through_black_and_white_cells(
        self,
    ) -> None:
        rng = random.Random(1)
        for value in [
            0,
            1,
            strips.MODULUS - 1,
            *(rng.randrange(strips.MODULUS) for _ in range(500)),
        ]:
            levels = [255 * bit for bit in strips.encode(value)]
            self.assertEqual(strips.decode(levels), value)

    def test_gray_code_inverts(self) -> None:
        for value in range(4096):
            self.assertEqual(strips.ungray(strips.gray(value)), value)

    def test_low_contrast_and_broken_references_read_as_nothing(self) -> None:
        levels = [255 * bit for bit in strips.encode(123456)]
        self.assertIsNone(strips.decode([100 + bit // 10 for bit in levels]))
        self.assertIsNone(strips.decode([255, *levels[1:]]))
        self.assertIsNone(strips.decode(levels[:-1]))

    def test_the_check_bits_reject_most_single_cell_errors(self) -> None:
        rng = random.Random(2)
        accepted = 0
        trials = 0
        for _ in range(300):
            value = rng.randrange(strips.MODULUS)
            levels = [255 * bit for bit in strips.encode(value)]
            cell = rng.randrange(2, 2 + strips.DATA_BITS)
            levels[cell] = 255 - levels[cell]
            trials += 1
            accepted += strips.decode(levels) is not None
        self.assertLess(accepted / trials, 0.15)

    def test_clock_differences_unwrap_across_the_modulus(self) -> None:
        self.assertAlmostEqual(
            wrapped_ms(strips.MODULUS + 5.5, strips.MODULUS - 10), 15.5
        )
        self.assertAlmostEqual(wrapped_ms(1000.0, 1010), -10.0)

    def test_three_strips_decode_from_one_base64_record(self) -> None:
        values = [5, 6000, (7 << 12) | (3 << 7) | 9]
        levels = bytes(255 * bit for value in values for bit in strips.encode(value))
        decoded = decode_levels(base64.b64encode(levels).decode(), 3, strips.CELLS)
        self.assertEqual(decoded, values)
        self.assertEqual(strips.event_fields(values[2]), (7, 3, 9))


class SummaryTests(unittest.TestCase):
    def test_summaries_skip_missing_and_non_finite_values(self) -> None:
        result = summary([None, 1.0, 2.0, 3.0, 4.0, math.nan, 5.0])
        self.assertEqual(result, {"p50": 3.0, "p95": 4.8, "max": 5.0, "n": 5})

    def test_an_empty_summary_has_no_quantiles(self) -> None:
        self.assertEqual(summary([]), {"p50": None, "p95": None, "max": None, "n": 0})


class PictureAgeTests(unittest.TestCase):
    def test_a_picture_ages_while_it_stays_on_screen(self) -> None:
        frames = [frame(1000.0, 950), frame(1060.0, 1010), frame(1200.0, None)]
        self.assertEqual(
            picture_age(frames, 980.0, 1100.0),
            [50.0, 70.0, 90.0, 50.0, 70.0, 90.0],
        )


def rtp(t: float, arrive: float, size: int = 1200) -> dict[str, Any]:
    return {"t": t, "arrive": arrive, "up": False, "kind": "rtp", "bytes": size}


class SenderShareTests(unittest.TestCase):
    def built(self) -> tuple[analysis.Timeline, list[dict[str, Any]]]:
        frames = [
            Frame(1020.0, 1010.0, None, 990, None, None, 0, 0),
            Frame(1060.0, 1050.0, None, 1000, None, None, 0, 0),
            Frame(1100.0, 1090.0, None, 1040, None, None, 0, 0),
            Frame(1140.0, 1130.0, None, 1080, None, None, 0, 0),
        ]
        datagrams = [
            rtp(1004.0, 1009.0),
            rtp(1010.0, 1020.0),
            rtp(1020.0, 1030.0, 2000),
            rtp(1035.0, 1049.0, 3000),
            rtp(1060.0, 1089.5),
            {"t": 1061.0, "up": True, "kind": "rtp", "bytes": 100, "arrive": 1070},
            {"t": 1062.0, "up": False, "kind": "rtp", "bytes": 1200, "verdict": "lost"},
        ]
        return timeline(frames=frames), datagrams

    def test_a_frame_owns_the_packets_that_arrived_since_the_previous_frame(
        self,
    ) -> None:
        built, datagrams = self.built()
        bitrates = [(900.0, 2_500_000.0), (1030.0, 600_000.0)]
        sent = analysis.sent_frames(built, 0.0, 2000.0, datagrams, bitrates)
        self.assertEqual(len(sent), 2)
        self.assertEqual(sent[0].page_to_first_sent_ms, 10.0)
        self.assertEqual(sent[0].page_to_last_sent_ms, 35.0)
        self.assertEqual(sent[0].first_to_last_sent_ms, 25.0)
        self.assertEqual(sent[0].bytes, 6200)
        self.assertEqual(sent[0].target_kbps, 2500.0)
        self.assertEqual(sent[1].page_to_last_sent_ms, 20.0)
        self.assertEqual(sent[1].target_kbps, 600.0)

    def test_a_frame_whose_packets_never_arrived_near_it_breaks_the_chain(
        self,
    ) -> None:
        built, datagrams = self.built()
        sent = analysis.sent_frames(built, 0.0, 2000.0, datagrams[:4], [])
        self.assertEqual([frame.bytes for frame in sent], [6200])
        self.assertIsNone(sent[0].target_kbps)

    def test_the_share_summarises_large_frames_and_the_low_target(self) -> None:
        built, datagrams = self.built()
        bitrates = [(900.0, 2_500_000.0), (1030.0, 600_000.0)]
        out = analysis.sender_share(
            built, {"pans": [{"start": 0.0, "end": 2000.0}]}, datagrams, bitrates
        )
        self.assertEqual(out["pans"]["frames"], 2)
        self.assertEqual(out["pans"]["large_frames"], 1)
        self.assertEqual(out["pans"]["large_first_to_last_sent_ms"]["p50"], 25.0)
        self.assertEqual(out["pans"]["target_kbps_p5"], 695.0)
        self.assertEqual(out["pans"]["target_kbps_p50"], 1550.0)


class MotionTests(unittest.TestCase):
    def test_tracking_lag_finds_a_known_delay(self) -> None:
        implied = [(float(t), t * 0.5) for t in range(0, 1001, 10)]
        displayed = [(t + 120.0, v) for t, v in implied]
        lag = analysis.tracking_lag(displayed, implied, 120.0, 1000.0)
        self.assertEqual(lag, 120.0)

    def test_settling_waits_for_the_last_change(self) -> None:
        series = [(0.0, 0.0), (100.0, 10.0), (250.0, 20.0), (900.0, 20.0)]
        self.assertEqual(analysis.settle_time(series, 50.0), (200.0, 20.0))
        self.assertEqual(analysis.settle_time(series[:3], 50.0), (None, 20.0))

    def test_message_delay_matches_each_send_to_the_page_wheel_that_completes_it(
        self,
    ) -> None:
        sends = [send(1000.0 + 10 * i, {"type": "pan", "dy": 4}) for i in range(10)]
        page = [
            {"t": 1000.0 + 10 * i + 25, "k": "wheel", "dy": 12.0} for i in range(10)
        ]
        view = timeline(page=page, sends=sends)
        messages = view.sent(0, 5000, "pan")
        delays = analysis.message_delays(view, messages, 0, 5000)
        self.assertEqual(delays, [25.0] * 10)

    def test_message_delay_counts_merged_page_events(self) -> None:
        sends = [send(1000.0 + 10 * i, {"type": "pan", "dy": 4}) for i in range(4)]
        page = [{"t": 1060.0, "k": "wheel", "dy": 16.0}]
        view = timeline(page=page, sends=sends)
        delays = analysis.message_delays(view, view.sent(0, 5000, "pan"), 0, 5000)
        self.assertEqual(delays, [60.0, 50.0, 40.0, 30.0])

    def test_input_rate_uses_the_spacing_between_events(self) -> None:
        events = [{"t": 1000.0 + 12.5 * i} for i in range(9)]
        self.assertEqual(analysis.input_rate_hz(events), 80.0)
        self.assertIsNone(analysis.input_rate_hz(events[:2]))


@dataclass(frozen=True)
class Gesture:
    kind: str
    start: float
    lag_ms: float
    wheel_after_ms: float
    base: int
    shift_px: float = 0.0

    @property
    def lift(self) -> float:
        return self.start + PAN_TRAVEL_PX

    def mark(self) -> dict[str, Any]:
        return {
            "kind": self.kind,
            "start": self.start,
            "lift": self.lift,
            "end": self.start + 1500,
            "hold_ms": 0.0,
            "shift_px": self.shift_px,
        }


PAN_TRAVEL_PX = 300


def pan_timeline(gestures: list[Gesture]) -> analysis.Timeline:
    events: list[dict[str, Any]] = []
    page: list[dict[str, Any]] = []
    frames: list[Frame] = []
    for gesture in gestures:
        events.append(
            {
                "k": "pointerdown",
                "type": "touch",
                "t": gesture.start,
                "x": 200.0,
                "y": 500.0,
            }
        )
        events += [
            {
                "k": "pointermove",
                "type": "touch",
                "t": gesture.start + step,
                "x": 200.0,
                "y": 500.0 - step,
            }
            for step in range(10, PAN_TRAVEL_PX + 1, 10)
        ]
        page.append({"k": "wheel", "t": gesture.start + 20 + gesture.wheel_after_ms})
        frames += [
            Frame(
                gesture.start + at,
                None,
                None,
                None,
                gesture.base
                + min(PAN_TRAVEL_PX, max(0, 10 * ((at - round(gesture.lag_ms)) // 10))),
                None,
                0,
                0,
            )
            for at in range(-100, 1500, 10)
        ]
    view = timeline(frames=frames, page=page)
    view.events.extend(events)
    return view


class PanTests(unittest.TestCase):
    def test_moved_drags_are_summarised_apart_from_the_drags_at_one_point(
        self,
    ) -> None:
        gestures = [
            Gesture("drag", 10_000.0, 60.0, 8.0, 0),
            Gesture("fling", 20_000.0, 60.0, 8.0, 300),
            Gesture("moved", 30_000.0, 500.0, 450.0, 600, 120.0),
            Gesture("moved", 40_000.0, 700.0, 640.0, 900, 80.0),
        ]
        pans = analysis.pans(
            pan_timeline(gestures), [gesture.mark() for gesture in gestures], 1.0
        )
        self.assertEqual(1, pans["drags"]["pan_start_ms"]["n"])
        self.assertEqual(50.0, pans["drags"]["pan_start_ms"]["p50"])
        self.assertEqual(8.0, pans["drags"]["touchmove_to_page_wheel_ms"]["p50"])
        self.assertEqual(1, pans["flings"]["pan_start_ms"]["n"])
        moved = pans["moved"]
        self.assertEqual(2, moved["pan_start_ms"]["n"])
        self.assertEqual(
            [490.0, 690.0],
            [r["pan_start_ms"] for r in pans["records"] if r["kind"] == "moved"],
        )
        self.assertEqual(
            [450.0, 640.0],
            [
                r["touchmove_to_page_wheel_ms"]
                for r in pans["records"]
                if r["kind"] == "moved"
            ],
        )
        self.assertEqual(
            [120.0, 80.0],
            [r["shift_px"] for r in pans["records"] if r["kind"] == "moved"],
        )
        self.assertEqual(2, moved["tracking_lag_ms"]["n"])
        self.assertEqual(1.0, moved["scroll_ratio"]["p50"])

    def test_delegated_drags_are_summarised_as_their_own_group(self) -> None:
        gestures = [
            Gesture("drag", 10_000.0, 60.0, 8.0, 0),
            Gesture("moved", 20_000.0, 70.0, 10.0, 300, 120.0),
            Gesture("delegated", 30_000.0, 600.0, 550.0, 600, 80.0),
            Gesture("delegated", 40_000.0, 800.0, 750.0, 900, 100.0),
        ]
        pans = analysis.pans(
            pan_timeline(gestures), [gesture.mark() for gesture in gestures], 1.0
        )
        self.assertEqual(set(pans["moved"]), set(pans["delegated"]))
        self.assertEqual(1, pans["moved"]["pan_start_ms"]["n"])
        delegated = pans["delegated"]
        self.assertEqual(2, delegated["pan_start_ms"]["n"])
        self.assertEqual(
            [590.0, 790.0],
            [r["pan_start_ms"] for r in pans["records"] if r["kind"] == "delegated"],
        )
        self.assertEqual(
            [550.0, 750.0],
            [
                r["touchmove_to_page_wheel_ms"]
                for r in pans["records"]
                if r["kind"] == "delegated"
            ],
        )
        self.assertEqual(2, delegated["shift_px"]["n"])
        self.assertEqual(2, delegated["tracking_lag_ms"]["n"])
        self.assertEqual(1.0, delegated["scroll_ratio"]["p50"])
        self.assertEqual(1, pans["drags"]["pan_start_ms"]["n"])

    def test_a_run_without_moved_drags_reports_no_moved_group(self) -> None:
        gestures = [Gesture("drag", 10_000.0, 60.0, 8.0, 0)]
        pans = analysis.pans(
            pan_timeline(gestures), [gesture.mark() for gesture in gestures], 1.0
        )
        self.assertNotIn("moved", pans)
        self.assertNotIn("delegated", pans)

    def test_each_moved_drag_starts_away_from_the_last_gesture_on_the_surface(
        self,
    ) -> None:
        box = (0.0, 40.0, 475.0, 560.0)
        origin = (box[0] + box[2] * 0.5, box[1] + box[3] * 0.85)
        starts = scenarios.moved_starts(origin, box)
        self.assertGreaterEqual(len(starts), 5)
        for previous, start in zip([origin, *starts], starts, strict=False):
            dx, dy = start[0] - previous[0], start[1] - previous[1]
            self.assertNotEqual(0.0, dx)
            self.assertNotEqual(0.0, dy)
            self.assertGreaterEqual(math.hypot(dx, dy), 20.0)
            self.assertLessEqual(math.hypot(dx, dy), 250.0)
        for x, y in starts:
            self.assertTrue(box[0] < x < box[0] + box[2])
            self.assertTrue(box[1] < y - scenarios.DRAG_PX < y < box[1] + box[3])

    def test_moved_drags_stay_on_a_surface_too_small_for_their_offsets(self) -> None:
        box = (10.0, 20.0, 200.0, 340.0)
        starts = scenarios.moved_starts((110.0, 300.0), box)
        for x, y in starts:
            self.assertTrue(box[0] < x < box[0] + box[2])
            self.assertTrue(box[1] < y - scenarios.DRAG_PX)
            self.assertTrue(y < box[1] + box[3])


class DelegatingFixture:
    def __init__(self, confirms: bool = True) -> None:
        self.log = PageLog()
        self.confirms = confirms
        self.switches: list[bool] = []
        self._delegated = False

    @property
    def delegated(self) -> bool:
        return self._delegated

    @delegated.setter
    def delegated(self, on: bool) -> None:
        self._delegated = on
        self.switches.append(on)
        if self.confirms:
            self.log.extend([{"k": "delegated", "t": 0.0, "delegated": on}])


class DraggingViewer:
    def __init__(self, fixture: DelegatingFixture) -> None:
        self.fixture = fixture
        self.drags: list[tuple[tuple[float, float], bool]] = []

    def drain(self) -> None:
        pass

    def drag(self, path: list[tuple[float, float]], hz: float, hold: float) -> None:
        self.drags.append((path[0], self.fixture.delegated))


SURFACE = (0.0, 40.0, 475.0, 560.0)


def pan_session(fixture: DelegatingFixture) -> tuple[Any, DraggingViewer]:
    viewer = DraggingViewer(fixture)
    session = mock.Mock(
        stack=mock.Mock(fixture=fixture),
        viewer=viewer,
        log=fixture.log,
        pace=scenarios.Pace(0.2, 0.0),
        notes=[],
    )
    return session, viewer


class DelegatedPanTests(unittest.TestCase):
    def setUp(self) -> None:
        for name, value in (
            ("_surface_box", lambda session: SURFACE),
            ("wait_quiet", lambda *args: True),
        ):
            patcher = mock.patch.object(scenarios, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)

    def test_drags_under_delegated_listeners_follow_the_others_from_the_moved_starts(
        self,
    ) -> None:
        fixture = DelegatingFixture()
        session, viewer = pan_session(fixture)
        scenarios.pans(session)
        origin = (SURFACE[0] + SURFACE[2] * 0.5, SURFACE[1] + SURFACE[3] * 0.85)
        starts = scenarios.moved_starts(origin, SURFACE)
        earlier = scenarios.DRAGS + scenarios.FLINGS + len(starts)
        self.assertEqual(earlier + len(starts), len(viewer.drags))
        self.assertEqual([False] * earlier, [on for _, on in viewer.drags[:earlier]])
        self.assertEqual([(start, True) for start in starts], viewer.drags[earlier:])
        self.assertEqual([True, False], fixture.switches)
        self.assertFalse(fixture.delegated)
        kinds = [call.args[0] for call in session.mark.call_args_list]
        self.assertEqual(
            ["drag"] * scenarios.DRAGS
            + ["fling"] * scenarios.FLINGS
            + ["moved"] * len(starts)
            + ["delegated"] * len(starts),
            [call.kwargs["kind"] for call in session.mark.call_args_list],
        )
        self.assertEqual({"pans"}, set(kinds))
        first = session.mark.call_args_list[earlier].kwargs
        self.assertEqual(round(math.dist(starts[-1], starts[0]), 1), first["shift_px"])
        self.assertEqual([], session.notes)

    def test_a_fixture_that_does_not_confirm_its_listeners_runs_no_delegated_drags(
        self,
    ) -> None:
        fixture = DelegatingFixture(confirms=False)
        session, viewer = pan_session(fixture)
        scenarios.pans(session)
        self.assertNotIn(
            "delegated",
            [call.kwargs["kind"] for call in session.mark.call_args_list],
        )
        self.assertFalse(any(on for _, on in viewer.drags))
        self.assertFalse(fixture.delegated)
        self.assertEqual(1, len(session.notes))

    def test_the_fixture_server_tells_the_page_whether_to_delegate(self) -> None:
        server = FixtureServer()
        server.start()
        self.addCleanup(server.stop)
        for on in (False, True):
            server.delegated = on
            request = urllib.request.Request(
                f"{server.url}log", data=b"[]", method="POST"
            )
            with urllib.request.urlopen(request, timeout=HANG_GUARD_SECONDS) as reply:
                self.assertIs(on, json.loads(reply.read())["delegated"])


class PrecisionTests(unittest.TestCase):
    layout: ClassVar[dict[str, Any]] = {
        "targets": {
            "big": {"id": 1, "x": 0, "y": 0, "width": 400, "height": 400},
            "tiny": {"id": 2, "x": 1000, "y": 1000, "width": 4, "height": 4},
        }
    }

    def test_hit_rates_follow_target_size_and_repeat_for_a_seed(self) -> None:
        first = analysis.precision(self.layout, 1.0, [], seed=7)
        again = analysis.precision(self.layout, 1.0, [], seed=7)
        self.assertEqual(first, again)
        self.assertEqual(first["targets"]["big"]["hit_rate"], 1.0)
        self.assertLess(first["targets"]["tiny"]["hit_rate"], 0.2)

    def test_a_mapping_bias_moves_the_simulated_taps(self) -> None:
        records = [{"target": "tiny", "mapping_dx": 50.0, "mapping_dy": 0.0}]
        biased = analysis.precision(self.layout, 1.0, records, seed=7)
        self.assertEqual(biased["targets"]["tiny"]["hit_rate"], 0.0)
        self.assertEqual(biased["targets"]["tiny"]["mapping_bias_page_px"], [50.0, 0.0])

    def test_a_smaller_view_scale_shrinks_the_targets_on_glass(self) -> None:
        scaled = analysis.precision(self.layout, 0.25, [], seed=7)
        self.assertEqual(scaled["targets"]["big"]["viewer_css_px"], [100.0, 100.0])
        self.assertEqual(scaled["text_16px_on_viewer_css_px"], 4.0)


class FitTests(unittest.TestCase):
    def test_a_stage_sized_for_another_frame_is_a_wrong_mapping(self) -> None:
        self.assertFalse(sized(0, 1200, 1350).mismapped)
        self.assertTrue(sized(0, 1200, 1350, (3024.0, 1730.0)).mismapped)
        self.assertTrue(sized(0, 1200, 1350, (0.0, 0.0)).unmapped)
        self.assertFalse(sized(0, 1200, 1350, (0.0, 0.0)).mismapped)
        self.assertFalse(Frame(0, None, None, None, None, None, 2, 2).mismapped)

    def test_the_transition_counts_frames_and_the_gap_before_the_fitted_size(
        self,
    ) -> None:
        frames = [
            sized(110, 3024, 1730),
            sized(126, 3024, 1730),
            sized(142, 1200, 1350, (3024.0, 1730.0)),
            sized(400, 1200, 1350),
            sized(416, 1200, 1350),
            sized(1110, 1200, 1350),
        ]
        page = [
            {"k": "layout", "t": 50.0, "inner": {"width": 1512, "height": 865}},
            {"k": "layout", "t": 300.0, "inner": {"width": 600, "height": 675}},
        ]
        built = timeline(frames=frames, page=page)
        built.areas = [{"t": 120.0, "width": 475, "height": 517, "dropped": False}]
        out = analysis.fit_transition(
            built, [100.0, 1100.0], 2000.0, (1200, 1350), {"width": 1512, "height": 865}
        )
        first = out["first_connect"]
        self.assertEqual(first["first_frame_to_fitted_ms"], 32.0)
        self.assertEqual(first["to_fitted_frame_ms"], 42.0)
        self.assertEqual(first["frames_before_fitted"], 2)
        self.assertEqual(first["longest_gap_to_fitted_ms"], 16.0)
        self.assertEqual(first["wrong_mapping_frames"], 1)
        self.assertEqual(first["area_to_tab_resize_ms"], 180.0)
        self.assertEqual(out["first_frame_to_fitted_ms"]["n"], 2)
        self.assertEqual(out["wrong_mapping_frames"], 1)

    def test_a_frame_the_previous_page_presented_after_the_reload_is_not_the_first(
        self,
    ) -> None:
        built = timeline(frames=[sized(1005, 1200, 1350), sized(1400, 1200, 1350)])
        built.sockets = [{"t": 1050.0, "k": "dom_ready"}]
        out = analysis.connect(built, [1000.0], 2000.0)
        self.assertEqual(out["to_first_frame_ms"]["p50"], 400.0)

    def test_connect_phases_follow_each_navigation_through_the_handshake(
        self,
    ) -> None:
        built = timeline(
            frames=[sized(2400, 1200, 1350)],
            status=[{"t": 2600.0, "text": "Connected, direct"}],
        )
        built.sockets = [
            {"t": 1010.0, "k": "page_loaded"},
            {"t": 1020.0, "k": "asset_loaded", "label": "view.css"},
            {"t": 1030.0, "k": "asset_loaded", "label": "view.js"},
            {"t": 1040.0, "k": "ws_open"},
            {"t": 1050.0, "k": "ws_offer"},
            {"t": 1055.0, "k": "ws_answer"},
            {"t": 1400.0, "k": "iceconnectionstatechange", "state": "connected"},
            {"t": 2000.0, "k": "dtls", "state": "connected"},
            {"t": 2600.0, "k": "sctp", "state": "connected"},
            {"t": 2600.0, "k": "channel_open", "label": "input"},
        ]
        datagrams = [
            {"t": 900.0, "up": False, "kind": "rtp", "bytes": 1200},
            {"t": 1060.0, "up": True, "kind": "stun:request", "arrive": 1210.0},
            {"t": 1120.0, "up": True, "kind": "stun:request", "verdict": "lost"},
            {"t": 1300.0, "up": True, "kind": "stun:request+use", "arrive": 1450.0},
            {"t": 1451.0, "up": False, "kind": "dtls:hs:client_hello"},
            {"t": 2451.0, "up": False, "kind": "dtls:hs:client_hello"},
            {"t": 2100.0, "up": False, "kind": "rtp", "bytes": 1200},
        ]
        out = analysis.connect_phases(built, [1000.0], 3000.0, datagrams)
        row = out["navigations"][0]
        self.assertEqual(row["scripts_loaded"], 30.0)
        self.assertEqual(row["ice_connected"], 400.0)
        self.assertEqual(row["nominated"], 450.0)
        self.assertEqual(row["client_hello_sent"], 451.0)
        self.assertEqual(row["first_rtp_sent"], 1100.0)
        self.assertEqual(row["connected"], 1600.0)
        self.assertEqual(row["first_frame"], 1400.0)
        self.assertEqual(row["checks_before_nomination"], 2)
        self.assertEqual(row["client_hellos"], 2)
        self.assertEqual(row["handshake_datagrams_lost"], 1)
        self.assertEqual(out["dtls_connected"]["p50"], 1000.0)

    def test_no_fitted_frame_leaves_the_transition_empty(self) -> None:
        built = timeline(frames=[sized(110, 3024, 1730)])
        out = analysis.fit_transition(built, [100.0], 500.0, None)
        self.assertEqual(out["first_frame_to_fitted_ms"]["n"], 0)
        self.assertIsNone(out["fitted_size"])

    def test_view_geometry_reports_scale_cover_and_overflow(self) -> None:
        view = {
            "geometry": {
                "source": {"x": 0, "y": 0, "width": 1200, "height": 1350},
                "frame": {"width": 1200, "height": 1350},
                "device_pixel_ratio": 2,
            },
            "stage": {"left": 0, "top": 88, "width": 475, "height": 534.375},
            "usable": {"left": 0, "top": 88, "width": 475, "height": 517},
        }
        layout = {
            "inner": {"width": 600, "height": 675},
            "targets": {
                "check16": {"id": 9, "x": 72, "y": 519, "width": 16, "height": 16},
                "icon44": {"id": 8, "x": 492, "y": 486, "width": 44, "height": 44},
            },
        }
        out = analysis.view_geometry(view, layout)
        scale = 475 / 600
        self.assertAlmostEqual(out["viewer_css_px_per_page_px"], round(scale, 4))
        self.assertEqual(out["text_16px_mm"], round(16 * scale * 0.159, 2))
        self.assertEqual(out["check16_mm"], [round(16 * scale * 0.159, 2)] * 2)
        self.assertIsNone(out["link16_mm"])
        self.assertEqual(out["usable_area_covered_share"], 1.0)
        self.assertAlmostEqual(out["page_visible_share"], round(517 / 534.375, 3))
        self.assertEqual(
            out["overflow_viewer_css_px"],
            {"left": 0.0, "right": 0.0, "top": 0.0, "bottom": 17.4},
        )
        self.assertEqual(out["tab_viewport_css_px"], [600, 675])

    def test_a_page_narrower_than_the_viewer_leaves_part_of_it_uncovered(
        self,
    ) -> None:
        view = {
            "geometry": {
                "source": {"x": 0, "y": 0, "width": 2880, "height": 1600},
                "frame": {"width": 2880, "height": 1600},
                "device_pixel_ratio": 2,
            },
            "stage": {"left": 100, "top": 50, "width": 1200, "height": 666.7},
            "usable": {"left": 0, "top": 50, "width": 1400, "height": 800},
        }
        out = analysis.view_geometry(view, {"inner": {}, "targets": {}})
        self.assertEqual(out["page_visible_share"], 1.0)
        self.assertAlmostEqual(
            out["usable_area_covered_share"], round(1200 * 666.7 / (1400 * 800), 3)
        )
        self.assertEqual(sum(out["overflow_viewer_css_px"].values()), 0.0)

    def test_layout_problems_name_overlaps_and_targets_off_the_viewport(self) -> None:
        def box(ident: int, x: float, y: float, w: float, h: float) -> dict[str, Any]:
            return {"id": ident, "x": x, "y": y, "width": w, "height": h}

        layout = {
            "inner": {"width": 600, "height": 675},
            "strips": {"cells": 32, "cell": 18, "height": 18, "count": 3},
            "targets": {
                "item5": box(6, 396, 260, 70, 19),
                "field": box(10, 240, 270, 328, 38),
                "icon44b": box(14, 580, 486, 44, 44),
                "link16": box(1, 60, 40, 49, 19),
                "check16": box(9, 72, 519, 16, 16),
            },
        }
        self.assertEqual(
            analysis.layout_problems(layout),
            [
                "link16 lies under the strips",
                "icon44b lies outside the 600x675 viewport",
                "item5 overlaps field",
            ],
        )
        layout["targets"] = {"check16": box(9, 72, 519, 16, 16)}
        self.assertEqual(analysis.layout_problems(layout), [])

    def test_the_fitted_size_and_layout_come_from_the_settled_view(self) -> None:
        raw: dict[str, Any] = {
            "layout": {"inner": {"width": 1512}},
            "fit": {
                "stream_frame": {"width": 1200, "height": 1350},
                "layout": {"inner": {"width": 600}},
            },
        }
        self.assertEqual(runner.fitted_size(raw), (1200, 1350))
        self.assertEqual(runner.fit_layout(raw), {"inner": {"width": 600}})
        self.assertIsNone(runner.fitted_size({"layout": {}}))
        self.assertEqual(runner.fit_layout({"layout": {"a": 1}}), {"a": 1})

    def test_the_scaled_view_runs_in_its_own_directory(self) -> None:
        self.assertEqual(
            cli.run_dir("x", "tablet", "wifi", "short", no_fit=True).name,
            "tablet--wifi--short--scaled",
        )
        self.assertEqual(
            cli.run_dir("x", "tablet", "wifi", "short").name, "tablet--wifi--short"
        )


class ClockDriftTests(unittest.TestCase):
    def test_each_viewer_time_takes_the_offset_sampled_around_it(self) -> None:
        offset = analysis.drifting_offset([(1000.0, 0.0), (3000.0, -20.0)])
        self.assertEqual(
            [offset(t) for t in (0.0, 1000.0, 2000.0, 3000.0, 9000.0)],
            [0.0, 0.0, -10.0, -20.0, -20.0],
        )
        self.assertEqual(analysis.drifting_offset([])(5.0), 0.0)

    def test_a_page_keeps_its_own_first_frame_when_the_viewer_clock_drifts(
        self,
    ) -> None:
        navigations = [1000.0, 3000.0]
        recording = {
            "sockets": [{"t": t + 15, "k": "dom_ready"} for t in navigations],
            "frames": [
                {"shown": t + 500, "rtp": i, "lv": clock_levels(i), "w": 4, "h": 4}
                for i, t in enumerate(navigations, start=1)
            ],
        }
        samples = [(1000.0, 0.0), (4000.0, 0.0), (5000.0, -40.0), (9000.0, -40.0)]
        drifting = analysis.Timeline.build(
            recording, analysis.drifting_offset(samples), [], 0.0
        )
        first = analysis.connect(drifting, navigations, 5000.0)["to_first_frame_ms"]
        self.assertEqual((first["n"], first["p50"]), (2, 500.0))


class RecoveryAnalysisTests(unittest.TestCase):
    def test_frames_sharing_a_display_time_keep_the_later_frame(self) -> None:
        records = [
            {"shown": 100.0, "rtp": 1, "lv": clock_levels(50), "w": 4, "h": 4},
            {"shown": 100.0, "rtp": 2, "lv": clock_levels(99), "w": 4, "h": 4},
            {"shown": 116.0, "rtp": 3, "lv": clock_levels(110), "w": 4, "h": 4},
        ]
        built = analysis.Timeline.build({"frames": records}, 0.0, [], 0.0)
        self.assertEqual([f.clock for f in built.frames], [99, 110])
        self.assertEqual(recovery.first_fresh_frame_ms(built, 90.0, 120.0), 10.0)

    def test_connected_again_counts_a_status_that_returns_just_before_the_restore(
        self,
    ) -> None:
        status = [
            {"t": 1200.0, "text": "Reconnecting"},
            {"t": 15980.0, "text": "Connected, direct"},
        ]
        timing = recovery.status_timing(
            timeline(status=status), 1000.0, 16000.0, 20000.0
        )
        self.assertEqual(timing["status_recovering_ms"], 200)
        self.assertEqual(timing["status_connected_after_restore_ms"], -20)

    def test_without_a_recovering_status_connected_must_follow_the_restore(
        self,
    ) -> None:
        status = [
            {"t": 900.0, "text": "Connected, direct"},
            {"t": 16100.0, "text": "Connected, direct"},
        ]
        timing = recovery.status_timing(
            timeline(status=status), 1000.0, 16000.0, 20000.0
        )
        self.assertIsNone(timing["status_recovering_ms"])
        self.assertEqual(timing["status_connected_after_restore_ms"], 100)

    def test_a_new_frame_must_carry_content_drawn_after_the_restore(self) -> None:
        restored = 10_000.0
        frames = [
            frame(restored + 50, int(restored - 500) % strips.MODULUS),
            frame(restored + 400, int(restored + 300) % strips.MODULUS),
        ]
        self.assertEqual(
            recovery.first_fresh_frame_ms(timeline(frames=frames), restored, math.inf),
            400.0,
        )

    def test_status_sequences_drop_repeats_and_keep_times(self) -> None:
        status = [
            {"t": 100.0, "text": "Connected"},
            {"t": 150.0, "text": "Connected"},
            {"t": 900.0, "text": "Disconnected. Reload to reconnect."},
        ]
        self.assertEqual(
            recovery.status_sequence(timeline(status=status), 50.0, 1000.0),
            [(50, "Connected"), (850, "Disconnected. Reload to reconnect.")],
        )

    def test_only_websocket_requests_in_the_window_count_as_reconnects(self) -> None:
        requests = [
            {"t": 5.0, "kind": "ws"},
            {"t": 15.0, "kind": "ws"},
            {"t": 16.0, "kind": "page"},
        ]
        self.assertEqual(recovery.websocket_requests(requests, 10.0, 20.0), 1)

    def test_ended_viewer_texts_stop_the_wait(self) -> None:
        self.assertTrue(recovery.ended("Disconnected. Reload to reconnect."))
        self.assertTrue(
            recovery.ended(
                "Opened in another tab or device. Reload to take it back here."
            )
        )
        self.assertFalse(recovery.ended("Connected, unknown"))


class FakeClock:
    def __init__(self, loads: list[float]) -> None:
        self.now = 0.0
        self.loads = loads

    def sample(self) -> float:
        return self.loads[min(int(self.now // 5), len(self.loads) - 1)]

    def sleep(self, seconds: float) -> None:
        self.now += seconds

    def clock(self) -> float:
        return self.now


class LoadGateTests(unittest.TestCase):
    gate = load.Gate(
        threshold=6.0, settle_seconds=10.0, limit_seconds=60.0, poll_seconds=5.0
    )

    def wait(self, loads: list[float]) -> load.GateResult:
        fake = FakeClock(loads)
        return load.wait_until_quiet(self.gate, fake.sample, fake.sleep, fake.clock)

    def test_the_gate_opens_once_the_load_stays_low_for_the_settle_period(self) -> None:
        result = self.wait([9.0, 8.0, 5.0, 5.0, 5.0])
        self.assertTrue(result.quiet)
        self.assertEqual(result.waited_seconds, 20.0)

    def test_a_spike_restarts_the_settle_period(self) -> None:
        result = self.wait([5.0, 5.0, 7.0, 5.0, 5.0, 5.0])
        self.assertTrue(result.quiet)
        self.assertEqual(result.waited_seconds, 25.0)

    def test_the_gate_gives_up_at_its_limit_and_reports_loaded(self) -> None:
        result = self.wait([12.0])
        self.assertFalse(result.quiet)
        self.assertEqual(result.waited_seconds, 60.0)
        self.assertEqual(result.as_json()["last_1min"], 12.0)

    def test_a_run_is_quiet_only_when_every_gate_passed(self) -> None:
        passed = load.GateResult(True, 0.0, 6.0, [(0.0, 3.0)]).as_json()
        failed = load.GateResult(False, 900.0, 9.0, [(0.0, 14.0)]).as_json()
        self.assertEqual(
            load.state_of(passed, [{"name": "taps", "gate": passed}]), ("quiet", [])
        )
        state, reasons = load.state_of(passed, [{"name": "pans", "gate": failed}])
        self.assertEqual(state, "loaded")
        self.assertIn("pans", reasons[0])
        self.assertEqual(load.state_of(failed, [])[0], "loaded")
        self.assertEqual(load.state_of(None, [])[0], "loaded")

    def test_the_worst_load_reads_the_one_minute_column(self) -> None:
        self.assertEqual(
            load.worst_one_minute([[3.0, 9.0, 9.0], None, [7.5, 1.0, 1.0]]), 7.5
        )


class SanityTests(unittest.TestCase):
    def test_frame_rates_skip_hidden_and_partial_windows(self) -> None:
        samples = [
            {"n": 60, "ms": 500, "visibility": "visible"},
            {"n": 0, "ms": 500, "visibility": "hidden"},
            {"n": 3, "ms": 100, "visibility": "visible"},
        ]
        self.assertEqual(sanity.raf_rates(samples), [120.0])

    def test_a_page_that_drops_below_the_floor_too_often_is_not_holding_its_rate(
        self,
    ) -> None:
        self.assertTrue(sanity.frame_rate([120.0] * 19 + [30.0])["held"])
        self.assertFalse(sanity.frame_rate([120.0] * 8 + [30.0] * 2)["held"])

    def test_the_driver_rate_compares_achieved_with_requested(self) -> None:
        on_time = {
            "kind": "touchMove",
            "requested_hz": 90.0,
            "t": [i * 1000 / 90 for i in range(36)],
        }
        late = {
            "kind": "mouseMoved",
            "requested_hz": 90.0,
            "t": [i * 1000 / 60 for i in range(36)],
        }
        rates = sanity.driver([on_time, late])
        self.assertTrue(rates["touchMove"]["held"])
        self.assertFalse(rates["mouseMoved"]["held"])
        self.assertEqual(rates["mouseMoved"]["achieved_hz"]["p50"], 60.0)

    def test_a_starved_run_is_flagged_with_reasons(self) -> None:
        recording = {
            "raf": [{"n": 10, "ms": 500, "visibility": "visible"}] * 10,
            "dispatches": [
                {
                    "kind": "touchMove",
                    "requested_hz": 90.0,
                    "t": [i * 1000 / 90 for i in range(36)],
                }
            ],
        }
        page = [{"k": "raf", "n": 60, "ms": 500, "visibility": "visible"}] * 10
        checked = sanity.check(recording, page)
        self.assertTrue(checked["flagged"])
        self.assertEqual(len(checked["reasons"]), 1)
        self.assertIn("viewer page", checked["reasons"][0])
        self.assertTrue(checked["fixture_raf"]["held"])

    def test_helper_frame_rates_come_from_cumulative_counts(self) -> None:
        series = [
            {"t": 1000.0 * i, "media": {"media:frame": 30 * i, "media:still": i}}
            for i in range(5)
        ]
        self.assertEqual(sanity.media_rate(series, 0.0, 4000.0, "frame"), 30.0)
        self.assertIsNone(sanity.media_rate(series, 5000.0, 9000.0, "frame"))


class ReportTests(unittest.TestCase):
    def write(
        self,
        root: Path,
        label: str,
        device: str,
        value: float,
        state: str = "quiet",
        view: str = "fitted",
    ) -> None:
        directory = root / label / f"{device}--wifi--full--{view}"
        directory.mkdir(parents=True)
        result = {
            "meta": {
                "device": {"name": device},
                "network": {"name": "wifi"},
                "set": "full",
                "view": view,
                "load": {
                    "state": state,
                    "worst_1min": 3.0 if state == "quiet" else 18.0,
                },
                "comparable": state == "quiet",
            },
            "metrics": {
                "B_video": {
                    "glass_to_glass_ms": {
                        "p50": value,
                        "p95": value,
                        "max": value,
                        "n": 3,
                    }
                }
            },
        }
        (directory / "result.json").write_text(json.dumps(result))

    def test_flatten_keeps_summaries_whole_and_skips_records(self) -> None:
        flat = dict(
            report.flatten(
                {
                    "a": {"b": {"p50": 1, "p95": 2, "max": 3, "n": 4}, "records": [1]},
                    "c": 2,
                }
            )
        )
        self.assertEqual(flat, {"a.b": {"p50": 1, "p95": 2, "max": 3, "n": 4}, "c": 2})

    def test_compare_puts_phone_before_desktop_and_marks_changes_inside_the_noise(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            self.write(root, "before", "desktop", 100.0)
            self.write(root, "before", "fold-cover", 90.0)
            self.write(root, "before-repeat", "desktop", 110.0)
            self.write(root, "before-repeat", "fold-cover", 91.0)
            self.write(root, "after", "desktop", 115.0)
            self.write(root, "after", "fold-cover", 60.0)
            rendered = report.render_compare(root / "before", root / "after")
        header = next(
            line for line in rendered.splitlines() if line.startswith("| metric")
        )
        self.assertLess(header.index("fold-cover"), header.index("desktop"))
        row = next(
            line
            for line in rendered.splitlines()
            if line.startswith("| B_video.glass_to_glass_ms")
        )
        self.assertIn("90 → 60 (-30)", row)
        self.assertNotIn("(-30)~", row)
        self.assertIn("100 → 115 (+15)~", row)

    def test_compare_warns_when_either_side_ran_loaded(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            self.write(root, "before", "fold-cover", 90.0)
            self.write(root, "after", "fold-cover", 60.0, state="loaded")
            rendered = report.render_compare(root / "before", root / "after")
        self.assertIn("not comparable", rendered)
        self.assertIn("after fold-cover / wifi / full / fitted: loaded", rendered)
        self.assertIn("| load state | quiet → loaded |", rendered)
        self.assertIn("| worst 1-minute load | 3.0 → 18.0 |", rendered)

    def test_tables_put_the_scaled_view_beside_the_fitted_view(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            self.write(root, "base", "tablet", 100.0, view="fitted")
            self.write(root, "base", "tablet", 120.0, view="scaled")
            rendered = report.render_tables(root / "base")
        self.assertIn(
            "| metric | tablet (full, scaled) | tablet (full, fitted) |", rendered
        )

    def test_compare_pairs_a_scaled_label_with_a_fitted_label(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            self.write(root, "scaled", "tablet", 120.0, view="scaled")
            self.write(root, "fitted", "tablet", 100.0, view="fitted")
            rendered = report.render_compare(root / "scaled", root / "fitted")
        self.assertIn("| metric | tablet (full, scaled → fitted) |", rendered)
        self.assertIn("120 → 100 (-20)", rendered)

    def test_tables_state_quiet_or_loaded_per_column(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            self.write(root, "base", "desktop", 100.0, state="loaded")
            self.write(root, "base", "fold-cover", 90.0)
            rendered = report.render_tables(root / "base")
        self.assertIn("| load state | quiet | loaded |", rendered)
        self.assertIn(
            "| B_video.glass_to_glass_ms | 90.0 / 90.0 (n=3) | 100.0 / 100.0 (n=3) |",
            rendered,
        )


class BaselineTests(unittest.TestCase):
    def baseline(self, root: Path, *flags: str) -> list[str]:
        ran: list[str] = []

        def run_one(*args: Any) -> dict[str, Any]:
            ran.append(f"{args[3]}--{args[2]}")
            return {}

        with (
            mock.patch.object(cli, "RESULTS", root),
            mock.patch.object(cli, "run_one", run_one),
            redirect_stdout(StringIO()),
        ):
            cli.main(["baseline", "--only", "recovery", "--no-load-gate", *flags])
        return ran

    def exit_status(self, command: list[str], error: str | None) -> int:
        with (
            tempfile.TemporaryDirectory() as scratch,
            mock.patch.object(cli, "RESULTS", Path(scratch)),
            mock.patch.object(cli, "run_one", lambda *_: {"meta": {"error": error}}),
            redirect_stdout(StringIO()),
        ):
            return cli.main([*command, "--no-load-gate"])

    def test_a_run_that_recorded_an_error_exits_with_a_failure(self) -> None:
        run = ["run", "--network", "wifi", "--device", "desktop", "--set", "short"]
        baseline = ["baseline", "--only", "recovery"]
        for command in (run, baseline):
            with self.subTest(command=command[0]):
                self.assertEqual(self.exit_status(command, None), 0)
                self.assertEqual(self.exit_status(command, "the broker exited"), 1)

    def finish(self, root: Path, name: str, meta: dict[str, Any]) -> None:
        run = root / "baseline" / f"{name}--recovery"
        run.mkdir(parents=True)
        (run / "result.json").write_text(json.dumps({"meta": meta}))

    def test_the_baseline_reruns_loaded_results_unless_asked_to_keep_them(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            self.finish(root, "fold-cover--wifi", {"comparable": True})
            self.finish(root, "fold-cover--mobile", {"comparable": False})
            self.finish(root, "desktop--wifi", {"comparable": False, "error": "x"})
            rerun = self.baseline(root)
            kept = self.baseline(root, "--keep-loaded")
        self.assertNotIn("fold-cover--wifi", rerun)
        self.assertIn("fold-cover--mobile", rerun)
        self.assertNotIn("fold-cover--mobile", kept)
        self.assertIn("desktop--wifi", kept)
        self.assertEqual(len(rerun), 5)


class CleanTests(unittest.TestCase):
    @unittest.skipUnless(sys.platform == "darwin", "chmod +a sets a macOS ACL")
    def test_clean_removes_read_only_profiles_and_keeps_results_unless_asked(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            data, state, results = root / "data", root / "state", root / "results"
            locked = data / "profile" / "extensions"
            locked.mkdir(parents=True)
            (locked / "cookies.sqlite").write_text("x")
            locked.chmod(0o500)
            subprocess.run(
                ["/bin/chmod", "+a", "group:everyone deny delete", str(locked)],
                check=False,
                capture_output=True,
            )
            (data / "profile").chmod(0o500)
            (state / "runtime").mkdir(parents=True)
            results.mkdir()
            with (
                mock.patch.object(cli, "DATA_ROOT", data),
                mock.patch.object(cli, "STATE_DIR", state),
                mock.patch.object(cli, "RESULTS", results),
                redirect_stdout(StringIO()),
            ):
                cli.main(["clean"])
                self.assertFalse(data.exists())
                self.assertFalse(state.exists())
                self.assertTrue(results.exists())
                cli.main(["clean", "--results"])
            self.assertFalse(results.exists())
            self.assertFalse(stack.remove_tree(data))


if __name__ == "__main__":
    unittest.main()
