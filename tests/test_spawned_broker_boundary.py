from __future__ import annotations

import contextlib
import os
import sqlite3
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from tests.live_engines import BROKER_BIN_ENV
from tests.live_support import START_BROWSER_ENV, BrokerProcess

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
