from __future__ import annotations

import contextlib
import socket
import threading
from collections.abc import Mapping, Sequence
from pathlib import Path
from types import TracebackType
from typing import Final, Self, cast

from .cases import Step
from .frames import FrameError, FrameReader, encode

REQUEST_ID: Final = "<request-id>"
CONNECTION_TIMEOUT_SECONDS: Final = 15.0
ACCEPT_POLL_SECONDS: Final = 0.05

type Received = dict[str, object] | str


def _substitute(value: object, request_id: str) -> object:
    if value == REQUEST_ID:
        return request_id
    if isinstance(value, Mapping):
        return substitute(cast("Mapping[str, object]", value), request_id)
    if isinstance(value, list):
        return [_substitute(item, request_id) for item in value]
    return value


def substitute(
    message: Mapping[str, object], request_id: str | None
) -> dict[str, object]:
    if request_id is None:
        return dict(message)
    return {key: _substitute(item, request_id) for key, item in message.items()}


def refuse_at(path: Path) -> None:
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as unbound:
        unbound.bind(str(path))


class FakeBroker:
    def __init__(self, path: Path, script: Sequence[Sequence[Step]]) -> None:
        self._path = path
        self._script = script
        self._listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._stopped = threading.Event()
        self._threads: list[threading.Thread] = []
        self._accepting = threading.Thread(target=self._accept, daemon=True)
        self.connections: list[list[Received]] = []

    def __enter__(self) -> Self:
        self._listener.bind(str(self._path))
        self._listener.listen()
        self._listener.settimeout(ACCEPT_POLL_SECONDS)
        self._accepting.start()
        return self

    def __exit__(
        self,
        kind: type[BaseException] | None,
        error: BaseException | None,
        traceback: TracebackType | None,
    ) -> None:
        self._stopped.set()
        self._accepting.join()
        self._listener.close()
        for thread in self._threads:
            thread.join(CONNECTION_TIMEOUT_SECONDS)

    def _accept(self) -> None:
        while not self._stopped.is_set():
            try:
                connection, _ = self._listener.accept()
            except TimeoutError:
                continue
            received: list[Received] = []
            index = len(self.connections)
            steps = self._script[index] if index < len(self._script) else ()
            self.connections.append(received)
            thread = threading.Thread(
                target=self._converse, args=(connection, steps, received), daemon=True
            )
            self._threads.append(thread)
            thread.start()

    def _converse(
        self, connection: socket.socket, steps: Sequence[Step], received: list[Received]
    ) -> None:
        with connection:
            connection.settimeout(CONNECTION_TIMEOUT_SECONDS)
            reader = FrameReader(connection)
            request_id: str | None = None
            try:
                for step in steps:
                    message = reader.read()
                    if message is None:
                        return
                    received.append(message)
                    named = message.get("request_id")
                    if isinstance(named, str):
                        request_id = named
                    for reply in step.send:
                        connection.sendall(encode(substitute(reply, request_id)))
                with contextlib.suppress(OSError):
                    connection.shutdown(socket.SHUT_WR)
                while (message := reader.read()) is not None:
                    received.append(message)
            except FrameError as error:
                received.append(f"invalid frame: {error}")
            except OSError as error:
                received.append(
                    f"connection failed: {error.strerror or type(error).__name__}"
                )
