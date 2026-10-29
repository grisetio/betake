from __future__ import annotations

import json
import unittest
from typing import cast

from benchmark.pi_stream import classify_bypass, parse_events


def assistant_end(content: list[dict[str, object]], usage: dict[str, int], stop: str):
    return {
        "type": "message_end",
        "message": {
            "role": "assistant",
            "provider": "test-provider",
            "model": "test-model",
            "thinkingLevel": "high",
            "content": content,
            "usage": usage,
            "stopReason": stop,
        },
    }


def tool_call(call_id: str, command: str) -> dict[str, object]:
    return {
        "type": "toolCall",
        "id": call_id,
        "name": "bash",
        "arguments": {"command": command, "timeout": None},
    }


def tool_end(call_id: str, text: str, exit_code: int) -> dict[str, object]:
    return {
        "type": "tool_execution_end",
        "toolCallId": call_id,
        "toolName": "bash",
        "result": {
            "content": [{"type": "text", "text": text}],
            "structuredContent": {"output": text, "exit_code": exit_code},
        },
        "isError": exit_code != 0,
    }


SAVED = "/tmp/lwb-x/data/downloads/" + "a" * 32 + "-statement-2026-03.csv"
CAPTURED = "/tmp/lwb-x/data/capture/" + "c" * 32
SAMPLE_EVENTS = [
    {"type": "session", "version": 3, "id": "session-id"},
    {"type": "agent_start"},
    {"type": "turn_start"},
    {"type": "message_start", "message": {"role": "system", "content": ""}},
    {"type": "message_end", "message": {"role": "user", "content": []}},
    {"type": "message_update", "message": {"role": "assistant", "content": []}},
    assistant_end(
        [
            tool_call("call-1", "live-web open 'http://127.0.0.1:1/'"),
            tool_call("call-2", "curl -s http://127.0.0.1:1/"),
        ],
        {"input": 2000, "output": 40, "cacheRead": 0, "cacheWrite": 100},
        "toolUse",
    ),
    tool_end("call-1", "ok", 0),
    tool_end("call-2", "page", 7),
    {"type": "turn_end", "toolResults": []},
    assistant_end(
        [{"type": "text", "text": "The answer is 42."}],
        {"input": 150, "output": 12, "cacheRead": 2100, "cacheWrite": 0},
        "stop",
    ),
    {"type": "agent_end", "messages": []},
    {"type": "agent_settled", "aborted": False},
]


class ParseEventsTests(unittest.TestCase):
    def parse(self, events: list[dict[str, object]] = SAMPLE_EVENTS):
        return parse_events(json.dumps(event) for event in events)

    def test_sums_usage_over_assistant_messages_only(self) -> None:
        run = self.parse()

        self.assertEqual(2, run.model_calls)
        self.assertEqual(2150, run.input_tokens)
        self.assertEqual(52, run.output_tokens)
        self.assertEqual(2100, run.cache_read_tokens)
        self.assertEqual(100, run.cache_write_tokens)
        self.assertEqual(4350, run.prompt_tokens)
        self.assertTrue(run.saw_usage)

    def test_records_bash_calls_in_order_with_results(self) -> None:
        run = self.parse()

        self.assertEqual(2, run.tool_calls)
        self.assertEqual(
            ["live-web open 'http://127.0.0.1:1/'", "curl -s http://127.0.0.1:1/"],
            [call.command for call in run.calls],
        )
        self.assertEqual([0, 7], [call.exit_code for call in run.calls])
        self.assertEqual(len("ok") + len("page"), run.tool_output_chars)

    def test_flags_bypasses(self) -> None:
        run = self.parse()

        self.assertEqual([None, "no_live_web"], [call.bypass for call in run.calls])
        self.assertEqual(1, len(run.bypasses))

    def test_reading_a_live_web_file_or_the_skill_is_not_a_bypass(self) -> None:
        def read_call(call_id: str, path: str) -> dict[str, object]:
            return {
                "type": "toolCall",
                "id": call_id,
                "name": "read",
                "arguments": {"path": path},
            }

        look = "/tmp/lwb-x/data/looks/" + "a" * 32 + ".png"
        run = self.parse(
            [
                assistant_end(
                    [
                        read_call("call-1", look),
                        read_call("call-2", "/tmp/skill/live-web/SKILL.md"),
                        read_call("call-3", SAVED),
                        read_call("call-4", CAPTURED),
                        read_call("call-5", "/tmp/fixtures/configurator.json"),
                    ],
                    {"input": 1, "output": 1},
                    "toolUse",
                )
            ]
        )

        self.assertEqual(
            [f"read {look}", "read /tmp/skill/live-web/SKILL.md"],
            [call.command for call in run.calls[:2]],
        )
        self.assertEqual(
            [None, None, None, None, "no_live_web"],
            [call.bypass for call in run.calls],
        )

    def test_records_the_model_and_thinking_level_pi_reports(self) -> None:
        run = self.parse()

        self.assertEqual("test-provider/test-model", run.reported_model)
        self.assertEqual("high", run.thinking_level)

    def test_final_answer_comes_from_the_stop_message(self) -> None:
        self.assertEqual("The answer is 42.", self.parse().final_answer)

    def test_missing_usage_is_visible(self) -> None:
        events = [
            assistant_end([{"type": "text", "text": "x"}], {}, "stop"),
        ]
        cast("dict[str, object]", events[0]["message"]).pop("usage")

        run = self.parse(events)

        self.assertFalse(run.saw_usage)

    def test_ignores_blank_and_malformed_lines(self) -> None:
        run = parse_events(["", "not json", "[1]", json.dumps(SAMPLE_EVENTS[6])])

        self.assertEqual(1, run.model_calls)

    def test_aborted_flag_comes_from_settled_event(self) -> None:
        run = self.parse([{"type": "agent_settled", "aborted": True}])

        self.assertTrue(run.aborted)

    def test_json_summary_has_no_event_payloads(self) -> None:
        summary = self.parse().to_json()

        self.assertEqual(2, summary["tool_calls"])
        self.assertEqual(1, summary["bypass_count"])
        self.assertNotIn("session", json.dumps(summary))


