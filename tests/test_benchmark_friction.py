from __future__ import annotations

import json
import unittest

from benchmark.claude_stream import parse_claude_events
from benchmark.friction import Friction, measure_friction, pipelines
from benchmark.pi_stream import parse_events

STATE_CHANGED = (
    "browser_state_changed: the tab changed during its handoff; re-observe before "
    "acting\nTry:\n  betake get url\n  betake snapshot\n"
)
STALE = "stale_ref: ref is stale\nTry:\n  betake snapshot\n"


def claude_transcript(*exchanges: tuple[str, str]) -> list[str]:
    lines = [json.dumps({"type": "system", "subtype": "init", "model": "m"})]
    for index, (command, output) in enumerate(exchanges):
        call_id = f"c{index}"
        lines.append(
            json.dumps(
                {
                    "type": "assistant",
                    "message": {
                        "id": f"m{index}",
                        "content": [
                            {
                                "type": "tool_use",
                                "id": call_id,
                                "name": "Bash",
                                "input": {"command": command},
                            }
                        ],
                    },
                }
            )
        )
        lines.append(
            json.dumps(
                {
                    "type": "user",
                    "message": {
                        "content": [
                            {
                                "type": "tool_result",
                                "tool_use_id": call_id,
                                "content": output,
                            }
                        ]
                    },
                }
            )
        )
    return lines


def friction(*exchanges: tuple[str, str]) -> Friction:
    return measure_friction(parse_claude_events(claude_transcript(*exchanges)).calls)


class RefusalTests(unittest.TestCase):
    def test_counts_each_browser_state_changed_refusal_the_agent_saw(self) -> None:
        measured = friction(
            ("betake click @e2", STATE_CHANGED),
            ("betake fill @e3 x; betake press Enter", STATE_CHANGED * 2),
            ("betake read", "Inbox"),
        )

        self.assertEqual(3, measured.refused_browser_state_changed)
        self.assertEqual(0, measured.refused_stale_ref)

    def test_counts_stale_ref_in_text_and_json_output(self) -> None:
        measured = friction(
            ("betake click @e4", STALE),
            (
                "betake --json click @e5",
                '{"status":"failed","error":{"code":"stale_ref","detail":"x"}}',
            ),
        )

        self.assertEqual(2, measured.refused_stale_ref)

    def test_a_code_named_inside_page_text_is_not_a_refusal(self) -> None:
        measured = friction(("betake read", "Docs: the stale_ref: error means"))

        self.assertEqual(0, measured.refused_stale_ref)

    def test_pi_transcripts_carry_their_output_to_the_measures(self) -> None:
        events = [
            {
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": [
                        {
                            "type": "toolCall",
                            "name": "bash",
                            "id": "t1",
                            "arguments": {"command": "betake click @e1"},
                        }
                    ],
                },
            },
            {
                "type": "tool_execution_end",
                "toolCallId": "t1",
                "result": {"content": [{"type": "text", "text": STATE_CHANGED}]},
            },
        ]

        calls = parse_events(json.dumps(event) for event in events).calls

        self.assertEqual(1, measure_friction(calls).refused_browser_state_changed)


class OutputHandlingTests(unittest.TestCase):
    def test_counts_calls_that_discard_betake_stderr(self) -> None:
        measured = friction(
            ("betake click @e2 2>/dev/null", ""),
            ("betake read &>/dev/null", ""),
            ("betake read >/dev/null 2>&1", ""),
            ("betake read 2>&1", "Inbox"),
            ("ls missing 2>/dev/null; betake read", "Inbox"),
        )

        self.assertEqual(3, measured.stderr_discarded)

    def test_counts_calls_that_cut_betake_output_with_tail_or_head(self) -> None:
        measured = friction(
            ("betake snapshot 2>&1 | tail -20", ""),
            ("betake read | head -n 5", ""),
            ("head -3 notes.txt; betake read", ""),
            ("betake read | grep Download", ""),
        )

        self.assertEqual(2, measured.output_cut)

    def test_quoted_separators_do_not_split_a_betake_call(self) -> None:
        found = pipelines("betake fill @e1 'a | tail; b' && betake read")

        self.assertEqual(2, len(found))
        self.assertEqual(1, len(found[0]))


class WaitingTests(unittest.TestCase):
    def test_counts_sleeps_and_download_listings_between_betake_calls(self) -> None:
        measured = friction(
            ("sleep 1", ""),
            ("betake click @e9", "no interactive changes"),
            ("sleep 6 && ls -la /tmp/x/data/downloads/", ""),
            ("sleep 2; find ~/Downloads -name '*.zip'", ""),
            ("betake click @e10", "downloaded: a.zip"),
            ("sleep 3", ""),
        )

        self.assertEqual(2, measured.sleeps_between)
        self.assertEqual(2, measured.download_listings_between)

    def test_a_listing_of_another_folder_is_not_a_download_wait(self) -> None:
        measured = friction(
            ("betake read", ""),
            ("ls /tmp/work", ""),
            ("betake read", ""),
        )

        self.assertEqual(0, measured.download_listings_between)


class ActionTests(unittest.TestCase):
    def test_counts_point_clicks_snapshots_and_every_betake_call(self) -> None:
        measured = friction(
            ("betake click --at 120,340", "clicked"),
            ("betake click @e3 --at=4,5 && betake back", ""),
            ("betake snapshot -i", ""),
            ("BETAKE_SESSION=x betake --json snapshot", ""),
            ("betake click @e4", ""),
            ("echo betake snapshot", ""),
        )

        self.assertEqual(2, measured.point_clicks)
        self.assertEqual(2, measured.snapshots)
        self.assertEqual(6, measured.betake_calls)

    def test_counts_betake_wait_calls(self) -> None:
        measured = friction(
            ('betake wait --text "attachments.zip" --timeout 60s', "wait_timeout: x"),
            ("betake wait 2>&1; sleep 3; betake read", ""),
            ("echo betake wait", ""),
        )

        self.assertEqual(2, measured.waits)

    def test_counts_betake_logs_calls(self) -> None:
        measured = friction(
            ("betake logs --since 2m | head -20", ""),
            ("betake logs export --failed > out.jsonl", ""),
            ("betake --json logs --full; betake read", ""),
            ("grep logs notes.txt", ""),
        )

        self.assertEqual(3, measured.log_reads)

    def test_a_run_without_betake_has_no_friction(self) -> None:
        self.assertEqual(Friction(), friction(("ls", "")))


if __name__ == "__main__":
    unittest.main()
