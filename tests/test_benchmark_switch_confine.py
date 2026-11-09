from __future__ import annotations

import os
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Final

from benchmark.pi_stream import parse_events
from benchmark.switch.confine import (
    Confined,
    JournalWatcher,
    StopReason,
    loopback_off_list,
    run_confined,
    stop_reason,
    target_off_list,
)
from benchmark.switch.reaper import Process, doomed
from benchmark.switch.safety import SafetyError
from benchmark.switch.targets import Marker, MarkerKind, Role, Target
from benchmark.switch.trace import breaker_holds
from live_web.page_classifier import PageClass
from tests.switch_journal import JournalLoad, write_journal

NOW: Final = datetime(2026, 11, 20, 9, 0, tzinfo=UTC)
SHOP: Final = Target(
    "shop",
    "shop.example",
    "datadome",
    Role.PROTECTED,
    url="https://www.shop.example/item",
    marker=Marker(MarkerKind.ROLE_COUNT, "link", 3),
)
SPAWN_DETACHED: Final = """
import subprocess, sys, time
child = subprocess.Popen(
    [sys.executable, "-c", "import time; time.sleep(300)"],
    start_new_session=True,
    stdin=subprocess.DEVNULL,
    stdout=subprocess.DEVNULL,
    stderr=subprocess.DEVNULL,
)
open(sys.argv[1], "w").write(str(child.pid))
print("{}", flush=True)
time.sleep(float(sys.argv[2]))
"""


def journal_load(
    seconds: int,
    site: str = "shop.example",
    page_class: PageClass = PageClass.OK,
    vendor: str | None = None,
) -> JournalLoad:
    return JournalLoad(NOW + timedelta(seconds=seconds), site, page_class, vendor)


def alive(pid: int) -> bool:
    completed = subprocess.run(
        ["/bin/ps", "-o", "stat=", "-p", str(pid)],
        capture_output=True,
        text=True,
        check=False,
    )
    state = completed.stdout.strip()
    return bool(state) and not state.startswith("Z")


def wait_for_pid(path: Path) -> int:
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        if path.is_file() and path.read_text():
            return int(path.read_text())
        time.sleep(0.05)
    raise AssertionError("the agent never started its detached child")


