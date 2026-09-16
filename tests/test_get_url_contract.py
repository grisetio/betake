from __future__ import annotations

import asyncio
import json
import os
import shutil
import socket
import stat
import struct
import subprocess
import tempfile
import threading
import unittest
import uuid
from collections.abc import Callable
from pathlib import Path
from typing import Self

from live_web.broker import Broker, WorkspaceCredential
from live_web.driver import DriverTab, PageOpenedHandler
from live_web.protocol import ProtocolError, decode_payload, encode_frame

_LENGTH_PREFIX = struct.Struct(">I")


def receive_message(connection: socket.socket) -> dict[str, object]:
    prefix = connection.recv(_LENGTH_PREFIX.size)
    if len(prefix) != _LENGTH_PREFIX.size:
        raise RuntimeError("connection closed before the frame prefix")
    (length,) = _LENGTH_PREFIX.unpack(prefix)
    payload = bytearray()
    while len(payload) < length:
        chunk = connection.recv(length - len(payload))
        if not chunk:
            raise RuntimeError("connection closed before the frame payload")
        payload.extend(chunk)
    return decode_payload(bytes(payload))


class FakeDriver:
    def __init__(self, url: str) -> None:
        self.url = url
        self.tab_ids: list[str | None] = []
        self.next_tab = 1

    def set_page_opened_handler(self, handler: PageOpenedHandler) -> None:
        pass

    async def create_tab(self, url: str | None = None) -> DriverTab:
        tab = DriverTab(f"tab-{self.next_tab}", "about:blank", "")
        self.next_tab += 1
        return tab

    async def navigate(
        self, tab_id: str, url: str, *, wait_until: str
    ) -> DriverTab:
        return DriverTab(tab_id, url, "")

    async def traverse_history(
        self, tab_id: str, direction: str, *, wait_until: str
    ) -> DriverTab:
        return DriverTab(tab_id, self.url, "")

    async def reload(self, tab_id: str, *, wait_until: str) -> DriverTab:
        return DriverTab(tab_id, self.url, "")

    async def get_url(self, tab_id: str) -> str:
        self.tab_ids.append(tab_id)
        if tab_id == "missing-tab":
            raise ProtocolError("not_found", "tab was not found")
        return self.url

    async def close_tab(self, tab_id: str) -> None:
        pass

    async def dispose_workspace_tabs(
        self, workspace_id: str, tab_ids: tuple[str, ...], disposition: str
    ) -> None:
        pass


class SingleReplyBroker:
    def __init__(self, socket_path: Path, reply: dict[str, object]) -> None:
        self.socket_path = socket_path
        self.reply = reply
        self.listener: socket.socket | None = None
        self.error: Exception | None = None
        self.thread = threading.Thread(target=self._run, daemon=True)

    def _run(self) -> None:
        assert self.listener is not None
        try:
            connection, _ = self.listener.accept()
            with connection:
                receive_message(connection)
                connection.sendall(encode_frame(self.reply))
        except (AssertionError, OSError, RuntimeError) as error:
            self.error = error

    def __enter__(self) -> Self:
        self.listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.listener.bind(str(self.socket_path))
        self.listener.listen()
        self.thread.start()
        return self

    def __exit__(self, *args: object) -> None:
        assert self.listener is not None
        self.listener.close()
        self.thread.join(5)
        if self.thread.is_alive():
            raise RuntimeError("reply broker did not stop")
        if self.error is not None:
            raise self.error


class RunningBroker:
    def __init__(self, broker: Broker) -> None:
        self.broker = broker
        self.loop = asyncio.new_event_loop()
        self.thread = threading.Thread(target=self._run, daemon=True)

    def _run(self) -> None:
        asyncio.set_event_loop(self.loop)
        self.loop.run_forever()

    def __enter__(self) -> Self:
        self.thread.start()
        asyncio.run_coroutine_threadsafe(self.broker.start(), self.loop).result(5)
        return self

    def __exit__(self, *args: object) -> None:
        asyncio.run_coroutine_threadsafe(self.broker.close(), self.loop).result(5)
        self.loop.call_soon_threadsafe(self.loop.stop)
        self.thread.join(5)
        self.loop.close()


