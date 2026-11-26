from __future__ import annotations

import contextlib
import io
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from benchmark import cli
from benchmark.cli import write_generated_skill
from benchmark.friction import Friction
from benchmark.report import friction_table, markdown_table, render_summary
from benchmark.runner import pi_command, skill_revision


def result(task: str, success: bool, calls: int, seconds: float) -> dict[str, object]:
    return {
        "task": task,
        "success": success,
        "wall_seconds": seconds,
        "pi": {
            "tool_calls": calls,
            "model_calls": calls + 1,
            "prompt_tokens": 1000 * calls,
            "cache_read_tokens": 600 * calls,
            "output_tokens": 10 * calls,
            "bypass_count": 1 if not success else 0,
        },
    }


RESULTS = [result("alpha", True, 3, 12.34), result("beta", False, 5, 20.0)]


class ReportTests(unittest.TestCase):
    def test_table_has_a_row_per_task_and_a_total(self) -> None:
        lines = markdown_table(RESULTS).splitlines()

        self.assertEqual(5, len(lines))
        self.assertIn(
            "| alpha | yes | 3 | 4 | 3000 | 1800 | 30 | 12.3 | 0 | - |", lines[2]
        )
        self.assertIn(
            "| beta | no | 5 | 6 | 5000 | 3000 | 50 | 20.0 | 1 | - |", lines[3]
        )
        self.assertEqual(
            "| total (1/2 succeeded) | 1/2 | 8 | 10 | 8000 | 4800 | 80 | 32.3 | 1 | - |",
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
            "skill": {"path": "/skills/betake", "revision": "abc123"},
            "results": RESULTS,
        }

        summary = render_summary(document)

        self.assertIn("Model: provider/model", summary)
        self.assertIn("/skills/betake (abc123)", summary)
        self.assertIn("| Task | Success |", summary)


class FrictionTableTests(unittest.TestCase):
    def test_friction_shows_beside_the_broker_count_of_each_refusal(self) -> None:
        measured = {
            **RESULTS[0],
            "friction": Friction(
                betake_calls=40,
                refused_browser_state_changed=2,
                refused_stale_ref=1,
                stderr_discarded=3,
                output_cut=4,
                sleeps_between=5,
                download_listings_between=6,
                point_clicks=7,
                snapshots=8,
                waits=9,
                log_reads=10,
            ).to_json(),
            "trace": {"error_codes": {"browser_state_changed": 6, "stale_ref": 1}},
        }

        lines = friction_table([measured, RESULTS[1]]).splitlines()

        self.assertEqual(3, len(lines))
        self.assertEqual(
            "| alpha | yes | 40 | 2/6 | 1/1 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 12.3 |",
            lines[2],
        )

    def test_a_document_without_friction_has_no_friction_table(self) -> None:
        self.assertEqual("", friction_table(RESULTS))


class PiCommandTests(unittest.TestCase):
    def test_restricts_pi_to_bash_read_and_the_named_skill(self) -> None:
        command = pi_command("provider/model", Path("/skills/betake"), "do it")

        self.assertEqual(["pi", "-p", "--mode", "json"], command[:4])
        for flag in (
            "--no-session",
            "--no-skills",
            "--no-extensions",
            "--no-context-files",
            "--no-prompt-templates",
        ):
            self.assertIn(flag, command)
        self.assertEqual("/skills/betake", command[command.index("--skill") + 1])
        self.assertEqual("bash,read", command[command.index("--tools") + 1])
        self.assertEqual("provider/model", command[command.index("--model") + 1])
        self.assertEqual("do it", command[-1])


if __name__ == "__main__":
    unittest.main()


class SkillRevisionTests(unittest.TestCase):
    def test_a_skill_outside_git_records_the_generating_revision(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            revision = skill_revision(Path(directory))

        self.assertTrue(revision.startswith("generated at betake "))

    def test_the_default_skill_is_the_one_checked_in_for_every_binary(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            generated = Path(directory) / "skill.md"
            generated.write_text("---\nname: betake\n---\n", encoding="utf-8")

            skill_dir = write_generated_skill(Path(directory), generated)

            self.assertEqual("betake", skill_dir.name)
            self.assertEqual(
                generated.read_bytes(), (skill_dir / "SKILL.md").read_bytes()
            )
        self.assertEqual(
            Path(cli.__file__).resolve().parents[1] / "boundary" / "cli" / "skill.md",
            cli.GENERATED_SKILL,
        )

    def test_without_that_skill_one_line_asks_for_a_skill_directory(self) -> None:
        stderr = io.StringIO()
        with (
            mock.patch("benchmark.cli.GENERATED_SKILL", Path("/nowhere/skill.md")),
            contextlib.redirect_stderr(stderr),
        ):
            code = cli.main(["run", "--model", "m"])

        self.assertEqual(
            (2, "no generated skill at /nowhere/skill.md; pass --skill\n"),
            (code, stderr.getvalue()),
        )
