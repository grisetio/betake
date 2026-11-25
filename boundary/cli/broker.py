from __future__ import annotations

import contextlib
import socket
import threading
import time
from collections.abc import Mapping, Sequence
from pathlib import Path
from types import TracebackType
from typing import Final, Self, cast

from ..frames import FrameError, FrameReader, decode_payload, encode
from .cases import Step

REQUEST_ID: Final = "<request-id>"
CHUNK_PAUSE_SECONDS: Final = 0.02
ACCEPT_POLL_SECONDS: Final = 0.05


def refuse_at(path: Path) -> None:
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as unbound:
        unbound.bind(str(path))


def _request_id(payload: bytes) -> str | None:
    try:
        named = decode_payload(payload).get("request_id")
    except FrameError:
        return None
    return named if isinstance(named, str) else None


def _substituted(value: object, request_id: str) -> object:
    if value == REQUEST_ID:
        return request_id
    if isinstance(value, Mapping):
        return {
            key: _substituted(item, request_id)
            for key, item in cast("Mapping[str, object]", value).items()
        }
    if isinstance(value, list):
        return [_substituted(item, request_id) for item in value]
    return value


def reply_stream(
    replies: Sequence[bytes | Mapping[str, object]], request_id: str | None
) -> bytes:
    stream = bytearray()
    for reply in replies:
        if isinstance(reply, bytes):
            stream.extend(reply)
            continue
        message = reply if request_id is None else _substituted(reply, request_id)
        stream.extend(encode(cast("Mapping[str, object]", message)))
    return bytes(stream)


def _chunks(stream: bytes, sizes: Sequence[int]) -> list[bytes]:
    pieces: list[bytes] = []
    offset = 0
    for size in sizes:
        if offset >= len(stream):
            break
        pieces.append(stream[offset : offset + size])
        offset += size
    if offset < len(stream):
        pieces.append(stream[offset:])
    return pieces


class FakeBroker:
    def __init__(
        self, path: Path, script: Sequence[Sequence[Step]], timeout: float
    ) -> None:
        self._path = path
        self._script = script
        self._timeout = timeout
        self._listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._stopped = threading.Event()
        self._threads: list[threading.Thread] = []
        self._accepting = threading.Thread(target=self._accept, daemon=True)
        self.hanging = threading.Event()
        self.connections: list[list[bytes | str]] = []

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
            thread.join(self._timeout)

    def _accept(self) -> None:
        while not self._stopped.is_set():
            try:
                connection, _ = self._listener.accept()
            except TimeoutError:
                continue
            received: list[bytes | str] = []
            index = len(self.connections)
            steps = self._script[index] if index < len(self._script) else ()
            self.connections.append(received)
            thread = threading.Thread(
                target=self._converse, args=(connection, steps, received), daemon=True
            )
            self._threads.append(thread)
            thread.start()

    def _converse(
        self,
        connection: socket.socket,
        steps: Sequence[Step],
        received: list[bytes | str],
    ) -> None:
        with connection:
            connection.settimeout(self._timeout + 5)
            reader = FrameReader(connection)
            request_id: str | None = None
            hanging = False
            try:
                for step in steps:
                    payload = reader.read()
                    if payload is None:
                        return
                    received.append(payload)
                    request_id = _request_id(payload) or request_id
                    stream = reply_stream(step.send, request_id)
                    for number, piece in enumerate(_chunks(stream, step.chunks)):
                        if number:
                            time.sleep(CHUNK_PAUSE_SECONDS)
                        connection.sendall(piece)
                    if step.hang:
                        hanging = True
                        self.hanging.set()
                        break
                if not hanging:
                    with contextlib.suppress(OSError):
                        connection.shutdown(socket.SHUT_WR)
                while (payload := reader.read()) is not None:
                    received.append(payload)
            except FrameError as error:
                received.append(f"invalid frame: {error}")
            except TimeoutError:
                received.append(
                    "the binary kept the connection open past the time limit"
                )
            except ConnectionResetError as error:
                if not hanging:
                    received.append(
                        f"connection failed: {error.strerror or type(error).__name__}"
                    )
            except OSError as error:
                received.append(
                    f"connection failed: {error.strerror or type(error).__name__}"
                )
