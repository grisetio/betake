from __future__ import annotations

import json
import os
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import ClassVar, Final
from unittest import mock

from .cases import (
    CASE_FILE,
    CASES_DIRECTORY,
    SKILL_PATH,
    CaseError,
    canonical,
    case_names,
    load,
    relative,
)
from .pending import (
    RUST_PENDING_PATH,
    UNFINISHED_LINE,
    listed,
    pending_list,
    unfinished,
    verdict,
)
from .run import (
    SOCKET_VARIABLE,
    Outcome,
    Places,
    binary,
    differences,
    environment,
    failure,
    run,
)

__unittest = True

HELP_CASE: Final = "help"
RECORD_COMMAND: Final = "devenv shell -- uv run python -m boundary.cli.record"


def _outcome(name: str, executable: Path) -> Outcome | CaseError:
    try:
        return run(load(name), executable)
    except CaseError as error:
        return error


class CliCases(unittest.TestCase):
    executable: ClassVar[Path]
    pending: ClassVar[Path | None]
    pending_names: ClassVar[frozenset[str]]
    outcomes: ClassVar[dict[str, Outcome | CaseError]]

    @classmethod
    def setUpClass(cls) -> None:
        cls.executable = binary()
        cls.pending = pending_list()
        cls.pending_names = frozenset(
            () if cls.pending is None else listed(cls.pending)
        )
        names = case_names()
        configured = os.environ.get("BETAKE_BOUNDARY_WORKERS")
        workers = (
            max(1, int(configured))
            if configured and configured.isdigit()
            else min(16, os.cpu_count() or 4)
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
        case = load(name)
        pending = self.pending if name in self.pending_names else None
        problem = verdict(
            name, failure(case, outcome, self.executable), self.executable, pending
        )
        if problem is None and pending is not None:
            problem = unfinished(case, outcome, self.executable, pending)
        if problem is not None:
            self.fail(problem)


def _case_test(name: str):
    def test(self: CliCases) -> None:
        self.check_case(name)

    return test


for _name in case_names():
    setattr(CliCases, f"test_{_name.replace('-', '_')}", _case_test(_name))


class EnvironmentTests(unittest.TestCase):
    def test_the_binary_sees_only_the_case_environment(self) -> None:
        places = Places.under(Path("/nonexistent/scratch"))
        inherited = {SOCKET_VARIABLE: "/real/broker.sock", "BETAKE_SESSION": "real"}
        with mock.patch.dict(os.environ, inherited):
            built = environment(load("session-named"), places)
        self.assertEqual(
            {
                "PATH": "/usr/bin:/bin",
                "HOME": str(places.home),
                SOCKET_VARIABLE: str(places.socket),
                "BETAKE_SESSION": "agent-7",
            },
            built,
        )

    def test_a_relative_binary_is_taken_from_where_the_runner_started(self) -> None:
        with mock.patch.dict(os.environ, {"BETAKE_BIN": "target/debug/betake"}):
            self.assertEqual(Path.cwd() / "target/debug/betake", binary())


STAND_IN: Final = """
import json, os, socket, sys
case = json.load(open({case!r}))
sent = socket.socket(socket.AF_UNIX)
sent.connect(os.environ["BETAKE_SOCKET_PATH"])
for step in case["connections"][0]:
    payload = json.dumps(step["receive"], separators=(",", ":")).encode()
    sent.sendall(len(payload).to_bytes(4, "big") + payload)
    for _ in step["send"]:
        length = int.from_bytes(sent.recv(4, socket.MSG_WAITALL), "big")
        sent.recv(length, socket.MSG_WAITALL)
sys.stdout.buffer.write(open({stdout!r}, "rb").read())
"""


class PlaceholderTests(unittest.TestCase):
    def test_a_binary_that_sends_the_placeholders_themselves_fails(self) -> None:
        case = load("success-json")
        with tempfile.TemporaryDirectory() as scratch:
            stand_in = Path(scratch) / "betake"
            stand_in.write_text(
                f"#!{sys.executable}\n"
                + STAND_IN.format(
                    case=str(case.directory / CASE_FILE),
                    stdout=str(case.directory / "stdout"),
                )
            )
            stand_in.chmod(0o755)
            found = "\n".join(differences(case, run(case, stand_in)))
        self.assertIn("'<request-id>' is not a canonical UUIDv4", found)
        self.assertIn("frames sent to the broker differs", found)
        self.assertIn("stdout differs", found)


def _said(status: int | str, stderr: bytes) -> Outcome:
    return Outcome(status, b"", stderr, (), {})


class PendingTests(unittest.TestCase):
    def test_a_listed_case_must_fail_and_an_unlisted_case_must_pass(self) -> None:
        binary_path = Path("target/debug/betake")
        pending = Path(relative(RUST_PENDING_PATH))
        self.assertIsNone(verdict("help", None, binary_path, None))
        self.assertEqual(
            "case help fails", verdict("help", "case help fails", binary_path, None)
        )
        self.assertIsNone(verdict("help", "case help fails", binary_path, pending))
        self.assertEqual(
            "case help passes on target/debug/betake; "
            "remove its line from boundary/cli/rust-pending.txt",
            verdict("help", None, binary_path, pending),
        )

    def test_a_listed_case_fails_unless_the_binary_says_it_cannot_send_yet(
        self,
    ) -> None:
        binary_path = Path("target/debug/betake")
        pending = Path(relative(RUST_PENDING_PATH))
        piped = load("success-tab-list")
        discarded = load("stderr-devnull")
        self.assertIsNone(
            unfinished(piped, _said(1, UNFINISHED_LINE), binary_path, pending)
        )
        self.assertIsNone(unfinished(discarded, _said(1, b""), binary_path, pending))
        for case, outcome in (
            (piped, _said(2, b"betake: error: a command is required\n")),
            (piped, _said(101, UNFINISHED_LINE)),
            (piped, _said("timed out", b"")),
            (discarded, _said(1, UNFINISHED_LINE)),
            (piped, Outcome(1, b"", UNFINISHED_LINE, (("hello",),), {})),
        ):
            with self.subTest(case=case.name, outcome=outcome):
                problem = unfinished(case, outcome, binary_path, pending)
                self.assertIsNotNone(problem)
                self.assertIn(
                    f"case {case.name} is listed in boundary/cli/rust-pending.txt",
                    problem or "",
                )

    def test_the_rust_list_names_existing_cases_once_in_order(self) -> None:
        names = listed(RUST_PENDING_PATH)
        self.assertEqual(sorted(set(names)), names)
        self.assertEqual(
            [],
            sorted(set(names) - set(case_names())),
            f"{relative(RUST_PENDING_PATH)} names cases that do not exist; "
            "remove their lines",
        )


class CaseFileTests(unittest.TestCase):
    def test_every_case_file_is_in_canonical_form(self) -> None:
        drifted = [
            relative(path)
            for path in sorted(CASES_DIRECTORY.glob(f"*/{CASE_FILE}"))
            if path.read_text(encoding="utf-8")
            != canonical(json.loads(path.read_text(encoding="utf-8")))
        ]
        self.assertEqual(
            [],
            drifted,
            f"rewrite them in canonical form with {RECORD_COMMAND} CASE...",
        )

    def test_the_skill_embeds_the_help_index(self) -> None:
        index = (CASES_DIRECTORY / HELP_CASE / "stdout").read_text(encoding="utf-8")
        self.assertIn(
            f"```text\n{index}```\n",
            SKILL_PATH.read_text(encoding="utf-8"),
            f"{relative(SKILL_PATH)} does not embed the stdout of case {HELP_CASE}",
        )


if __name__ == "__main__":
    unittest.main()
