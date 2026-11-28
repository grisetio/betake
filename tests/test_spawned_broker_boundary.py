from __future__ import annotations

import ast
import contextlib
import os
import sqlite3
import sys
import tempfile
import unittest
from collections.abc import Iterator
from pathlib import Path
from unittest import mock

from tests.live_engines import BROKER_BIN_ENV
from tests.live_support import START_BROWSER_ENV, BrokerProcess

TESTS = Path(__file__).resolve().parent
BROKER_MODULES = frozenset({"betake.broker", "betake.journal"})
FAKE_BROKER = """
import os, signal, socket, sqlite3, sys
journal = os.environ.get("FAKE_JOURNAL")
if journal:
    with sqlite3.connect(journal) as connection:
        connection.execute("CREATE TABLE unrelated (value)")
with open(os.environ["FAKE_PID"], "w") as pid:
    pid.write(str(os.getpid()))
signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
server = socket.socket(socket.AF_UNIX)
server.bind(os.environ["BETAKE_SOCKET_PATH"])
server.listen()
signal.pause()
"""


def imported(path: Path) -> frozenset[str]:
    names: set[str] = set()
    for node in ast.walk(ast.parse(path.read_text(encoding="utf-8"))):
        if isinstance(node, ast.Import):
            names.update(alias.name for alias in node.names)
        elif isinstance(node, ast.ImportFrom) and node.module is not None:
            names.add(node.module)
            names.update(f"{node.module}.{alias.name}" for alias in node.names)
    return frozenset(names)


def live_modules() -> list[Path]:
    return sorted(TESTS.glob("test_live_*.py"))


def support_modules() -> Iterator[Path]:
    seen: set[Path] = set()
    pending = live_modules()
    while pending:
        for name in imported(pending.pop()):
            parts = name.split(".")
            path = TESTS / f"{parts[1]}.py" if len(parts) > 1 else None
            if (
                parts[0] == "tests"
                and path is not None
                and path.is_file()
                and not path.name.startswith("test_")
                and path not in seen
            ):
                seen.add(path)
                pending.append(path)
    yield from sorted(seen)


def reaches(path: Path, modules: frozenset[str]) -> bool:
    return any(
        name == module or name.startswith(f"{module}.")
        for name in imported(path)
        for module in modules
    )


class LiveBrokerBoundaryTests(unittest.TestCase):
    def test_no_live_case_or_support_imports_the_broker_or_its_journal(self) -> None:
        importers = {
            path.name
            for path in (*live_modules(), *support_modules())
            if reaches(path, BROKER_MODULES)
        }

        self.assertEqual(set(), importers)


class BrokerProcessTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.binary = self.root / "betake-broker"
        self.binary.write_text(f"#!{sys.executable}\n{FAKE_BROKER}", encoding="utf-8")
        self.binary.chmod(0o755)
        self.pid_path = self.root / "broker.pid"
        self.journal_path = self.root / "journal.sqlite3"

    def broker(self, **environ: str) -> BrokerProcess:
        socket_path = self.root / "broker.sock"
        return BrokerProcess(
            socket_path,
            self.root / "broker.log",
            self.journal_path,
            {
                "BETAKE_SOCKET_PATH": str(socket_path),
                "FAKE_PID": str(self.pid_path),
                **environ,
            },
        )

    def test_a_relative_broker_path_runs_that_file_not_one_on_the_path(self) -> None:
        with (
            contextlib.chdir(self.root),
            mock.patch.dict(os.environ, {BROKER_BIN_ENV: "./betake-broker"}),
            self.broker(**{START_BROWSER_ENV: "0"}) as broker,
        ):
            self.assertTrue(broker.running)
            self.assertTrue(self.pid_path.is_file())

    def test_a_readiness_failure_stops_the_broker_it_started(self) -> None:
        broker = self.broker(
            FAKE_JOURNAL=str(self.journal_path), **{START_BROWSER_ENV: "1"}
        )

        with (
            mock.patch.dict(os.environ, {BROKER_BIN_ENV: str(self.binary)}),
            self.assertRaisesRegex(sqlite3.OperationalError, "journal_events"),
        ):
            broker.start()

        self.assertFalse(broker.running)
        with self.assertRaises(ProcessLookupError):
            os.kill(int(self.pid_path.read_text(encoding="utf-8")), 0)


if __name__ == "__main__":
    unittest.main()
