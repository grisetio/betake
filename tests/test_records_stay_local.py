from __future__ import annotations

import errno
import socket
import tempfile
import unittest
from collections.abc import Callable, Iterator
from contextlib import ExitStack, contextmanager
from datetime import UTC, datetime
from pathlib import Path
from typing import Any
from unittest import mock

from betake.broker import Broker
from betake.journal import SQLiteJournal
from tests.broker_client import (
    run_cli,
)
from tests.broker_test_support import (
    FIRST_RESTART_ONLY,
    RunningBroker,
    open_initial_tab,
)
from tests.test_capture_broker import FailingTitleDriver

NETWORK_FAMILIES = frozenset({socket.AF_INET, socket.AF_INET6})
SENDING_METHODS = ("connect", "connect_ex", "sendto", "sendmsg")


@contextmanager
def outbound_network_trapped() -> Iterator[list[str]]:
    attempts: list[str] = []

    def trapped(name: str, original: Callable[..., Any]) -> Callable[..., Any]:
        def method(self: socket.socket, *args: object, **kwargs: object) -> Any:
            if self.family in NETWORK_FAMILIES:
                attempts.append(f"{name}{args!r}")
                raise OSError(errno.ENETUNREACH, "outbound network is trapped")
            return original(self, *args, **kwargs)

        return method

    def lookup(*args: object, **kwargs: object) -> Any:
        attempts.append(f"getaddrinfo{args!r}")
        raise socket.gaierror(socket.EAI_NONAME, "outbound network is trapped")

    with ExitStack() as stack:
        for name in SENDING_METHODS:
            stack.enter_context(
                mock.patch.object(
                    socket.socket, name, trapped(name, getattr(socket.socket, name))
                )
            )
        stack.enter_context(mock.patch.object(socket, "getaddrinfo", lookup))
        yield attempts


class OutboundTrapTests(unittest.TestCase):
    def test_the_trap_catches_a_connection_and_a_lookup(self) -> None:
        with outbound_network_trapped() as attempts:
            with self.assertRaises(OSError):
                socket.create_connection(("192.0.2.1", 9), timeout=1)
            with (
                socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as datagram,
                self.assertRaises(OSError),
            ):
                datagram.sendto(b"x", ("192.0.2.1", 9))
        self.assertEqual(2, len(attempts))


class RecordsStayLocalTests(unittest.TestCase):
    def test_recording_and_exporting_records_attempts_no_outbound_connection(
        self,
    ) -> None:
        driver = FailingTitleDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            broker = Broker(
                root / "broker.sock",
                driver=driver,
                journal_factory=lambda: SQLiteJournal.open(journal_directory),
                capture_dir=root / "capture",
                supervision=FIRST_RESTART_ONLY,
            )
            with outbound_network_trapped() as attempts:
                with RunningBroker(broker):
                    tab_id = open_initial_tab(root / "broker.sock")
                    driver.queue_page_load(tab_id, "https://mail.example/inbox")
                    recorded = [
                        run_cli(root, ("open", "https://mail.example/inbox")),
                        run_cli(root, ("snapshot",)),
                        run_cli(
                            root,
                            (
                                "diagnostics",
                                "capture",
                                "start",
                                "--operation",
                                "page.get_title",
                                "--duration",
                                "60s",
                                "--next-failure",
                            ),
                        ),
                    ]
                    driver.fail = True
                    failed = run_cli(root, ("get", "title"))
                    exported = [
                        run_cli(root, arguments)
                        for arguments in (
                            ("logs",),
                            ("logs", "export"),
                            ("report", "usage"),
                            ("detection", "report"),
                            ("diagnostics", "capture", "status"),
                        )
                    ]
                journal = SQLiteJournal.open(journal_directory)
                try:
                    rollups = journal.exportable_rollups(datetime.now(UTC).date())
                finally:
                    journal.close()
            captures = list((root / "capture").iterdir())

        for completed in (*recorded, *exported):
            with self.subTest(arguments=completed.args[1:]):
                self.assertEqual(0, completed.returncode, completed.stderr)
        self.assertNotEqual(0, failed.returncode)
        self.assertEqual(1, len(captures))
        self.assertTrue(rollups)
        self.assertEqual([], attempts)


if __name__ == "__main__":
    unittest.main()
