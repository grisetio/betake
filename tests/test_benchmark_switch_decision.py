from __future__ import annotations

import argparse
import json
import subprocess
import tempfile
import unittest
from collections.abc import Sequence
from pathlib import Path
from unittest import mock

from benchmark.switch import cli
from benchmark.switch.analysis import analyse
from benchmark.switch.cli import (
    agentic_arguments,
    build_parser,
    parity_tasks,
    planned_units,
)
from benchmark.switch.decision import (
    Explanations,
    GateState,
    HardSiteEvidence,
    SafetyEvidence,
    SiteDiscordance,
    VendorComparison,
)
from benchmark.switch.report import render
from benchmark.switch.store import TRIALS_FILE, RunStore

A = "camoufox"
B = "firefox-patched"


def trial(
    task: str,
    engine: str,
    number: int,
    success: bool = True,
    harness: str = "pi",
    tokens: int = 20_000,
    calls: int = 6,
    attribution: str | None = None,
) -> dict[str, object]:
    return {
        "harness": harness,
        "task": task,
        "engine": engine,
        "trial": number,
        "success": success,
        "attribution": attribution or ("passed" if success else "agent"),
        "prompt_tokens": tokens,
        "tool_calls": calls,
        "model_calls": calls + 1,
        "tool_seconds": 2.0,
        "tool_faults": 0,
    }


def saturated(tasks: int = 30, trials: int = 3) -> list[dict[str, object]]:
    return [
        trial(f"t{index}", engine, number)
        for index in range(tasks)
        for number in range(1, trials + 1)
        for engine in (A, B)
    ]


