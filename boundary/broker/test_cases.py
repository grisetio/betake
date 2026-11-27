from __future__ import annotations

import json
import os
import sys
import tempfile
import unittest
from collections.abc import Iterator
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import ClassVar, Final
from unittest import mock

from .adapter import ASKED
from .cases import (
    CASE_FILE,
    CASES_DIRECTORY,
    DEFAULT_TIMEOUT_SECONDS,
    Case,
    CaseError,
    Closed,
    Exit,
    Files,
    Output,
    Receive,
    Send,
    Step,
    canonical,
    case_names,
    load,
    relative,
)
from .run import (
    BINARY_VARIABLE,
    Outcome,
    Places,
    asked,
    binary,
    differences,
    environment,
    failure,
    run,
)

__unittest = True

RECORD_COMMAND: Final = "devenv shell -- uv run python -m boundary.broker.record"
RUST_CASES: Final = CASES_DIRECTORY.parent / "rust-cases"
WORKERS: Final = 8


def _outcome(name: str, executable: Path) -> Outcome | CaseError:
    try:
        return run(load(name), executable)
    except CaseError as error:
        return error


def _test_name(case: str) -> str:
    return f"test_{case.replace('-', '_')}"


class BrokerCases(unittest.TestCase):
    executable: ClassVar[Path]
    outcomes: ClassVar[dict[str, Outcome | CaseError]]
    selected: ClassVar[tuple[str, ...] | None] = None

    @classmethod
    def setUpClass(cls) -> None:
        cls.executable = binary()
        names = case_names() if cls.selected is None else list(cls.selected)
        configured = os.environ.get("BETAKE_BOUNDARY_WORKERS")
        workers = (
            max(1, int(configured))
            if configured and configured.isdigit()
            else min(WORKERS, os.cpu_count() or 4)
        )
        with ThreadPoolExecutor(max_workers=workers) as pool:
            cls.outcomes = dict(
                zip(
                    names,
                    pool.map(lambda name: _outcome(name, cls.executable), names),
                    strict=True,
                )
            )

    def check_case(self, name: str) -> None:
        outcome = self.outcomes[name]
        if isinstance(outcome, CaseError):
            self.fail(str(outcome))
        problem = failure(load(name), outcome, self.executable)
        if problem is not None:
            self.fail(problem)


def _case_test(name: str):
    def test(self: BrokerCases) -> None:
        self.check_case(name)

    return test


for _name in case_names():
    setattr(BrokerCases, _test_name(_name), _case_test(_name))


def _tests(suite: unittest.TestSuite) -> Iterator[unittest.TestCase]:
    for test in suite:
        if isinstance(test, unittest.TestSuite):
            yield from _tests(test)
        else:
            yield test


def load_tests(
    loader: unittest.TestLoader, tests: unittest.TestSuite, pattern: str | None
) -> unittest.TestSuite:
    chosen = {
        test.id().rpartition(".")[2]
        for test in _tests(tests)
        if isinstance(test, BrokerCases)
    }
    BrokerCases.selected = tuple(
        name for name in case_names() if _test_name(name) in chosen
    )
    return tests


class EnvironmentTests(unittest.TestCase):
    def test_the_broker_sees_only_the_case_places(self) -> None:
        places = Places(Path("/nonexistent/scratch"))
        inherited = {
            "BETAKE_SOCKET_PATH": "/real/broker.sock",
            "BETAKE_DATA_DIR": "/real/data",
            "BETAKE_SESSION": "real",
        }
        with mock.patch.dict(os.environ, inherited):
            built = environment(places)
        self.assertEqual(
            {
                "PATH": "/usr/bin:/bin",
                "HOME": "/nonexistent/scratch/home",
                "BETAKE_DATA_DIR": "/nonexistent/scratch/data",
                "BETAKE_RUNTIME_DIR": "/nonexistent/scratch/runtime",
                "BETAKE_SOCKET_PATH": "/nonexistent/scratch/run/broker.sock",
                "BETAKE_FIREFOX_PATCHED_BROWSER_DIR": "/nonexistent/scratch/browser",
            },
            built,
        )

    def test_a_case_sets_and_unsets_betake_variables(self) -> None:
        places = Places(Path("/nonexistent/scratch"))
        built = environment(
            places,
            changes={
                "BETAKE_SOCKET_PATH": None,
                "BETAKE_BROKER_ENGINE": "<root>/engine",
            },
        )
        self.assertNotIn("BETAKE_SOCKET_PATH", built)
        self.assertEqual("/nonexistent/scratch/engine", built["BETAKE_BROKER_ENGINE"])

    def test_a_relative_binary_is_taken_from_where_the_runner_started(self) -> None:
        with mock.patch.dict(
            os.environ, {BINARY_VARIABLE: "target/debug/betake-broker"}
        ):
            self.assertEqual(Path.cwd() / "target/debug/betake-broker", binary())