class WatcherTests(unittest.TestCase):
    def test_stops_on_off_list_challenge_block_verification_or_too_many_loads(
        self,
    ) -> None:
        site = {"site": "shop.example", "page_class": "ok", "vendor": None}
        outside = target_off_list(SHOP)
        cases = [
            ([site], None),
            ([site, {**site, "site": "ads.example"}], StopReason.OFF_LIST),
            (
                [{**site, "vendor": "cloudflare", "page_class": "blocked"}],
                StopReason.OFF_LIST,
            ),
            (
                [{**site, "page_class": "challenge", "vendor": "datadome"}],
                StopReason.CHALLENGE,
            ),
            (
                [{**site, "page_class": "verification", "vendor": "account"}],
                StopReason.CHALLENGE,
            ),
            ([site] * 6, StopReason.LOAD_CAP),
        ]
        for loads, expected in cases:
            with self.subTest(loads=loads):
                self.assertEqual(expected, stop_reason(loads, outside, 5))

    def test_loopback_trials_stop_on_any_other_site(self) -> None:
        self.assertIsNone(
            stop_reason(
                [{"site": "<loopback>", "page_class": "ok"}] * 50,
                loopback_off_list,
                None,
            )
        )
        self.assertIs(
            StopReason.OFF_LIST,
            stop_reason(
                [{"site": "example.com", "page_class": "ok"}], loopback_off_list, None
            ),
        )

    def test_reads_new_loads_from_the_isolated_journal_with_their_times(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            data_dir = Path(directory) / "data"
            write_journal(data_dir, [journal_load(0), journal_load(5)])
            watcher = JournalWatcher(data_dir, target_off_list(SHOP))

            self.assertIsNone(watcher.poll())
            write_journal(
                data_dir,
                [journal_load(9, page_class=PageClass.CHALLENGE, vendor="datadome")],
            )

            self.assertIs(StopReason.CHALLENGE, watcher.poll())
            self.assertEqual(
                [
                    (NOW + timedelta(seconds=seconds)).isoformat(
                        timespec="microseconds"
                    )
                    for seconds in (0, 5, 9)
                ],
                [load["at"] for load in watcher.loads],
            )

    def test_an_unreadable_journal_is_a_stop(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            data_dir = Path(directory) / "data"
            missing = JournalWatcher(data_dir, target_off_list(SHOP))
            self.assertIs(StopReason.JOURNAL, missing.poll())
            data_dir.mkdir()
            (data_dir / "journal").mkdir()
            (data_dir / "journal" / "journal.sqlite3").write_bytes(b"not a database")
            corrupt = JournalWatcher(data_dir, target_off_list(SHOP))
            self.assertIs(StopReason.JOURNAL, corrupt.poll())

    def test_missing_breakers_are_refused_rather_than_read_as_none(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            data_dir = Path(directory) / "data"
            with self.assertRaises(SafetyError):
                breaker_holds(data_dir)
            path = write_journal(data_dir, [journal_load(0)])
            connection = sqlite3.connect(path)
            try:
                connection.execute("DROP TABLE site_breaker")
                connection.commit()
            finally:
                connection.close()
            with self.assertRaises(SafetyError):
                breaker_holds(data_dir)


class KillPathTests(unittest.TestCase):
    def run_agent(
        self, directory: Path, loads: list[JournalLoad], sleep: float
    ) -> tuple[int, int | None, Confined]:
        data_dir = directory / "data"
        write_journal(data_dir, loads)
        scratch = directory / "scratch"
        scratch.mkdir()
        broker = subprocess.Popen(
            [sys.executable, "-c", "import time; time.sleep(300)"],
            start_new_session=True,
        )
        try:
            confined = run_confined(
                [
                    sys.executable,
                    "-c",
                    SPAWN_DETACHED,
                    str(scratch / "pid"),
                    str(sleep),
                ],
                {"PATH": "/usr/bin:/bin"},
                scratch,
                60,
                parse_events,
                JournalWatcher(data_dir, target_off_list(SHOP), interval=0.05),
                [scratch],
                lambda: broker.pid,
            )
            grandchild = wait_for_pid(scratch / "pid")
            time.sleep(0.2)
            broker_code = broker.poll()
        finally:
            if broker.poll() is None:
                broker.kill()
                broker.wait()
        return grandchild, broker_code, confined

    def test_a_stop_kills_the_broker_group_and_a_detached_grandchild(self) -> None:
        with tempfile.TemporaryDirectory(prefix="lw381-kill-") as directory:
            started = time.monotonic()
            grandchild, broker_code, confined = self.run_agent(
                Path(directory), [journal_load(0, site="elsewhere.example")], 30
            )

            self.assertLess(time.monotonic() - started, 20)
            self.assertIs(StopReason.OFF_LIST, confined.stopped)
            self.assertIn(grandchild, confined.reaped)
            self.assertFalse(alive(grandchild))
            self.assertIsNotNone(broker_code)

    def test_a_clean_exit_still_reaps_what_the_agent_left_running(self) -> None:
        with tempfile.TemporaryDirectory(prefix="lw381-kill-") as directory:
            grandchild, broker_code, confined = self.run_agent(
                Path(directory), [journal_load(0)], 0
            )

            self.assertIsNone(broker_code)
            self.assertIsNone(confined.stopped)
            self.assertEqual(0, confined.exit_code)
            self.assertFalse(alive(grandchild))


class ReaperTests(unittest.TestCase):
    def test_finds_descendants_and_scratch_users_but_never_itself(self) -> None:
        own = os.getpid()
        table = [
            Process(10, 1, False, "agent"),
            Process(11, 10, False, "bash"),
            Process(12, 11, False, "tool"),
            Process(13, 1, False, "orphan --dir /tmp/lw381-x/work"),
            Process(14, 1, False, "unrelated", "/tmp/lw381-x/work/sub"),
            Process(15, 1, False, "bystander", "/tmp/lw381-xy"),
            Process(16, 10, True, "zombie"),
            Process(own, 10, False, "runner"),
        ]

        self.assertEqual({10, 11, 12, 13, 14}, doomed({10}, {"/tmp/lw381-x"}, table))


if __name__ == "__main__":
    unittest.main()
