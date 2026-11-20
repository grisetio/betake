from __future__ import annotations

import sqlite3
import tempfile
import unittest
from contextlib import closing
from pathlib import Path
from typing import Final

from betake.firefox_driver import find_app, read_release
from betake.firefox_install import LINUX, MACOS
from betake.installation import InstallationPaths
from betake.journal import SQLiteJournal
from betake.protocol.clock import CONTROLLABLE_CLOCK_FLAG
from betake.registry import Gate, command_for_operation
from boundary.broker.cases import Send, case_names, load
from boundary.broker.journal import JOURNAL_FILE, QUERIES
from boundary.broker.run import CLOCK_FLAG, Places, environment, make_stub_browser

RUNNER: Final = "boundary/broker/"


class BrokerBoundaryExpectationTests(unittest.TestCase):
    def test_the_launch_environment_configures_the_installation(self) -> None:
        places = Places(Path("/nonexistent/scratch"))
        paths = InstallationPaths.from_environment(environment(places))
        self.assertEqual(
            (places.data, places.runtime, places.browser),
            (paths.data_dir, paths.runtime_dir, paths.browser_dir),
            f"the broker reads its places from other variables; update {RUNNER}run.py",
        )

    def test_the_clock_launch_flag_is_the_brokers(self) -> None:
        self.assertEqual(
            CONTROLLABLE_CLOCK_FLAG,
            CLOCK_FLAG,
            f"the broker takes another clock flag; update {RUNNER}run.py",
        )

    def test_the_stub_browser_passes_for_a_browser_on_both_platforms(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            browser = Path(scratch)
            make_stub_browser(browser)
            for platform in (MACOS, LINUX):
                read_release(find_app(browser, platform), platform)

    def test_the_journal_queries_read_every_column_where_the_broker_writes(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            data = Path(scratch) / "data"
            data.mkdir(mode=0o700)
            journal_dir = InstallationPaths(data, data, data).journal_dir
            SQLiteJournal.open(journal_dir).close()
            path = Path(scratch) / JOURNAL_FILE
            with closing(sqlite3.connect(path)) as database:
                for columns, sql in QUERIES.values():
                    table = sql.split(" FROM ", 1)[1].split()[0]
                    schema = tuple(
                        row[1]
                        for row in database.execute(f"PRAGMA table_info({table})")
                    )
                    self.assertEqual(
                        schema,
                        columns,
                        f"the journal's {table} columns changed; update {RUNNER}"
                        "journal.py and rerecord the cases",
                    )

    def test_every_case_sends_only_operations_that_need_no_browser(self) -> None:
        gated = sorted(
            f"{name}: {step.frame['operation']}"
            for name in case_names()
            for step in load(name).steps
            if isinstance(step, Send)
            and step.frame.get("type") == "request"
            and (command := command_for_operation(str(step.frame["operation"])))
            is not None
            and Gate.BROWSER_RUNNING in command.gates
        )
        self.assertEqual(
            [],
            gated,
            "these operations now start the browser, which the broker cases do not "
            "give; move them to a case with the fake adapter",
        )


if __name__ == "__main__":
    unittest.main()
