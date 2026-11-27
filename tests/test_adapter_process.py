from __future__ import annotations

import asyncio
import contextlib
import dataclasses
import errno
import gc
import io
import json
import os
import stat
import subprocess
import sys
import tempfile
import threading
import unittest
from collections.abc import AsyncIterator, Callable, Mapping
from contextlib import asynccontextmanager
from pathlib import Path
from typing import Any, cast
from unittest import mock

from benchmark.binaries import CLI_ENV
from betake.adapter.bindings import BROWSER_UNAVAILABLE_DETAIL, PYTHON_BINDINGS
from betake.adapter.codec import (
    AdapterCodec,
    AdapterMessage,
    Cancel,
    Event,
    Hello,
    Request,
    Result,
    Welcome,
)
from betake.adapter.firefox import FirefoxAdapter
from betake.adapter.framing import AdapterFrameDecoder
from betake.adapter.process import (
    ADAPTER_COMMAND_ENV,
    ProcessLauncher,
    adapter_command_from_environment,
    default_adapter_command,
)
from betake.adapter.proxy import AdapterLink, AdapterProxy, AdapterReceiver
from betake.adapter.schema import load_schema
from betake.adapter.server import AdapterServer, machine_report_fields
from betake.broker import Broker
from betake.controllable_clock import ControllableClock
from betake.deadlines import run_within
from betake.driver import (
    UNSET,
    Crop,
    DriverDialog,
    DriverPageLoad,
    DriverPageOpened,
    DriverPoint,
    DriverTab,
    FrameHandler,
    LoadState,
    Unset,
)
from betake.firefox_channel import channel_lost
from betake.installation import serve_installation_from_environment
from betake.launch_failures import LaunchCheckError, LaunchFailureCause
from betake.machine_setup import SetupReport
from betake.page_activity import (
    MAX_EXTERNAL_APP_SCHEMES_PER_TAB,
    MAX_PENDING_DIALOGS_PER_TAB,
)
from betake.page_loads import MAX_PENDING_LOADS_PER_TAB
from betake.protocol import ProtocolError
from betake.protocol.clock import AdvanceClock, ReadClock
from betake.protocol.errors import (
    BROWSER_CRASHED,
    BROWSER_UNAVAILABLE,
    NOT_FOUND,
    OUTPUT_TOO_LARGE,
    UNEXPECTED_FAILURE_DETAIL,
    UNSUPPORTED_OPERATION,
)
from betake.protocol.framing import FRAME_OUTPUT_TOO_LARGE_DETAIL, MAX_FRAME_BYTES
from betake.supervision import SupervisionPolicy
from tests import test_private_browsing, test_read_refs
from tests.adapter_loopback import (
    LOOPBACK_ENGINE,
    Loopback,
    LoopbackLink,
    Serve,
    broker_through_loopback,
    loopback_proxy,
    serving,
)
from tests.broker_test_support import FakeDriver, project_cli, run_cli
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY

FAKE_ADAPTER = Path(__file__).resolve().parents[1] / "boundary" / "fake_adapter.py"


def script(tab_id: str, *, crash_on: str | None = None) -> dict[str, Any]:
    tab = {"tab_id": tab_id, "url": "https://example.test/", "title": "Example"}
    replies: list[dict[str, Any]] = [
        {"operation": operation, "result": None, "repeat": True}
        for operation in ("start", "recover", "stop", "check_health")
    ]
    replies += [
        {"operation": "create_tab", "result": tab, "repeat": True},
        {"operation": "get_url", "result": tab["url"], "repeat": True},
        {"operation": "shown_file", "result": None, "repeat": True},
    ]
    if crash_on is not None:
        replies.insert(0, {"operation": crash_on, "exit": 1})
    return {
        "welcome": {"engine": {"name": "fake", "version": "1"}},
        "after_welcome": [
            {"event": "launch_configuration", "data": {"configuration": None}}
        ],
        "replies": replies,
    }