STAND_IN: Final = """
import os, signal, socket, sys, time
path = os.environ["BETAKE_SOCKET_PATH"]
os.makedirs(os.path.dirname(path), mode=0o700)
signal.signal(signal.SIGTERM, lambda number, frame: sys.exit(0))
server = socket.socket(socket.AF_UNIX)
server.bind(path)
server.listen()
time.sleep({pause})
os.chmod(path, 0o600)
while True:
    connection, _ = server.accept()
    frame = connection.recv(65536)
    if frame:
        connection.sendall(frame)
        if {exit_status} is not None:
            os._exit({exit_status})
    else:
        connection.sendall({greeting!r})
        time.sleep({linger})
    connection.close()
"""
SOCKET_REPLACER: Final = """
import os, socket, sys
path = os.environ["BETAKE_SOCKET_PATH"]
if {replace}:
    os.unlink(path)
    socket.socket(socket.AF_UNIX).bind(path)
    os.chmod(path, 0o600)
sys.exit(1)
"""
REFUSER: Final = """
import sys
print(sys.argv[1:], file=sys.stderr)
sys.exit(1)
"""
STAND_IN_PAUSE_SECONDS: Final = 2.0
STAND_IN_LINGER_SECONDS: Final = 1.2
STAND_IN_READY_SECONDS: Final = 6.0
STAND_IN_HANG_SECONDS: Final = 3600.0
HELLO: Final = {"type": "hello"}
STARTED_TREE: Final = {
    "home": "directory 0700",
    "run": "directory 0700",
    "run/broker.sock": "socket 0600",
}


def _stand_in_differences(
    steps: tuple[Step, ...],
    *,
    pause: float = 0.0,
    exit_status: int | None = None,
    linger: float = 0.0,
    greeting: bytes = b"",
) -> list[str]:
    case = Case(
        "stand-in", CASES_DIRECTORY, False, (), {}, steps, DEFAULT_TIMEOUT_SECONDS
    )
    return _differences_from(
        case,
        STAND_IN.format(
            pause=pause, exit_status=exit_status, linger=linger, greeting=greeting
        ),
    )


def _differences_from(case: Case, source: str) -> list[str]:
    with tempfile.TemporaryDirectory() as scratch:
        stand_in = Path(scratch) / "betake-broker"
        stand_in.write_text(f"#!{sys.executable}\n" + source)
        stand_in.chmod(0o755)
        return differences(case, run(case, stand_in))


