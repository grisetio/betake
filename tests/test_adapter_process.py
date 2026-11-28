from __future__ import annotations

import asyncio
import contextlib
import dataclasses
import errno
import threading
import unittest
from collections.abc import AsyncIterator, Callable, Mapping
from contextlib import asynccontextmanager
from typing import Any, cast
from unittest import mock

from betake.adapter.bindings import BROWSER_UNAVAILABLE_DETAIL, PYTHON_BINDINGS
from betake.adapter.codec import (
    AdapterCodec,
    AdapterMessage,
    Cancel,
    Event,
    Hello,
    Request,
    Result,
)
from betake.adapter.firefox import FirefoxAdapter
from betake.adapter.framing import AdapterFrameDecoder
from betake.adapter.schema import load_schema
from betake.adapter.server import AdapterServer
from betake.driver import (
    UNSET,
    Crop,
    DriverPageLoad,
    FrameHandler,
    Unset,
)
from betake.launch_failures import LaunchCheckError, LaunchFailureCause
from betake.machine_setup import SetupReport
from betake.private_browsing import SupervisionPolicy
from betake.protocol import ProtocolError
from betake.protocol.errors import (
    BROWSER_CRASHED,
    BROWSER_UNAVAILABLE,
    NOT_FOUND,
    OUTPUT_TOO_LARGE,
    UNEXPECTED_FAILURE_DETAIL,
)
from betake.protocol.framing import FRAME_OUTPUT_TOO_LARGE_DETAIL, MAX_FRAME_BYTES
from tests import test_private_browsing
from tests.adapter_fakes import LOOPBACK_ENGINE, FakeDriver, loopback_proxy


class _FailingDriver(FakeDriver):
    def __init__(self, launch_failure: Exception | None = None) -> None:
        super().__init__("https://example.test/")
        self.launch_failure = launch_failure

    async def start(self) -> None:
        if self.launch_failure is not None:
            raise self.launch_failure
        await super().start()

    async def get_url(self, tab_id: str) -> str:
        return "x" * MAX_FRAME_BYTES


class _Cropping(FakeDriver):
    def __init__(self) -> None:
        super().__init__("https://example.test/")

    async def stream_control(
        self, tab_id: str, *, crop: Crop | Unset | None = UNSET, **settings: Any
    ) -> Mapping[str, object]:
        assert isinstance(crop, Crop)
        return {"crop": dataclasses.asdict(crop)}


def _read_only() -> OSError:
    return OSError(errno.EROFS, "Read-only file system", "/private/profile")


def _wrapped_read_only() -> ProtocolError:
    try:
        raise _read_only()
    except OSError as error:
        try:
            raise ProtocolError(
                BROWSER_CRASHED, "the browser failed to start"
            ) from error
        except ProtocolError as wrapped:
            return wrapped


class AdapterFailureTests(unittest.IsolatedAsyncioTestCase):
    async def test_a_launch_failure_keeps_its_cause_across_the_adapter(self) -> None:
        for failure, detail in (
            (_wrapped_read_only(), "the browser failed to start"),
            (_read_only(), UNEXPECTED_FAILURE_DETAIL),
        ):
            proxy = loopback_proxy(_FailingDriver(failure))
            self.addAsyncCleanup(proxy.aclose)
            with (
                self.subTest(detail=detail),
                self.assertRaises(LaunchCheckError) as failed,
            ):
                await proxy.start()
            self.assertEqual(
                (
                    failed.exception.cause,
                    failed.exception.code,
                    failed.exception.detail,
                ),
                (LaunchFailureCause.READ_ONLY_FILESYSTEM, BROWSER_CRASHED, detail),
            )

    async def test_a_result_above_the_frame_limit_fails_as_too_large(self) -> None:
        proxy = loopback_proxy(_FailingDriver())
        self.addAsyncCleanup(proxy.aclose)
        await proxy.start()
        tab = await proxy.create_tab()

        with self.assertRaises(ProtocolError) as failed:
            await proxy.get_url(tab.tab_id)
        await proxy.check_health()

        self.assertEqual(
            (failed.exception.code, failed.exception.detail),
            (OUTPUT_TOO_LARGE, FRAME_OUTPUT_TOO_LARGE_DETAIL),
        )

    async def test_a_private_browser_in_backoff_stays_unavailable(
        self,
    ) -> None:
        routing = test_private_browsing.Routing(
            supervision=SupervisionPolicy(initial_delay=60.0)
        )
        proxy = loopback_proxy(routing.router)
        self.addAsyncCleanup(proxy.aclose)
        await proxy.start()
        routing.private.start_failures = 1

        with contextlib.suppress(Exception):
            await proxy.create_tab(jar="session-1")
        with self.assertRaises(ProtocolError) as unavailable:
            await proxy.create_tab(jar="session-1")

        self.assertEqual(
            (unavailable.exception.code, unavailable.exception.detail),
            (BROWSER_UNAVAILABLE, BROWSER_UNAVAILABLE_DETAIL),
        )

    async def test_the_applied_crop_comes_back_as_the_driver_returned_it(
        self,
    ) -> None:
        proxy = loopback_proxy(_Cropping())
        self.addAsyncCleanup(proxy.aclose)
        await proxy.start()
        tab = await proxy.create_tab()

        applied = await proxy.stream_control(tab.tab_id, crop=Crop(1, 2, 30, 40))

        self.assertEqual(applied["crop"], {"x": 1, "y": 2, "width": 30, "height": 40})


