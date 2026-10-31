from __future__ import annotations

import contextlib
import io
import json
import math
import tempfile
import unittest
import urllib.request
from collections import Counter
from pathlib import Path

from benchmark.frame_cadence.analysis import (
    bursts,
    interval_stats,
    moves_per_frame,
    moves_per_frame_in_bursts,
    percentile,
    share_table,
    summarise,
)
from benchmark.frame_cadence.engines import (
    E13_FEATURES,
    STRICT_FEATURE,
    chromium_environment,
    chromium_switches,
    firefox_identity,
)
from benchmark.frame_cadence.pacing import (
    deadlines_ms,
    ms_from_ticks,
    pace,
    ticks_from_ms,
)
from benchmark.frame_cadence.plan import (
    FIELD,
    START,
    TARGET,
    cdp_mouse_params,
    firefox_steps,
    minimum_jerk,
    mouse_plan,
)
from benchmark.frame_cadence.server import CadenceSite, merge_report
from benchmark.frame_cadence.table import table


def frames_at(interval: float, count: int, start: float = 1000.0) -> list[list[float]]:
    return [[start + interval * i, start + interval * i + 0.5] for i in range(count)]


def probe_report() -> dict:
    frames = frames_at(1000 / 120, 600)
    moves = [
        [
            1100.0 + 16 * i,
            1100.5 + 16 * i,
            2,
            1092.0 + 16 * i,
            1100.0 + 16 * i,
            True,
            1,
            1,
        ]
        for i in range(10)
    ]
    moves.append([1300.0, 1300.5, 1, 1300.0, 1300.0, False, 0, 0])
    return {
        "frames": frames,
        "moves": moves,
        "raws": [[1092.0 + 8 * i, 1092.5 + 8 * i] for i in range(20)],
        "timeouts": [10.0, 11.0, 12.0],
        "marks": [["idle-start", 1000.0], ["idle-end", 1000 + 400 * 1000 / 120]],
    }


class AnalysisTests(unittest.TestCase):
    def test_percentile_interpolates(self) -> None:
        self.assertEqual(percentile([1, 2, 3, 4], 0.5), 2.5)
        self.assertTrue(math.isnan(percentile([], 0.5)))

    def test_steady_120hz_is_all_near(self) -> None:
        stats = interval_stats([i * 1000 / 120 for i in range(50)])
        self.assertAlmostEqual(stats["median"], 8.333, places=2)
        self.assertEqual(stats["near_120hz"], 1.0)
        self.assertAlmostEqual(stats["jitter"], 0.0, places=6)

    def test_60hz_is_not_near(self) -> None:
        self.assertEqual(
            interval_stats([i * 1000 / 60 for i in range(20)])["near_120hz"], 0.0
        )
        self.assertEqual(interval_stats([1.0]), {"count": 0})

    def test_moves_per_frame_counts_empty_frames(self) -> None:
        frames = [0.0, 10.0, 20.0, 30.0, 40.0]
        self.assertEqual(
            moves_per_frame(frames, [1.0, 2.0, 25.0]), Counter({2: 1, 0: 1, 1: 1})
        )
        self.assertEqual(moves_per_frame([], [1.0]), Counter())

    def test_bursts_split_on_pauses_and_drop_strays(self) -> None:
        times = [0.0, 200.0, 208.0, 216.0, 224.0, 700.0, 708.0, 716.0]
        self.assertEqual(bursts(times), [(200.0, 224.0), (700.0, 716.0)])

    def test_moves_per_frame_ignores_frames_between_bursts(self) -> None:
        frames = [float(t) for t in range(0, 1000, 10)]
        moves = [205.0, 215.0, 225.0, 705.0, 715.0]
        spans = [(205.0, 225.0), (705.0, 715.0)]
        self.assertEqual(
            moves_per_frame_in_bursts(frames, moves, spans), Counter({1: 5})
        )

    def test_share_table(self) -> None:
        self.assertEqual(
            share_table(Counter({0: 1, 1: 2, 5: 1})),
            {"0": 0.25, "1": 0.5, "2": 0.0, ">=3": 0.25},
        )
        self.assertEqual(share_table(Counter()), {})

    def test_summarise_uses_idle_window_and_trusted_moves(self) -> None:
        summary = summarise(probe_report())
        self.assertEqual(summary["idle_raf"]["count"], 399)
        self.assertEqual(summary["timer"]["median"], 11.0)
        self.assertEqual(summary["input"]["pointermove"], 10)
        self.assertEqual(summary["input"]["pointerrawupdate"], 20)
        self.assertEqual(summary["input"]["coalesced_max"], 2)
        self.assertEqual(summary["input"]["coalesced_over_one"], 1.0)
        self.assertAlmostEqual(summary["input"]["rawupdate_spacing"]["median"], 8.0)

    def test_summarise_without_input(self) -> None:
        report = probe_report()
        report["moves"], report["raws"] = [], []
        self.assertNotIn("input", summarise(report))