class StandInTests(unittest.TestCase):
    def test_the_stand_in_passes_when_it_does_what_the_steps_expect(self) -> None:
        self.assertEqual(
            [],
            _stand_in_differences((Send("a", HELLO), Receive("a", HELLO), Closed("a"))),
        )

    def test_a_broker_that_exits_on_its_own_after_the_last_step_fails(
        self,
    ) -> None:
        expected = (
            "the broker exited with 3 before the runner stopped it, "
            "and no exit step expects it"
        )
        self.assertEqual(
            [expected],
            _stand_in_differences(
                (
                    Send("a", HELLO),
                    Receive("a", HELLO),
                    Closed("a"),
                    Files(STARTED_TREE),
                ),
                exit_status=3,
            ),
        )

    def test_a_broker_that_exits_0_on_its_own_fails(self) -> None:
        self.assertEqual(
            [
                (
                    "the broker exited with 0 before the runner stopped it, "
                    "and no exit step expects it"
                )
            ],
            _stand_in_differences(
                (Send("a", HELLO), Receive("a", HELLO), Closed("a")), exit_status=0
            ),
        )

    def test_files_are_compared_once_the_broker_answers_not_once_it_listens(
        self,
    ) -> None:
        self.assertEqual(
            [],
            _stand_in_differences((Files(STARTED_TREE),), pause=STAND_IN_PAUSE_SECONDS),
        )

    def test_a_broker_that_closes_an_ended_connection_late_becomes_ready(
        self,
    ) -> None:
        with mock.patch(f"{run.__module__}.READY_SECONDS", STAND_IN_READY_SECONDS):
            self.assertEqual(
                [],
                _stand_in_differences(
                    (Files(STARTED_TREE),), linger=STAND_IN_LINGER_SECONDS
                ),
            )

    def test_a_broker_that_answers_an_ended_connection_fails(self) -> None:
        self.assertEqual(
            [
                (
                    "the broker answered a connection that sent no hello "
                    "instead of closing it"
                )
            ],
            _stand_in_differences(
                (Files(STARTED_TREE),), linger=STAND_IN_HANG_SECONDS, greeting=b"x"
            ),
        )

    def test_a_broker_that_replaces_the_live_socket_fails_whatever_mode_it_sets(
        self,
    ) -> None:
        case = load("live-socket-kept")
        self.assertEqual(
            [], _differences_from(case, SOCKET_REPLACER.format(replace=False))
        )
        replaced = _differences_from(case, SOCKET_REPLACER.format(replace=True))
        self.assertEqual(1, len(replaced), replaced)
        self.assertIn('\n+ "run/broker.sock": "socket 0600"\n', replaced[0])

    def test_the_output_step_compares_what_the_broker_printed(self) -> None:
        def refused(printed: str) -> list[str]:
            case = Case(
                "refuser",
                CASES_DIRECTORY,
                False,
                (),
                {},
                (Exit(1), Output(printed)),
                DEFAULT_TIMEOUT_SECONDS,
                arguments=("--help",),
            )
            return _differences_from(case, REFUSER)

        self.assertEqual([], refused("['--help']\n"))
        self.assertEqual(1, len(refused("[]\n")))


class AskedTests(unittest.TestCase):
    def test_syncs_are_left_out_ids_renumbered_and_repeats_counted(self) -> None:
        def request(request_id: int, operation: str) -> dict[str, object]:
            return {
                "type": "request",
                "request_id": request_id,
                "operation": operation,
                "deadline_ms": None,
                "arguments": {},
            }

        received = [
            {"type": "hello", "protocol": {"name": "betake-adapter"}},
            request(1, "start"),
            request(2, "sync"),
            request(3, "check_health"),
            request(4, "sync"),
            request(5, "check_health"),
            request(6, "capture"),
            {"type": "cancel", "request_id": 6},
            {"type": "cancel", "request_id": 4},
        ]
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            (directory / ASKED.format(2)).write_text("", encoding="utf-8")
            (directory / ASKED.format(1)).write_text(
                "".join(
                    json.dumps({"received": message, "attachments_hex": []}) + "\n"
                    for message in received
                ),
                encoding="utf-8",
            )
            launches = asked(directory)
        self.assertEqual(
            [
                [
                    received[0],
                    request(1, "start"),
                    {**request(2, "check_health"), "times": 2},
                    request(4, "capture"),
                    {"type": "cancel", "request_id": 4},
                    {"type": "cancel", "request_id": 0},
                ],
                [],
            ],
            launches,
        )


class CaseFileTests(unittest.TestCase):
    def test_the_rust_broker_cases_name_cases_once_in_order(self) -> None:
        listed = RUST_CASES.read_text(encoding="utf-8").splitlines()
        self.assertEqual(sorted(set(listed)), listed)
        self.assertEqual([], sorted(set(listed) - set(case_names())))

    def test_every_case_file_is_in_canonical_form(self) -> None:
        drifted = [
            relative(path)
            for path in sorted(CASES_DIRECTORY.glob(f"*/{CASE_FILE}"))
            if path.read_text(encoding="utf-8")
            != canonical(json.loads(path.read_text(encoding="utf-8")))
        ]
        self.assertEqual(
            [], drifted, f"rewrite them in canonical form with {RECORD_COMMAND} CASE..."
        )


if __name__ == "__main__":
    unittest.main()
