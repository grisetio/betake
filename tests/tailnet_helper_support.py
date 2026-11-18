from __future__ import annotations

import asyncio
import os
import queue
import socket
import time
from collections.abc import Callable, Mapping

from betake.firefox_channel import (
    BinaryFrame,
    FrameDecoder,
    MessageFrame,
    encode_message,
)
from betake.tailnet_view import HelperConnection, TailnetView

HOST = "view.example.ts.net"
HELPER_TIMEOUT = 10.0
RUNNING: Mapping[str, object] = {
    "type": "node",
    "state": "running",
    "tagged": False,
}
READY: Mapping[str, object] = {"type": "ready", "host": HOST}


class _Exited:
    returncode: int | None = 0

    async def wait(self) -> int:
        return 0

    def kill(self) -> None:
        pass


class FakeHelper:
    def __init__(self, connection: socket.socket) -> None:
        self.connection = connection
        self.connection.settimeout(HELPER_TIMEOUT)
        self.decoder = FrameDecoder()
        self.frames: list[MessageFrame | BinaryFrame] = []
        self.received: list[MessageFrame | BinaryFrame] = []

    def send(self, message: Mapping[str, object]) -> None:
        self.connection.sendall(encode_message(message))

    def next(self) -> MessageFrame | BinaryFrame | None:
        while not self.frames:
            data = self.connection.recv(65536)
            if not data:
                return None
            self.frames.extend(self.decoder.feed(data))
        frame = self.frames.pop(0)
        self.received.append(frame)
        return frame

    def expect(self, kind: str) -> MessageFrame | BinaryFrame:
        while (frame := self.next()) is not None:
            header = frame.message if isinstance(frame, MessageFrame) else frame.header
            if header.get("type") == kind:
                return frame
        raise AssertionError(f"the helper got no {kind!r} frame")

    def expect_message(self, kind: str) -> Mapping[str, object]:
        frame = self.expect(kind)
        assert isinstance(frame, MessageFrame), frame
        return frame.message

    def expect_media(self) -> BinaryFrame:
        frame = self.expect("media")
        assert isinstance(frame, BinaryFrame), frame
        return frame

    def drain(self) -> None:
        while self.next() is not None:
            pass

    def close(self) -> None:
        self.connection.close()


class InProcessHelpers:
    def __init__(self) -> None:
        self.started: queue.Queue[socket.socket] = queue.Queue()

    async def spawn(self) -> HelperConnection:
        ours, theirs = socket.socketpair()
        self.started.put(theirs)
        reader, writer = await asyncio.open_unix_connection(sock=ours)
        return HelperConnection(reader, writer, _Exited())

    def accept(self) -> FakeHelper:
        return FakeHelper(self.started.get(timeout=HELPER_TIMEOUT))

    def next(self) -> FakeHelper:
        helper = self.accept()
        helper.send(RUNNING)
        helper.send(READY)
        return helper


class RecordedSpawns(InProcessHelpers):
    def __init__(self) -> None:
        super().__init__()
        self.commands: list[tuple[tuple[str, ...], Mapping[str, object]]] = []

    async def create_subprocess_exec(self, *command: str, **options: object) -> _Exited:
        self.commands.append((command, options))
        descriptor = int(command[command.index("-pipe-fd") + 1])
        self.started.put(socket.socket(fileno=os.dup(descriptor)))
        return _Exited()


def wait_until(condition: Callable[[], bool]) -> None:
    deadline = time.monotonic() + HELPER_TIMEOUT
    while not condition():
        if time.monotonic() > deadline:
            raise AssertionError("the condition never held")
        time.sleep(0.01)


async def serving(view: TailnetView) -> None:
    async with asyncio.timeout(HELPER_TIMEOUT):
        while not view.serving:
            await asyncio.sleep(0.01)
