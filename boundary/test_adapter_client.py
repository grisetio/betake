from __future__ import annotations

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from typing import Any, Final

BOUNDARY: Final = Path(__file__).resolve().parent
CLIENT: Final = BOUNDARY / "adapter_client.py"
FAKE_ADAPTER: Final = BOUNDARY / "fake_adapter.py"
TOUR: Final = BOUNDARY / "adapter_sessions" / "tour"
REWRITE: Final = (
    "if the change is meant, rewrite the file from the repository root with "
    "devenv shell -- python boundary/adapter_client.py run "
    "boundary/adapter_sessions/tour/steps.jsonl -- python boundary/fake_adapter.py "
    "boundary/adapter_sessions/tour/fake.json --record "
    "boundary/adapter_sessions/tour/sent.jsonl "
    "> boundary/adapter_sessions/tour/expected.jsonl"
)
WELCOME: Final = (
    '{"type":"welcome","protocol":{"name":"betake-adapter","major":1,"minor":0},'
    '"engine":{"name":"fake","version":"0"},"capabilities":["core"]}\n'
)
STARTED: Final = (
    '{"type":"result","request_id":1,"operation":"start","status":"succeeded",'
    '"result":null}\n'
)
EXITED: Final = '{"type":"exit","code":0}\n'


def client(directory: Path, *arguments: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-I", str(CLIENT), *arguments],
        cwd=directory,
        capture_output=True,
        text=True,
        env={},
        timeout=60,
        check=False,
    )


def fake_adapter(*arguments: str) -> tuple[str, ...]:
    return ("--", sys.executable, "-I", str(FAKE_ADAPTER), *arguments)


