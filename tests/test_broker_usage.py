from __future__ import annotations

import asyncio
import os
import sqlite3
import subprocess
import tempfile
import unittest
from datetime import UTC, datetime
from pathlib import Path
from unittest import mock

from betake.broker import Broker
from betake.driver import (
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverSnapshotDocument,
)
from betake.journal import RequestEvent, RequestPhase, SQLiteJournal, UsageTable
from boundary.cli.run import skill_hash
from tests.broker_test_support import (
    FIRST_RESTART_ONLY,
    FakeDriver,
    RunningBroker,
    open_initial_tab,
    project_cli,
    run_cli,
)
from tests.hang_guard import HANG_GUARD_SECONDS
from tests.test_broker_journal import stored_events

NO_LAB_ENGINES = dict.fromkeys(
    ("BETAKE_CHROME_FOR_TESTING_DIR", "BETAKE_WEBKIT_DIR", "BETAKE_LIGHTHOUSE_DIR"), ""
)


def run_cli_discarding_stderr(root: Path, arguments: tuple[str, ...]) -> int:
    environment = os.environ.copy()
    environment["BETAKE_SOCKET_PATH"] = str(root / "broker.sock")
    environment.pop("BETAKE_SESSION", None)
    return subprocess.run(
        [project_cli(), *arguments],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        env=environment,
        check=False,
        timeout=HANG_GUARD_SECONDS,
    ).returncode


class BrokerUsageTests(unittest.TestCase):
    def test_terminal_records_carry_usage_from_the_cli_and_the_session(self) -> None:
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            "https://mail.example/inbox?q=secret",
            DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Archive", target=object(), interactive=True
                    ),
                )
            ),
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            broker = Broker(
                root / "broker.sock",
                driver=driver,
                journal_factory=lambda: SQLiteJournal.open(journal_directory),
                supervision=FIRST_RESTART_ONLY,
            )
            with RunningBroker(broker), mock.patch.dict(os.environ, NO_LAB_ENGINES):
                tab_id = open_initial_tab(root / "broker.sock")
                driver.queue_page_load(tab_id, "https://mail.example/inbox?q=secret")
                opened = run_cli(root, ("open", "https://mail.example/inbox?q=secret"))
                snapshot = run_cli(root, ("snapshot",))
                clicked = run_cli_discarding_stderr(root, ("click", "@e1"))
                report = run_cli(root, ("report", "usage"))
            stored = stored_events(journal_directory)
            journal = SQLiteJournal.open(journal_directory)
            try:
                rollups = journal.exportable_rollups(datetime.now(UTC).date())
            finally:
                journal.close()
            with sqlite3.connect(
                journal_directory / "operational-journal.sqlite3"
            ) as database:
                sites = database.execute(
                    f"SELECT DISTINCT site FROM {UsageTable.SITES}"
                ).fetchall()

        self.assertEqual(0, opened.returncode, opened.stderr)
        self.assertEqual(0, snapshot.returncode, snapshot.stderr)
        self.assertEqual(0, clicked)
        self.assertEqual(0, report.returncode, report.stderr)
        terminals = {
            record.event.operation: record.event.usage
            for record in stored
            if isinstance(record.event, RequestEvent)
            and record.event.phase is RequestPhase.TERMINAL
        }
        click = terminals["page.click"]
        assert click is not None
        self.assertEqual("t1", click.tab)
        self.assertEqual(("page.snapshot", 1), (click.ref_origin, click.ref_age))
        self.assertEqual(skill_hash(), click.skill_hash)
        self.assertIs(True, click.stderr_discarded)
        self.assertIsNotNone(click.gap_ms)
        snapshot_usage = terminals["page.snapshot"]
        assert snapshot_usage is not None
        self.assertIs(False, snapshot_usage.stderr_discarded)
        self.assertEqual("t1", snapshot_usage.tab)
        report_usage = terminals["usage.report"]
        assert report_usage is not None
        self.assertIsNone(report_usage.tab)
        self.assertIn("commands by betake version and skill", report.stdout)
        self.assertIn(f"skill {skill_hash()}", report.stdout)
        self.assertNotIn("secret", repr(stored))
        self.assertNotIn("mail.example", repr(stored))
        self.assertEqual([("mail.example",)], sites)
        self.assertNotIn("secret", repr(rollups))
        self.assertNotIn("mail.example", repr(rollups))

    def test_a_closed_tab_drops_its_recorded_site(self) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            broker = Broker(
                root / "broker.sock",
                driver=driver,
                journal_factory=lambda: SQLiteJournal.open(root / "journal"),
                supervision=FIRST_RESTART_ONLY,
            )
            with RunningBroker(broker) as running:
                tab_id = open_initial_tab(root / "broker.sock")
                driver.queue_page_load(tab_id, "https://mail.example/inbox")
                opened = run_cli(root, ("open", "https://mail.example/inbox"))
                recorded = broker._page_loads.recorded_site(tab_id)
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed(tab_id), running.loop
                ).result(HANG_GUARD_SECONDS)
                forgotten = broker._page_loads.recorded_site(tab_id)

        self.assertEqual(0, opened.returncode, opened.stderr)
        self.assertEqual("mail.example", recorded)
        self.assertIsNone(forgotten)


if __name__ == "__main__":
    unittest.main()
