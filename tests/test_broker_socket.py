from __future__ import annotations

import asyncio
import socket
import tempfile
import unittest
from pathlib import Path

from live_web.authority import AdministratorCredential
from live_web.broker import Broker
from live_web.observation import ObservationEngine
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    FakeDriver,
    RunningBroker,
    open_command_request,
    receive_message,
)


def broker_at(path: Path) -> Broker:
    driver = FakeDriver()
    return Broker(
        path,
        driver=driver,
        observations=ObservationEngine(driver),
        administrator_credentials=(
            AdministratorCredential.create(
                principal="test-administrator",
                credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
            ),
        ),
    )


def leave_dead_socket(path: Path) -> None:
    listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    listener.bind(str(path))
    listener.close()


class BrokerSocketTests(unittest.TestCase):
    def test_a_socket_left_by_a_dead_broker_is_replaced(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "broker.sock"
            leave_dead_socket(path)

            with (
                RunningBroker(broker_at(path), start_browser=False),
                open_command_request(
                    path,
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    request_id="status-after-dead-socket",
                    operation="admin.status",
                    arguments={},
                ) as connection,
            ):
                accepted = receive_message(connection)

        self.assertEqual("accepted", accepted["type"])

    def test_a_socket_with_a_live_listener_is_left_alone(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "broker.sock"
            listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            listener.bind(str(path))
            listener.listen()
            try:
                with self.assertRaises(FileExistsError):
                    asyncio.run(broker_at(path).start())
                probe = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                probe.connect(str(path))
                probe.close()
            finally:
                listener.close()

    def test_a_path_that_is_not_a_socket_is_never_removed(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "broker.sock"
            path.write_text("not a socket")

            with self.assertRaises(FileExistsError):
                asyncio.run(broker_at(path).start())

            self.assertEqual("not a socket", path.read_text())


if __name__ == "__main__":
    unittest.main()