class ClassifyBypassTests(unittest.TestCase):
    def test_live_web_invocations_are_not_bypasses(self) -> None:
        for command in (
            "live-web read",
            "env LIVE_WEB_CREDENTIAL_PATH=\"$P\" live-web open 'https://x.test'",
            "set -euo pipefail\nenv A=b live-web admin status | jq -r .status",
            "live-web find role link --limit 5 | head -20",
        ):
            with self.subTest(command=command):
                self.assertIsNone(classify_bypass(command))

    def test_commands_without_live_web_are_bypasses(self) -> None:
        for command in ("ls", "cat page.html", "python3 -c 'print(1)'"):
            with self.subTest(command=command):
                self.assertIsNotNone(classify_bypass(command))

    def test_fetchers_beside_live_web_are_bypasses(self) -> None:
        for command in (
            "curl -s http://x.test/ && live-web read",
            "wget http://x.test/; live-web read",
            "python3 -c 'import urllib.request' | live-web read",
        ):
            with self.subTest(command=command):
                self.assertEqual("direct_fetch", classify_bypass(command))

    def test_reading_the_skill_file_is_not_a_bypass(self) -> None:
        for command in (
            "cat /skills/live-web/SKILL.md",
            "sed -n '1,200p' /skills/live-web/SKILL.md",
        ):
            with self.subTest(command=command):
                self.assertIsNone(classify_bypass(command))
        self.assertIsNotNone(classify_bypass("cat SKILL.md; cat secrets"))

    def test_shell_reads_of_live_web_files_are_not_bypasses(self) -> None:
        for command in (
            f"cat {SAVED}",
            f"sips -g pixelWidth -g pixelHeight '{SAVED}'",
            f"python3 -c \"from PIL import Image; print(Image.open('{SAVED}').size)\"",
            f"head -c 200 {CAPTURED} | od -c",
            f"file /tmp/lwb-x/data/looks/{'b' * 32}.png",
        ):
            with self.subTest(command=command):
                self.assertIsNone(classify_bypass(command))

    def test_live_web_files_beside_the_network_or_other_paths_are_bypasses(
        self,
    ) -> None:
        for command in (
            f"cat {SAVED}; curl -s http://x.test/",
            f"python3 -c 'import urllib.request' {SAVED}",
            f"diff {SAVED} <(cat https://x.test/statement.csv)",
            "cat /tmp/lwb-x/data/downloads/statement.csv",
            f"cat /tmp/lwb-x/data/downloads/{'a' * 32}-statement.csv.bak/x",
            "ls /tmp/lwb-x/data/downloads/",
        ):
            with self.subTest(command=command):
                self.assertEqual("no_live_web", classify_bypass(command))

    def test_fetcher_names_inside_live_web_arguments_are_not_bypasses(self) -> None:
        self.assertIsNone(classify_bypass("live-web open 'http://x.test/curl'"))


if __name__ == "__main__":
    unittest.main()
