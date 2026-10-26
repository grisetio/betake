from __future__ import annotations

import unittest
from pathlib import Path

from benchmark.report import markdown_table, render_summary
from benchmark.runner import pi_command


def result(task: str, success: bool, calls: int, seconds: float) -> dict[str, object]:
    return {
        "task": task,
        "success": success,
        "wall_seconds": seconds,
        "pi": {
            "tool_calls": calls,
            "model_calls": calls + 1,
            "prompt_tokens": 1000 * calls,
            "output_tokens": 10 * calls,
            "bypass_count": 1 if not success else 0,
        },
    }


RESULTS = [result("alpha", True, 3, 12.34), result("beta", False, 5, 20.0)]


class ReportTests(unittest.TestCase):
    def test_table_has_a_row_per_task_and_a_total(self) -> None:
        lines = markdown_table(RESULTS).splitlines()

        self.assertEqual(5, len(lines))
        self.assertIn("| alpha | yes | 3 | 4 | 3000 | 30 | 12.3 | 0 |", lines[2])
        self.assertIn("| beta | no | 5 | 6 | 5000 | 50 | 20.0 | 1 |", lines[3])
        self.assertEqual(
            "| total (1/2 succeeded) | 1/2 | 8 | 10 | 8000 | 80 | 32.3 | 1 |", lines[4]
        )

    def test_summary_header_names_model_and_skill(self) -> None:
        document = {
            "model": "provider/model",
            "started_at": "2026-10-26T10:00:00+00:00",
            "skill": {"path": "/skills/live-web", "revision": "abc123"},
            "results": RESULTS,
        }

        summary = render_summary(document)

        self.assertIn("Model: provider/model", summary)
        self.assertIn("/skills/live-web (abc123)", summary)
        self.assertIn("| Task | Success |", summary)


class PiCommandTests(unittest.TestCase):
    def test_restricts_pi_to_bash_and_the_named_skill(self) -> None:
        command = pi_command("provider/model", Path("/skills/live-web"), "do it")

        self.assertEqual(["pi", "-p", "--mode", "json"], command[:4])
        for flag in (
            "--no-session",
            "--no-skills",
            "--no-extensions",
            "--no-context-files",
            "--no-prompt-templates",
        ):
            self.assertIn(flag, command)
        self.assertEqual("/skills/live-web", command[command.index("--skill") + 1])
        self.assertEqual("bash", command[command.index("--tools") + 1])
        self.assertEqual("provider/model", command[command.index("--model") + 1])
        self.assertEqual("do it", command[-1])


if __name__ == "__main__":
    unittest.main()
