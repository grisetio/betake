from __future__ import annotations

import contextlib
import copy
import dataclasses
import io
import itertools
import json
import math
import os
import socket
import struct
import tempfile
import threading
import time
import unittest
from collections.abc import Callable, Iterable
from datetime import UTC, datetime
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest import mock

from PIL import Image

from benchmark.binaries import CLI_ENV
from benchmark.efficiency.metrics import TIMED_COMMANDS, HarnessSettings
from benchmark.efficiency.pages import (
    ADD_BUTTON,
    DOCS_HREF,
    DOCS_LINK,
    NAME_FIELD,
    SEARCH_FIELD,
    LoopbackSite,
)
from benchmark.efficiency.usage import ProcessRecord, ProcessUsage, TreeUsage
from benchmark.engine.__main__ import (
    REPOSITORY,
    TrackedOutputError,
    default_output,
    main,
    parse_arguments,
    refuse_tree_output,
    render,
)
from benchmark.engine.builds import (
    APPLICATION_INI_IN_APP,
    BENCHMARK_IDENTITY,
    EXECUTABLE_IN_APP,
    PATCH_MANIFEST_IN_APP,
    BenchmarkError,
    Build,
    Engine,
    ReleaseLine,
    identify,
    launch_identity,
)
from benchmark.engine.device import (
    ARRIVALS_CHECK,
    DEVICE_PAGE,
    DEVICE_REASON,
    DEVICE_REPORT,
    DUMP_STEP,
    FRAMES_CHECKS,
    IDENTITY_RECORD,
    IDENTITY_REFRESH_RATE,
    IDLE_REPORT,
    MOVE_INTERVAL_MS,
    MOVED_REPORT,
    PRESSES_STEP,
    PRESSING_REPORT,
    RELEASED_REPORT,
    DeviceSample,
    device_page,
    identity_failures,
    watched,
)
from benchmark.engine.extract import (
    DETECT,
    TELLS_STATIC,
    TellRuns,
    cadence_metrics,
    click_latencies,
    expectation_failures,
    frames_per_second,
    page_frame_rate,
    recounted,
    static_tells,
    tells,
    without,
)
from benchmark.engine.firefox_launch import (
    QUIET_SERVICE_PREFS,
    FixtureServer,
    loopback_only_prefs,
)
from benchmark.engine.live import (
    Recorder,
    Runner,
    needs_binaries,
    opened_tabs,
)
from benchmark.engine.metrics import Metric
from benchmark.engine.plan import mouse_plan
from benchmark.engine.scoring import (
    BASELINE,
    CADENCE_MOVES,
    CADENCE_PLAN_SPAN_MS,
    CANDIDATE,
    OBJECTIVE,
    REFERENCE,
    RESULTS_SCHEMA,
    DisplayState,
    IncomparableError,
    ScoreError,
    Summary,
    Term,
    Verdict,
    compare,
    display_state,
    geometric_score,
    samples,
    score,
    summary,
    verdict,
)
from benchmark.engine.stream import (
    STREAM_PAD,
    STREAM_REASON,
    FrameReader,
    frame_is_lit,
    watch,
)
from benchmark.handoff_viewer import FRAME_HEADER, StreamedFrame, http_request
from benchmark.isolation import RELEASE_LINE_ENV
from tests.broker_client import run_cli
from tests.fake_binaries import RECORD_ENV, issued, launched, write_fake_binaries
from tests.outside_requests import outside_requests
from tests.presented_device import MOVE_POINTS, MOVES, PAGE, PRESS_FROM, PRESS_TO
from tests.test_presented_device import display_intervals
from tests.test_presented_device import move as presented_move
from tests.test_presented_device import report as presented

PERIOD_MS = 1000 / 120
FIRST_FRAME_SECONDS = 0.2
PAGE_ARRIVAL_SECONDS = 0.2
SAME_CADENCE = {
    "cadence_idle_raf_p50": [8.34, 8.34, 8.35],
    "cadence_idle_raf_p95": [8.38, 8.4, 8.39],
    "cadence_idle_raf_near": [0.996, 0.99, 0.995],
    "cadence_idle_raf_jitter": [0.31, 0.3, 0.33],
    "cadence_pointermove": [70.0, 71.0, 70.0],
    "cadence_one_move_frames": [0.84, 0.85, 0.83],
    "cadence_coalesced_over_one": [0.014, 0.012, 0.015],
    "cadence_rawupdate_gap_p95": [21.0, 20.0, 22.0],
    "cadence_plan_span": [1380.0, 1390.0, 1385.0],
    "cadence_timer_p50": [10.0, 10.1, 10.0],
}
OBJECTIVE_VALUES = {
    "memory_20": [2090.0, 2100.0, 2080.0],
    "memory_1": [788.0, 790.0, 785.0],
    "cpu_idle_1": [3.9, 4.0, 3.95],
    "cpu_idle_20": [0.58, 0.6, 0.55],
    "cold_start_fresh": [1.3, 1.4, 1.5],
    "stream_cpu_streaming": [72.0, 74.0, 73.0],
    "stream_down_to_frame_p50": [24.0, 25.0, 23.0],
}


def record(
    role: str, metric: str, value: float, *, asleep: bool | None = True
) -> dict[str, Any]:
    return {
        "role": role,
        "round": 0,
        "metric": metric,
        "value": value,
        "conditions": {"displays_asleep": asleep, "load_average": [2.0, 2.0, 2.0]},
    }


def results_with(
    candidate: dict[str, list[float]],
    baseline: dict[str, list[float]],
    *,
    gate: bool | None = True,
    tells_counts: tuple[int, int] = (1, 3),
    asleep: bool | None = True,
) -> dict[str, Any]:
    records = [
        record(role, metric, value, asleep=asleep)
        for role, metrics in ((CANDIDATE, candidate), (BASELINE, baseline))
        for metric, values in metrics.items()
        for value in values
    ]
    return {
        "schema": RESULTS_SCHEMA,
        "identity": {"refresh_rate": 120, "pixel_ratio": 2},
        "builds": {
            CANDIDATE: {"engine": "firefox-patched", "version": "159.0"},
            BASELINE: {"engine": "firefox-signed", "version": "159.0"},
        },
        "host": {"node": "host", "machine": "arm64", "mac_version": "26.5"},
        "records": records,
        "tells": {
            CANDIDATE: {"count": tells_counts[0], "probes": {}},
            BASELINE: {"count": tells_counts[1], "probes": {}},
        },
        "gate": None
        if gate is None
        else {"passed": gate, "summary": "firefox-patched: 10 passed"},
    }


def scaled(values: dict[str, list[float]], factor: float) -> dict[str, list[float]]:
    return {name: [value * factor for value in got] for name, got in values.items()}


class SummaryTests(unittest.TestCase):
    def test_a_summary_keeps_the_median_and_the_range(self) -> None:
        self.assertEqual(Summary(2.0, 1.0, 9.0, 3), summary([9.0, 1.0, 2.0]))

    def test_ranges_that_touch_overlap(self) -> None:
        self.assertTrue(summary([1.0, 2.0]).overlaps(summary([2.0, 3.0])))
        self.assertFalse(summary([1.0, 2.0]).overlaps(summary([2.1, 3.0])))

    def test_samples_group_finite_values_by_role_and_metric(self) -> None:
        found = samples(
            {
                "records": [
                    record(CANDIDATE, "memory_1", 700.0),
                    record(CANDIDATE, "memory_1", 710.0),
                    record(CANDIDATE, "memory_1", math.nan),
                    record(BASELINE, "memory_1", 800.0),
                ]
            }
        )
        self.assertEqual(
            {CANDIDATE: {"memory_1": [700.0, 710.0]}, BASELINE: {"memory_1": [800.0]}},
            found,
        )