class GetUrlContractTests(unittest.TestCase):
    credential = "11" * 32

    def seed_credential(self, root: Path) -> None:
        path = root / "workspace.credential"
        path.write_text(self.credential + "\n", encoding="utf-8")
        path.chmod(0o600)

    def broker(
        self,
        root: Path,
        driver: FakeDriver,
        peer_uid: Callable[[socket.socket], int] | None = None,
    ) -> Broker:
        credentials = (
            WorkspaceCredential.create(
                principal="researcher",
                workspace_id="workspace-1",
                credential=self.credential,
            ),
        )
        if peer_uid is None:
            return Broker(
                root / "broker.sock", credentials=credentials, driver=driver
            )
        return Broker(
            root / "broker.sock",
            credentials=credentials,
            driver=driver,
            peer_uid=peer_uid,
        )

    def run_cli(self, root: Path, *arguments: str) -> subprocess.CompletedProcess[str]:
        environment = os.environ.copy()
        environment["LIVE_WEB_SOCKET_PATH"] = str(root / "broker.sock")
        environment["LIVE_WEB_CREDENTIAL_PATH"] = str(root / "workspace.credential")
        executable = shutil.which("live-web")
        self.assertIsNotNone(executable)
        return subprocess.run(
            [executable or "live-web", *arguments],
            text=True,
            capture_output=True,
            env=environment,
            check=False,
        )

    def test_plain_get_url_uses_the_real_cli_broker_and_fake_driver(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.seed_credential(root)
            driver = FakeDriver("https://example.test/fake-tab")
            broker = self.broker(root, driver)

            with RunningBroker(broker):
                completed = self.run_cli(root, "get", "url")
                socket_mode = stat.S_IMODE((root / "broker.sock").stat().st_mode)

            self.assertEqual(0, completed.returncode)
            self.assertEqual("https://example.test/fake-tab\n", completed.stdout)
            self.assertEqual("", completed.stderr)
            self.assertEqual(0o600, socket_mode)
            self.assertEqual(["tab-1"], driver.tab_ids)

    def test_json_get_url_has_a_fresh_random_request_id_and_typed_tab(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.seed_credential(root)
            driver = FakeDriver("https://example.test/fake-tab")

            with RunningBroker(self.broker(root, driver)):
                self.run_cli(root, "tab", "list", "--json")
                first = self.run_cli(
                    root,
                    "get",
                    "url",
                    "--tab",
                    "tab-1",
                    "--queue-timeout",
                    "1.5s",
                    "--json",
                )
                second = self.run_cli(root, "get", "url", "--json")

            first_output = json.loads(first.stdout)
            second_output = json.loads(second.stdout)
            first_id = uuid.UUID(first_output["request_id"])
            second_id = uuid.UUID(second_output["request_id"])
            self.assertEqual(0, first.returncode)
            self.assertEqual("", first.stderr)
            self.assertEqual("succeeded", first_output["status"])
            self.assertEqual(
                {"url": "https://example.test/fake-tab"}, first_output["result"]
            )
            self.assertEqual(4, first_id.version)
            self.assertEqual(4, second_id.version)
            self.assertNotEqual(first_id, second_id)
            self.assertEqual(["tab-1", "tab-1"], driver.tab_ids)

    def test_invalid_broker_frame_has_a_clean_cli_diagnostic(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.seed_credential(root)

            results: list[subprocess.CompletedProcess[str]] = []
            for arguments in (("get", "url"), ("get", "url", "--json")):
                with SingleReplyBroker(root / "broker.sock", {"type": "welcome"}):
                    results.append(self.run_cli(root, *arguments))
                (root / "broker.sock").unlink()

            for completed in results:
                with self.subTest(arguments=completed.args):
                    self.assertEqual(1, completed.returncode)
                    self.assertEqual("", completed.stdout)
                    self.assertTrue(completed.stderr.startswith("live-web: "))
                    self.assertIn("invalid_handshake", completed.stderr)
                    self.assertNotIn("Traceback", completed.stderr)

    def test_typed_failure_uses_the_selected_output_channel_and_exit_one(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.seed_credential(root)
            driver = FakeDriver("https://example.test/fake-tab")

            with RunningBroker(self.broker(root, driver)):
                plain = self.run_cli(root, "get", "url", "--tab", "missing-tab")
                structured = self.run_cli(
                    root, "get", "url", "--tab", "missing-tab", "--json"
                )

            self.assertEqual(1, plain.returncode)
            self.assertEqual("", plain.stdout)
            self.assertEqual("not_found: tab was not found\n", plain.stderr)
            self.assertEqual(1, structured.returncode)
            self.assertEqual("", structured.stderr)
            output = json.loads(structured.stdout)
            self.assertEqual("failed", output["status"])
            self.assertEqual(
                {"code": "not_found", "detail": "tab was not found"},
                output["error"],
            )
            self.assertEqual(4, uuid.UUID(output["request_id"]).version)

    def test_invalid_registry_argument_is_rejected_before_acceptance(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver("https://example.test/fake-tab")
            with (
                RunningBroker(self.broker(root, driver)),
                socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection,
            ):
                connection.settimeout(2)
                connection.connect(str(root / "broker.sock"))
                connection.sendall(
                    encode_frame(
                        {
                            "type": "hello",
                            "protocol": {"major": 1, "minors": [0]},
                            "role": "command",
                            "credential": self.credential,
                        }
                    )
                )
                self.assertEqual("welcome", receive_message(connection)["type"])
                connection.sendall(
                    encode_frame(
                        {
                            "type": "request",
                            "request_id": "request-invalid-tab",
                            "operation": "page.get_url",
                            "arguments": {
                                "tab_id": "",
                                "queue_timeout_ms": 120_000,
                            },
                        }
                    )
                )

                rejected = receive_message(connection)
                self.assertEqual(b"", connection.recv(1))

            self.assertEqual("error", rejected["type"])
            error = rejected["error"]
            self.assertIsInstance(error, dict)
            assert isinstance(error, dict)
            self.assertEqual("protocol_violation", error["code"])
            self.assertIn("invalid_request", error["detail"])
            self.assertEqual([], driver.tab_ids)

    def test_wrong_uid_and_wrong_credential_are_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver("https://example.test/fake-tab")
            with (
                RunningBroker(self.broker(root, driver)),
                socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection,
            ):
                connection.settimeout(2)
                connection.connect(str(root / "broker.sock"))
                connection.sendall(
                    encode_frame(
                        {
                            "type": "hello",
                            "protocol": {"major": 1, "minors": [0]},
                            "role": "command",
                            "credential": "wrong-credential",
                        }
                    )
                )
                wrong_credential = receive_message(connection)
                self.assertEqual(b"", connection.recv(1))

            wrong_uid_root = root / "wrong-uid"
            wrong_uid = self.broker(
                wrong_uid_root,
                driver,
                peer_uid=lambda _connection: os.geteuid() + 1,
            )
            with (
                RunningBroker(wrong_uid),
                socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection,
            ):
                connection.settimeout(2)
                connection.connect(str(wrong_uid_root / "broker.sock"))
                rejected_uid = receive_message(connection)
                self.assertEqual(b"", connection.recv(1))

        expected = {
            "type": "error",
            "error": {
                "code": "authentication_failed",
                "detail": "peer or credential was not accepted",
            },
        }
        self.assertEqual(expected, wrong_credential)
        self.assertEqual(expected, rejected_uid)
        self.assertNotIn("wrong-credential", json.dumps(wrong_credential))


if __name__ == "__main__":
    unittest.main()
