from __future__ import annotations

import tempfile
import threading
import unittest
from contextlib import ExitStack
from pathlib import Path
from typing import Self

from benchmark.broker_main import FileNotice
from benchmark.fixtures import FixtureSite
from benchmark.mail_fixtures import (
    MAIL_PASSWORD,
    MAIL_PATH,
    MAIL_SESSION_COOKIE,
    MAIL_SIGN_IN_PATH,
    PASSWORD_BOX,
)
from benchmark.person import Attendance, Attendant, MailboxPerson
from betake.broker import Broker
from betake.driver import DriverPoint, KeyPress, PointerButton, PointerPress
from betake.journal import SQLiteJournal
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
    error_of,
    open_command_request,
    open_initial_tab,
    receive_message,
)
from tests.handoff_viewer_support import wait_until
from tests.hang_guard import HANG_GUARD_SECONDS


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
        self.thread.join(HANG_GUARD_SECONDS)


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
            serve_view_on_loopback=True,
        )
        self._stack.enter_context(
            FileNotice(self.root / "handoff.json", self.viewer_file).observing()
        )
        self._stack.enter_context(RunningBroker(broker))
        self.socket_path = broker.socket_path
        open_initial_tab(self.socket_path, session="agent")
        self._stack.enter_context(SignInPage(self.driver, self.site))

    def tearDown(self) -> None:
        self._stack.close()

    def command(
        self, operation: str, arguments: dict[str, object]
    ) -> dict[str, object]:
        with open_command_request(
            self.socket_path,
            session="agent",
            request_id=operation,
            operation=operation,
            arguments=arguments,
            timeout=HANG_GUARD_SECONDS,
        ) as connection:
            receive_message(connection)
            return receive_message(connection)

    def hand_off(self, person: MailboxPerson) -> tuple[dict[str, object], Attendant]:
        with Attendant(person, self.site, self.viewer_file) as attendant:
            started = self.command("tab.handoff", {"reason": "Sign in to your mailbox"})
            self.assertEqual("succeeded", started["status"])
            wait_until(lambda: bool(attendant.attended), HANG_GUARD_SECONDS)
            self.assertEqual(
                "tab_handed_over",
                error_of(self.command("page.get_url", {}))["code"],
            )
            terminal = self.command("tab.take_back", {})
        return terminal, attendant

    def test_the_person_types_the_password_in_the_view_and_the_agent_takes_it_back(
        self,
    ) -> None:
        terminal, attendant = self.hand_off(MailboxPerson())

        self.assertEqual(
            ("succeeded", "taken_back"), (terminal["status"], outcome(terminal))
        )
        self.assertEqual([Attendance.SIGNED_IN], attendant.attended)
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

    def test_a_password_the_site_refuses_leaves_the_person_giving_up(self) -> None:
        terminal, attendant = self.hand_off(
            MailboxPerson(password="wrong", signed_in_seconds=0.5)
        )

        self.assertEqual("taken_back", outcome(terminal))
        self.assertEqual([Attendance.GAVE_UP], attendant.attended)

    def test_a_tab_already_signed_in_needs_nothing_from_the_person(self) -> None:
        self.site.handle(
            "GET", MAIL_PATH, headers={"Cookie": f"{MAIL_SESSION_COOKIE}=signed-in"}
        )

        terminal, attendant = self.hand_off(MailboxPerson())

        self.assertEqual("taken_back", outcome(terminal))
        self.assertEqual([], self.driver.forwarded_inputs)
        self.assertEqual({"handoffs": 1, "attended": ["signed_in"]}, attendant.record())


if __name__ == "__main__":
    unittest.main()