class FakeAdapters:
    root: Path

    def fake_command(self, name: str, content: dict[str, Any]) -> list[str]:
        path = self.root / f"{name}.json"
        path.write_text(json.dumps(content), encoding="utf-8")
        return [
            sys.executable,
            "-I",
            str(FAKE_ADAPTER),
            str(path),
            "--record",
            str(self.root / f"{name}.jsonl"),
        ]

    def received(self, name: str) -> list[dict[str, Any]]:
        lines = (self.root / f"{name}.jsonl").read_text(encoding="utf-8").splitlines()
        return [json.loads(line)["received"] for line in lines]


class AdapterCrashTests(FakeAdapters, unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def proxy(self, name: str, content: dict[str, Any]) -> AdapterProxy:
        config = self.root / f"{name}-config.json"
        config.write_text("{}", encoding="utf-8")
        proxy = AdapterProxy(
            ProcessLauncher(self.fake_command(name, content), lambda: config)
        )
        self.addAsyncCleanup(proxy.aclose)
        return proxy

    async def test_an_adapter_crash_drops_only_its_own_tabs(self) -> None:
        crashing = self.proxy("crashing", script("tab-1", crash_on="navigate"))
        surviving = self.proxy("surviving", script("tab-2"))
        for proxy in (crashing, surviving):
            await proxy.start()
            await proxy.create_tab("https://example.test/")

        with self.assertRaises(ProtocolError) as in_flight:
            await crashing.navigate(
                "tab-1",
                "https://example.test/next",
                wait_until=LoadState.DOM_CONTENT_LOADED,
            )
        with self.assertRaises(ProtocolError) as afterwards:
            await crashing.get_url("tab-1")
        with self.assertRaises(ProtocolError) as probed:
            await crashing.check_health()

        expected = channel_lost()
        self.assertEqual(
            (in_flight.exception.code, in_flight.exception.detail),
            (expected.code, expected.detail),
        )
        self.assertEqual(
            (afterwards.exception.code, afterwards.exception.detail),
            (BROWSER_CRASHED, "the browser is not running"),
        )
        self.assertEqual(probed.exception.code, BROWSER_CRASHED)
        self.assertEqual(await surviving.get_url("tab-2"), "https://example.test/")
        await crashing.recover()
        self.assertEqual(
            await crashing.create_tab(),
            DriverTab("tab-1", "https://example.test/", "Example"),
        )


class _HeldTitleDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.title_started = asyncio.Event()
        self.title_cancelled = False

    async def get_title(self, tab_id: str) -> str:
        self.title_started.set()
        try:
            await asyncio.Event().wait()
        except asyncio.CancelledError:
            self.title_cancelled = True
            raise
        return await super().get_title(tab_id)


class _GatedRelaunch(Loopback):
    def __init__(self, serve: Serve) -> None:
        super().__init__(serve)
        self.relaunching = asyncio.Event()
        self.relaunch = asyncio.Event()

    async def __call__(self, receiver: AdapterReceiver) -> AdapterLink:
        if self.links:
            self.relaunching.set()
            await self.relaunch.wait()
        return await super().__call__(receiver)


class _LateDeliveryLink(LoopbackLink):
    def __init__(self, serve: Serve, receiver: AdapterReceiver) -> None:
        super().__init__(serve, receiver)
        self._late: list[bytes] = []

    def write(self, data: bytes) -> None:
        if not self._late:
            asyncio.get_running_loop().call_later(0.01, self._deliver)
        self._late.append(data)

    def _deliver(self) -> None:
        late, self._late = self._late, []
        for data in late:
            super().write(data)


class _LateDelivery(Loopback):
    async def __call__(self, receiver: AdapterReceiver) -> AdapterLink:
        link = _LateDeliveryLink(self.serve, receiver)
        self.links.append(link)
        return link


class AdapterClockBarrierTests(unittest.IsolatedAsyncioTestCase):
    async def test_a_clock_read_during_a_relaunch_completes_after_recovery(
        self,
    ) -> None:
        launcher = _GatedRelaunch(serving(FakeDriver()))
        proxy = AdapterProxy(launcher)
        self.addAsyncCleanup(proxy.aclose)
        clock = ControllableClock()
        clock.watch_adapter(proxy)
        await proxy.start()
        await proxy.create_tab("https://example.test/")
        launcher.links[0].crash()

        recovering = asyncio.create_task(proxy.recover())
        await asyncio.wait_for(launcher.relaunching.wait(), 1)
        reading = asyncio.create_task(clock.answer(ReadClock()))
        await asyncio.wait({reading}, timeout=0.05)
        launcher.relaunch.set()

        await asyncio.wait_for(recovering, 1)
        await asyncio.wait({reading}, timeout=1)
        self.assertTrue(reading.done())

    async def test_an_advance_past_a_deadline_waits_for_the_late_cancellation(
        self,
    ) -> None:
        driver = _HeldTitleDriver()
        proxy = AdapterProxy(_LateDelivery(serving(driver)))
        self.addAsyncCleanup(proxy.aclose)
        clock = ControllableClock()
        clock.watch_adapter(proxy)
        await proxy.start()
        tab = await proxy.create_tab("https://example.test/")

        held = asyncio.create_task(run_within(clock, proxy.get_title(tab.tab_id), 1))
        await asyncio.wait_for(driver.title_started.wait(), 1)
        await asyncio.wait_for(clock.answer(AdvanceClock(1_000_000)), 1)

        self.assertTrue(driver.title_cancelled)
        with self.assertRaises(TimeoutError):
            await asyncio.wait_for(held, 1)


class AdapterLaunchSettingTests(FakeAdapters, unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def test_the_broker_runs_the_adapter_its_launch_setting_names(self) -> None:
        command = self.fake_command("named", script("tab-1"))
        data_dir = self.root / "data"
        runtime_dir = self.root / "runtime"
        environment = {
            "BETAKE_DATA_DIR": str(data_dir),
            "BETAKE_RUNTIME_DIR": str(runtime_dir),
            "BETAKE_SOCKET_PATH": str(self.root / "broker.sock"),
            ADAPTER_COMMAND_ENV: json.dumps(command),
            CLI_ENV: str(project_cli()),
        }
        listed: list[subprocess.CompletedProcess[str]] = []

        async def serve(broker: Broker, *, start_browser: bool) -> int:
            self.assertFalse(start_browser)
            await broker.start()
            try:
                listed.append(
                    await asyncio.to_thread(
                        run_cli, self.root, ("tab", "list", "--json")
                    )
                )
            finally:
                await broker.close()
            return 0

        with (
            mock.patch.dict(os.environ, environment, clear=True),
            mock.patch.object(sys, "argv", ["betake-broker"]),
            mock.patch("betake.installation._serve_broker", side_effect=serve),
        ):
            self.assertEqual(0, serve_installation_from_environment())

        config = runtime_dir / "adapter-firefox.json"
        self.assertEqual(listed[0].returncode, 0, listed[0].stdout + listed[0].stderr)
        self.assertEqual(
            [
                message.get("operation", message["type"])
                for message in self.received("named")
            ][:2],
            ["hello", "start"],
        )
        written = json.loads(config.read_text())
        self.assertEqual(written["data_dir"], str(data_dir))
        self.assertIsNone(written["browser_dir"])
        self.assertEqual(stat.S_IMODE(config.stat().st_mode), 0o600)
        self.assertEqual(
            adapter_command_from_environment({}), default_adapter_command()
        )
        for refused in ("[]", '"betake-adapter"', "[1]", "not json"):
            with self.subTest(value=refused), self.assertRaises(RuntimeError):
                adapter_command_from_environment({ADAPTER_COMMAND_ENV: refused})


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


class _HeldClickDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__("https://example.test/")
        self.release = asyncio.Event()

    async def click_at(self, tab_id: str, point: DriverPoint, **options: Any) -> None:
        await super().click_at(tab_id, point, **options)
        if len(self.action_calls) == 1:
            await self.release.wait()


class SerialInputTests(unittest.IsolatedAsyncioTestCase):
    async def test_only_a_serial_input_adapter_gets_one_input_at_a_time(self) -> None:
        for serial_input, started in ((True, ["tab-1"]), (False, ["tab-1", "tab-2"])):
            driver = _HeldClickDriver()
            proxy = AdapterProxy(
                Loopback(
                    lambda write, driver=driver, serial_input=serial_input: (
                        AdapterServer(
                            driver, write, LOOPBACK_ENGINE, serial_input=serial_input
                        )
                    )
                )
            )
            self.addAsyncCleanup(proxy.aclose)
            await proxy.start()
            tabs = [(await proxy.create_tab()).tab_id for _ in range(2)]
            clicks = [
                asyncio.create_task(
                    proxy.click_at(
                        tab_id,
                        DriverPoint(1, 1),
                        scroll=DriverPoint(0, 0),
                        mark_visible_input=lambda: None,
                    )
                )
                for tab_id in tabs
            ]
            for _ in range(20):
                await asyncio.sleep(0)
            with self.subTest(serial_input=serial_input):
                self.assertEqual([call[1] for call in driver.action_calls], started)
            driver.release.set()
            await asyncio.gather(*clicks)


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


class _Scripted:
    def __init__(
        self,
        write: Callable[[bytes], None],
        welcome: Welcome,
        silent: frozenset[str] = frozenset(),
    ) -> None:
        self._codec = AdapterCodec(load_schema(), PYTHON_BINDINGS)
        self._decoder = AdapterFrameDecoder()
        self._write = write
        self._welcome = welcome
        self._silent = silent
        self.operations: list[str] = []

    def feed(self, data: bytes) -> None:
        for raw in self._decoder.feed(data):
            message = self._codec.decode(raw)
            if isinstance(message, Hello):
                self._write(self._codec.encode(self._welcome))
            elif isinstance(message, Request):
                self.operations.append(message.operation)
                if message.operation in self._silent:
                    continue
                self._write(
                    self._codec.encode(Result(message.request_id, message.operation))
                )

    def emit(self, name: str, **data: object) -> None:
        self._write(self._codec.encode(Event(name, data)))

    def drain(self) -> None:
        return None

    async def ended(self) -> None:
        return None


def _welcome(
    *, major: int | None = None, capabilities: tuple[str, ...] | None = None
) -> Welcome:
    schema = load_schema()
    return Welcome(
        schema.minors[-1],
        "scripted",
        "1",
        schema.capabilities if capabilities is None else capabilities,
        schema.major if major is None else major,
    )


class _Unanswering(FakeDriver):
    def __init__(self) -> None:
        super().__init__("https://example.test/")
        self.released = asyncio.Event()

    async def get_url(self, tab_id: str) -> str:
        while not self.released.is_set():
            with contextlib.suppress(asyncio.CancelledError):
                await self.released.wait()
        return await super().get_url(tab_id)


class _OpensDespiteCancel(FakeDriver):
    def __init__(self) -> None:
        super().__init__("https://example.test/")
        self.opening = asyncio.Event()

    @asynccontextmanager
    async def stream_tab(
        self, tab_id: str, on_frame: FrameHandler
    ) -> AsyncIterator[None]:
        with contextlib.suppress(asyncio.CancelledError):
            await self.opening.wait()
        self.stream_events.append(("start", tab_id))
        try:
            yield
        finally:
            self.stream_events.append(("stop", tab_id))


class AdapterProxyTests(unittest.IsolatedAsyncioTestCase):
    def scripted(
        self, welcome: Welcome, silent: frozenset[str] = frozenset()
    ) -> tuple[AdapterProxy, Loopback]:
        loopback = Loopback(
            lambda write: cast("AdapterServer", _Scripted(write, welcome, silent))
        )
        proxy = AdapterProxy(loopback)
        self.addAsyncCleanup(proxy.aclose)
        return proxy, loopback

    def through(self, driver: FakeDriver) -> tuple[AdapterProxy, Loopback]:
        loopback = Loopback(serving(driver))
        proxy = AdapterProxy(loopback)
        self.addAsyncCleanup(proxy.aclose)
        return proxy, loopback

    async def test_a_welcome_with_a_version_the_broker_did_not_offer_fails_start(
        self,
    ) -> None:
        proxy, loopback = self.scripted(_welcome(major=99))

        with self.assertRaises(LaunchCheckError) as failed:
            await proxy.start()

        self.assertEqual(
            failed.exception.cause, LaunchFailureCause.DRIVER_PROTOCOL_INCOMPATIBLE
        )
        self.assertTrue(loopback.links[0].closed)

    async def test_an_operation_outside_the_declared_capabilities_is_not_sent(
        self,
    ) -> None:
        proxy, loopback = self.scripted(_welcome(capabilities=("core",)))
        await proxy.start()

        with self.assertRaises(ProtocolError) as refused:
            await proxy.capture("tab-1")

        self.assertEqual(refused.exception.code, UNSUPPORTED_OPERATION)
        scripted = cast("_Scripted", loopback.links[0].server)
        self.assertEqual(scripted.operations, ["start"])

    async def test_a_private_tab_is_not_sent_to_an_adapter_without_private_jars(
        self,
    ) -> None:
        proxy, loopback = self.scripted(_welcome(capabilities=("core",)))
        await proxy.start()

        with self.assertRaises(ProtocolError) as refused:
            await proxy.create_tab("https://example.test/", jar="session-1")

        self.assertEqual(refused.exception.code, UNSUPPORTED_OPERATION)
        scripted = cast("_Scripted", loopback.links[0].server)
        self.assertEqual(scripted.operations, ["start"])

    async def test_a_lost_connection_drops_its_mirrored_state_and_opening_reports(
        self,
    ) -> None:
        proxy, loopback = self.scripted(_welcome(), frozenset({"get_url"}))
        reporting = asyncio.Event()
        abandoned: list[str] = []

        async def report(opened: DriverPageOpened) -> None:
            reporting.set()
            try:
                await asyncio.Event().wait()
            except asyncio.CancelledError:
                abandoned.append(opened.tab.tab_id)
                raise

        proxy.set_page_opened_handler(report)
        await proxy.start()
        scripted = cast("_Scripted", loopback.links[0].server)
        tab = DriverTab("tab-1", "https://example.test/", "Example")
        scripted.emit("page_opened", opened=DriverPageOpened(tab, None))
        scripted.emit("pointer_held", tab_id="tab-1", point=DriverPoint(1, 2))
        dialog = DriverDialog("alert", "held")
        scripted.emit("dialog_opened", tab_id="tab-1", dialog=dialog, held=True)
        await reporting.wait()
        in_flight = asyncio.create_task(proxy.get_url("tab-1"))
        await _ticks()

        loopback.links[0].crash()
        with self.assertRaises(ProtocolError) as lost:
            await in_flight
        await _ticks()
        with self.assertRaises(ProtocolError) as afterwards:
            await proxy.get_url("tab-1")

        expected = channel_lost()
        self.assertEqual(
            (lost.exception.code, lost.exception.detail),
            (expected.code, expected.detail),
        )
        self.assertEqual(abandoned, ["tab-1"])
        self.assertIsNone(proxy.held_pointer("tab-1"))
        self.assertIsNone(proxy.open_dialog("tab-1"))
        self.assertEqual(
            (afterwards.exception.code, afterwards.exception.detail),
            (BROWSER_CRASHED, "the browser is not running"),
        )

    async def test_mirrored_activity_keeps_its_bounds_and_leaves_with_its_tab(
        self,
    ) -> None:
        proxy, loopback = self.scripted(_welcome())
        await proxy.start()
        scripted = cast("_Scripted", loopback.links[0].server)
        for number in range(MAX_PENDING_LOADS_PER_TAB + 4):
            load = DriverPageLoad(f"https://example.test/{number}", 200)
            scripted.emit("page_loaded", tab_id="tab-1", load=load)
        for number in range(MAX_PENDING_DIALOGS_PER_TAB + 4):
            dialog = DriverDialog("alert", f"dialog {number}")
            scripted.emit("dialog_opened", tab_id="tab-1", dialog=dialog, held=False)
        for number in range(MAX_EXTERNAL_APP_SCHEMES_PER_TAB + 4):
            scripted.emit("external_app_requested", tab_id="tab-1", scheme=f"s{number}")

        loads = proxy.take_page_loads("tab-1")
        dialogs = proxy.take_dialogs("tab-1")
        schemes = proxy.take_external_app_requests("tab-1")

        self.assertEqual(len(loads), MAX_PENDING_LOADS_PER_TAB)
        self.assertEqual(loads[-1].url, f"https://example.test/{len(loads) + 3}")
        self.assertEqual(len(dialogs), MAX_PENDING_DIALOGS_PER_TAB)
        self.assertEqual(dialogs[-1].message, f"dialog {len(dialogs) + 3}")
        self.assertEqual(len(schemes), MAX_EXTERNAL_APP_SCHEMES_PER_TAB)

        dialog = DriverDialog("alert", "unread")
        scripted.emit("page_loaded", tab_id="tab-2", load=loads[0])
        scripted.emit("dialog_opened", tab_id="tab-2", dialog=dialog, held=False)
        scripted.emit("file_chooser_opened", tab_id="tab-2")
        scripted.emit("external_app_requested", tab_id="tab-2", scheme="mailto")
        scripted.emit("print_requested", tab_id="tab-2")
        scripted.emit("page_closed", tab_id="tab-2")

        self.assertEqual(proxy.page_load_tab_ids(), ())
        self.assertEqual(proxy.take_dialogs("tab-2"), ())
        self.assertFalse(proxy.take_unanswered_file_chooser("tab-2"))
        self.assertEqual(proxy.take_external_app_requests("tab-2"), ())
        self.assertFalse(proxy.take_print_request("tab-2"))

    async def test_an_adapter_silent_after_cancel_is_dropped_in_bounded_time(
        self,
    ) -> None:
        driver = _Unanswering()
        proxy, loopback = self.through(driver)
        self.addCleanup(driver.released.set)
        unhandled: list[str] = []
        loop = asyncio.get_running_loop()
        loop.set_exception_handler(
            lambda loop, context: unhandled.append(context["message"])
        )
        self.addCleanup(loop.set_exception_handler, None)
        await proxy.start()
        tab = await proxy.create_tab()
        call = asyncio.create_task(proxy.get_url(tab.tab_id))
        await _ticks()

        call.cancel()
        with (
            mock.patch("betake.adapter.proxy.CANCEL_TIMEOUT_SECONDS", 0.05),
            self.assertRaises(asyncio.CancelledError),
        ):
            await asyncio.wait_for(call, 5)
        await _ticks()
        with self.assertRaises(ProtocolError) as probed:
            await proxy.check_health()
        driver.released.set()
        del call
        gc.collect()

        self.assertEqual(probed.exception.code, BROWSER_CRASHED)
        self.assertTrue(loopback.links[0].closed)
        self.assertEqual(unhandled, [])

    async def test_a_cancelled_stream_open_that_succeeded_closes_its_stream(
        self,
    ) -> None:
        driver = _OpensDespiteCancel()
        proxy, _ = self.through(driver)
        await proxy.start()
        tab = await proxy.create_tab()

        async def watch() -> None:
            async with proxy.stream_tab(tab.tab_id, lambda frame: None):
                await asyncio.Event().wait()

        watching = asyncio.create_task(watch())
        await _ticks()
        watching.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await watching
        await _ticks()

        self.assertEqual(
            driver.stream_events, [("start", tab.tab_id), ("stop", tab.tab_id)]
        )

    async def test_a_tab_whose_result_arrives_with_the_link_loss_is_not_kept(
        self,
    ) -> None:
        loopback = Loopback(serving(FakeDriver("https://example.test/")))
        armed = False

        class _LostAfterResult:
            def __init__(self, receiver: AdapterReceiver) -> None:
                self._receiver = receiver

            def received(self, data: bytes) -> None:
                nonlocal armed
                self._receiver.received(data)
                if armed and b'"result"' in data:
                    armed = False
                    self._receiver.lost()

            def lost(self) -> None:
                self._receiver.lost()

        async def launch(receiver: AdapterReceiver) -> AdapterLink:
            return await loopback(_LostAfterResult(receiver))

        proxy = AdapterProxy(launch)
        self.addAsyncCleanup(proxy.aclose)
        await proxy.start()

        armed = True
        with self.assertRaises(type(channel_lost())) as lost:
            await proxy.create_tab(tab_id="tab-9")

        self.assertEqual(str(lost.exception), str(channel_lost()))
        with self.assertRaises(ProtocolError) as forgotten:
            proxy.requests_in_flight("tab-9", started_within_ms=1000)
        self.assertEqual(forgotten.exception.code, NOT_FOUND)

    async def test_a_machine_report_reaches_the_broker_and_a_malformed_one_breaks_the_link(
        self,
    ) -> None:
        identity = machine_report_fields(SetupReport(None, SYNTHETIC_IDENTITY, False))
        malformed = {
            "wrong_version": {
                **cast("dict[str, object]", identity["identity"]),
                "version": 0,
            },
            "missing_field": {"version": 4},
            "not_a_record": ["screen"],
            "wrong_type": {
                **cast("dict[str, object]", identity["identity"]),
                "screen": "1440x900",
            },
        }
        cases = [
            (name, record, sink)
            for name, record in (("valid", None), *malformed.items())
            for sink in ("sink", "no_sink")
        ]
        for name, record, sink in cases:
            with self.subTest(name, sink=sink):
                reports: list[SetupReport] = []
                loopback = Loopback(
                    lambda write: cast("AdapterServer", _Scripted(write, _welcome()))
                )
                proxy = AdapterProxy(
                    loopback,
                    on_machine_report=reports.append if sink == "sink" else None,
                )
                self.addAsyncCleanup(proxy.aclose)
                await proxy.start()
                scripted = cast("_Scripted", loopback.links[0].server)
                report = (
                    identity if record is None else {**identity, "identity": record}
                )
                stderr = io.StringIO()

                with contextlib.redirect_stderr(stderr):
                    scripted.emit("machine_report", report=report)
                    await _ticks()

                if record is None:
                    self.assertEqual(
                        reports,
                        [SetupReport(None, SYNTHETIC_IDENTITY, False)]
                        if sink == "sink"
                        else [],
                    )
                    self.assertFalse(loopback.links[0].closed)
                    self.assertEqual(stderr.getvalue(), "")
                else:
                    self.assertEqual(reports, [])
                    self.assertTrue(loopback.links[0].closed)
                    self.assertIn(
                        "invalid_message: the machine report holds no machine identity",
                        stderr.getvalue(),
                    )

    async def test_a_lost_link_is_closed_before_its_replacement_starts(
        self,
    ) -> None:
        order: list[str] = []
        loopback = Loopback(serving(FakeDriver("https://example.test/")))
        receivers: list[AdapterReceiver] = []

        async def launch(receiver: AdapterReceiver) -> AdapterLink:
            receivers.append(receiver)
            link = cast("LoopbackLink", await loopback(receiver))
            number = len(loopback.links)
            order.append(f"launch {number}")
            close = link.close

            async def closed() -> None:
                order.append(f"close {number}")
                await close()

            link.close = closed  # type: ignore[method-assign]
            return link

        proxy = AdapterProxy(launch)
        self.addAsyncCleanup(proxy.aclose)
        await proxy.start()

        receivers[0].lost()
        await proxy.recover()

        self.assertEqual(order[:3], ["launch 1", "close 1", "launch 2"])


class ReadRefsThroughAnAdapterTests(test_read_refs.ReadRefContractTests):
    def setUp(self) -> None:
        self.addCleanup(broker_through_loopback())
