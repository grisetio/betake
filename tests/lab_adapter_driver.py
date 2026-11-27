from __future__ import annotations

import asyncio
import os
import select
import sys
import time
from typing import BinaryIO, Final, TextIO

from betake.adapter import (
    AdapterCodec,
    AdapterFrameDecoder,
    AdapterMessage,
    Cancel,
    ElementTarget,
    Event,
    Hello,
    Request,
    Result,
    Welcome,
)
from betake.adapter.schema import load_schema
from betake.driver import (
    BrowserMode,
    DriverFrame,
    DriverPageLoad,
    DriverTab,
    LaunchConfiguration,
    LoadState,
)
from betake.protocol import ProtocolError

CODEC: Final = AdapterCodec()
MAJOR: Final = load_schema().major
DEADLINE_MS: Final = 30_000
READ_TIMEOUT_S: Final = 10.0
FAKE_CAPABILITIES: Final = (
    "core",
    "observe",
    "page_script",
    "page_data",
    "page_activity",
    "uploads",
    "dialogs",
    "downloads",
    "frame_stream",
    "window",
)
TAB: Final = "tab-a"
PAGE: Final = "https://fake.test/page"
NEVER_LOADS: Final = "https://fake.test/never"
JPEG: Final = b"\xff\xd8fake frame\xff\xd9"


def expect(actual: object, expected: object, what: str) -> None:
    if actual != expected:
        raise AssertionError(f"{what}: expected {expected!r}, got {actual!r}")


class Broker:
    def __init__(
        self,
        incoming: BinaryIO,
        outgoing: BinaryIO,
        log: TextIO,
        read_timeout_s: float = READ_TIMEOUT_S,
    ) -> None:
        self._incoming = incoming
        self._outgoing = outgoing
        self._log = log
        self._read_timeout_s = read_timeout_s
        self._decoder = AdapterFrameDecoder()
        self._operations: dict[int, str] = {}
        self._read: list[AdapterMessage] = []
        self._next_id = 1

    def send(self, *messages: AdapterMessage) -> None:
        for message in messages:
            print(f"-> {message!r}", file=self._log)
        self._outgoing.write(b"".join(CODEC.encode(message) for message in messages))
        self._outgoing.flush()

    def named(self, operation: str, **arguments: object) -> Request:
        request_id = self._next_id
        self._next_id += 1
        self._operations[request_id] = operation
        return Request(request_id, operation, DEADLINE_MS, arguments)

    def request(self, operation: str, **arguments: object) -> int:
        request = self.named(operation, **arguments)
        self.send(request)
        return request.request_id

    def read(self, deadline: float | None = None) -> AdapterMessage:
        if deadline is None:
            deadline = time.monotonic() + self._read_timeout_s
        while not self._read:
            remaining = deadline - time.monotonic()
            ready = (
                remaining > 0 and select.select([self._incoming], [], [], remaining)[0]
            )
            if not ready:
                raise AssertionError(
                    f"no message from the adapter within {self._read_timeout_s:g}s"
                )
            data = os.read(self._incoming.fileno(), 65536)
            if not data:
                raise AssertionError("the adapter closed its output")
            self._read.extend(
                CODEC.decode(raw, self._operations) for raw in self._decoder.feed(data)
            )
        message = self._read.pop(0)
        print(f"<- {message!r}", file=self._log)
        return message

    def until_result(self, request_id: int) -> tuple[list[Event], Result]:
        events: list[Event] = []
        deadline = time.monotonic() + self._read_timeout_s
        while True:
            message = self.read(deadline)
            if isinstance(message, Event):
                events.append(message)
                continue
            if not isinstance(message, Result) or message.request_id != request_id:
                raise AssertionError(
                    f"expected the result of {request_id}: {message!r}"
                )
            if message.error is not None:
                print(f"   error {message.error!r}", file=self._log)
            return events, message

    def call(self, operation: str, **arguments: object) -> tuple[list[Event], Result]:
        return self.until_result(self.request(operation, **arguments))


