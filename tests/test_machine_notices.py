from __future__ import annotations

import dataclasses
import tempfile
from pathlib import Path
from typing import cast
from unittest import mock

from betake.broker import Broker
from betake.journal import MachineIdentityEvent
from betake.machine_identity import IdentityField, load_machine_identity
from betake.machine_setup import MachineSetup, MachineSetupError
from betake.protocol import ProtocolError
from betake.protocol.errors import IDENTITY_INCOMPATIBLE
from betake.protocol.warning_codes import (
    MACHINE_IDENTITY_CHANGED,
    MACHINE_IDENTITY_SET_UP,
)
from tests.broker_client import (
    result_of,
)
from tests.broker_test_support import (
    FIRST_RESTART_ONLY,
    FakeDriver,
    RunningBroker,
)
from tests.test_browser_supervision import _SupervisionTestCase
from tests.test_machine_setup import SERVER
from tests.test_restart_warning import warnings_of

FIRST_SESSION = "machine-one"
SECOND_SESSION = "machine-two"


class MachineNoticeTests(_SupervisionTestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.machine = SERVER
        self.setup = MachineSetup(
            self.root / "data",
            measure=lambda: self.machine,
            repository=self.root / "repository",
        )
        self.events: list[MachineIdentityEvent] = []

    def prepare_launch(self) -> None:
        try:
            self.setup.apply()
        except MachineSetupError as error:
            raise ProtocolError(IDENTITY_INCOMPATIBLE, str(error)) from error

    def running(self) -> RunningBroker:
        broker = Broker(
            self.root / "broker.sock",
            driver=FakeDriver("https://example.test/"),
            supervision=FIRST_RESTART_ONLY,
            prepare_launch=self.prepare_launch,
            machine_setup=self.setup,
        )
        self.built = broker
        recorded = broker._record_event

        def record(event: object) -> None:
            if isinstance(event, MachineIdentityEvent):
                self.events.append(event)
            recorded(cast("MachineIdentityEvent", event))

        self.enterContext(mock.patch.object(broker, "_record_event", record))
        return RunningBroker(broker, start_browser=False)

    def report(self, who: str = FIRST_SESSION) -> str:
        return cast(
            "str", result_of(self.request(self.root, who, "machine.setup"))["report"]
        )

    def test_the_first_start_tells_only_the_triggering_workspace_once(self) -> None:
        with self.running():
            first = self.request(self.root, FIRST_SESSION, "page.get_url")
            other = self.request(self.root, SECOND_SESSION, "page.get_url")
            again = self.request(self.root, FIRST_SESSION, "page.get_url")

        (notice,) = warnings_of(first)
        self.assertEqual(MACHINE_IDENTITY_SET_UP, notice["code"])
        self.assertIn("betake machine identity shows it", cast("str", notice["detail"]))
        self.assertEqual([], warnings_of(other))
        self.assertEqual([], warnings_of(again))
        self.assertEqual(
            [(field, None) for field in IdentityField],
            [(event.field, event.old) for event in self.events],
        )

    def test_a_changed_machine_is_journalled_and_noticed_at_the_next_start(
        self,
    ) -> None:
        self.setup.apply()
        self.setup.take_reports()
        self.machine = dataclasses.replace(SERVER, time_zone="Europe/Paris")

        with self.running():
            started = self.request(self.root, FIRST_SESSION, "page.get_url")

        (notice,) = warnings_of(started)
        self.assertEqual(MACHINE_IDENTITY_CHANGED, notice["code"])
        self.assertIn("time zone UTC -> Europe/Paris", cast("str", notice["detail"]))
        self.assertEqual(
            [(IdentityField.TIME_ZONE, "UTC", "Europe/Paris")],
            [(event.field, event.old, event.new) for event in self.events],
        )

    def test_setup_applies_a_change_while_the_browser_is_stopped(self) -> None:
        self.setup.apply()
        self.setup.take_reports()
        self.machine = dataclasses.replace(SERVER, logical_cores=8)

        with self.running():
            report = self.report()
            started = self.request(self.root, FIRST_SESSION, "page.get_url")

        self.assertIn("changed: logical cores 4 -> 8", report)
        self.assertIn("applied", report)
        self.assertEqual(8, load_machine_identity(self.setup.path).logical_cores)
        self.assertEqual(
            [(IdentityField.LOGICAL_CORES, "4", "8")],
            [(event.field, event.old, event.new) for event in self.events],
        )
        self.assertEqual([], warnings_of(started))

    def test_setup_leaves_a_running_browser_on_its_identity(self) -> None:
        with self.running():
            self.request(self.root, FIRST_SESSION, "page.get_url")
            self.machine = dataclasses.replace(SERVER, logical_cores=8)
            report = self.report()
            repeated = self.report(SECOND_SESSION)

        self.assertIn("applies at its next start", report)
        self.assertIn("running sessions keep the current identity", repeated)
        self.assertEqual(4, load_machine_identity(self.setup.path).logical_cores)

    def test_an_unchanged_machine_reports_itself_unchanged(self) -> None:
        with self.running():
            self.request(self.root, FIRST_SESSION, "page.get_url")
            report = self.report()

        self.assertIn("graphics: measured when the browser starts", report)
        self.assertIn("this machine is unchanged", report)
        self.assertNotIn("changed:", report)

    def test_an_unusable_identity_names_its_next_step_to_the_caller(self) -> None:
        self.setup.apply()
        self.setup.path.write_text("{}", encoding="utf-8")

        with self.running():
            refused = self.request(self.root, FIRST_SESSION, "page.get_url")
            asked = self.request(self.root, FIRST_SESSION, "machine.setup")

        for response in (refused, asked):
            self.assertEqual("identity_incompatible", self.error_code(response))
            self.assertIn("remove that file", self.error_detail(response))
            self.assertIn("betake machine identity", self.error_detail(response))
