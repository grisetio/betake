from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

from benchmark.claude_stream import parse_claude_events
from benchmark.runner import (
    claude_command,
    install_project_skill,
    without_claude_session,
)


def line(event: dict[str, object]) -> str:
    return json.dumps(event)


def assistant(message_id: str, *blocks: dict[str, object]) -> str:
    return line(
        {"type": "assistant", "message": {"id": message_id, "content": list(blocks)}}
    )


def tool_use(call_id: str, name: str, **arguments: object) -> dict[str, object]:
    return {"type": "tool_use", "id": call_id, "name": name, "input": arguments}


def tool_result(call_id: str, content: object, *, error: bool = False) -> str:
    return line(
        {
            "type": "user",
            "message": {
                "content": [
                    {
                        "type": "tool_result",
                        "tool_use_id": call_id,
                        "content": content,
                        "is_error": error,
                    }
                ]
            },
        }
    )


TRANSCRIPT = [
    line({"type": "system", "subtype": "init", "model": "claude-opus-5-5"}),
    assistant("m1", {"type": "thinking", "thinking": ""}),
    assistant("m1", tool_use("c0", "Skill", skill="live-web")),
    tool_result("c0", "Launching skill: live-web"),
    assistant(
        "m1", tool_use("c1", "Read", file_path="/w/.claude/skills/live-web/SKILL.md")
    ),
    tool_result("c1", "skill text"),
    assistant(
        "m2", tool_use("c2", "Bash", command="live-web look", description="look")
    ),
    tool_result("c2", [{"type": "text", "text": "/d/looks/" + "a" * 32 + ".png"}]),
    assistant("m3", tool_use("c3", "Read", file_path="/d/looks/" + "a" * 32 + ".png")),
    tool_result("c3", [{"type": "image"}]),
    assistant("m4", tool_use("c4", "Bash", command="curl http://127.0.0.1/palette")),
    tool_result("c4", "denied", error=True),
    assistant("m5", {"type": "text", "text": "Saved as REF-1."}),
    "not json",
    line(
        {
            "type": "result",
            "result": "Saved as REF-1.",
            "is_error": False,
            "usage": {
                "input_tokens": 6,
                "cache_read_input_tokens": 1000,
                "cache_creation_input_tokens": 200,
                "output_tokens": 50,
            },
        }
    ),
]


class ClaudeStreamTests(unittest.TestCase):
    def test_counts_messages_tools_usage_and_the_final_answer(self) -> None:
        run = parse_claude_events(TRANSCRIPT)

        self.assertEqual("anthropic/claude-opus-5-5", run.reported_model)
        self.assertEqual(5, run.model_calls)
        self.assertEqual(1206, run.prompt_tokens)
        self.assertEqual(50, run.output_tokens)
        self.assertTrue(run.saw_usage)
        self.assertFalse(run.aborted)
        self.assertEqual("Saved as REF-1.", run.final_answer)
        self.assertEqual(
            [
                ("skill live-web", None, 25, None),
                ("read /w/.claude/skills/live-web/SKILL.md", None, 10, None),
                ("live-web look", None, 45, None),
                ("read /d/looks/" + "a" * 32 + ".png", None, 0, None),
                ("curl http://127.0.0.1/palette", 1, 6, "no_live_web"),
            ],
            [(c.command, c.exit_code, c.output_chars, c.bypass) for c in run.calls],
        )

    def test_a_run_without_a_result_event_has_no_usage(self) -> None:
        self.assertFalse(parse_claude_events(TRANSCRIPT[:-1]).saw_usage)


class ClaudeCommandTests(unittest.TestCase):
    def test_restricts_claude_to_bash_read_and_project_settings_without_mcp(
        self,
    ) -> None:
        command = claude_command("claude-opus-5-5", "do it", "/bin/claude")

        self.assertEqual(["/bin/claude", "-p"], command[:2])
        self.assertEqual("Bash,Read,Skill", command[command.index("--tools") + 1])
        self.assertEqual("project", command[command.index("--setting-sources") + 1])
        self.assertEqual("stream-json", command[command.index("--output-format") + 1])
        self.assertIn("--strict-mcp-config", command)
        self.assertNotIn("--mcp-config", command)
        self.assertEqual("do it", command[-1])

    def test_the_skill_is_installed_as_a_project_skill(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            skill = root / "skills" / "live-web"
            skill.mkdir(parents=True)
            (skill / "SKILL.md").write_text("skill", encoding="utf-8")
            work = root / "work"
            work.mkdir()

            install_project_skill(skill, work)

            installed = work / ".claude" / "skills" / "live-web" / "SKILL.md"
            self.assertEqual("skill", installed.read_text(encoding="utf-8"))

    def test_the_parent_claude_session_is_not_inherited(self) -> None:
        self.assertEqual(
            {"PATH": "/bin", "HOME": "/h"},
            without_claude_session(
                {
                    "PATH": "/bin",
                    "HOME": "/h",
                    "CLAUDECODE": "1",
                    "CLAUDE_CODE_SESSION_ID": "x",
                }
            ),
        )


if __name__ == "__main__":
    unittest.main()