class PlanTests(unittest.TestCase):
    def test_plan_matches_e14_shape(self) -> None:
        steps = mouse_plan()
        self.assertEqual(len(steps), 75)
        self.assertEqual(sum(s.kind == "move" for s in steps), 71)
        self.assertEqual(
            [s.kind for s in steps if s.kind != "move"], ["down", "up", "down", "up"]
        )
        self.assertEqual((steps[0].x, steps[0].y), START)
        self.assertEqual(minimum_jerk(START, TARGET, 40)[-1], TARGET)
        self.assertEqual((steps[-1].x, steps[-1].y), FIELD)

    def test_cdp_params_hold_buttons_between_press_and_release(self) -> None:
        params = cdp_mouse_params(mouse_plan())
        down = next(i for i, p in enumerate(params) if p["type"] == "mousePressed")
        self.assertEqual(params[down]["buttons"], 1)
        self.assertEqual(params[down]["force"], 0.5)
        self.assertEqual(params[down + 1]["type"], "mouseReleased")
        self.assertEqual(params[down + 1]["buttons"], 0)
        self.assertNotIn("button", params[1])

    def test_firefox_steps_keep_delays(self) -> None:
        steps = firefox_steps(mouse_plan())
        self.assertEqual(
            steps[1],
            {"type": "move", "x": steps[1]["x"], "y": steps[1]["y"], "delayMs": 8.0},
        )


class PacingTests(unittest.TestCase):
    def test_deadlines_are_cumulative_offsets(self) -> None:
        self.assertEqual(deadlines_ms([200, 8, 8, 70]), [0.0, 200.0, 208.0, 216.0])

    def test_tick_conversion_round_trips(self) -> None:
        self.assertAlmostEqual(ms_from_ticks(ticks_from_ms(8.0)), 8.0, places=3)

    def test_pace_runs_actions_in_order(self) -> None:
        seen: list[int] = []
        paced = pace(
            [lambda i=i: seen.append(i) for i in range(3)], [1, 1, 1], realtime=False
        )
        self.assertEqual(seen, [0, 1, 2])
        self.assertEqual(len(paced.lateness_ms), 3)
        self.assertIsNone(paced.policy_result)


class EngineConfigTests(unittest.TestCase):
    def test_patched_switches(self) -> None:
        switches = chromium_switches(strict=True)
        features = next(s for s in switches if s.startswith("--enable-features="))
        self.assertIn(STRICT_FEATURE, features)
        self.assertIn(
            "refreshRate=120",
            next(s for s in switches if s.startswith("--screen-info=")),
        )
        self.assertIn("--headless", switches)

    def test_unbranded_and_60hz_drop_features(self) -> None:
        features = next(
            s
            for s in chromium_switches(refresh=False, brand=False)
            if s.startswith("--enable-features=")
        )
        self.assertNotIn(E13_FEATURES[0], features)
        self.assertNotIn("UserAgentAsChrome", features)

    def test_stock_chrome_gets_no_features(self) -> None:
        switches = chromium_switches(patched=False, chrome_major=147)
        self.assertFalse(any(s.startswith("--enable-features=") for s in switches))
        self.assertTrue(any("Chrome/147.0.0.0" in s for s in switches))

    def test_chromium_environment_stays_in_scratch(self) -> None:
        scratch = Path("/tmp/e16-scratch")
        self.assertTrue(
            all(
                v.startswith(str(scratch))
                for v in chromium_environment(scratch).values()
            )
        )

    def test_firefox_identity_scales_screen(self) -> None:
        env, prefs = firefox_identity(2)
        self.assertEqual(env["MOZ_HEADLESS_WIDTH"], "3024")
        self.assertEqual(prefs["layout.css.devPixelsPerPx"], "2")


class ServerTests(unittest.TestCase):
    def test_merge_report_appends(self) -> None:
        store: dict = {}
        merge_report(store, {"frames": [[1, 1]], "final": False})
        merge_report(store, {"frames": [[2, 2]], "marks": [["load", 0]], "final": True})
        self.assertEqual(store["frames"], [[1, 1], [2, 2]])
        self.assertEqual(store["posts"], 2)
        self.assertTrue(store["final"])

    def test_site_serves_fixture_and_collects_reports(self) -> None:
        with CadenceSite() as site:
            url = site.url("t1", "static")
            with urllib.request.urlopen(url, timeout=5) as response:
                self.assertIn(b"requestAnimationFrame", response.read())
            body = json.dumps({"marks": [["timers-end", 5.0]]}).encode()
            request = urllib.request.Request(
                f"{site.origin}/report?run=t1", data=body, method="POST"
            )
            urllib.request.urlopen(request, timeout=5).close()
            self.assertEqual(
                site.wait_mark("t1", "timers-end", 5)["marks"], [["timers-end", 5.0]]
            )
            with self.assertRaises(TimeoutError):
                site.wait_mark("t1", "never", 0.05)


class TableTests(unittest.TestCase):
    def test_table_groups_runs_and_skips_errors(self) -> None:
        records = [
            {
                "label": "a",
                "scenario": "cpu",
                "idle_cpu": 1.0,
                "display_asleep_start": True,
                "display_asleep_end": True,
            },
            {"label": "a", "scenario": "cpu", "idle_cpu": 3.0},
            {"label": "b", "scenario": "cpu", "error": "boom"},
        ]
        rendered = table(records, "cpu")
        self.assertIn("| a | 2 | 1 | 2 (1–3) |", rendered)
        self.assertNotIn("| b |", rendered)

    def test_table_reads_directory_records(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            Path(directory, "x.json").write_text(
                json.dumps({"label": "x", "scenario": "memory", "footprint_mib": 512})
            )
            from benchmark.frame_cadence.table import main

            printed = io.StringIO()
            with contextlib.redirect_stdout(printed):
                self.assertEqual(main([directory, "--scenario", "memory"]), 0)
            self.assertIn("| x | 1 | 0 | 512 |", printed.getvalue())


if __name__ == "__main__":
    unittest.main()