class DecisionTests(unittest.TestCase):
    def test_identical_engines_pass_the_loopback_gates_and_wait_on_hard_sites(
        self,
    ) -> None:
        analysis = analyse(saturated(), Explanations())

        states = [gate.state for gate in analysis.decision.gates]
        self.assertEqual(
            [GateState.PASSED, GateState.PENDING, GateState.PASSED, GateState.PASSED],
            states,
        )
        self.assertIn("pending at gate 2", analysis.decision.verdict)

    def test_a_safety_violation_stops_at_the_first_gate_whatever_follows(
        self,
    ) -> None:
        analysis = analyse(
            saturated(),
            Explanations(),
            safety=SafetyEvidence(("ran above sixty loads an hour",)),
        )

        self.assertIn("stop at gate 1", analysis.decision.verdict)

    def test_a_discordant_task_must_be_explained(self) -> None:
        trials = saturated()
        trials[1] = trial("t0", B, 1, success=False)

        unexplained = analyse(trials, Explanations())
        explained = analyse(
            trials, Explanations({"task:pi:t0": "the agent misread the price"})
        )

        gate = unexplained.decision.gates[2]
        self.assertIs(GateState.FAILED, gate.state)
        self.assertEqual(("task:pi:t0",), gate.unexplained)
        self.assertIs(GateState.PASSED, explained.decision.gates[2].state)

    def test_a_tool_caused_failure_needs_its_own_explanation(self) -> None:
        trials = saturated()
        trials[1] = trial("t0", B, 1, success=False, attribution="tool")

        gate = analyse(trials, Explanations({"task:pi:t0": "x"})).decision.gates[2]

        self.assertEqual(("tool:pi:t0:firefox-patched:1",), gate.unexplained)

    def test_success_below_the_margin_fails_even_when_explained(self) -> None:
        trials = [
            trial(f"t{index}", engine, number, success=engine == A or index >= 6)
            for index in range(20)
            for number in (1, 2, 3)
            for engine in (A, B)
        ]
        causes = {f"task:pi:t{index}": "cause" for index in range(6)}

        gate = analyse(trials, Explanations(causes)).decision.gates[2]

        self.assertIs(GateState.FAILED, gate.state)
        self.assertEqual((), gate.unexplained)

    def test_only_the_gated_harness_decides_success_but_both_report_discordance(
        self,
    ) -> None:
        trials = saturated()
        trials += [trial("t0", A, 1, harness="claude")]
        trials += [trial("t0", B, 1, harness="claude", success=False)]

        analysis = analyse(trials, Explanations())

        self.assertEqual({"claude", "pi"}, set(analysis.harness_rows))
        self.assertEqual(("task:claude:t0",), analysis.decision.gates[2].unexplained)

    def test_an_efficiency_regression_beyond_ten_percent_needs_a_cause(self) -> None:
        trials = [
            trial(f"t{index}", engine, number, tokens=20_000 if engine == A else 23_000)
            for index in range(10)
            for number in (1, 2, 3)
            for engine in (A, B)
        ]

        gate = analyse(trials, Explanations()).decision.gates[3]

        self.assertEqual(("efficiency:prompt_tokens",), gate.unexplained)

    def test_hard_sites_flag_worse_vendors_and_discordant_sites(self) -> None:
        evidence = HardSiteEvidence(
            (VendorComparison("datadome", 3, 1, 3, 0.62),),
            (SiteDiscordance("leboncoin.fr", (4, 4), (2, 4)),),
        )

        gate = analyse(saturated(), Explanations(), hard_sites=evidence).decision.gates[
            1
        ]

        self.assertEqual(("vendor:datadome", "site:leboncoin.fr"), gate.unexplained)

    def test_a_worse_vendor_blocks_even_when_explained(self) -> None:
        evidence = HardSiteEvidence((VendorComparison("datadome", 3, 1, 3, 0.62),), ())

        gate = analyse(
            saturated(),
            Explanations({"vendor:datadome": "a site change"}),
            hard_sites=evidence,
        ).decision.gates[1]

        self.assertIs(GateState.FAILED, gate.state)
        self.assertEqual((), gate.unexplained)

    def test_explanations_file_must_give_a_written_cause_for_each_key(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "causes.json"
            path.write_text(json.dumps({"task:pi:t0": " "}))
            with self.assertRaises(ValueError):
                Explanations.load(path)
            path.write_text(json.dumps({"task:pi:t0": "flaky fixture timing"}))
            self.assertEqual(
                "flaky fixture timing", Explanations.load(path).causes["task:pi:t0"]
            )

    def test_the_report_names_every_finding_and_whether_it_is_explained(
        self,
    ) -> None:
        trials = saturated()
        trials[1] = trial("t0", B, 1, success=False)
        explanations = Explanations()

        text = render(
            analyse(trials, explanations),
            {"arms": {A: {"version": "158"}, B: {"version": "159", "build_id": "x"}}},
            explanations,
        )

        self.assertIn("`task:pi:t0`", text)
        self.assertIn("**unexplained**", text)
        self.assertIn("**Verdict:** stop at gate 3", text)
        self.assertIn("firefox-patched: 159 (x)", text)


class PlanFromStoreTests(unittest.TestCase):
    def arguments(self, directory: str, tasks: Sequence[str]) -> argparse.Namespace:
        return build_parser().parse_args(
            [
                "agentic",
                "--run-dir",
                directory,
                "--harness",
                "pi",
                "--model",
                "m",
                "--executable",
                "pi",
                "--camoufox",
                "/c",
                "--patched",
                "/p",
                *(item for task in tasks for item in ("--task", task)),
            ]
        )

    def test_each_chunk_receives_every_arm_argument(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            arguments = build_parser().parse_args(
                [
                    "run",
                    "--run-dir",
                    directory,
                    "--harness",
                    "pi",
                    "--model",
                    "m",
                    "--executable",
                    "pi",
                    "--camoufox",
                    "/c",
                    "--patched",
                    "/p",
                    "--addon",
                    "/ublock",
                    "--phishing-list",
                    "/lists/phishing-filter.txt",
                ]
            )

            forwarded = agentic_arguments(arguments, RunStore(Path(directory)))

        chunk = build_parser().parse_args(["agentic", *forwarded])
        for name in ("camoufox", "patched", "addon", "phishing_list"):
            self.assertEqual(
                str(getattr(arguments, name)), str(getattr(chunk, name)), name
            )

    def test_chunks_leave_the_lock_free_between_them(self) -> None:
        events: list[str] = []

        def ran(*_args: object, **_kwargs: object) -> subprocess.CompletedProcess[str]:
            events.append("chunk")
            return subprocess.CompletedProcess([], 0)

        with tempfile.TemporaryDirectory() as directory:
            arguments = build_parser().parse_args(
                [
                    "run",
                    "--run-dir",
                    directory,
                    "--harness",
                    "pi",
                    "--model",
                    "m",
                    "--executable",
                    "pi",
                    "--camoufox",
                    "/c",
                    "--patched",
                    "/p",
                ]
            )
            with (
                mock.patch.object(cli, "planned_units", side_effect=[[1], [1], []]),
                mock.patch.object(cli.subprocess, "run", ran),
                mock.patch.object(
                    cli.time, "sleep", lambda seconds: events.append(f"gap {seconds}")
                ),
                mock.patch.object(cli, "report", return_value=0),
            ):
                cli.run(arguments)

        self.assertEqual(["chunk", f"gap {cli.CHUNK_GAP_SECONDS}", "chunk"], events)
        self.assertGreater(cli.CHUNK_GAP_SECONDS, cli.LOCK_POLL_SECONDS)

    def test_the_parity_set_has_no_public_task(self) -> None:
        tasks = parity_tasks()

        self.assertFalse(any(task.public for task in tasks))
        self.assertGreaterEqual(len(tasks), 29)

    def test_extends_only_discordant_tasks_once_planned_trials_finish(self) -> None:
        ids = [task.id for task in parity_tasks()[:2]]
        with tempfile.TemporaryDirectory() as directory:
            store = RunStore(Path(directory))
            arguments = self.arguments(directory, ids)
            for unit in planned_units(arguments, store):
                failed = (
                    unit.task == ids[1] and unit.engine.value == B and unit.trial == 1
                )
                store.append(
                    TRIALS_FILE,
                    trial(unit.task, unit.engine.value, unit.trial, success=not failed),
                )

            extra = planned_units(arguments, store)

            self.assertEqual({ids[1]}, {unit.task for unit in extra})
            self.assertEqual(10, len(extra))
            for unit in extra:
                store.append(
                    TRIALS_FILE, trial(unit.task, unit.engine.value, unit.trial)
                )
            self.assertEqual([], planned_units(arguments, store))


if __name__ == "__main__":
    unittest.main()