class NoiseTests(unittest.TestCase):
    def test_a_change_inside_the_ranges_is_noise(self) -> None:
        self.assertIs(Verdict.WITHIN_NOISE, verdict([10.0, 12.0], [11.0, 13.0]))

    def test_a_lower_range_is_better_for_costs(self) -> None:
        self.assertIs(Verdict.BETTER, verdict([10.0, 12.0], [7.0, 9.0]))
        self.assertIs(Verdict.WORSE, verdict([7.0, 9.0], [10.0, 12.0]))

    def test_frame_rate_is_better_higher(self) -> None:
        term = Term("stream_fps", (20.0, 21.0), (29.9, 30.2))
        self.assertIs(Verdict.BETTER, term.verdict)

    def test_cadence_is_judged_by_its_distance_from_the_target(self) -> None:
        nearer = Term("cadence_pointermove", (60.0, 62.0), (70.0, 71.0))
        overshoot = Term("cadence_idle_raf_p50", (8.3, 8.4), (16.6, 16.7))
        self.assertIs(Verdict.BETTER, nearer.verdict)
        self.assertIs(Verdict.WORSE, overshoot.verdict)

    def test_an_unmeasured_side_has_no_verdict(self) -> None:
        self.assertIs(Verdict.UNMEASURED, Term("memory_1", (), (1.0,)).verdict)

    def test_runs_with_one_display_state_have_that_state(self) -> None:
        self.assertIs(
            DisplayState.ASLEEP, display_state(results_with({"memory_1": [1.0]}, {}))
        )
        self.assertIs(
            DisplayState.AWAKE,
            display_state(results_with({"memory_1": [1.0]}, {}, asleep=False)),
        )
        self.assertIs(
            DisplayState.UNKNOWN,
            display_state(results_with({"memory_1": [1.0]}, {}, asleep=None)),
        )

    def test_a_tells_only_run_takes_its_state_from_the_tells_runs(self) -> None:
        results = results_with({}, {})
        results["tells_conditions"] = [
            {"role": CANDIDATE, "displays_asleep": True, "load_average": [2.5, 2, 2]}
        ]
        self.assertIs(DisplayState.ASLEEP, display_state(results))
        results["tells_conditions"].append(
            {"role": REFERENCE, "displays_asleep": False}
        )
        self.assertIs(DisplayState.MIXED, display_state(results))

    def test_a_run_whose_display_changed_is_mixed(self) -> None:
        results = results_with({"memory_1": [1.0]}, {})
        results["records"].append(record(BASELINE, "memory_1", 1.0, asleep=False))
        self.assertIs(DisplayState.MIXED, display_state(results))


class ScoreTests(unittest.TestCase):
    def test_the_baseline_scores_one(self) -> None:
        values = {**OBJECTIVE_VALUES, **SAME_CADENCE}
        scored = score(results_with(values, values))
        self.assertIsNotNone(scored.score)
        assert scored.score is not None
        self.assertAlmostEqual(1.0, scored.score)
        self.assertTrue(scored.counts)

    def test_the_score_is_the_geometric_mean_of_baseline_over_current(self) -> None:
        current = {**scaled(OBJECTIVE_VALUES, 0.5), **SAME_CADENCE}
        current["memory_20"] = [value * 2 for value in OBJECTIVE_VALUES["memory_20"]]
        baseline = {**OBJECTIVE_VALUES, **SAME_CADENCE}
        scored = score(results_with(current, baseline))
        expected = math.exp((6 * math.log(2) + math.log(0.5)) / len(OBJECTIVE))
        assert scored.score is not None
        self.assertAlmostEqual(expected, scored.score)

    def test_an_unmeasured_objective_metric_leaves_no_score(self) -> None:
        current = {**OBJECTIVE_VALUES, **SAME_CADENCE}
        del current["stream_cpu_streaming"]
        scored = score(results_with(current, {**OBJECTIVE_VALUES, **SAME_CADENCE}))
        self.assertIsNone(scored.score)
        self.assertFalse(scored.counts)

    def test_a_baseline_the_driver_cannot_run_leaves_a_partial_score(self) -> None:
        current = {**scaled(OBJECTIVE_VALUES, 0.5), **SAME_CADENCE}
        baseline = {
            name: values
            for name, values in {**OBJECTIVE_VALUES, **SAME_CADENCE}.items()
            if not name.startswith("stream")
        }
        results = results_with(current, baseline)
        del results["tells"][BASELINE]
        results["undriven"] = {BASELINE: ["stream", "commands", "tells"]}
        scored = score(results)
        self.assertIsNone(scored.score)
        assert scored.partial is not None
        self.assertAlmostEqual(2.0, scored.partial[0])
        self.assertEqual(5, scored.partial[1])
        tells_check = next(c for c in scored.constraints if c.name == "tells")
        self.assertEqual("the baseline cannot be driven", tells_check.detail)
        lines = "\n".join(render(results, scored))
        self.assertIn(
            "score: — (5 of 7 objective metrics are measured on both builds;"
            " over those, 2.000) — the run does not count",
            lines,
        )
        self.assertIn(
            "baseline cannot be driven, so has no stream, commands, tells", lines
        )

    def test_geometric_score_needs_every_ratio(self) -> None:
        self.assertIsNone(geometric_score([Term("memory_1", (1.0,), ())]))
        self.assertIsNone(geometric_score([]))

    def test_a_run_without_the_gate_does_not_count(self) -> None:
        values = {**OBJECTIVE_VALUES, **SAME_CADENCE}
        scored = score(results_with(values, values, gate=None))
        self.assertFalse(scored.counts)
        gate = next(check for check in scored.constraints if check.name == "gate")
        self.assertIsNone(gate.holds)

    def test_a_failed_gate_does_not_count(self) -> None:
        values = {**OBJECTIVE_VALUES, **SAME_CADENCE}
        self.assertFalse(score(results_with(values, values, gate=False)).counts)

    def test_more_tells_than_the_baseline_do_not_count(self) -> None:
        values = {**OBJECTIVE_VALUES, **SAME_CADENCE}
        scored = score(results_with(values, values, tells_counts=(4, 3)))
        tells_check = next(c for c in scored.constraints if c.name == "tells")
        self.assertFalse(tells_check.holds)
        self.assertFalse(scored.counts)

    def test_an_efficiency_gain_with_worse_cadence_does_not_count(self) -> None:
        worse = dict(SAME_CADENCE, cadence_rawupdate_gap_p95=[40.0, 41.0, 42.0])
        scored = score(
            results_with(
                {**scaled(OBJECTIVE_VALUES, 0.5), **worse},
                {**OBJECTIVE_VALUES, **SAME_CADENCE},
            )
        )
        cadence = next(c for c in scored.constraints if c.name == "cadence")
        self.assertFalse(cadence.holds)
        self.assertIn("cadence_rawupdate_gap_p95", cadence.detail)
        self.assertFalse(scored.counts)

    def test_cadence_noise_does_not_fail_the_constraint(self) -> None:
        noisy = dict(SAME_CADENCE, cadence_rawupdate_gap_p95=[19.0, 23.0, 21.0])
        scored = score(
            results_with(
                {**OBJECTIVE_VALUES, **noisy}, {**OBJECTIVE_VALUES, **SAME_CADENCE}
            )
        )
        self.assertTrue(scored.counts)

    def test_input_cadence_a_signed_baseline_cannot_measure_is_no_regression(
        self,
    ) -> None:
        idle_only = {
            name: values
            for name, values in SAME_CADENCE.items()
            if name.startswith(("cadence_idle", "cadence_timer"))
        }
        scored = score(
            results_with(
                {**OBJECTIVE_VALUES, **SAME_CADENCE}, {**OBJECTIVE_VALUES, **idle_only}
            )
        )
        self.assertTrue(scored.counts)

    def test_cadence_the_candidate_did_not_measure_does_not_count(self) -> None:
        missing = dict(SAME_CADENCE)
        del missing["cadence_pointermove"]
        scored = score(
            results_with(
                {**OBJECTIVE_VALUES, **missing}, {**OBJECTIVE_VALUES, **SAME_CADENCE}
            )
        )
        cadence = next(c for c in scored.constraints if c.name == "cadence")
        self.assertIn("cadence_pointermove unmeasured", cadence.detail)
        self.assertFalse(scored.counts)

    def test_a_run_with_a_mixed_display_does_not_count(self) -> None:
        values = {**OBJECTIVE_VALUES, **SAME_CADENCE}
        results = results_with(values, values)
        results["records"][0]["conditions"]["displays_asleep"] = False
        self.assertFalse(score(results).counts)

    def test_score_refuses_other_files(self) -> None:
        with self.assertRaises(ScoreError):
            score({"schema": 99})


