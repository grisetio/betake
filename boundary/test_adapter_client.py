from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import time
import unittest
from collections.abc import Mapping
from pathlib import Path
from typing import Any, Final

from boundary import adapter_client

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
ADAPTER_PRELUDE: Final = """
import json, os, struct, subprocess, sys, time
def say(message):
    write(json.dumps(message, separators=(",", ":")))
def write(text):
    data = text.encode()
    sys.stdout.buffer.write(struct.pack(">I", len(data)) + data)
    sys.stdout.buffer.flush()
def hear():
    size = sys.stdin.buffer.read(4)
    return json.loads(sys.stdin.buffer.read(struct.unpack(">I", size)[0]))
def welcome(minor=0, capabilities=("core",)):
    say({"type": "welcome", "protocol": {"name": "betake-adapter", "major": 1,
        "minor": minor}, "engine": {"name": "fake", "version": "0"},
        "capabilities": list(capabilities)})
"""
STUCK_ON_HELLO: Final = (
    "steps.jsonl: the adapter wrote no more messages before an answer to hello\n"
)
NOT_MESSAGES: Final = "the adapter's output stopped being messages\n"


def client(
    directory: Path, *arguments: str, env: Mapping[str, str] | None = None
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-I", str(CLIENT), *arguments],
        cwd=directory,
        capture_output=True,
        text=True,
        env=dict(env or {}),
        timeout=60,
        check=False,
    )


def fake_adapter(*arguments: str) -> tuple[str, ...]:
    return ("--", sys.executable, "-I", str(FAKE_ADAPTER), *arguments)


