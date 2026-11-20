from __future__ import annotations

import asyncio
import errno
import json
import stat
import sys
import tempfile
import unittest
from pathlib import Path
from typing import Any

from betake.adapter.process import (
    ADAPTER_COMMAND_ENV,
    ProcessLauncher,
    adapter_command_from_environment,
    default_adapter_command,
)
from betake.adapter.proxy import AdapterProxy
from betake.adapter.server import AdapterServer
from betake.broker import Broker
from betake.driver import DriverPoint, DriverTab, LoadState
from betake.firefox_channel import channel_lost
from betake.installation import InstallationPaths, firefox_adapter_proxy
from betake.launch_failures import LaunchCheckError, LaunchFailureCause
from betake.machine_setup import MachineSetup
from betake.protocol import ProtocolError
from betake.protocol.errors import (
    BROWSER_CRASHED,
    OUTPUT_TOO_LARGE,
    UNEXPECTED_FAILURE_DETAIL,
)
from betake.protocol.framing import FRAME_OUTPUT_TOO_LARGE_DETAIL, MAX_FRAME_BYTES
from tests import test_read_refs
from tests.adapter_loopback import (
    LOOPBACK_ENGINE,
    Loopback,
    broker_through_loopback,
    loopback_proxy,
)
from tests.broker_test_support import FakeDriver, RunningBroker, run_cli
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY, measured_as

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


class AdapterLaunchSettingTests(FakeAdapters, unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def test_the_broker_runs_the_adapter_its_launch_setting_names(self) -> None:
        command = self.fake_command("named", script("tab-1"))
        paths = InstallationPaths(
            data_dir=self.root / "data",
            runtime_dir=self.root / "runtime",
            browser_dir=self.root / "browser",
        )
        machine = MachineSetup(
            paths.data_dir, measure=lambda: measured_as(SYNTHETIC_IDENTITY)
        )
        chosen = adapter_command_from_environment(
            {ADAPTER_COMMAND_ENV: json.dumps(command)}
        )
        proxy = firefox_adapter_proxy(paths, machine, chosen)
        broker = Broker(self.root / "broker.sock", driver=proxy)

        with RunningBroker(broker, start_browser=False) as running:
            listed = run_cli(self.root, ("tab", "list", "--json"))
            asyncio.run_coroutine_threadsafe(proxy.aclose(), running.loop).result(10)

        config = paths.runtime_dir / "adapter-firefox.json"
        self.assertEqual(listed.returncode, 0, listed.stdout + listed.stderr)
        self.assertEqual(
            [
                message.get("operation", message["type"])
                for message in self.received("named")
            ][:2],
            ["hello", "start"],
        )
        self.assertEqual(
            json.loads(config.read_text())["data_dir"], str(paths.data_dir)
        )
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


class ReadRefsThroughAnAdapterTests(test_read_refs.ReadRefContractTests):
    def setUp(self) -> None:
        self.addCleanup(broker_through_loopback())
