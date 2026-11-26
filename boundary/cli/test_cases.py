from __future__ import annotations

import contextlib
import io
import json
import os
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from dataclasses import replace
from datetime import date
from pathlib import Path
from typing import ClassVar, Final
from unittest import mock

from . import record
from .cases import (
    CASE_FILE,
    CASES_DIRECTORY,
    SKILL_PATH,
    CaseError,
    canonical,
    case_names,
    load,
    relative,
    today_in_dated_zone,
)
from .run import (
    SOCKET_VARIABLE,
    Outcome,
    Places,
    binary,
    command,
    differences,
    environment,
    failure,
    run,
)

__unittest = True

HELP_CASE: Final = "help"
RECORD_COMMAND: Final = "devenv shell -- uv run python -m boundary.cli.record"


def _outcome(name: str, executable: Path) -> Outcome | CaseError | date:
    try:
        case = load(name)
        waiting = case.waits_until(today_in_dated_zone())
        return run(case, executable) if waiting is None else waiting
    except CaseError as error:
        return error


class CliCases(unittest.TestCase):
    executable: ClassVar[Path]
    outcomes: ClassVar[dict[str, Outcome | CaseError | date]]

    @classmethod
    def setUpClass(cls) -> None:
        cls.executable = binary()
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
        if isinstance(outcome, date):
            self.skipTest(f"case {name} runs from {outcome.isoformat()}")
        problem = failure(load(name), outcome, self.executable)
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


class CaseFileTests(unittest.TestCase):
    def test_a_case_waits_for_the_day_it_runs_from(self) -> None:
        case = load("name-live-web-after-cutoff")
        self.assertEqual(date(2026, 11, 25), case.waits_until(date(2026, 11, 24)))
        self.assertIsNone(case.waits_until(date(2026, 11, 25)))
        self.assertEqual("UTC", case.env.get("TZ"))

    def test_a_case_that_pins_a_bug_names_its_issue_when_it_fails(self) -> None:
        case = replace(load("success-json"), issue=720)
        outcome = Outcome(3, b"", b"", (), {})
        self.assertIn(
            "case success-json (it pins the Python bug in #720) fails on betake:",
            failure(case, outcome, Path("betake")) or "",
        )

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

    def test_a_symlinked_executable_finds_a_sibling_program_beside_its_target(
        self,
    ) -> None:
        case = load("name-live-web-after-cutoff")
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            real_bin = root / "real"
            link_bin = root / "link"
            places_root = root / "places"
            real_bin.mkdir()
            link_bin.mkdir()
            places_root.mkdir()
            target = real_bin / "betake"
            target.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            linked = link_bin / "betake"
            linked.symlink_to(target)
            places = Places(
                places_root,
                places_root / "home",
                places_root / "work",
                places_root / "broker.sock",
            )
            fallback = command(case, linked, places)
            self.assertEqual(str(places_root / "bin" / "live-web"), fallback[0])
            self.assertEqual(target.resolve(), Path(fallback[0]).resolve())

            resolved_sibling = real_bin / "live-web"
            resolved_sibling.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            self.assertEqual(
                str(resolved_sibling.resolve()), command(case, linked, places)[0]
            )

            direct_sibling = link_bin / "live-web"
            direct_sibling.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            self.assertEqual(str(direct_sibling), command(case, linked, places)[0])


class RecordTests(unittest.TestCase):
    def test_the_summary_counts_only_the_cases_it_recorded(self) -> None:
        outcomes: dict[str, list[str] | date | CaseError] = {
            "success-json": ["stdout"],
            "help": [],
            "name-live-web-after-cutoff": date(2026, 11, 25),
            "success-security-status": CaseError("unreadable"),
        }

        def recorded(name: str, executable: Path) -> list[str] | date:
            outcome = outcomes[name]
            if isinstance(outcome, CaseError):
                raise outcome
            return outcome

        printed = io.StringIO()
        with (
            mock.patch.object(record, "binary", return_value=Path("betake")),
            mock.patch.object(record, "record", side_effect=recorded),
            contextlib.redirect_stdout(printed),
            contextlib.redirect_stderr(io.StringIO()),
        ):
            status = record.main(list(outcomes))
        self.assertEqual(1, status)
        self.assertEqual(
            "recorded 2 cases from betake; 1 changed; 1 not yet due; 1 failed; "
            "review with git diff",
            printed.getvalue().splitlines()[-1],
        )

    def test_a_case_error_while_recording_frames_leaves_streams_unchanged(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch) / "broken"
            directory.mkdir()
            case_file = directory / CASE_FILE
            case_text = canonical({"args": ["get", "title"], "exit": 0})
            case_file.write_text(case_text, encoding="utf-8")
            stdout_file = directory / "stdout"
            stdout_file.write_bytes(b"original stdout\n")
            stderr_file = directory / "stderr"
            stderr_file.write_bytes(b"original stderr\n")
            loaded = replace(load("help"), name="broken", directory=directory)
            outcome = Outcome(1, b"new stdout\n", b"new stderr\n", (("not json",),), {})
            with (
                mock.patch.object(record, "load", return_value=loaded),
                mock.patch.object(record, "run", return_value=outcome),
                self.assertRaises(CaseError),
            ):
                record.record("broken", Path("betake"))
            self.assertEqual(b"original stdout\n", stdout_file.read_bytes())
            self.assertEqual(b"original stderr\n", stderr_file.read_bytes())
            self.assertEqual(case_text, case_file.read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