class CompareTests(unittest.TestCase):
    def test_runs_compare_metric_by_metric(self) -> None:
        before = results_with({**OBJECTIVE_VALUES}, {})
        after = results_with(scaled(OBJECTIVE_VALUES, 0.5), {}, tells_counts=(0, 3))
        comparison = compare(before, after)
        assert comparison.score is not None
        self.assertAlmostEqual(2.0, comparison.score)
        self.assertEqual((1, 0), comparison.tells)
        self.assertEqual({Verdict.BETTER}, {term.verdict for term in comparison.terms})

    def test_runs_with_different_display_states_never_compare(self) -> None:
        asleep = results_with(OBJECTIVE_VALUES, {})
        awake = results_with(OBJECTIVE_VALUES, {}, asleep=False)
        with self.assertRaises(IncomparableError):
            compare(asleep, awake)

    def test_runs_with_an_unknown_display_state_never_compare(self) -> None:
        unknown = results_with(OBJECTIVE_VALUES, {}, asleep=None)
        with self.assertRaises(IncomparableError):
            compare(unknown, unknown)

    def test_runs_with_different_identities_never_compare(self) -> None:
        before = results_with(OBJECTIVE_VALUES, {})
        after = copy.deepcopy(before)
        after["identity"]["pixel_ratio"] = 1
        with self.assertRaises(IncomparableError):
            compare(before, after)


def cadence_report() -> dict[str, Any]:
    frames = [
        [1000 + PERIOD_MS * index, 1000.5 + PERIOD_MS * index] for index in range(900)
    ]
    start = 7000.0
    moves = [
        [start + 8 * index, start + 8 * index + 1, 1, True]
        for index in range(CADENCE_MOVES)
    ]
    raws = [[start + 8 * index, start + 8 * index + 0.5, True] for index in range(71)]
    return {
        "frames": frames,
        "moves": [*moves, [start, start, 3, False]],
        "raws": raws,
        "timeouts": [10.0, 10.2, 9.9, 10.1, 30.0],
        "marks": [
            ["idle-start", 1000.0],
            ["idle-end", 5000.0],
            ["pointerdown", start + 300],
            ["pointerup", start + 600],
            ["pointerup", start + 1300],
        ],
    }


class CadenceTests(unittest.TestCase):
    def test_a_steady_120_hz_page_reads_as_its_period(self) -> None:
        found = cadence_metrics(cadence_report(), 120)
        self.assertAlmostEqual(PERIOD_MS, found["cadence_idle_raf_p50"], places=6)
        self.assertAlmostEqual(PERIOD_MS, found["cadence_idle_raf_p95"], places=6)
        self.assertEqual(1.0, found["cadence_idle_raf_near"])
        self.assertAlmostEqual(0.0, found["cadence_idle_raf_jitter"], places=6)

    def test_only_trusted_moves_count(self) -> None:
        found = cadence_metrics(cadence_report(), 120)
        self.assertEqual(CADENCE_MOVES, found["cadence_pointermove"])
        self.assertEqual(0.0, found["cadence_coalesced_over_one"])

    def test_moves_sent_slower_than_frames_land_one_per_frame(self) -> None:
        found = cadence_metrics(cadence_report(), 120)
        self.assertGreater(found["cadence_one_move_frames"], 0.9)

    def test_raw_gaps_timers_and_the_plan_span_are_read(self) -> None:
        found = cadence_metrics(cadence_report(), 120)
        self.assertAlmostEqual(8.0, found["cadence_rawupdate_gap_p95"])
        self.assertEqual(10.1, found["cadence_timer_p50"])
        self.assertEqual(1300.0, found["cadence_plan_span"])

    def test_a_page_without_input_reports_only_idle_metrics(self) -> None:
        report = cadence_report()
        report["moves"] = []
        self.assertNotIn("cadence_pointermove", cadence_metrics(report, 120))


class PlanTests(unittest.TestCase):
    def test_the_plan_has_e16s_75_steps_and_71_moves(self) -> None:
        plan = mouse_plan()
        self.assertEqual(75, len(plan))
        self.assertEqual(CADENCE_MOVES, sum(step["type"] == "move" for step in plan))

    def test_the_plan_lasts_1500_ms_and_its_page_span_is_1300(self) -> None:
        delays = [float(str(step["delayMs"])) for step in mouse_plan()]
        self.assertEqual(1500.0, sum(delays))
        self.assertEqual(CADENCE_PLAN_SPAN_MS, sum(delays[1:]))


class StreamTests(unittest.TestCase):
    def test_each_click_is_timed_to_the_first_frame_showing_it(self) -> None:
        clicks = click_latencies(
            [(1000.0, True), (2000.0, False)],
            [(990.0, True), (1020.0, False), (1030.0, True), (2025.0, False)],
        )
        self.assertEqual((30.0, 25.0), clicks.latencies_ms)
        self.assertEqual(0, clicks.unseen)

    def test_a_click_no_frame_shows_is_unseen(self) -> None:
        clicks = click_latencies([(1000.0, True)], [(1010.0, False)])
        self.assertEqual((), clicks.latencies_ms)
        self.assertEqual(1, clicks.unseen)

    def test_frames_per_second_spans_the_first_to_the_last_frame(self) -> None:
        self.assertAlmostEqual(
            30.0, frames_per_second([0.0 + 100 / 3 * i for i in range(31)])
        )
        self.assertEqual(0.0, frames_per_second([5.0]))

    def test_the_page_frame_rate_is_read_inside_its_window(self) -> None:
        counts = [(0.0, 0.0), (1000.0, 120.0), (2000.0, 240.0), (3000.0, 270.0)]
        self.assertEqual(120.0, page_frame_rate(counts, 0.0, 2000.0))
        self.assertEqual(30.0, page_frame_rate(counts, 2000.0, 3000.0))
        self.assertIsNone(page_frame_rate(counts, 2500.0, 2900.0))

    def test_a_white_probe_block_reads_as_lit(self) -> None:
        self.assertTrue(frame_is_lit(probe_frame(255), (1600.0, 900.0)))
        self.assertFalse(frame_is_lit(probe_frame(0), (1600.0, 900.0)))


def probe_frame(colour: int) -> StreamedFrame:
    image = Image.new("L", (800, 450), 255 - colour)
    image.paste(colour, (0, 0, 80, 80))
    out = io.BytesIO()
    image.convert("RGB").save(out, "JPEG", quality=70)
    return StreamedFrame(800, 450, out.getvalue())


def view_frame(opcode: int, payload: bytes) -> bytes:
    length = len(payload)
    if length < 126:
        return struct.pack(">BB", 0x80 | opcode, length) + payload
    if length < 1 << 16:
        return struct.pack(">BBH", 0x80 | opcode, 126, length) + payload
    return struct.pack(">BBQ", 0x80 | opcode, 127, length) + payload


def read_exactly(connection: socket.socket, count: int) -> bytes:
    data = b""
    while len(data) < count:
        chunk = connection.recv(count - len(data))
        if not chunk:
            raise ConnectionError("viewer went away")
        data += chunk
    return data