class Scratch(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.directory = Path(directory.name)

    def write(self, name: str, text: str) -> None:
        (self.directory / name).write_text(text, encoding="utf-8")

    def session(
        self, script: dict[str, Any], steps: list[dict[str, Any]], *options: str
    ) -> subprocess.CompletedProcess[str]:
        self.write("fake.json", json.dumps(script))
        self.write("steps.jsonl", "".join(json.dumps(step) + "\n" for step in steps))
        return client(
            self.directory,
            "run",
            *options,
            "steps.jsonl",
            *fake_adapter("fake.json", "--record", "sent.jsonl"),
        )

    def assert_outcome(
        self,
        finished: subprocess.CompletedProcess[str],
        stdout: str,
        stderr: str,
        code: int,
    ) -> None:
        self.assertEqual(
            (finished.stdout, finished.stderr, finished.returncode),
            (stdout, stderr, code),
        )

    def sent(self) -> list[Any]:
        record = (self.directory / "sent.jsonl").read_text(encoding="utf-8")
        return [json.loads(line)["received"] for line in record.splitlines()]


class RunTests(Scratch):
    def test_a_request_an_event_an_attachment_a_cancel_and_a_stream(self) -> None:
        finished = client(
            TOUR,
            "run",
            "steps.jsonl",
            *fake_adapter("fake.json", "--record", str(self.directory / "sent.jsonl")),
        )

        self.assertEqual((finished.returncode, finished.stderr), (0, ""))
        self.assertEqual(
            (TOUR / "expected.jsonl").read_text(encoding="utf-8"),
            finished.stdout,
            REWRITE,
        )
        self.assertEqual(
            (TOUR / "sent.jsonl").read_text(encoding="utf-8"),
            (self.directory / "sent.jsonl").read_text(encoding="utf-8"),
            REWRITE,
        )

    def test_closing_early_leaves_the_request_in_flight_unanswered(self) -> None:
        finished = self.session(
            {"replies": [{"operation": "settle", "await_cancel": True}]},
            [
                {
                    "request": "settle",
                    "arguments": {"tab_id": "t", "quiet_ms": 1, "timeout_ms": 2},
                    "wait": False,
                },
                {"close": True},
            ],
        )

        self.assert_outcome(finished, WELCOME + EXITED, "", 0)
        self.assertEqual(
            [message["type"] for message in self.sent()], ["hello", "request"]
        )

    def test_a_wait_the_adapter_never_meets_names_its_step(self) -> None:
        script = {"replies": [{"operation": "start", "result": None}]}
        awaited = {"await": {"event": "page_closed", "data": {"tab_id": "t"}}}
        passed_on = {
            "request": "get_title",
            "arguments": {"tab_id": {"$result": 1, "path": ["tab_id"]}},
        }
        problems = {
            "0.2 s passed without a matching page_closed event; --timeout sets the wait": awaited,
            "the result of request 1 has no tab_id": passed_on,
        }
        for problem, step in problems.items():
            with self.subTest(step=step):
                finished = self.session(
                    script, [{"request": "start"}, step], "--timeout", "0.2"
                )
                self.assert_outcome(
                    finished,
                    WELCOME + STARTED + EXITED,
                    f"steps.jsonl:2: {problem}\n",
                    1,
                )

    def test_an_adapter_that_exits_without_answering_is_shown_with_its_code(
        self,
    ) -> None:
        finished = self.session(
            {"replies": [{"operation": "start", "exit": 3}]}, [{"request": "start"}]
        )

        self.assert_outcome(
            finished,
            WELCOME + '{"type":"exit","code":3}\n',
            "steps.jsonl:1: the adapter wrote no more messages before the result of "
            "request 1\n",
            1,
        )

    def test_output_that_is_no_message_is_shown_as_malformed(self) -> None:
        self.write("steps.jsonl", "")
        writes_a_list = (
            "import sys; sys.stdout.write('\\0\\0\\0\\2[]'); sys.stdout.flush(); "
            "sys.stdin.read()"
        )

        finished = client(
            self.directory,
            "run",
            "steps.jsonl",
            "--",
            sys.executable,
            "-Ic",
            writes_a_list,
        )

        self.assert_outcome(
            finished,
            '{"type":"malformed","detail":"a frame is not a JSON object"}\n' + EXITED,
            "steps.jsonl: the adapter wrote no more messages before an answer to "
            "hello\nthe adapter's output stopped being messages\n",
            1,
        )

    def test_a_step_the_client_cannot_perform_is_refused_before_it_starts(self) -> None:
        problems = {
            '{"await": {"result": 1}}': "await names a request above this line, "
            "counted from 1",
            '{"request": "start", "argument": {}}': "a request step has no member "
            "argument",
            '{"request": "start", "cancel": 1}': "a step has exactly one of hello, "
            "request, cancel, await, send, close",
            "start": "a step is one JSON object",
        }
        for step, problem in problems.items():
            with self.subTest(step=step):
                self.write("steps.jsonl", step + "\n")
                finished = client(
                    self.directory, "run", "steps.jsonl", "--", "/nonexistent"
                )
                self.assert_outcome(finished, "", f"steps.jsonl:1: {problem}\n", 2)


class DiffTests(Scratch):
    def test_the_first_difference_left_after_dropping_named_fields(self) -> None:
        expected = (TOUR / "expected.jsonl").read_text(encoding="utf-8")
        self.write("left.jsonl", expected)
        self.write(
            "right.jsonl",
            '{"type":"event","event":"network_request_started","data":{}}\n'
            + expected.replace('"version":"1"', '"version":"2"').replace(
                '"title":"Example"', '"title":"Exemple"'
            ),
        )
        self.write("short.jsonl", "".join(expected.splitlines(keepends=True)[:-1]))
        both = ("left.jsonl", "right.jsonl", "--drop", "version")
        skip = ("--skip-event", "network_request_started")
        title = 'left.jsonl:4 and right.jsonl:5 differ at result.title\n- "Example"\n+ "Exemple"\n'
        event = (
            'left.jsonl:1 and right.jsonl:1 differ at type\n- "welcome"\n+ "event"\n'
        )
        ended = 'short.jsonl ends before left.jsonl:14\n+ {"type":"exit","code":0}\n'
        outcomes = {
            (*both, *skip): (title, 1),
            (*both, "--drop", "title", *skip): ("no difference in 14 lines\n", 0),
            (*both, "--drop", "title"): (event, 1),
            ("short.jsonl", "left.jsonl"): (ended, 1),
        }
        for arguments, (stdout, code) in outcomes.items():
            with self.subTest(arguments=arguments):
                self.assert_outcome(
                    client(self.directory, "diff", *arguments), stdout, "", code
                )


if __name__ == "__main__":
    unittest.main()