class _Wire:
    def __init__(
        self, serve: Callable[[Callable[[bytes], None]], AdapterServer]
    ) -> None:
        self.schema = load_schema()
        self.codec = AdapterCodec(self.schema, PYTHON_BINDINGS)
        self.decoder = AdapterFrameDecoder()
        self.operations: dict[int, str] = {}
        self.received: list[AdapterMessage] = []
        self.server = serve(self._read)
        self.server.feed(
            self.codec.encode(Hello(self.schema.minors, self.schema.major))
        )

    def _read(self, data: bytes) -> None:
        for raw in self.decoder.feed(data):
            self.received.append(self.codec.decode(raw, self.operations))

    def request(
        self, request_id: int, operation: str, arguments: Mapping[str, object]
    ) -> bytes:
        self.operations[request_id] = operation
        return self.codec.encode(Request(request_id, operation, None, arguments))

    def cancel(self, request_id: int) -> bytes:
        return self.codec.encode(Cancel(request_id))

    def since_welcome(self) -> list[str]:
        return [
            f"result {message.request_id}"
            if isinstance(message, Result)
            else f"event {message.name}"
            for message in self.received
            if isinstance(message, Result | Event)
            and not (
                isinstance(message, Event) and message.name == "launch_configuration"
            )
        ]

    def results(self) -> dict[int, Result]:
        return {
            message.request_id: message
            for message in self.received
            if isinstance(message, Result)
        }


async def _ticks(count: int = 20) -> None:
    for _ in range(count):
        await asyncio.sleep(0)


class _StartupFailure(FakeDriver):
    @asynccontextmanager
    async def stream_tab(
        self, tab_id: str, on_frame: FrameHandler
    ) -> AsyncIterator[None]:
        on_frame(self.streamed_frame)
        if self.encodes:
            raise ProtocolError(BROWSER_CRASHED, "the stream did not start")
        yield


class _GatedStream(FakeDriver):
    def __init__(self, url: str) -> None:
        super().__init__(url)
        self.opened = asyncio.Event()
        self.cleaned = asyncio.Event()
        self.opened.set()
        self.cleaned.set()

    @asynccontextmanager
    async def stream_tab(
        self, tab_id: str, on_frame: FrameHandler
    ) -> AsyncIterator[None]:
        self.stream_events.append(("start", tab_id))
        on_frame(self.streamed_frame)
        await self.opened.wait()
        try:
            yield
        finally:
            await self.cleaned.wait()
            self.stream_events.append(("stop", tab_id))


class _GatedPreparation:
    def __init__(self) -> None:
        self.entered = threading.Event()
        self.released = threading.Event()
        self.prepared: list[None] = []

    def prepare(self) -> None:
        self.prepared.append(None)
        self.entered.set()
        self.released.wait(5)

    def take_reports(self) -> tuple[SetupReport, ...]:
        return ()


class _Pinged:
    def __init__(self, pings: list[str], name: str) -> None:
        self._pings = pings
        self._name = name

    def set_report_handler(self, handler: Callable[[], None] | None) -> None:
        return None

    async def round_trip(self) -> None:
        await asyncio.sleep(0)
        self._pings.append(self._name)