class StreamView:
    def __init__(
        self,
        server: FixtureServer,
        viewers: int,
        *,
        first_frame_seconds: float = 0.0,
        page: Callable[[dict[str, Any]], None] = lambda _message: None,
    ) -> None:
        self._server = server
        self._viewers = viewers
        self._first_frame_seconds = first_frame_seconds
        self._page = page
        self.framed = threading.Event()
        self.unframed: list[dict[str, object]] = []
        self._listener = socket.create_server(("127.0.0.1", 0))
        self.link = f"http://127.0.0.1:{self._listener.getsockname()[1]}/h/view/"
        self.frames = {lit: probe_frame(255 if lit else 0) for lit in (False, True)}
        self.lit = False
        self.received: list[list[dict[str, object]]] = []
        self._thread = threading.Thread(target=self._serve, daemon=True)
        self._thread.start()

    def _serve(self) -> None:
        for _ in range(self._viewers):
            connection, _ = self._listener.accept()
            with connection:
                self._watch(connection)

    def _watch(self, connection: socket.socket) -> None:
        head = b""
        while b"\r\n\r\n" not in head:
            head += connection.recv(4096)
        connection.sendall(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
        connection.sendall(view_frame(0x1, json.dumps({"type": "handoff"}).encode()))
        messages: list[dict[str, object]] = []
        self.received.append(messages)
        watching = threading.Event()
        watching.set()
        sender = threading.Thread(target=self._send, args=(connection, watching))
        sender.start()
        try:
            while True:
                first, second = read_exactly(connection, 2)
                length = second & 0x7F
                if length == 126:
                    (length,) = struct.unpack(">H", read_exactly(connection, 2))
                mask = read_exactly(connection, 4)
                payload = bytes(
                    byte ^ mask[index % 4]
                    for index, byte in enumerate(read_exactly(connection, length))
                )
                if first & 0x0F == 0x8:
                    return
                message = json.loads(payload)
                messages.append(message)
                if not self.framed.is_set():
                    self.unframed.append(message)
                self._page(message)
                if message["type"] == "down":
                    with self._server.condition:
                        self.lit = not self.lit
                        self._server.reports["down"].append(
                            [time.time() * 1000, True, self.lit]
                        )
        except (ConnectionError, OSError):
            return
        finally:
            watching.clear()
            sender.join()

    def _send(self, connection: socket.socket, watching: threading.Event) -> None:
        time.sleep(self._first_frame_seconds)
        while watching.is_set():
            self.framed.set()
            frame = self.frames[self.lit]
            header = FRAME_HEADER.pack(frame.width, frame.height)
            try:
                connection.sendall(view_frame(0x2, header + frame.jpeg))
            except OSError:
                return
            time.sleep(0.01)

    def close(self) -> None:
        self._listener.close()
        self._thread.join(5)


class StagedFirefox:
    BROWSER_RATE = 0.35
    RECEIVER_RATE = 0.4
    OUTSIDE_RATE = 3.0

    def __init__(self, record_dir: Path, source_app: Path) -> None:
        self._record_dir = record_dir
        self._source_app = source_app

    def records(self) -> tuple[ProcessRecord, ...]:
        data_dir = launched(self._record_dir)["variables"]["BETAKE_DATA_DIR"]
        home = f"{data_dir}/private/profile-home"
        firefox = f"{home}/install/Nightly.app/Contents/MacOS/firefox"
        container = (
            "Contents/MacOS/plugin-container.app/Contents/MacOS/plugin-container"
        )
        broker = os.getpid() + 1
        return (
            ProcessRecord(broker, os.getpid(), "", "/nix/store/b-betake/bin/broker"),
            ProcessRecord(broker + 1, broker, "", f"{firefox} -headless -profile p"),
            ProcessRecord(
                broker + 2, broker + 1, "", f"{home}/app/Nightly.app/{container} -tab"
            ),
            ProcessRecord(
                broker + 3, broker + 1, "", f"{self._source_app}/{container} -gpu"
            ),
            ProcessRecord(
                broker + 4, 1, "", "/Applications/Firefox.app/Contents/MacOS/firefox"
            ),
            ProcessRecord(
                broker + 5, 1, "", f"{firefox} -headless -profile another-run"
            ),
        )

    def rate(self, pid: int) -> float:
        browser = os.getpid() + 1
        return {
            browser: 1.0,
            browser + 1: 0.2,
            browser + 2: 0.1,
            browser + 3: 0.05,
            browser + 4: self.OUTSIDE_RATE,
            browser + 5: self.OUTSIDE_RATE,
        }[pid]

    def read_tree(self, pids: Iterable[int]) -> TreeUsage:
        now = time.monotonic()
        return TreeUsage(
            tuple(ProcessUsage(pid, 0, 0, self.rate(pid) * now) for pid in pids)
        )

    def receiver(self) -> float:
        return self.RECEIVER_RATE * time.monotonic()


def tells_static(**changes: Any) -> dict[str, Any]:
    report: dict[str, Any] = {
        "userAgent": "Mozilla/5.0 Firefox/159.0",
        "webdriver": False,
        "screen": {"width": 1440, "colorDepth": 30},
        "media": {"(color-gamut: p3)": True, "(hover: hover)": True},
        "timeZone": "Pacific/Chatham",
        "historyLength": 1,
        "navigationActivation": None,
        "timing": {"ratio": 8.0},
    }
    report.update(changes)
    return report


def typed_static(**changes: Any) -> dict[str, Any]:
    return tells_static(historyLength=2, navigationActivation="push", **changes)


def dynamic(**changes: Any) -> dict[str, Any]:
    report: dict[str, Any] = {
        "events": [
            {"type": "pointerdown", "trusted": True, "buttons": 1, "pressure": 0.5},
            *(
                {"type": "pointerrawupdate", "trusted": True, "t": 100.0 + 8 * i}
                for i in range(20)
            ),
        ],
        "addedGlobals": [],
        "documentAttrs": [],
        "stackHitCount": 0,
        "stackHits": [],
        "inspectorHits": [],
        "debuggerPauses": [],
    }
    report.update(changes)
    return report


TYPED = {
    "Sec-Fetch-Site": "none",
    "Sec-Fetch-Mode": "navigate",
    "Sec-Fetch-User": "?1",
    "Sec-Fetch-Dest": "document",
}


class TellsTests(unittest.TestCase):
    def test_identity_values_are_not_tells(self) -> None:
        driven = [tells_static(screen={"width": 2880}, timeZone="UTC")] * 2
        reference = [tells_static()] * 2
        self.assertEqual({}, static_tells(driven, reference, TELLS_STATIC))

    def test_engine_values_the_reference_shares_are_not_tells(self) -> None:
        driven = [tells_static(timing={"ratio": 2.0})] * 2
        self.assertEqual({}, static_tells(driven, [tells_static()] * 2, TELLS_STATIC))

    def test_eme_answers_are_not_tells(self) -> None:
        driven = [{"eme": {"widevine": "granted"}, "hasFocus": True}] * 2
        reference = [{"eme": {"widevine": "rejected"}, "hasFocus": True}] * 2
        self.assertEqual({}, static_tells(driven, reference, DETECT))

    def test_voices_read_in_the_first_seconds_of_a_launch_are_not_tells(self) -> None:
        driven = [{"voices": 53, "hasFocus": True}] * 2
        reference = [{"voices": 0, "hasFocus": True}] * 2
        self.assertEqual({}, static_tells(driven, reference, DETECT))
        self.assertEqual(
            {"tells:voices": [0, 53]},
            static_tells(
                [tells_static(voices=0)] * 2,
                [tells_static(voices=53)] * 2,
                TELLS_STATIC,
            ),
        )

    def test_a_saved_run_is_recounted_under_the_current_rules(self) -> None:
        reference = TellRuns(
            static=[tells_static()] * 2,
            dynamic=[dynamic(events=[])] * 2,
            detect=[{"voices": 0}] * 2,
            headers=[TYPED, TYPED],
        )
        driven = TellRuns(
            static=[typed_static(webdriver=True)] * 2,
            dynamic=[dynamic()] * 2,
            detect=[{"voices": 53}] * 2,
            headers=[TYPED, TYPED],
        )
        saved = {
            "identity": {"refresh_rate": 120},
            "tells": {
                CANDIDATE: {"count": 2, "probes": {}, "consistency": ["test_x"]},
                "runs": {
                    REFERENCE: dataclasses.asdict(reference),
                    CANDIDATE: dataclasses.asdict(driven),
                },
            },
        }
        found = recounted(saved)
        self.assertEqual(["tells:webdriver"], list(found[CANDIDATE]["probes"]))
        self.assertEqual(2, found[CANDIDATE]["count"])
        self.assertIn("runs", found)

    def test_a_stable_difference_is_a_tell(self) -> None:
        driven = [tells_static(webdriver=True, userAgent="Firefox/158.0")] * 3
        self.assertEqual(
            {
                "tells:userAgent": ["Firefox/158.0", "Mozilla/5.0 Firefox/159.0"],
                "tells:webdriver": [True, False],
            },
            static_tells(driven, [tells_static()] * 3, TELLS_STATIC),
        )

    def test_a_value_that_varies_between_runs_of_one_build_is_noise(self) -> None:
        driven = [tells_static(webdriver=True), tells_static()]
        self.assertEqual({}, static_tells(driven, [tells_static()] * 2, TELLS_STATIC))

    def test_how_the_reference_was_opened_is_not_a_tell(self) -> None:
        self.assertEqual(
            {}, static_tells([typed_static()] * 2, [tells_static()] * 2, TELLS_STATIC)
        )

    def test_a_page_not_opened_like_a_typed_url_is_a_tell(self) -> None:
        runs = TellRuns(
            static=[tells_static()] * 2,
            dynamic=[dynamic()] * 2,
            detect=[{"a": 1}] * 2,
            headers=[TYPED, TYPED],
        )
        self.assertEqual(
            {"navigation.historyLength": 1, "navigation.navigationActivation": None},
            tells(runs, runs, 120).probes,
        )

    def test_without_drops_nested_paths_only(self) -> None:
        self.assertEqual(
            {"media": {"(hover: hover)": True}, "a": 1},
            without(
                {"media": {"(hover: hover)": True, "(color-gamut: p3)": False}, "a": 1},
                (("media", "(color-gamut: p3)"),),
            ),
        )

    def test_a_person_s_input_leaves_no_expectation_failure(self) -> None:
        self.assertEqual(
            {}, expectation_failures(dynamic(), dynamic(events=[]), TYPED, TYPED, 120)
        )

    def test_unpatched_presses_and_driver_navigations_are_tells(self) -> None:
        unpatched = dynamic(
            events=[
                {"type": "pointerdown", "trusted": True, "buttons": 0, "pressure": 0},
                {"type": "click", "trusted": False},
            ]
        )
        driver_headers = {**TYPED, "Sec-Fetch-Site": "same-origin"}
        del driver_headers["Sec-Fetch-User"]
        failures = expectation_failures(
            unpatched, dynamic(), driver_headers, TYPED, 120
        )
        self.assertEqual([(0, 0)], failures["input.press"])
        self.assertEqual(["click"], failures["input.untrusted"])
        self.assertEqual(
            ["same-origin", "navigate", "-", "document"],
            failures["navigation.sec_fetch"],
        )

    def test_slow_raw_updates_are_a_tell(self) -> None:
        slow = dynamic(
            events=[
                {"type": "pointerdown", "trusted": True, "buttons": 1, "pressure": 0.5},
                *(
                    {"type": "pointerrawupdate", "trusted": True, "t": 100.0 + 21 * i}
                    for i in range(20)
                ),
            ]
        )
        failures = expectation_failures(slow, dynamic(), TYPED, TYPED, 120)
        self.assertEqual(21.0, failures["input.rawupdate_gap_p95"])

    def test_driver_traces_on_the_page_are_tells(self) -> None:
        traced = dynamic(
            addedGlobals=["leak"],
            stackHitCount=2,
            stackHits=[{"foreign": ["moz-extension://x"]}],
            inspectorHits=[{"kind": "proxy-traps"}],
            debuggerPauses=[{"ms": 200}],
            documentAttrs=["data-driver"],
        )
        self.assertEqual(
            {
                "page.added_globals",
                "page.foreign_stack",
                "page.inspector",
                "page.debugger",
                "page.document_attrs",
            },
            set(expectation_failures(traced, dynamic(), TYPED, TYPED, 120)),
        )

    def test_a_tell_counts_only_when_every_driven_run_shows_it(self) -> None:
        pressed = dynamic(
            events=[
                {"type": "pointerdown", "trusted": True, "buttons": 0, "pressure": 0}
            ]
        )
        driven = TellRuns(
            static=[typed_static()] * 2,
            dynamic=[pressed, dynamic(addedGlobals=["x"])],
            detect=[{"a": 1}] * 2,
            headers=[TYPED, TYPED],
        )
        reference = TellRuns(
            static=[tells_static()] * 2,
            dynamic=[dynamic(events=[])] * 2,
            detect=[{"a": 1}] * 2,
            headers=[TYPED, TYPED],
        )
        found = tells(driven, reference, 120, ["test_window"])
        self.assertEqual({}, found.probes)
        self.assertEqual({"input.press", "page.added_globals"}, set(found.intermittent))
        self.assertEqual(1, found.count)


ESR_TAG = "FIREFOX_140_5_0esr_RELEASE"
RAPID_TAG = "FIREFOX_159_0_RELEASE"


def fake_app(
    root: Path, name: str, executable: str, patched: bool, tag: str | None = None
) -> Path:
    app = root / f"{name}.app"
    (app / EXECUTABLE_IN_APP).parent.mkdir(parents=True)
    (app / EXECUTABLE_IN_APP).with_name(executable).write_text("")
    (app / APPLICATION_INI_IN_APP).parent.mkdir(parents=True, exist_ok=True)
    (app / APPLICATION_INI_IN_APP).write_text(
        "[App]\nVersion=159.0\nBuildID=20261102114232\n"
    )
    if patched:
        manifest: dict[str, object] = {
            "format": 1,
            "patches": [{"name": "0001-Report"}],
        }
        if tag is not None:
            manifest["tag"] = tag
        (app / PATCH_MANIFEST_IN_APP).write_text(json.dumps(manifest))
    return app


class BuildTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def test_a_build_with_a_patch_manifest_is_the_patched_build(self) -> None:
        fake_app(self.root / "patched", "Nightly", "firefox", patched=True)
        build = identify(CANDIDATE, self.root / "patched")
        self.assertIs(Engine.FIREFOX_PATCHED, build.engine)
        self.assertEqual(
            {"format": 1, "patches": [{"name": "0001-Report"}]},
            build.record()["patches"],
        )

    def test_a_build_without_one_is_mozilla_s(self) -> None:
        fake_app(self.root / "signed", "Firefox", "firefox", patched=False)
        build = identify(BASELINE, self.root / "signed")
        self.assertIs(Engine.FIREFOX_SIGNED, build.engine)
        self.assertEqual("20261102114232", build.record()["build_id"])

    def test_a_patched_build_declares_its_release_line_by_its_tag(self) -> None:
        for name, tag, line in (
            ("esr", ESR_TAG, ReleaseLine.ESR),
            ("rapid", RAPID_TAG, ReleaseLine.RAPID),
            ("untagged", None, None),
        ):
            with self.subTest(name=name):
                fake_app(self.root / name, "Nightly", "firefox", True, tag)
                self.assertIs(line, identify(CANDIDATE, self.root / name).release_line)
        fake_app(self.root / "signed", "Firefox", "firefox", patched=False)
        self.assertIsNone(identify(BASELINE, self.root / "signed").release_line)

    def test_a_build_role_keeps_its_directory(self) -> None:
        app = fake_app(self.root / "signed", "Firefox", "firefox", patched=False)
        build = Build(BASELINE, (self.root / "signed").resolve(), Engine.FIREFOX_SIGNED)
        self.assertEqual(app.resolve(), build.app.resolve())


class IdentityTests(unittest.TestCase):
    def test_every_launch_presents_the_benchmark_identity(self) -> None:
        variables, prefs = launch_identity()
        self.assertEqual("120", variables["MOZ_HEADLESS_REFRESH_RATE"])
        self.assertEqual(
            str(
                BENCHMARK_IDENTITY["screen"]["width"]
                * BENCHMARK_IDENTITY["pixel_ratio"]
            ),
            variables["MOZ_HEADLESS_WIDTH"],
        )
        self.assertEqual("2.0", prefs["layout.css.devPixelsPerPx"])
        self.assertEqual(BENCHMARK_IDENTITY["time_zone"], variables["TZ"])

    def test_undriven_launches_keep_eme_off_as_the_driver_does(self) -> None:
        _variables, prefs = launch_identity()
        self.assertIs(False, prefs["media.eme.enabled"])

    def test_undriven_launches_run_the_gpu_process_as_the_driver_does(self) -> None:
        _variables, prefs = launch_identity()
        self.assertIs(True, prefs["layers.gpu-process.allow-headless"])


MEASURED = {
    "at": "2026-11-20T00:00:00+00:00",
    "load_average": [1.0, 1.0, 1.0],
    "displays_asleep": True,
    "waited_seconds": 0.0,
}
TELLS_OBSERVED = "Target [@e1] Field [@e2 textbox]"


def presented_report(**changes: Any) -> dict[str, Any]:
    held = {**presented_move(2, phase="presses"), "buttons": 1, "pressure": 0.5}
    released = {**presented_move(3, phase="presses"), "type": "pointerup"}
    return presented(
        **{
            "frames": list(itertools.accumulate(display_intervals(), initial=0.0)),
            "events": [
                presented_move(1, MOVES),
                {**held, "type": "pointerdown"},
                held,
                released,
            ],
            **changes,
        }
    )


def presented_sample(asleep: bool | None, **changes: Any) -> DeviceSample:
    report = presented_report(**changes)
    return DeviceSample(report, (report["frames"] or [0.0])[-1], asleep)


class DeviceTests(unittest.TestCase):
    def test_a_device_that_presents_the_identity_has_no_failures(self) -> None:
        for asleep in (True, False):
            with self.subTest(asleep=asleep):
                self.assertEqual(
                    [],
                    identity_failures(presented_sample(asleep), IDENTITY_REFRESH_RATE),
                )

    def test_frames_are_judged_whenever_the_display_holds_its_state(
        self,
    ) -> None:
        for asleep, expected in (
            (True, [f"{FRAMES_CHECKS[True]}: 0 idle rAF intervals"]),
            (False, [f"{FRAMES_CHECKS[False]}: 0 idle rAF intervals"]),
            (None, []),
        ):
            with self.subTest(asleep=asleep):
                self.assertEqual(
                    expected,
                    identity_failures(
                        presented_sample(asleep, frames=[]), IDENTITY_REFRESH_RATE
                    ),
                )

    def test_a_failing_check_names_itself_and_its_problems(self) -> None:
        self.assertEqual(
            [
                (
                    "presses report the buttons and pressure of a mouse:"
                    " no press reached the page"
                ),
                "the time zone and languages match the capture: time zone UTC",
            ],
            identity_failures(
                presented_sample(
                    False, events=[presented_move(1, MOVES)], timeZone="UTC"
                ),
                IDENTITY_REFRESH_RATE,
            ),
        )

    def test_the_device_page_is_the_identity_case_s_page_reporting_itself(
        self,
    ) -> None:
        with FixtureServer(pages={DEVICE_PAGE: device_page()}) as server:
            served = http_request(f"{server.base_url}/{DEVICE_PAGE}")
        self.assertEqual(200, served.status)
        self.assertEqual(device_page(), served.body.decode())
        self.assertTrue(device_page().startswith(PAGE.removesuffix("</body>")))


class DrivenTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        self.build = Build(CANDIDATE, self.root / "build", Engine.FIREFOX_PATCHED)
        self.build.browser_dir.mkdir()
        self.recorder = Recorder(self.root / "out.json", {"records": []})
        for patch in (
            mock.patch.dict("os.environ", {RECORD_ENV: str(self.root)}),
            mock.patch.object(Runner, "conditions", return_value=MEASURED),
            mock.patch(
                "benchmark.engine.live.COMMAND_SETTINGS",
                HarnessSettings(command_iterations=1, command_warmup_rounds=0),
            ),
            mock.patch("benchmark.engine.live.TELLS_SETTLE_SECONDS", 0.0),
        ):
            patch.start()
            self.addCleanup(patch.stop)

    def runner(self, replies: dict[str, dict[str, object]]) -> Runner:
        return Runner(
            {CANDIDATE: self.build},
            self.recorder,
            rounds=1,
            tell_runs=1,
            metrics=[Metric.COMMANDS, Metric.TELLS],
            quiet_limit=0.0,
            log=lambda _message: None,
            binaries=write_fake_binaries(self.root, replies),
        )

    def test_commands_are_timed_on_the_named_binaries_as_the_benchmark_launches(
        self,
    ) -> None:
        observed = (
            f"{NAME_FIELD} [@e4]\n{DOCS_LINK} [@e2] {ADD_BUTTON} [@e7]\n"
            f"{SEARCH_FIELD} [@e9]"
        )
        runner = self.runner(
            {
                "read": {"status": "succeeded", "result": {"content": observed}},
                "get": {"status": "succeeded", "result": {"value": DOCS_HREF}},
            }
        )
        with LoopbackSite() as site:
            runner.commands(self.build, 0, site)

        launch = launched(self.root)
        variables = launch["variables"]
        self.assertEqual(
            str(self.build.browser_dir),
            variables["BETAKE_FIREFOX_PATCHED_BROWSER_DIR"],
        )
        self.assertEqual("1", variables["BETAKE_DISABLE_ADDONS"])
        self.assertEqual("1", variables["BETAKE_REFUSE_NONLOCAL_CONNECTIONS"])
        self.assertEqual(BENCHMARK_IDENTITY, launch["files"]["BETAKE_MACHINE_IDENTITY"])
        self.assertEqual(
            json.loads(
                json.dumps(
                    {
                        **QUIET_SERVICE_PREFS,
                        **loopback_only_prefs(outside_requests().port),
                    }
                )
            ),
            launch["files"]["BETAKE_FIREFOX_PREFS"],
        )
        self.assertEqual(
            ["tab", "open", "read", "click", "fill", "type", "get"],
            [entry["argv"][0] for entry in issued(self.root)],
        )
        self.assertEqual(
            {
                f"command_{name}_{statistic}"
                for name in TIMED_COMMANDS
                for statistic in ("median", "p95")
            },
            {entry["metric"] for entry in self.recorder.results["records"]},
        )
        self.assertFalse(Path(str(variables["BETAKE_DATA_DIR"])).exists())

    def test_each_build_s_broker_checks_it_against_its_own_release_line(
        self,
    ) -> None:
        runner = self.runner({})
        for line, tag in ((ReleaseLine.ESR, ESR_TAG), (ReleaseLine.RAPID, RAPID_TAG)):
            with self.subTest(line=line):
                fake_app(self.root / line, "Nightly", "firefox", True, tag)
                with runner.driven_broker(identify(CANDIDATE, self.root / line)):
                    pass
                self.assertEqual(
                    line.value,
                    launched(self.root)["variables"]["BETAKE_FIREFOX_RELEASE_LINE"],
                )

    def test_the_stream_is_watched_and_clicked_through_the_handoff_view(
        self,
    ) -> None:
        build = identify(
            CANDIDATE, fake_app(self.root / "source", "Nightly", "firefox", True).parent
        )
        staged = StagedFirefox(self.root, build.app)
        with FixtureServer() as server:
            view = StreamView(server, viewers=2)
            self.addCleanup(view.close)
            runner = self.runner(
                {"handoff": {"status": "succeeded", "result": {"link": view.link}}}
            )
            server.reports["ready"].append([1600, 900])
            with (
                mock.patch.multiple(
                    "benchmark.engine.stream",
                    STREAM_SETTLE_SECONDS=0.0,
                    STREAM_IDLE_SECONDS=0.3,
                    STREAM_WARM_SECONDS=0.05,
                    STREAM_SECONDS=0.3,
                    STREAM_CLICKS=3,
                    STREAM_CLICK_GAP_SECONDS=(0.1, 0.1),
                    STREAM_TAIL_SECONDS=0.2,
                ),
                mock.patch(
                    "benchmark.engine.live.FixtureServer",
                    return_value=contextlib.nullcontext(server),
                ),
                mock.patch("benchmark.engine.live.process_records", staged.records),
                mock.patch("benchmark.engine.live.MacUsageReader", return_value=staged),
                mock.patch(
                    "benchmark.engine.live.receiver_seconds",
                    return_value=staged.receiver,
                ),
            ):
                runner.stream(build, 0)
            page = f"{server.base_url}/stream.html"

        self.assertEqual(
            [
                ["tab", "list"],
                ["open", page, "--json"],
                ["handoff", STREAM_REASON, "--json"],
            ],
            [entry["argv"] for entry in issued(self.root)],
        )
        click = [
            {"type": "move", **STREAM_PAD},
            {"type": "down", **STREAM_PAD, "button": "left"},
            {"type": "up", **STREAM_PAD, "button": "left"},
        ]
        self.assertEqual([click, click * 3], view.received)
        found = {
            entry["metric"]: entry["value"]
            for entry in self.recorder.results["records"]
        }
        self.assertEqual(0.0, found["stream_unseen_clicks"])
        self.assertGreater(found["stream_fps"], 0.0)
        self.assertEqual(len(view.frames[True].jpeg) / 1000, found["stream_frame_kb"])
        self.assertLessEqual(0.0, found["stream_down_to_frame_p50"])
        for metric in ("stream_cpu_idle", "stream_cpu_streaming"):
            self.assertAlmostEqual(
                100 * StagedFirefox.BROWSER_RATE, found[metric], delta=5.0
            )
        self.assertAlmostEqual(0.0, found["stream_cost"], delta=5.0)
        self.assertAlmostEqual(
            100 * StagedFirefox.RECEIVER_RATE, found["stream_receiver_cpu"], delta=5.0
        )

    def test_the_stream_runs_on_the_named_binaries(self) -> None:
        self.assertTrue(needs_binaries({CANDIDATE: self.build}, [Metric.STREAM]))

    def drive_device(
        self, arrivals: dict[tuple[str, tuple[int, int]], tuple[str, str]]
    ) -> tuple[list[str], StreamView, str, list[list[Any]], list[bool]]:
        report = presented_report()
        released_early: list[bool] = []

        def shown(message: dict[str, Any]) -> None:
            last = message.get("points", [message])[-1]
            arrival = arrivals.get((message["type"], (last["x"], last["y"])))
            if arrival is None:
                return
            arrived, step = arrival
            time.sleep(PAGE_ARRIVAL_SECONDS)
            with server.condition:
                released_early.append(bool(server.reports[step]))
                server.reports[arrived].append({})
                server.condition.notify_all()

        with FixtureServer() as server:
            view = StreamView(
                server,
                viewers=1,
                first_frame_seconds=FIRST_FRAME_SECONDS,
                page=shown,
            )
            self.addCleanup(view.close)
            runner = self.runner(
                {"handoff": {"status": "succeeded", "result": {"link": view.link}}}
            )
            server.reports[IDLE_REPORT].append({"now": report["frames"][-1]})
            server.reports[PRESSING_REPORT].append({})
            server.reports[DEVICE_REPORT].append(report)
            with (
                mock.patch(
                    "benchmark.engine.live.FixtureServer",
                    return_value=contextlib.nullcontext(server),
                ),
                mock.patch(
                    "benchmark.engine.device.read_displays_asleep", return_value=True
                ),
                mock.patch("benchmark.engine.device.SETTLE_SECONDS", 0.0),
                mock.patch(
                    "benchmark.engine.device.ARRIVAL_SECONDS", 4 * PAGE_ARRIVAL_SECONDS
                ),
            ):
                failures = runner.consistency(self.build)
            page = f"{server.base_url}/{DEVICE_PAGE}"
            steps = [server.reports[step] for step in (PRESSES_STEP, DUMP_STEP)]
        return failures, view, page, steps, released_early

    def test_the_identity_checks_drive_the_device_page_through_the_named_binaries(
        self,
    ) -> None:
        failures, view, page, steps, released_early = self.drive_device(
            {
                ("moves", MOVE_POINTS[-1]): (MOVED_REPORT, PRESSES_STEP),
                ("up", PRESS_TO): (RELEASED_REPORT, DUMP_STEP),
            }
        )

        self.assertEqual([], failures)
        self.assertEqual(
            [
                ["tab", "list"],
                ["open", page, "--json"],
                ["handoff", DEVICE_REASON, "--json"],
            ],
            [entry["argv"] for entry in issued(self.root)],
        )
        self.assertEqual(
            [
                [
                    *(
                        {
                            "type": "moves",
                            "points": [{"x": x, "y": y, "t": index * MOVE_INTERVAL_MS}],
                        }
                        for index, (x, y) in enumerate(MOVE_POINTS)
                    ),
                    {"type": "move", "x": PRESS_FROM[0], "y": PRESS_FROM[1]},
                    {
                        "type": "down",
                        "x": PRESS_FROM[0],
                        "y": PRESS_FROM[1],
                        "button": "left",
                    },
                    {"type": "move", "x": PRESS_TO[0], "y": PRESS_TO[1]},
                    {
                        "type": "up",
                        "x": PRESS_TO[0],
                        "y": PRESS_TO[1],
                        "button": "left",
                    },
                ]
            ],
            view.received,
        )
        self.assertEqual([[{}], [{}]], steps)
        self.assertEqual([], view.unframed)
        self.assertEqual([False, False], released_early)
        self.assertEqual(
            IDENTITY_RECORD, launched(self.root)["files"]["BETAKE_MACHINE_IDENTITY"]
        )

    def test_a_last_move_the_page_never_sees_is_a_consistency_failure(
        self,
    ) -> None:
        failures, _view, _page, steps, released_early = self.drive_device(
            {("up", PRESS_TO): (RELEASED_REPORT, DUMP_STEP)}
        )

        self.assertEqual(1, len(failures))
        self.assertTrue(failures[0].startswith(f"{ARRIVALS_CHECK}: "))
        self.assertIn(MOVED_REPORT, failures[0])
        self.assertEqual([[{}], [{}]], steps)
        self.assertEqual([False], released_early)

    def test_driven_tells_reach_the_page_through_the_named_cli(self) -> None:
        runner = self.runner(
            {"read": {"status": "succeeded", "result": {"content": TELLS_OBSERVED}}}
        )
        runs = TellRuns()
        with mock.patch.object(
            FixtureServer, "wait_for", return_value={"page": "ORIGIN"}
        ):
            runner.driven_tells(self.build, runs)

        sent = [entry["argv"] for entry in issued(self.root)][1:]
        self.assertEqual(
            ["open", "read", "click", "type", "scroll", "open"],
            [argv[0] for argv in sent],
        )
        self.assertEqual(["click", "@e1", "--json"], sent[2])
        self.assertEqual(["type", "@e2", "tells", "--json"], sent[3])
        self.assertEqual(["scroll", "down", "600", "--json"], sent[4])
        self.assertEqual([{"page": "ORIGIN"}], runs.static)
        self.assertEqual([{"page": "ORIGIN"}], runs.detect)
        self.assertEqual(
            [CANDIDATE],
            [entry["role"] for entry in self.recorder.results["tells_conditions"]],
        )


class StalledPeer:
    def __init__(self) -> None:
        self._listener = socket.create_server(("127.0.0.1", 0))
        self.link = f"http://127.0.0.1:{self._listener.getsockname()[1]}/h/view/"
        self.closes = 0
        self.hung_up = threading.Event()
        self._thread = threading.Thread(target=self._serve, daemon=True)
        self._thread.start()

    def _serve(self) -> None:
        connection, _ = self._listener.accept()
        with connection:
            head = b""
            while b"\r\n\r\n" not in head:
                head += connection.recv(4096)
            connection.sendall(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
            try:
                while True:
                    first, second = read_exactly(connection, 2)
                    read_exactly(connection, 4 + (second & 0x7F))
                    if first & 0x0F == 0x8:
                        self.closes += 1
            except (ConnectionError, OSError):
                self.hung_up.set()

    def close(self) -> None:
        self._listener.close()
        self._thread.join(5)


class UnframedPeer:
    def __init__(self) -> None:
        self._listener = socket.create_server(("127.0.0.1", 0))
        self.link = f"http://127.0.0.1:{self._listener.getsockname()[1]}/h/view/"
        self._thread = threading.Thread(target=self._serve, daemon=True)
        self._thread.start()

    def _serve(self) -> None:
        connection, _ = self._listener.accept()
        with connection:
            head = b""
            while b"\r\n\r\n" not in head:
                head += connection.recv(4096)
            connection.sendall(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")

    def close(self) -> None:
        self._listener.close()
        self._thread.join(5)


class FrameReaderTests(unittest.TestCase):
    def test_a_peer_that_ignores_the_close_frame_cannot_keep_the_reader_running(
        self,
    ) -> None:
        peer = StalledPeer()
        self.addCleanup(peer.close)
        reader = FrameReader(watch(peer.link), (1600.0, 900.0))
        with mock.patch("benchmark.engine.stream.STREAM_READER_STOP_SECONDS", 0.2):
            started = time.monotonic()
            reader.stop()
            stopped = time.monotonic() - started

        self.assertLess(stopped, 2.0)
        self.assertTrue(peer.hung_up.wait(5))
        self.assertEqual(1, peer.closes)
        self.assertEqual([], reader.taken())

    def test_a_viewer_that_closes_before_its_first_frame_fails_at_once(
        self,
    ) -> None:
        peer = UnframedPeer()
        self.addCleanup(peer.close)
        started = time.monotonic()
        with (
            mock.patch("benchmark.engine.device.LAUNCH_TIMEOUT_SECONDS", 5.0),
            self.assertRaisesRegex(BenchmarkError, "no frame reached"),
            watched(peer.link),
        ):
            pass

        self.assertLess(time.monotonic() - started, 5.0)


class GateTests(unittest.TestCase):
    def test_the_gate_runs_the_cli_betake_bin_names(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name).resolve()
        ran = root / "ran"
        cli = root / "named-betake"
        cli.write_text(f"#!/bin/sh\nprintf '%s\\n' \"$@\" > '{ran}'\n")
        cli.chmod(0o755)
        build = Build(CANDIDATE, root / "build", Engine.FIREFOX_PATCHED)
        recorder = Recorder(root / "out.json", {"records": []})
        runner = Runner(
            {CANDIDATE: build},
            recorder,
            rounds=1,
            tell_runs=1,
            metrics=[],
            quiet_limit=0.0,
            log=lambda _message: None,
        )

        def live_suite(
            _engine: str, _pattern: str, environ: dict[str, str]
        ) -> SimpleNamespace:
            with mock.patch.dict(os.environ, environ, clear=True):
                completed = run_cli(root, ["tab", "list"])
            return SimpleNamespace(
                passed_gate=completed.returncode == 0,
                summary=lambda: "",
                problems=[],
            )

        with (
            mock.patch.dict(os.environ, {CLI_ENV: str(cli)}),
            mock.patch("benchmark.engine.live.gate_engine", live_suite),
        ):
            runner.gate()

        self.assertEqual("tab\nlist\n", ran.read_text())
        self.assertIs(True, recorder.results["gate"]["passed"])

    def test_an_esr_build_s_gate_and_identity_checks_name_its_release_line(
        self,
    ) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name).resolve()
        build = identify(
            CANDIDATE,
            fake_app(root / "esr", "Nightly", "firefox", True, ESR_TAG).parent,
        )
        runner = Runner(
            {CANDIDATE: build},
            Recorder(root / "out.json", {"records": []}),
            rounds=1,
            tell_runs=1,
            metrics=[],
            quiet_limit=0.0,
            log=lambda _message: None,
            binaries=write_fake_binaries(root, {}),
        )
        lines: list[str | None] = []

        def live_suite(
            _engine: str, _pattern: str, environ: dict[str, str]
        ) -> SimpleNamespace:
            lines.append(environ.get(RELEASE_LINE_ENV))
            return SimpleNamespace(
                passed_gate=True,
                summary=lambda: "",
                problems=[],
            )

        with (
            mock.patch.dict(
                os.environ,
                {RELEASE_LINE_ENV: ReleaseLine.RAPID.value, RECORD_ENV: str(root)},
            ),
            mock.patch("benchmark.engine.live.gate_engine", live_suite),
            mock.patch(
                "benchmark.engine.live.device_sample",
                return_value=presented_sample(True),
            ),
        ):
            runner.gate()
            self.assertEqual([], runner.consistency(build))
        lines.append(str(launched(root)["variables"][RELEASE_LINE_ENV]))

        self.assertEqual([ReleaseLine.ESR.value, ReleaseLine.ESR.value], lines)


class CommandTests(unittest.TestCase):
    def test_results_inside_the_repository_are_refused(self) -> None:
        with self.assertRaises(TrackedOutputError):
            refuse_tree_output(REPOSITORY / ".work" / "305" / "result.json")

    def test_results_outside_the_repository_are_written(self) -> None:
        outside = Path(tempfile.gettempdir()) / "engine.json"
        self.assertEqual(outside.resolve(), refuse_tree_output(outside))

    def test_the_default_output_lies_outside_the_repository(self) -> None:
        out = default_output(datetime(2026, 11, 8, 12, 0, tzinfo=UTC))
        self.assertEqual("engine-20261108T120000Z.json", out.name)
        refuse_tree_output(out)

    def test_score_reads_a_recorded_run_or_measures_a_build(self) -> None:
        self.assertEqual(
            Path("run.json"),
            parse_arguments(["score", "--results", "run.json"]).results,
        )
        arguments = parse_arguments(["score", "--build", "/builds/patched"])
        self.assertEqual(Path("/builds/patched"), arguments.build)
        self.assertEqual(3, arguments.rounds)

    def test_an_unreadable_results_file_is_an_error_not_a_crash(self) -> None:
        missing = Path(tempfile.gettempdir()) / "no-such-engine-run.json"
        with mock.patch("sys.stderr", new_callable=io.StringIO) as stderr:
            self.assertEqual(2, main(["score", "--results", str(missing)]))
        self.assertIn("no-such-engine-run.json", stderr.getvalue())

    def test_the_printed_score_names_each_metric_and_constraint(self) -> None:
        values = {**OBJECTIVE_VALUES, **SAME_CADENCE}
        results = results_with(values, values, gate=None)
        lines = "\n".join(render(results, score(results)))
        self.assertIn("score: 1.000 — the run does not count", lines)
        self.assertIn("gate: unchecked", lines)
        for metric in OBJECTIVE:
            self.assertIn(metric, lines)
        self.assertIn("display asleep", lines)

    def test_the_printed_tells_show_how_long_the_detection_page_took(self) -> None:
        values = {**OBJECTIVE_VALUES, **SAME_CADENCE}
        results = results_with(values, values)
        results["tells_conditions"] = [
            {"role": CANDIDATE, "detect_seconds": 57.2},
            {"role": CANDIDATE, "detect_seconds": 55.0},
        ]
        lines = "\n".join(render(results, score(results)))
        self.assertIn("candidate detection page: 55.0–57.2 s", lines)


class TabLaunchTests(unittest.TestCase):
    def test_a_launch_that_never_loads_its_tabs_fails_with_the_log(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        app = Path(directory.name) / "Fake.app"
        executable = app / EXECUTABLE_IN_APP
        executable.parent.mkdir(parents=True)
        printed = Path(directory.name) / "printed"
        executable.write_text(
            f"#!/bin/sh\necho fake browser started\n: > '{printed}'\nexec sleep 30\n"
        )
        executable.chmod(0o755)
        site = SimpleNamespace(base_url="http://127.0.0.1:1", served=[])
        launched = time.monotonic()
        readings = itertools.count()

        def clock() -> float:
            if next(readings) and printed.exists():
                return math.inf
            return time.monotonic() - launched

        with (
            mock.patch(
                "benchmark.engine.live.time",
                SimpleNamespace(monotonic=clock, sleep=time.sleep),
            ),
            self.assertRaisesRegex(
                BenchmarkError, "2 of 2 tabs never loaded"
            ) as raised,
        ):
            opened_tabs(
                app,
                site,  # pyright: ignore[reportArgumentType]
                ["http://127.0.0.1:1/a.html?n=0", "http://127.0.0.1:1/b.html?n=1"],
                {},
                {},
                dict,
            )
        self.assertIn("fake browser started", str(raised.exception))