def scripted_adapter(body: str) -> tuple[str, ...]:
    return ("--", sys.executable, "-Ic", ADAPTER_PRELUDE + body)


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

    def scripted(
        self,
        body: str,
        steps: list[dict[str, Any]],
        *options: str,
        env: Mapping[str, str] | None = None,
    ) -> subprocess.CompletedProcess[str]:
        self.write("steps.jsonl", "".join(json.dumps(step) + "\n" for step in steps))
        return client(
            self.directory,
            "run",
            *options,
            "steps.jsonl",
            *scripted_adapter(body),
            env=env,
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

    def test_checked_in_tabs_navigation_session_validates(self) -> None:
        steps = adapter_client.load_steps(
            BOUNDARY / "adapter_sessions" / "tabs-navigation" / "steps.jsonl"
        )
        self.assertGreater(len(steps), 0)

    def test_checked_in_observation_view_data_session_validates(self) -> None:
        steps = adapter_client.load_steps(
            BOUNDARY / "adapter_sessions" / "observation-view-data" / "steps.jsonl"
        )
        self.assertGreater(len(steps), 0)

    def test_checked_in_input_session_validates(self) -> None:
        steps = adapter_client.load_steps(
            BOUNDARY / "adapter_sessions" / "input" / "steps.jsonl"
        )
        self.assertGreater(len(steps), 0)

    def test_checked_in_dialogs_downloads_session_validates(self) -> None:
        steps = adapter_client.load_steps(
            BOUNDARY / "adapter_sessions" / "dialogs-downloads" / "steps.jsonl"
        )
        self.assertGreater(len(steps), 0)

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
            '{"type":"malformed","detail":"not_an_object: message is list, not an '
            'object"}\n' + EXITED,
            STUCK_ON_HELLO + NOT_MESSAGES,
            1,
        )

    def test_only_a_welcome_that_matches_the_offer_lets_steps_run(self) -> None:
        start = [{"request": "start"}]
        launched = (
            '{"type":"event","event":"launch_configuration",'
            '"data":{"configuration":null}}'
        )
        outcomes = {
            f"hear(); write({launched!r}); sys.stdin.read()": (
                '{"type":"malformed","detail":"the first message is event, not '
                'welcome or refused"}\n' + EXITED,
                STUCK_ON_HELLO + NOT_MESSAGES,
            ),
            "hear(); welcome(minor=5); sys.stdin.read()": (
                WELCOME.replace('"minor":0', '"minor":5') + EXITED,
                (
                    "steps.jsonl: the welcome chose major 1 minor 5, which the "
                    "offer does not hold, so no step ran\n"
                ),
            ),
        }
        for body, (stdout, stderr) in outcomes.items():
            with self.subTest(body=body):
                self.assert_outcome(self.scripted(body, start), stdout, stderr, 1)

        refused = self.session({"welcome": {"major": 2}}, start)

        self.assert_outcome(
            refused,
            '{"type":"refused","error":{"code":"incompatible_protocol",'
            '"detail":"the fake adapter speaks major 2"}}\n'
            '{"type":"exit","code":1}\n',
            "steps.jsonl: the adapter answered the offer with refused, so no step ran\n",
            1,
        )
        self.assertEqual([message["type"] for message in self.sent()], ["hello"])

        violated = self.session(
            {}, [{"hello": {"name": "other", "major": 1, "minors": [0]}}]
        )

        self.assert_outcome(
            violated,
            '{"type":"violation","reason":"invalid_handshake",'
            '"detail":"expected a hello for betake-adapter"}\n'
            '{"type":"exit","code":1}\n',
            "",
            0,
        )

    def test_a_result_the_codec_rejects_is_shown_as_malformed(self) -> None:
        answer = '{"type":"result","request_id":1,"status":"succeeded","result":null}'
        unanswered = (
            "steps.jsonl:1: the adapter wrote no more messages before the result "
            "of request 1\n"
        )
        cases = [
            (
                [answer.replace("null", 'null,"result":null')],
                "",
                "duplicate_key: duplicate object key 'result'",
                unanswered,
            ),
            (
                [answer.replace("null", 'null,"operation":"start"')],
                "",
                "invalid_message: result needs exactly request_id, status, result",
                unanswered,
            ),
            (
                [answer, answer],
                STARTED,
                "invalid_message: result for request 1, which is not pending",
                "",
            ),
        ]
        for payloads, shown, detail, stuck in cases:
            with self.subTest(payloads=payloads):
                finished = self.scripted(
                    "hear(); welcome(); hear()\n"
                    f"for payload in {payloads!r}: write(payload)\n"
                    "sys.stdin.read()",
                    [{"request": "start"}],
                )
                malformed = {"type": "malformed", "detail": detail}
                self.assert_outcome(
                    finished,
                    WELCOME
                    + shown
                    + json.dumps(malformed, separators=(",", ":"))
                    + "\n"
                    + EXITED,
                    stuck + NOT_MESSAGES,
                    1,
                )

    def test_an_adapter_that_stops_reading_is_killed_after_the_timeout(self) -> None:
        began = time.monotonic()

        finished = self.scripted(
            "hear(); welcome(); time.sleep(10)",
            [{"send": {"type": "sync"}, "attachments_hex": ["00" * (1 << 20)]}],
            "--timeout",
            "0.2",
        )

        self.assert_outcome(
            finished,
            WELCOME + '{"type":"exit","code":-9}\n',
            "steps.jsonl:1: the adapter read no input for 0.2 s, so it was killed; "
            "--timeout sets the wait\n",
            1,
        )
        self.assertLess(time.monotonic() - began, 8)

    def test_the_adapter_gets_fresh_directories_and_no_live_endpoint(self) -> None:
        live = {
            "BETAKE_SOCKET_PATH": "/live/broker.sock",
            "BETAKE_DATA_DIR": "/live/data",
            "BETAKE_RUNTIME_DIR": "/live/runtime",
            "BETAKE_SESSION": "live",
        }
        reports_its_environment = (
            "hear(); welcome()\n"
            "names = ['BETAKE_SOCKET_PATH', 'BETAKE_DATA_DIR', "
            "'BETAKE_RUNTIME_DIR', 'BETAKE_SESSION']\n"
            "seen = {name: os.environ.get(name) for name in names}\n"
            "seen['directories'] = [os.path.isdir(seen[name]) for name in "
            "names[1:3]]\n"
            "open('environment.json', 'w').write(json.dumps(seen))\n"
            "sys.stdin.read()"
        )

        isolated = self.scripted(reports_its_environment, [], env=live)
        seen = json.loads((self.directory / "environment.json").read_text())
        given = self.scripted(
            reports_its_environment,
            [],
            "--env",
            "BETAKE_DATA_DIR=/test/data",
            "--env",
            "BETAKE_SESSION=test",
            env=live,
        )
        chosen = json.loads((self.directory / "environment.json").read_text())

        self.assert_outcome(isolated, WELCOME + EXITED, "", 0)
        self.assertEqual(
            (seen["BETAKE_SOCKET_PATH"], seen["BETAKE_SESSION"], seen["directories"]),
            (None, None, [True, True]),
        )
        for name in ("BETAKE_DATA_DIR", "BETAKE_RUNTIME_DIR"):
            self.assertNotEqual(seen[name], live[name])
            self.assertFalse(Path(seen[name]).exists())
        self.assert_outcome(given, WELCOME + EXITED, "", 0)
        self.assertEqual(
            (chosen["BETAKE_DATA_DIR"], chosen["BETAKE_SESSION"]),
            ("/test/data", "test"),
        )

    def test_output_a_child_holds_open_after_its_adapter_exits_is_killed(
        self,
    ) -> None:
        finished = self.scripted(
            "hear(); welcome()\n"
            "child = subprocess.Popen([sys.executable, '-c', "
            "'import time; time.sleep(30)'], stdin=subprocess.DEVNULL, "
            "stderr=subprocess.DEVNULL)\n"
            "open('child', 'w').write(str(child.pid))\n"
            "sys.stdin.read()",
            [],
            "--timeout",
            "0.5",
        )

        self.assert_outcome(
            finished,
            WELCOME,
            "the adapter exited, but its output stayed open 0.5 s later, so every "
            "process it started was killed\n",
            1,
        )
        child = int((self.directory / "child").read_text())
        for _ in range(50):
            try:
                os.kill(child, 0)
            except ProcessLookupError:
                break
            time.sleep(0.1)
        else:
            self.fail(f"the adapter's child {child} still runs")

    def test_a_step_the_client_cannot_perform_is_refused_before_it_starts(self) -> None:
        problems = {
            '{"await": {"result": 1}}': "await names a request above this line, "
            "counted from 1",
            '{"request": "start", "argument": {}}': "a request step has no member "
            "argument",
            '{"request": "start", "cancel": 1}': "a step has exactly one of hello, "
            "request, cancel, await, send, close",
            "start": "a step is one JSON object",
            '{"request": "start", "deadline_ms": 0}': "deadline_ms is a positive "
            "integer",
            '{"request": "launch"}': "launch is no operation of the protocol; a "
            "send step writes it anyway",
            '{"request": "get_title", "arguments": {"tab_id": 1}}': "get_title."
            "tab_id must be a string; a send step writes it anyway",
        }
        for step, problem in problems.items():
            with self.subTest(step=step):
                self.write("steps.jsonl", step + "\n")
                finished = client(
                    self.directory, "run", "steps.jsonl", "--", "/nonexistent"
                )
                self.assert_outcome(finished, "", f"steps.jsonl:1: {problem}\n", 2)

    def test_a_request_for_an_undeclared_capability_is_not_sent(self) -> None:
        capture = {
            "request": "capture_view",
            "arguments": {
                "tab_id": "t",
                "target": None,
                "marks": [],
                "media": [],
                "region": None,
            },
        }

        finished = self.session({}, [capture])

        self.assert_outcome(
            finished,
            WELCOME + EXITED,
            "steps.jsonl:1: capture_view needs view, which the adapter did not "
            "declare; a send step writes it anyway\n",
            1,
        )
        self.assertEqual([message["type"] for message in self.sent()], ["hello"])

    def test_nothing_after_refused_or_a_violation_counts(self) -> None:
        launched = (
            '{"type":"event","event":"launch_configuration",'
            '"data":{"configuration":null}}'
        )
        refusal = (
            '{"type":"refused","error":{"code":"incompatible_protocol","detail":"no"}}'
        )
        violation = '{"type":"violation","reason":"invalid_message","detail":"no"}'

        refused = self.scripted(
            f"hear(); write({refusal!r}); write({launched!r}); sys.stdin.read()", []
        )
        violated = self.scripted(
            f"hear(); welcome(); hear(); write({violation!r}); write({launched!r})\n"
            "open('rest', 'wb').write(sys.stdin.buffer.read())",
            [
                {"send": {"type": "sync"}},
                {"await": {"event": "launch_configuration"}},
                {"send": {"type": "sync"}},
            ],
        )

        self.assert_outcome(
            refused,
            refusal
            + '\n{"type":"malformed","detail":"the adapter sent event after refused"}\n'
            + EXITED,
            NOT_MESSAGES,
            1,
        )
        self.assert_outcome(
            violated,
            WELCOME
            + violation
            + '\n{"type":"malformed","detail":"the adapter sent event after a '
            'violation"}\n' + EXITED,
            "steps.jsonl:2: the adapter sent a violation, which ends the session\n"
            + NOT_MESSAGES,
            1,
        )
        self.assertEqual((self.directory / "rest").read_bytes(), b"")

    def test_messages_before_a_malformed_frame_are_kept_however_they_arrive(
        self,
    ) -> None:
        frames = (
            f"frames = [{WELCOME.strip()!r}.encode(), b'[]']\n"
            "framed = [struct.pack('>I', len(data)) + data for data in frames]\n"
        )
        together = (
            "sys.stdout.buffer.write(b''.join(framed)); sys.stdout.buffer.flush()"
        )
        apart = (
            "for data in framed:\n"
            "    sys.stdout.buffer.write(data); sys.stdout.buffer.flush(); "
            "time.sleep(0.1)"
        )
        for writes in (together, apart):
            with self.subTest(writes=writes):
                finished = self.scripted(
                    f"hear()\n{frames}{writes}\nsys.stdin.read()", []
                )
                self.assert_outcome(
                    finished,
                    WELCOME
                    + '{"type":"malformed","detail":"not_an_object: message is list, '
                    'not an object"}\n' + EXITED,
                    NOT_MESSAGES,
                    1,
                )

    def test_a_request_id_is_tracked_once(self) -> None:
        answer = '{"type":"result","request_id":1,"status":"succeeded","result":null}'
        answers_every_request = (
            "hear(); welcome()\n"
            "while size := sys.stdin.buffer.read(4):\n"
            "    sys.stdin.buffer.read(struct.unpack('>I', size)[0])\n"
            f"    write({answer!r})"
        )
        raw_start = {
            "send": {
                "type": "request",
                "request_id": 1,
                "operation": "start",
                "deadline_ms": 1000,
                "arguments": {},
            }
        }
        outcomes = [
            (
                [{"request": "start"}, raw_start],
                (
                    '{"type":"malformed","detail":"invalid_message: result for '
                    'request 1, which is not pending"}\n'
                ),
                NOT_MESSAGES,
            ),
            (
                [raw_start, {"request": "start"}],
                "",
                "steps.jsonl:2: request id 1 is taken by a send step above\n",
            ),
        ]
        for steps, malformed, stderr in outcomes:
            with self.subTest(steps=steps):
                self.assert_outcome(
                    self.scripted(answers_every_request, steps),
                    WELCOME + STARTED + malformed + EXITED,
                    stderr,
                    1,
                )

    def test_an_attachment_over_the_frame_limit_is_refused_before_it_starts(
        self,
    ) -> None:
        upload = {
            "request": "upload",
            "arguments": {
                "tab_id": "t",
                "file": {"name": "big", "content": 0},
                "target": "e1",
            },
            "attachments_hex": ["00" * 5],
        }
        steps = self.directory / "steps.jsonl"
        steps.write_text(json.dumps(upload) + "\n", encoding="utf-8")

        with self.assertRaises(adapter_client.ScriptError) as refused:
            adapter_client.load_steps(steps, frame_limit=4)

        self.assertEqual(
            str(refused.exception),
            f"{steps}:1: attachment of 5 bytes exceeds the 4-byte limit; a send "
            "step writes it anyway",
        )

    def test_a_violation_while_arguments_resolve_stops_the_request(self) -> None:
        result = '{"type":"result","request_id":1,"status":"succeeded","result":null}'
        violation = '{"type":"violation","reason":"invalid_message","detail":"no"}'
        script = {
            "request": "run_page_script",
            "arguments": {
                "tab_id": "t",
                "script": "s",
                "argument": [{"$result": 1}, [0] * 200000],
            },
        }

        finished = self.scripted(
            "hear(); welcome(capabilities=['core', 'page_script']); hear()\n"
            "time.sleep(0.2)\n"
            "sys.stdout.buffer.write(b''.join(struct.pack('>I', len(data)) + data "
            f"for data in [{result!r}.encode(), {violation!r}.encode()]))\n"
            "sys.stdout.buffer.flush()\n"
            "open('rest', 'wb').write(sys.stdin.buffer.read())",
            [{"request": "start", "wait": False}, script],
        )

        self.assert_outcome(
            finished,
            WELCOME.replace('["core"]', '["core","page_script"]')
            + STARTED
            + violation
            + "\n"
            + EXITED,
            "steps.jsonl:2: the adapter sent a violation, which ends the session\n",
            1,
        )
        self.assertEqual((self.directory / "rest").read_bytes(), b"")

    def test_a_message_too_deep_to_decode_is_malformed(self) -> None:
        deep = (
            '{"type":"result","request_id":1,"status":"succeeded","result":'
            + "[" * 100000
            + "]" * 100000
            + "}"
        )

        finished = self.scripted(
            f"hear(); welcome(); hear(); write({deep!r}); sys.stdin.read()",
            [{"request": "start", "wait": False}],
        )

        self.assert_outcome(
            finished,
            WELCOME
            + '{"type":"malformed","detail":"a message nests too deeply to decode"}\n'
            + EXITED,
            NOT_MESSAGES,
            1,
        )

    def test_a_timeout_that_is_no_usable_wait_is_refused(self) -> None:
        self.write("steps.jsonl", "")
        for given in ("0", "-1", "nan", "inf", "1e9", "1e300", "soon"):
            with self.subTest(given=given):
                finished = client(
                    self.directory,
                    "run",
                    "--timeout",
                    given,
                    "steps.jsonl",
                    "--",
                    "/nonexistent",
                )
                self.assertEqual((finished.stdout, finished.returncode), ("", 2))
                self.assertTrue(
                    finished.stderr.endswith(
                        f"argument --timeout: {given} is not a number of seconds "
                        f"above 0 and at most {adapter_client.MAX_TIMEOUT_SECONDS:g}\n"
                    ),
                    finished.stderr,
                )

    def test_a_send_whose_operation_is_no_name_reaches_the_adapter(self) -> None:
        violation = '{"type":"violation","reason":"invalid_message","detail":"no"}'
        odd_request = {
            "type": "request",
            "request_id": 1,
            "operation": [],
            "deadline_ms": 1,
            "arguments": {},
        }

        finished = self.scripted(
            f"hear(); welcome(); hear(); write({violation!r}); sys.stdin.read()",
            [{"send": odd_request}],
        )

        self.assert_outcome(finished, WELCOME + violation + "\n" + EXITED, "", 0)

    def test_a_descendant_left_when_the_adapter_exits_is_killed(self) -> None:
        began = time.monotonic()

        finished = self.scripted(
            "hear(); welcome()\n"
            "child = subprocess.Popen([sys.executable, '-c', "
            "'import time; time.sleep(30)'], stdin=subprocess.DEVNULL, "
            "stdout=subprocess.DEVNULL)\n"
            "open('child', 'w').write(str(child.pid))",
            [],
            "--timeout",
            "5",
        )

        self.assert_outcome(finished, WELCOME + EXITED, "", 0)
        self.assertLess(time.monotonic() - began, 10)
        child = int((self.directory / "child").read_text())
        for _ in range(50):
            try:
                os.kill(child, 0)
            except ProcessLookupError:
                break
            time.sleep(0.1)
        else:
            self.fail(f"the adapter's child {child} still runs")

    def test_an_event_of_an_undeclared_capability_is_malformed(self) -> None:
        download = '{"type":"event","event":"download_started","data":{"tab_id":"t"}}'

        finished = self.scripted(
            f"hear(); welcome(); write({download!r}); sys.stdin.read()",
            [{"await": {"event": "download_started"}}],
        )

        self.assert_outcome(
            finished,
            WELCOME
            + '{"type":"malformed","detail":"the adapter sent download_started, '
            'which needs downloads, a capability it did not declare"}\n' + EXITED,
            "steps.jsonl:1: the adapter wrote no more messages before a matching "
            "download_started event\n" + NOT_MESSAGES,
            1,
        )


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

    def test_attachments_out_of_schema_order_differ(self) -> None:
        downloads = (
            '{"type":"result","request_id":1,"operation":"take_downloads",'
            '"status":"succeeded","result":['
            '{"name":"a","mime_type":"t","content":0,"failure":null},'
            '{"name":"b","mime_type":"t","content":1,"failure":null}],'
            '"attachments":[{"bytes":1,"sha256":"a"},{"bytes":2,"sha256":"b"}]}\n'
        )
        self.write("left.jsonl", downloads)
        self.write(
            "right.jsonl",
            downloads.replace('"content":0', '"content":2')
            .replace('"content":1', '"content":0')
            .replace('"content":2', '"content":1')
            .replace(
                '[{"bytes":1,"sha256":"a"},{"bytes":2,"sha256":"b"}]',
                '[{"bytes":2,"sha256":"b"},{"bytes":1,"sha256":"a"}]',
            ),
        )

        self.assert_outcome(
            client(self.directory, "diff", "left.jsonl", "right.jsonl"),
            "left.jsonl:1 and right.jsonl:1 differ at result[0].content\n- 0\n+ 1\n",
            "",
            1,
        )

    def test_a_line_separator_inside_a_string_stays_in_its_line(self) -> None:
        line = '{"type":"event","event":"x","data":{"text":"a\u2028b"}}\n'
        self.write("left.jsonl", line)
        self.write("right.jsonl", line)

        self.assert_outcome(
            client(self.directory, "diff", "left.jsonl", "right.jsonl"),
            "no difference in 1 lines\n",
            "",
            0,
        )

    def test_floats_compare_by_value_only_where_the_schema_types_them(self) -> None:
        captured = (TOUR / "expected.jsonl").read_text(encoding="utf-8").splitlines()[4]
        script = (
            '{"type":"result","request_id":1,"operation":"run_page_script",'
            '"status":"succeeded","result":0.0}\n'
        )
        self.write("left.jsonl", captured + "\n" + script)
        self.write(
            "right.jsonl",
            captured.replace('"origin":{"x":0.0', '"origin":{"x":0')
            + "\n"
            + script.replace("0.0", "0"),
        )

        self.assert_outcome(
            client(self.directory, "diff", "left.jsonl", "right.jsonl"),
            "left.jsonl:2 and right.jsonl:2 differ at result\n- 0.0\n+ 0\n",
            "",
            1,
        )

    def test_ignore_attachment_bytes_keeps_count_dimensions_and_marks(self) -> None:
        left_view = (
            '{"type":"result","request_id":1,"operation":"capture_view",'
            '"status":"succeeded","result":{"png":0,"width":800,"height":600,'
            '"marks":[{"x":10.0,"y":20.0,"width":30.0,"height":15.0}],'
            '"clickables":[],"origin":{"x":0.0,"y":0.0},"scroll":{"x":0.0,"y":0.0},'
            '"media":[]},"attachments":[{"bytes":1000,"sha256":"aaa"}]}\n'
        )
        right_same_shape = left_view.replace(
            '{"bytes":1000,"sha256":"aaa"}', '{"bytes":1024,"sha256":"bbb"}'
        )
        right_diff_width = right_same_shape.replace('"width":800', '"width":801')
        right_diff_count = left_view.replace(
            '[{"bytes":1000,"sha256":"aaa"}]',
            '[{"bytes":1000,"sha256":"aaa"},{"bytes":10,"sha256":"ccc"}]',
        )
        self.write("left.jsonl", left_view)
        self.write("same_shape.jsonl", right_same_shape)
        self.write("diff_width.jsonl", right_diff_width)
        self.write("diff_count.jsonl", right_diff_count)

        self.assert_outcome(
            client(self.directory, "diff", "left.jsonl", "same_shape.jsonl"),
            "left.jsonl:1 and same_shape.jsonl:1 differ at attachments[0].bytes\n"
            "- 1000\n+ 1024\n",
            "",
            1,
        )
        self.assert_outcome(
            client(
                self.directory,
                "diff",
                "--ignore-attachment-bytes",
                "left.jsonl",
                "same_shape.jsonl",
            ),
            "no difference in 1 lines\n",
            "",
            0,
        )
        self.assert_outcome(
            client(
                self.directory,
                "diff",
                "--ignore-attachment-bytes",
                "left.jsonl",
                "diff_width.jsonl",
            ),
            "left.jsonl:1 and diff_width.jsonl:1 differ at result.width\n"
            "- 800\n+ 801\n",
            "",
            1,
        )
        self.assert_outcome(
            client(
                self.directory,
                "diff",
                "--ignore-attachment-bytes",
                "left.jsonl",
                "diff_count.jsonl",
            ),
            "left.jsonl:1 and diff_count.jsonl:1 differ at attachments[1]\n"
            "- absent\n+ {}\n",
            "",
            1,
        )


if __name__ == "__main__":
    unittest.main()
