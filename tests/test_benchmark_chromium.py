from __future__ import annotations

import itertools
import json
import shlex
import unittest
from pathlib import Path

from benchmark.chromium.cdp import (
    BASE_SWITCHES,
    MessageSplitter,
    encode_message,
    launch_command,
)
from benchmark.chromium.signals import (
    STEP_MS,
    TARGET_SECTION,
    drag_plan,
    drag_signals,
    minimum_jerk,
    pointer_plan,
    pointer_signals,
)


def pointer_row(
    kind: str,
    stamp: float,
    buttons: int = 0,
    coalesced: int = 1,
    pressure: float = 0.0,
    section: str = TARGET_SECTION,
) -> list[object]:
    return [
        kind,
        stamp,
        10.5,
        20.0,
        buttons,
        coalesced,
        pressure,
        1,
        1,
        "mouse",
        -1,
        1,
        0,
        143,
        1.0,
        section,
        0,
        0,
    ]


class PipeFramingTest(unittest.TestCase):
    def test_messages_end_with_a_nul_byte(self) -> None:
        encoded = encode_message({"id": 1, "method": "Browser.getVersion"})
        self.assertTrue(encoded.endswith(b"\0"))
        self.assertEqual(
            json.loads(encoded[:-1]), {"id": 1, "method": "Browser.getVersion"}
        )

    def test_splitter_holds_partial_messages_until_complete(self) -> None:
        splitter = MessageSplitter()
        first = encode_message({"id": 1, "result": {}})
        second = encode_message({"method": "Page.loadEventFired", "params": {}})
        self.assertEqual(splitter.feed(first + second[:5]), [{"id": 1, "result": {}}])
        self.assertEqual(
            splitter.feed(second[5:]), [{"method": "Page.loadEventFired", "params": {}}]
        )

    def test_launch_maps_the_pipe_to_descriptors_three_and_four(self) -> None:
        command = launch_command(
            Path("/opt/Chromium Test/chrome"), Path("/tmp/p"), ["--headless"], 7, 9
        )
        self.assertEqual(command[:2], ["/bin/sh", "-c"])
        words = shlex.split(command[2])
        self.assertEqual(words[0], "exec")
        self.assertEqual(words[1], "/opt/Chromium Test/chrome")
        self.assertIn("--user-data-dir=/tmp/p", words)
        self.assertIn("--remote-debugging-pipe", BASE_SWITCHES)
        self.assertEqual(words[-2:], ["3<&7", "4>&9"])


class PlanTest(unittest.TestCase):
    def test_minimum_jerk_reaches_the_goal_on_the_step_grid(self) -> None:
        steps = list(minimum_jerk((0.0, 0.0), (100.0, 50.0), 80.0))
        self.assertEqual(len(steps), 10)
        self.assertEqual(steps[0][0], STEP_MS)
        self.assertAlmostEqual(steps[-1][1], 100.0)
        self.assertAlmostEqual(steps[-1][2], 50.0)

    def test_pointer_plan_alternates_press_and_release(self) -> None:
        plan = pointer_plan(1, 3, (0.0, 0.0, 400.0, 300.0))
        presses = [step.kind for step in plan if step.kind != "move"]
        self.assertEqual(presses, ["press", "release"] * 3)
        self.assertEqual(plan, pointer_plan(1, 3, (0.0, 0.0, 400.0, 300.0)))
        self.assertTrue(all(b.at_ms >= a.at_ms for a, b in itertools.pairwise(plan)))

    def test_drag_plan_holds_before_moving(self) -> None:
        plan = drag_plan((10.0, 10.0), (200.0, 10.0))
        self.assertEqual(
            [plan[0].kind, plan[1].kind, plan[-1].kind], ["move", "press", "release"]
        )
        self.assertAlmostEqual(plan[-2].x, 200.0)


class SignalsTest(unittest.TestCase):
    def test_pointer_signals_count_frames_coalescing_and_presses(self) -> None:
        record = {
            "frames": [0.0, 16.7, 33.3, 50.0, 66.7, 83.3, 100.0],
            "pointer": [
                pointer_row("pointermove", 20.0, coalesced=2),
                pointer_row("pointerrawupdate", 20.0),
                pointer_row("pointermove", 36.0, coalesced=1),
                pointer_row("pointermove", 52.0, coalesced=3),
                pointer_row("pointermove", 69.0, coalesced=2),
                pointer_row("pointermove", 86.0, coalesced=2),
                pointer_row("pointermove", 90.0, coalesced=1),
                pointer_row("pointerdown", 95.0, buttons=1, pressure=0.5),
                pointer_row("pointermove", 99.0, section="idle"),
            ],
            "coalesced": [[0, [[12.0, 1, 1], [20.0, 2, 2]]]],
        }
        signals = pointer_signals(record)
        self.assertEqual(signals["pointermoves"], 6)
        self.assertEqual(signals["coalesced_gt1_share"], 0.667)
        self.assertEqual(signals["coalesced_sample_interval_ms_quartiles"], None)
        self.assertEqual(signals["moves_per_frame"], {1: 4, 2: 1})
        self.assertEqual(signals["buttons_on_down"], {1: 1})
        self.assertEqual(signals["pressure_on_down"], {0.5: 1})
        self.assertEqual(signals["screen_minus_client"], [[0, 143, 8]])
        self.assertEqual(signals["coordinate_fractional_share"], 0.5)
        self.assertEqual(signals["trusted"], {1: 9})

    def test_drag_signals_read_only_their_section(self) -> None:
        record = {
            "drag": [
                ["dragstart", 1.0, 1, 0, 0, "source", [], "all", 0, 0, "drag-plain"],
                ["drop", 2.0, 1, 0, 0, "sink", [], "all", 0, 0, "drag-plain"],
                [
                    "dragstart",
                    3.0,
                    1,
                    0,
                    0,
                    "source",
                    [],
                    "all",
                    0,
                    0,
                    "drag-intercepted",
                ],
            ],
            "dropped_sections": ["drag-plain"],
        }
        self.assertEqual(
            drag_signals(record, "drag-plain"),
            {
                "events": {"dragstart": 1, "drop": 1},
                "trusted": {1: 2},
                "screen_minus_client": [[0, 0, 2]],
                "dropped": True,
            },
        )
        self.assertFalse(drag_signals(record, "drag-intercepted")["dropped"])


if __name__ == "__main__":
    unittest.main()