class AdapterServerTests(unittest.IsolatedAsyncioTestCase):
    def wire(self, driver: FakeDriver, **options: Any) -> _Wire:
        wire = _Wire(
            lambda write: AdapterServer(driver, write, LOOPBACK_ENGINE, **options)
        )
        self.addAsyncCleanup(wire.server.ended)
        return wire

    async def test_a_request_cancelled_in_the_same_read_gets_one_result(self) -> None:
        wire = self.wire(FakeDriver("https://example.test/"))

        wire.server.feed(wire.request(1, "check_health", {}) + wire.cancel(1))
        await _ticks()
        wire.server.feed(wire.request(2, "check_health", {}))
        await _ticks()

        self.assertEqual(wire.since_welcome(), ["result 1", "result 2"])
        self.assertIsInstance(wire.results()[1].error, asyncio.CancelledError)
        self.assertIsNone(wire.results()[2].error)

    async def test_sync_answers_after_the_engine_round_trip_and_its_events(
        self,
    ) -> None:
        driver = FakeDriver("https://example.test/")
        released = asyncio.Event()

        async def round_trip() -> None:
            await released.wait()
            driver.pending_page_loads["tab-1"] = [
                DriverPageLoad("https://example.test/", 200)
            ]

        wire = self.wire(driver, barrier=round_trip)
        wire.server.feed(wire.request(1, "sync", {}))
        await _ticks()
        answered_early = wire.since_welcome()
        released.set()
        await _ticks()

        self.assertEqual(answered_early, [])
        self.assertEqual(wire.since_welcome(), ["event page_loaded", "result 1"])

    async def test_sync_reaches_each_firefox_instance_before_it_answers(
        self,
    ) -> None:
        pings: list[str] = []
        adapter = FirefoxAdapter(
            cast("Any", FakeDriver("https://example.test/")),
            cast("Any", _Pinged(pings, "main")),
            cast("Any", _Pinged(pings, "private")),
            cast("Any", None),
            LOOPBACK_ENGINE,
        )
        wire = _Wire(adapter.serve)
        self.addAsyncCleanup(wire.server.ended)

        wire.server.feed(wire.request(1, "sync", {}))
        await _ticks()

        self.assertEqual(sorted(pings), ["main", "private"])
        self.assertEqual(wire.since_welcome(), ["result 1"])

    async def test_frames_from_a_stream_startup_follow_its_open_result(self) -> None:
        wire = self.wire(FakeDriver("https://example.test/"))

        wire.server.feed(wire.request(1, "stream_frames_open", {"tab_id": "tab-1"}))
        await _ticks()

        self.assertEqual(wire.since_welcome(), ["result 1", "event stream_frame"])

    async def test_streams_end_with_their_tab_and_with_the_engine(self) -> None:
        driver = FakeDriver("https://example.test/")
        wire = self.wire(driver)
        for request_id, tab_id in ((1, "tab-1"), (2, "tab-2"), (3, "tab-3")):
            wire.server.feed(
                wire.request(request_id, "stream_frames_open", {"tab_id": tab_id})
            )
        await _ticks()
        wire.received.clear()

        wire.server.feed(wire.request(4, "close_tab", {"tab_id": "tab-1"}))
        await _ticks()
        await driver.emit_page_closed("tab-2")
        await _ticks()
        wire.server.feed(wire.request(5, "stop", {}))
        await _ticks()

        ended = [
            (message.data["stream"], message.data["reason"])
            for message in wire.received
            if isinstance(message, Event) and message.name == "stream_ended"
        ]
        self.assertEqual(
            ended, [(1, "tab_closed"), (2, "tab_closed"), (3, "engine_stopped")]
        )
        self.assertEqual(
            wire.since_welcome(),
            [
                "event stream_ended",
                "result 4",
                "event stream_ended",
                "event page_closed",
                "event stream_ended",
                "result 5",
            ],
        )
        self.assertEqual(
            sorted(event for event in driver.stream_events if event[0] == "stop"),
            [("stop", "tab-1"), ("stop", "tab-2"), ("stop", "tab-3")],
        )

    async def test_a_link_lost_while_stop_closes_streams_still_stops_the_engine(
        self,
    ) -> None:
        driver = _GatedStream("https://example.test/")
        wire = self.wire(driver)
        wire.server.feed(wire.request(1, "start", {}))
        wire.server.feed(wire.request(2, "stream_frames_open", {"tab_id": "tab-1"}))
        await _ticks()
        driver.cleaned.clear()

        wire.server.feed(wire.request(3, "stop", {}))
        await _ticks()
        ending = asyncio.create_task(wire.server.ended())
        await _ticks()
        driver.cleaned.set()
        await ending

        self.assertEqual(driver.stop_calls, [None])
        self.assertEqual(driver.stream_events, [("start", "tab-1"), ("stop", "tab-1")])

    async def test_a_link_lost_while_a_stream_closes_waits_for_its_cleanup(
        self,
    ) -> None:
        driver = _GatedStream("https://example.test/")
        wire = self.wire(driver)
        wire.server.feed(wire.request(1, "stream_frames_open", {"tab_id": "tab-1"}))
        await _ticks()
        driver.cleaned.clear()

        wire.server.feed(wire.request(2, "stream_close", {"stream": 1}))
        await _ticks()
        ending = asyncio.create_task(wire.server.ended())
        await _ticks()
        ended_early = ending.done()
        driver.cleaned.set()
        await ending

        self.assertFalse(ended_early)
        self.assertEqual(driver.stream_events, [("start", "tab-1"), ("stop", "tab-1")])

    async def test_no_stream_opens_while_stop_runs_or_after_it_until_a_start(
        self,
    ) -> None:
        driver = _GatedStream("https://example.test/")
        wire = self.wire(driver)
        wire.server.feed(wire.request(1, "start", {}))
        wire.server.feed(wire.request(2, "stream_frames_open", {"tab_id": "tab-1"}))
        await _ticks()
        driver.cleaned.clear()

        wire.server.feed(wire.request(3, "stop", {}))
        await _ticks()
        wire.server.feed(wire.request(4, "stream_frames_open", {"tab_id": "tab-2"}))
        await _ticks()
        driver.cleaned.set()
        await _ticks()
        wire.server.feed(wire.request(5, "stream_frames_open", {"tab_id": "tab-2"}))
        await _ticks()

        for request_id in (4, 5):
            error = wire.results()[request_id].error
            self.assertIsInstance(error, ProtocolError)
            self.assertEqual(cast("ProtocolError", error).code, BROWSER_CRASHED)
        self.assertIsNone(wire.results()[3].error)
        self.assertEqual(driver.stream_events, [("start", "tab-1"), ("stop", "tab-1")])
        self.assertNotIn(
            4,
            [
                message.data["stream"]
                for message in wire.received
                if isinstance(message, Event) and message.name == "stream_frame"
            ],
        )

        wire.server.feed(wire.request(6, "start", {}))
        wire.server.feed(wire.request(7, "stream_frames_open", {"tab_id": "tab-2"}))
        await _ticks()
        self.assertIsNone(wire.results()[7].error)

    async def test_a_recover_sent_while_stop_closes_streams_runs_after_the_stop(
        self,
    ) -> None:
        driver = _GatedStream("https://example.test/")
        wire = self.wire(driver)
        wire.server.feed(wire.request(1, "start", {}))
        wire.server.feed(wire.request(2, "stream_frames_open", {"tab_id": "tab-1"}))
        await _ticks()
        driver.cleaned.clear()

        wire.server.feed(wire.request(3, "stop", {}))
        await _ticks()
        wire.server.feed(wire.request(4, "recover", {}))
        await _ticks()
        wire.server.feed(wire.request(5, "stream_frames_open", {"tab_id": "tab-2"}))
        await _ticks()
        answered_early = sorted(wire.results())
        driver.cleaned.set()
        await _ticks()
        wire.server.feed(wire.request(6, "stream_frames_open", {"tab_id": "tab-2"}))
        await _ticks()

        self.assertEqual(answered_early, [1, 2, 5])
        error = wire.results()[5].error
        self.assertIsInstance(error, ProtocolError)
        self.assertEqual(cast("ProtocolError", error).code, BROWSER_CRASHED)
        self.assertEqual(
            [
                entry
                for entry in wire.since_welcome()
                if entry in ("result 3", "result 4")
            ],
            ["result 3", "result 4"],
        )
        self.assertEqual((driver.stop_calls, driver.recover_calls), ([None], [None]))
        self.assertIsNone(wire.results()[6].error)

    async def test_a_stop_cancelled_while_streams_close_leaves_the_engine_open(
        self,
    ) -> None:
        driver = _GatedStream("https://example.test/")
        wire = self.wire(driver)
        wire.server.feed(wire.request(1, "start", {}))
        wire.server.feed(wire.request(2, "stream_frames_open", {"tab_id": "tab-1"}))
        await _ticks()
        driver.cleaned.clear()

        wire.server.feed(wire.request(3, "stop", {}))
        await _ticks()
        wire.server.feed(wire.cancel(3))
        await _ticks()
        driver.cleaned.set()
        await _ticks()
        wire.server.feed(wire.request(4, "stream_frames_open", {"tab_id": "tab-2"}))
        await _ticks()

        self.assertIsInstance(wire.results()[3].error, asyncio.CancelledError)
        self.assertEqual(driver.stop_calls, [])
        self.assertIsNone(wire.results()[4].error)

    async def test_a_recover_sent_after_a_cancelled_stop_waits_for_its_stream_cleanup(
        self,
    ) -> None:
        driver = _GatedStream("https://example.test/")
        wire = self.wire(driver)
        wire.server.feed(wire.request(1, "start", {}))
        wire.server.feed(wire.request(2, "stream_frames_open", {"tab_id": "tab-1"}))
        await _ticks()
        driver.cleaned.clear()

        wire.server.feed(wire.request(3, "stop", {}))
        await _ticks()
        wire.server.feed(wire.cancel(3))
        await _ticks()
        wire.server.feed(wire.request(4, "recover", {}))
        await _ticks()
        recovered_early = list(driver.recover_calls)
        driver.cleaned.set()
        await _ticks()

        self.assertEqual(recovered_early, [])
        self.assertIsInstance(wire.results()[3].error, asyncio.CancelledError)
        self.assertEqual(driver.stream_events, [("start", "tab-1"), ("stop", "tab-1")])
        self.assertEqual((driver.stop_calls, driver.recover_calls), ([], [None]))
        self.assertIsNone(wire.results()[4].error)

    async def test_a_launch_cancelled_while_it_prepares_holds_off_the_next_launch(
        self,
    ) -> None:
        for operation in ("start", "recover"):
            with self.subTest(operation):
                driver = FakeDriver("https://example.test/")
                preparation = _GatedPreparation()
                wire = self.wire(driver, launch=preparation)

                wire.server.feed(wire.request(1, operation, {}))
                self.assertTrue(await asyncio.to_thread(preparation.entered.wait, 5))
                wire.server.feed(wire.cancel(1))
                await _ticks()
                wire.server.feed(wire.request(2, "recover", {}))
                await _ticks()
                early = (len(preparation.prepared), list(driver.recover_calls))
                preparation.released.set()
                async with asyncio.timeout(5):
                    while 2 not in wire.results():
                        await asyncio.sleep(0.01)

                self.assertEqual(early, (1, []))
                self.assertIsInstance(wire.results()[1].error, asyncio.CancelledError)
                self.assertIsNone(wire.results()[2].error)
                self.assertEqual(len(preparation.prepared), 2)
                self.assertEqual(
                    (driver.start_calls, driver.recover_calls), ([], [None])
                )

    async def test_a_synchronous_stream_ended_error_releases_the_lifecycle_lock(
        self,
    ) -> None:
        for operation in ("stop", "start", "recover"):
            with self.subTest(operation):
                driver = _GatedStream("https://example.test/")
                wire = self.wire(driver)
                wire.server.feed(wire.request(1, "start", {}))
                wire.server.feed(
                    wire.request(2, "stream_frames_open", {"tab_id": "tab-1"})
                )
                await _ticks()

                original_send = wire.server._send
                raised = False

                def fail_once(
                    message: Any,
                    send: Callable[[Any], None] = original_send,
                ) -> None:
                    nonlocal raised
                    if (
                        not raised
                        and isinstance(message, Event)
                        and message.name == "stream_ended"
                    ):
                        raised = True
                        raise BlockingIOError("sink busy")
                    send(message)

                with mock.patch.object(wire.server, "_send", side_effect=fail_once):
                    wire.server.feed(wire.request(3, operation, {}))
                    await _ticks()
                self.assertTrue(raised)

                if operation == "stop":
                    wire.server.feed(
                        wire.request(4, "stream_frames_open", {"tab_id": "tab-2"})
                    )
                    await _ticks()
                    self.assertIsNone(wire.results()[4].error)

                wire.server.feed(wire.request(5, "recover", {}))
                await _ticks()
                self.assertIn(5, wire.results())
                self.assertIsNone(wire.results()[5].error)

    async def test_a_stop_cancelled_while_the_driver_stops_still_stops_the_engine(
        self,
    ) -> None:
        driver = _GatedStream("https://example.test/")
        wire = self.wire(driver)
        wire.server.feed(wire.request(1, "start", {}))
        await _ticks()
        gate = driver.block_stop()

        wire.server.feed(wire.request(2, "stop", {}))
        await _ticks()
        wire.server.feed(wire.cancel(2))
        await _ticks()
        wire.server.feed(wire.request(3, "recover", {}))
        wire.server.feed(wire.request(4, "stream_frames_open", {"tab_id": "tab-1"}))
        await _ticks()
        answered_early = sorted(wire.results())
        gate.release()
        driver.stop_gate = None
        await _ticks()
        wire.server.feed(wire.request(5, "stream_frames_open", {"tab_id": "tab-1"}))
        await _ticks()

        self.assertEqual(answered_early, [1, 2, 4])
        self.assertIsInstance(wire.results()[2].error, asyncio.CancelledError)
        error = wire.results()[4].error
        self.assertIsInstance(error, ProtocolError)
        self.assertEqual(cast("ProtocolError", error).code, BROWSER_CRASHED)
        self.assertEqual((driver.stop_calls, driver.recover_calls), ([None], [None]))
        self.assertIsNone(wire.results()[3].error)
        self.assertIsNone(wire.results()[5].error)

    async def test_a_stream_still_opening_when_its_tab_or_engine_goes_fails_unopened(
        self,
    ) -> None:
        async def close_tab(driver: FakeDriver, wire: _Wire) -> None:
            wire.server.feed(wire.request(2, "close_tab", {"tab_id": "tab-1"}))

        async def page_closed(driver: FakeDriver, wire: _Wire) -> None:
            await driver.emit_page_closed("tab-1")

        async def stop(driver: FakeDriver, wire: _Wire) -> None:
            wire.server.feed(wire.request(2, "stop", {}))

        for ending, code, events in (
            (close_tab, NOT_FOUND, ["result 2", "result 1"]),
            (page_closed, NOT_FOUND, ["event page_closed", "result 1"]),
            (stop, BROWSER_CRASHED, ["result 2", "result 1"]),
        ):
            with self.subTest(ending.__name__):
                driver = _GatedStream("https://example.test/")
                driver.opened.clear()
                wire = self.wire(driver)
                wire.server.feed(
                    wire.request(1, "stream_frames_open", {"tab_id": "tab-1"})
                )
                await _ticks()

                await ending(driver, wire)
                await _ticks()
                driver.opened.set()
                await _ticks()

                error = wire.results()[1].error
                self.assertIsInstance(error, ProtocolError)
                self.assertEqual(cast("ProtocolError", error).code, code)
                self.assertEqual(wire.since_welcome(), events)
                self.assertEqual(
                    driver.stream_events, [("start", "tab-1"), ("stop", "tab-1")]
                )
                wire.server.feed(wire.request(3, "stream_close", {"stream": 1}))
                await _ticks()
                self.assertIsNone(wire.results()[3].error)
                self.assertEqual(len(driver.stream_events), 2)

    async def test_a_failed_stream_open_sends_none_of_its_startup_frames(
        self,
    ) -> None:
        wire = self.wire(_StartupFailure("https://example.test/"))

        wire.server.feed(wire.request(1, "stream_frames_open", {"tab_id": "tab-1"}))
        await _ticks()

        self.assertEqual(wire.since_welcome(), ["result 1"])
        self.assertIsNotNone(wire.results()[1].error)


if __name__ == "__main__":
    unittest.main()
