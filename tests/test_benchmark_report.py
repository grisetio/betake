from __future__ import annotations

import subprocess
import tempfile
import unittest
from pathlib import Path

from benchmark.report import markdown_table, render_summary
from benchmark.cli import write_generated_skill
from benchmark.runner import clean_look_shim, pi_command, skill_revision
from live_web.skill import render_skill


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
        self.assertIn("| alpha | yes | 3 | 4 | 3000 | 30 | 12.3 | 0 | - |", lines[2])
        self.assertIn("| beta | no | 5 | 6 | 5000 | 50 | 20.0 | 1 | - |", lines[3])
        self.assertEqual(
            "| total (1/2 succeeded) | 1/2 | 8 | 10 | 8000 | 80 | 32.3 | 1 | - |",
            lines[4],
        )

    def test_wrong_picks_are_shown_and_summed_where_counted(self) -> None:
        counted = [
            {**RESULTS[0], "wrong_picks": 2},
            {**RESULTS[1], "wrong_picks": None},
            {**RESULTS[0], "wrong_picks": 1},
        ]

        lines = markdown_table(counted).splitlines()

        self.assertEqual(
            ["2", "-", "1", "3"],
            [line.rstrip(" |").rsplit("| ", 1)[1] for line in lines[2:]],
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
    def test_restricts_pi_to_bash_read_and_the_named_skill(self) -> None:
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
        self.assertEqual("bash,read", command[command.index("--tools") + 1])
        self.assertEqual("provider/model", command[command.index("--model") + 1])
        self.assertEqual("do it", command[-1])


if __name__ == "__main__":
    unittest.main()


class CleanLookShimTests(unittest.TestCase):
    def test_only_look_gains_no_marks_and_only_once(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            real_dir = root / "real"
            real_dir.mkdir()
            real = real_dir / "live-web"
            real.write_text('#!/bin/sh\nprintf "%s\\n" "$@"\n', encoding="utf-8")
            real.chmod(0o755)
            shim_dir = root / "shim"
            shim_dir.mkdir()
            shim = clean_look_shim(shim_dir, real_dir) / "live-web"

            def run(*arguments: str) -> list[str]:
                completed = subprocess.run(
                    [str(shim), *arguments], capture_output=True, text=True, check=True
                )
                return completed.stdout.splitlines()

            self.assertEqual(["look", "@e1", "--no-marks"], run("look", "@e1"))
            self.assertEqual(["look", "--no-marks"], run("look", "--no-marks"))
            self.assertEqual(["find", "text", "look"], run("find", "text", "look"))


class SkillRevisionTests(unittest.TestCase):
    def test_a_skill_outside_git_records_the_generating_revision(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            revision = skill_revision(Path(directory))

        self.assertTrue(revision.startswith("generated at live-web "))

    def test_the_default_skill_is_the_generated_one(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            skill_dir = write_generated_skill(Path(directory))

            self.assertEqual("live-web", skill_dir.name)
            self.assertEqual(
                render_skill(), (skill_dir / "SKILL.md").read_text(encoding="utf-8")
            )
