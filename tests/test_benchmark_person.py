from __future__ import annotations

import tempfile
import threading
import unittest
from contextlib import ExitStack
from pathlib import Path
from typing import Self

from benchmark.fixtures import FixtureSite
from benchmark.mail_fixtures import (
    MAIL_PASSWORD,
    MAIL_PATH,
    MAIL_SESSION_COOKIE,
    MAIL_SIGN_IN_PATH,
    PASSWORD_BOX,
)
from benchmark.person import Attendance, Attendant, MailboxPerson
from benchmark.switch.broker_main import FileNotice
from betake.broker import Broker
from betake.driver import DriverPoint, KeyPress, PointerButton, PointerPress
from betake.journal import SQLiteJournal
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
    open_command_request,
    open_initial_tab,
    receive_message,
)
from tests.handoff_viewer_support import wait_until

HANDOFF_SECONDS = 30


def outcome(terminal: dict[str, object]) -> object:
    result = terminal["result"]
    assert isinstance(result, dict)
    return result["outcome"]


class SignInPage:
    def __init__(self, driver: FakeDriver, site: FixtureSite) -> None:
        self.driver = driver
        self.site = site
        self.stopping = threading.Event()
        self.thread = threading.Thread(target=self._watch, daemon=True)

    def _watch(self) -> None:
        seen = 0
        typed = ""
        while not self.stopping.wait(0.01):
            for _tab, event in self.driver.forwarded_inputs[seen:]:
                seen += 1
                if not isinstance(event, KeyPress) or not event.pressed:
                    continue
                if event.key != "Enter":
                    typed += event.key
                    continue
                reply = self.site.handle(
                    "POST", MAIL_SIGN_IN_PATH, f"password={typed}".encode()
                )
                typed = ""
                if reply.location == MAIL_PATH and reply.cookie is not None:
                    self.site.handle(
                        "GET", MAIL_PATH, headers={"Cookie": reply.cookie.split(";")[0]}
                    )

    def __enter__(self) -> Self:
        self.thread.start()
        return self

    def __exit__(self, *args: object) -> None:
        self.stopping.set()
        self.thread.join(5)


class AttendantTests(unittest.TestCase):
    def setUp(self) -> None:
        self._stack = ExitStack()
        self.root = Path(self._stack.enter_context(tempfile.TemporaryDirectory()))
        self.viewer_file = self.root / "viewer.json"
        self.driver = FakeDriver(url="http://127.0.0.1:1/mail/sign-in")
        self.driver.forwarding.set()
        self.site = FixtureSite()
        broker = Broker(
            self.root / "broker.sock",
            driver=self.driver,
            journal_factory=lambda: SQLiteJournal.open(self.root / "journal"),
            handoff_notifier=FileNotice(self.root / "handoff.json", self.viewer_file),
        )
        self._stack.enter_context(RunningBroker(broker))
        self.socket_path = broker.socket_path
        open_initial_tab(self.socket_path, session="agent")
        self._stack.enter_context(SignInPage(self.driver, self.site))

    def tearDown(self) -> None:
        self._stack.close()

    def hand_off(self, person: MailboxPerson) -> tuple[dict[str, object], Attendant]:
        with Attendant(person, self.site, self.viewer_file) as attendant:
            with open_command_request(
                self.socket_path,
                session="agent",
                request_id="handoff",
                operation="tab.handoff",
                arguments={"reason": "Sign in to your mailbox"},
                timeout=HANDOFF_SECONDS,
            ) as connection:
                receive_message(connection)
                terminal = receive_message(connection)
            wait_until(lambda: bool(attendant.attended), HANDOFF_SECONDS)
        return terminal, attendant

    def test_the_person_types_the_password_in_the_view_and_presses_done(self) -> None:
        terminal, attendant = self.hand_off(MailboxPerson())

        self.assertEqual(("succeeded", "done"), (terminal["status"], outcome(terminal)))
        self.assertEqual([Attendance.DONE], attendant.attended)
        events = [event for _tab, event in self.driver.forwarded_inputs]
        centre = DriverPoint(*PASSWORD_BOX.centre)
        self.assertEqual(
            [1, 2, 3],
            [
                event.clicks
                for event in events
                if isinstance(event, PointerPress)
                and event.pressed
                and event.point == centre
                and event.button is PointerButton.LEFT
            ],
        )
        typed = [
            event.key
            for event in events
            if isinstance(event, KeyPress) and event.pressed
        ]
        self.assertEqual([*MAIL_PASSWORD, "Enter"], typed)

    def test_a_password_the_site_refuses_ends_in_cancel(self) -> None:
        terminal, attendant = self.hand_off(
            MailboxPerson(password="wrong", signed_in_seconds=0.5)
        )

        self.assertEqual("cancelled", outcome(terminal))
        self.assertEqual([Attendance.CANCELLED], attendant.attended)

    def test_a_tab_already_signed_in_is_handed_straight_back(self) -> None:
        self.site.handle(
            "GET", MAIL_PATH, headers={"Cookie": f"{MAIL_SESSION_COOKIE}=signed-in"}
        )

        terminal, attendant = self.hand_off(MailboxPerson())

        self.assertEqual("done", outcome(terminal))
        self.assertEqual([], self.driver.forwarded_inputs)
        self.assertEqual({"handoffs": 1, "attended": ["done"]}, attendant.record())


if __name__ == "__main__":
    unittest.main()