def drive(broker: Broker) -> None:
    broker.send(Hello((0,), MAJOR))
    welcome = broker.read()
    if not isinstance(welcome, Welcome):
        raise TypeError(f"no welcome: {welcome!r}")
    expect(welcome.engine_name, "fake", "engine")
    expect(welcome.minor, 0, "minor")
    expect(welcome.capabilities, FAKE_CAPABILITIES, "declared capabilities")
    expect(
        broker.read(),
        Event("launch_configuration", {"configuration": None}),
        "the event after welcome",
    )

    events, started = broker.call("start")
    expect(
        events,
        [
            Event(
                "launch_configuration",
                {
                    "configuration": LaunchConfiguration(
                        BrowserMode.HEADLESS, "fake 1.0", (), "fake"
                    )
                },
            )
        ],
        "start's events",
    )
    expect(started, Result(1, "start"), "start's result")

    _, created = broker.call("create_tab", url=None, tab_id=TAB, jar=None)
    expect(created.value, DriverTab(TAB, "about:blank", ""), "the created tab")

    events, navigated = broker.call(
        "navigate", tab_id=TAB, url=PAGE, wait_until=LoadState.DOM_CONTENT_LOADED
    )
    expect(
        events,
        [
            Event("network_request_started", {"tab_id": TAB, "request": "request-1"}),
            Event("tab_navigated", {"tab_id": TAB, "url": PAGE}),
            Event(
                "page_loaded",
                {"tab_id": TAB, "load": DriverPageLoad(PAGE, 200)},
            ),
            Event("network_request_ended", {"tab_id": TAB, "request": "request-1"}),
        ],
        "the events before navigate's result",
    )
    expect(
        navigated.value,
        DriverTab(TAB, PAGE, f"Fake {PAGE}"),
        "the navigated tab",
    )

    _, hovered = broker.call("hover", tab_id=TAB, target=ElementTarget("0:main:e1"))
    error = hovered.error
    if not isinstance(error, ProtocolError):
        raise TypeError(f"hover did not fail: {hovered!r}")
    expect(error.code, "unsupported_operation", "an undeclared capability's error")

    slow = broker.request(
        "navigate", tab_id=TAB, url=NEVER_LOADS, wait_until=LoadState.DOM_CONTENT_LOADED
    )
    broker.send(Cancel(slow))
    broker.send(Cancel(slow))
    _, cancelled = broker.until_result(slow)
    if not isinstance(cancelled.error, asyncio.CancelledError):
        raise TypeError(f"the cancelled request ended as {cancelled!r}")

    stream = broker.request("stream_frames_open", tab_id=TAB)
    events, opened = broker.until_result(stream)
    expect((events, opened.error), ([], None), "the stream's open")
    expect(
        broker.read(),
        Event("stream_frame", {"stream": stream, "frame": DriverFrame(JPEG, 1, 1)}),
        "the first frame and its attachment",
    )
    events, synced = broker.call("sync")
    expect(
        events,
        [Event("stream_frame", {"stream": stream, "frame": DriverFrame(JPEG, 2, 1)})],
        "the frame before sync's result",
    )
    expect(synced.error, None, "sync")
    events, closed = broker.call("stream_close", stream=stream)
    expect((events, closed.error), ([], None), "the stream's close")
    events, synced = broker.call("sync")
    expect((events, synced.error), ([], None), "nothing after the stream closed")

    cancelled_open = broker.named("stream_frames_open", tab_id=TAB)
    broker.send(cancelled_open, Cancel(cancelled_open.request_id))
    events, unopened = broker.until_result(cancelled_open.request_id)
    if not isinstance(unopened.error, asyncio.CancelledError):
        raise TypeError(f"the cancelled stream open ended as {unopened!r}")
    events, synced = broker.call("sync")
    expect((events, synced.error), ([], None), "a cancelled open leaves no stream")


def main() -> None:
    read_timeout_s = float(sys.argv[1]) if len(sys.argv) > 1 else READ_TIMEOUT_S
    drive(Broker(sys.stdin.buffer, sys.stdout.buffer, sys.stderr, read_timeout_s))
    sys.stdout.buffer.close()
    print("ok: the Python codec drove the lab adapter core", file=sys.stderr)


if __name__ == "__main__":
    main()
