from __future__ import annotations

import asyncio
import dataclasses
import io
import json
import os
import signal
import socket
import subprocess
import time
import unittest
import zipfile
from collections.abc import Mapping
from pathlib import Path
from typing import Any, Final, cast
from unittest import mock

from betake import firefox_driver
from betake.browser_processes import ProcessRecord, PsProcessTable
from betake.firefox_channel import ChannelListener, FirefoxChannel
from betake.firefox_driver import (
    HANDSHAKE_TIMEOUT_SECONDS,
    SERIAL_BLOCKED_GATE,
    FirefoxBuild,
    FirefoxDriver,
    FirefoxDriverConfig,
    FirefoxLaunch,
    FirefoxRelease,
    experiment_path,
    read_patch_manifest,
)
from betake.firefox_install import POLICIES_FILE, launch_install
from betake.launch_failures import LaunchFailureCause
from betake.private_browsing import firefox_browsing
from betake.supervision import SupervisionPolicy
from tests.broker_test_support import RunningBroker
from tests.firefox_live_support import FirefoxCase, FixtureServer
from tests.in_process_broker import InProcessLiveHarness
from tests.live_engines import (
    Platform,
    engine_neutral,
    parallel_live,
    platform_specific,
    serial_live,
)

PRIVATE_JAR = "fresh-tab"
KEPT_SIZE_PROBE = """async () => {
  const loaded = [innerWidth, innerHeight];
  let resized = 0;
  addEventListener("resize", () => { resized += 1; });
  await new Promise((resolve) => setTimeout(resolve, 2000));
  return { loaded, settled: [innerWidth, innerHeight], resized };
}"""
SOCKET_SAMPLES = 3
ACCEPTED_EXPERIMENT_WATCH_SECONDS = 2.0
SOCKET_SAMPLE_SECONDS = 2.5
WATCHDOG_SECONDS = 1.0
CONTENT_CRASH_WATCH_SECONDS = 5.0
RESTART_TIMEOUT_SECONDS = 90.0
SIDELOAD_CHECK_WATCH_SECONDS = 5.0
EARLIER_EXPERIMENT_MARK = "earlierExperiment"
PORT_RANGE_SYSCTL: Final = (
    "sysctl",
    "-n",
    "net.inet.ip.portrange.first",
    "net.inet.ip.portrange.last",
)


def earlier_experiment(archive: bytes) -> bytes:
    anchor = b"pid: Services.appinfo.processID,"
    marked = anchor + f" {EARLIER_EXPERIMENT_MARK}: true,".encode()
    buffer = io.BytesIO()
    with (
        zipfile.ZipFile(io.BytesIO(archive)) as current,
        zipfile.ZipFile(buffer, "w", zipfile.ZIP_DEFLATED) as earlier,
    ):
        for info in current.infolist():
            payload = current.read(info)
            if info.filename == "parent.js":
                assert anchor in payload
                payload = payload.replace(anchor, marked)
            earlier.writestr(info, payload)
    return buffer.getvalue()


def process_tree(root: int) -> tuple[ProcessRecord, ...]:
    records = {
        record.pid: record
        for record in PsProcessTable().snapshot()
        if not record.defunct
    }
    children: dict[int, list[int]] = {}
    for record in records.values():
        children.setdefault(record.parent_pid, []).append(record.pid)
    found: list[ProcessRecord] = []
    pending = [root]
    while pending:
        pid = pending.pop()
        if pid in records:
            found.append(records[pid])
            pending.extend(children.get(pid, ()))
    return tuple(found)


def surviving(tree: tuple[ProcessRecord, ...]) -> list[ProcessRecord]:
    alive = {
        (record.pid, record.started)
        for record in PsProcessTable().snapshot()
        if not record.defunct
    }
    return [record for record in tree if (record.pid, record.started) in alive]


def descendants(root: int) -> list[int]:
    records = [record for record in PsProcessTable().snapshot() if not record.defunct]
    children: dict[int, list[int]] = {}
    for record in records:
        children.setdefault(record.parent_pid, []).append(record.pid)
    found: list[int] = []
    pending = [root]
    while pending:
        pid = pending.pop()
        found.append(pid)
        pending.extend(children.get(pid, ()))
    return found


@dataclasses.dataclass(frozen=True)
class OpenFile:
    pid: int
    kind: str
    device: str
    protocol: str
    name: str


def open_files(pids: list[int], selector: str) -> list[OpenFile]:
    completed = subprocess.run(
        ["lsof", "-nP", "-a", "-p", ",".join(map(str, pids)), selector],
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    files: list[OpenFile] = []
    for line in completed.stdout.splitlines()[1:]:
        kind = line.split()[4]
        if kind in {"IPv4", "IPv6"}:
            fields = line.split(None, 8)
            protocol, name = fields[7], fields[8]
        else:
            fields = line.split(None, 7)
            protocol, name = "", fields[7] if len(fields) > 7 else ""
        files.append(OpenFile(int(fields[1]), kind, fields[5], protocol, name))
    return files


def ephemeral_ports() -> range:
    completed = subprocess.run(
        PORT_RANGE_SYSCTL,
        capture_output=True,
        text=True,
        timeout=10,
        check=True,
    )
    first, last = map(int, completed.stdout.split())
    return range(first, last + 1)


def listener_kind(file: OpenFile, ephemeral: range) -> str | None:
    if file.kind == "unix":
        return None if file.name.startswith("->") else "named Unix socket"
    if "(LISTEN)" in file.name:
        return "listening TCP socket"
    if "->" in file.name:
        return None
    if file.protocol == "UDP":
        address, _, port = file.name.rpartition(":")
        if address == "*" and int(port) in ephemeral:
            return None
        return "UDP socket bound to a chosen address or port"
    return "bound TCP socket without a peer"


def intrude(path: Path) -> str:
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as intruder:
        try:
            intruder.connect(os.fspath(path))
        except OSError as error:
            return type(error).__name__
        return "connected"


class TreeRecordingDriver(FirefoxDriver):
    tree: tuple[ProcessRecord, ...] = ()

    async def _release_after_failed_launch(self) -> bool:
        if self._process is not None:
            self.tree = await asyncio.to_thread(process_tree, self._process.pid)
        return await super()._release_after_failed_launch()


class WithoutUpdatePolicy(TreeRecordingDriver):
    def plan_launch(self, channel: Path) -> FirefoxLaunch:
        launch = super().plan_launch(channel)
        policies = dict(cast("dict[str, object]", launch.policies["policies"]))
        del policies["DisableAppUpdate"]
        return dataclasses.replace(launch, policies={"policies": policies})


def without_serial_block(manifest: Mapping[str, object]) -> dict[str, object]:
    patches = cast("list[dict[str, Any]]", manifest["patches"])
    return {
        **manifest,
        "patches": [
            patch for patch in patches if SERIAL_BLOCKED_GATE not in patch["gates"]
        ],
    }


@dataclasses.dataclass(frozen=True)
class FailedCheck:
    cause: LaunchFailureCause
    config: dict[str, object] = dataclasses.field(default_factory=dict)
    driver: type[TreeRecordingDriver] = TreeRecordingDriver
    report: dict[str, object] = dataclasses.field(default_factory=dict)
    release_on_disk: FirefoxRelease | None = None


@parallel_live
@engine_neutral
class FirefoxChannelLiveTests(FirefoxCase):
    @platform_specific(Platform.DARWIN, needs=" ".join(PORT_RANGE_SYSCTL))
    async def test_nothing_listens_and_the_only_outside_socket_is_the_channel(
        self,
    ) -> None:
        ephemeral = ephemeral_ports()
        listeners: dict[str, str] = {}
        tree: list[int] = []
        unix: list[OpenFile] = []
        with FixtureServer() as server:
            driver = await self.started()
            tab = await driver.create_tab(server.url)
            self.assertEqual(server.url, tab.url)
            pid = driver.browser_pid
            assert pid is not None
            for _sample in range(SOCKET_SAMPLES):
                await asyncio.sleep(SOCKET_SAMPLE_SECONDS)
                tree = await asyncio.to_thread(descendants, pid)
                network = await asyncio.to_thread(open_files, tree, "-i")
                unix = await asyncio.to_thread(open_files, tree, "-U")
                listeners.update(
                    {
                        f"{file.pid} {file.kind} {file.protocol} {file.name}": kind
                        for file in (*network, *unix)
                        if (kind := listener_kind(file, ephemeral)) is not None
                    }
                )
            broker = {
                file.device
                for file in await asyncio.to_thread(open_files, [os.getpid()], "-U")
            }
            report = await driver.startup_report()

        self.assertGreater(len(tree), 1)
        self.assertEqual(
            {},
            listeners,
            "the browser may hold connected sockets and unconnected UDP sockets on a wildcard port the kernel "
            f"assigned from {ephemeral.start}-{ephemeral.stop - 1}, as HTTP/3 opens; "
            "no local process can reach those by a known address, so they are not "
            "listeners. A listening TCP socket, a UDP socket on a chosen address "
            "or port, or a named Unix socket would be one.",
        )
        self.assertEqual(
            1, len([file for file in unix if file.name.removeprefix("->") in broker])
        )
        self.assertEqual(
            {
                "marionetteRunning": False,
                "remoteAgentRunning": False,
                "inAutomation": False,
                "experimentsEnabled": True,
                "updaterDisabled": True,
                "headless": True,
            },
            {
                name: report[name]
                for name in (
                    "marionetteRunning",
                    "remoteAgentRunning",
                    "inAutomation",
                    "experimentsEnabled",
                    "updaterDisabled",
                    "headless",
                )
            },
        )

    async def test_a_second_connection_is_refused_during_and_after_the_handshake(
        self,
    ) -> None:
        opened: list[ChannelListener] = []
        during: list[str] = []
        open_listener = ChannelListener.open
        handshake = FirefoxChannel.handshake

        def recording_open(parent: Path | None = None) -> ChannelListener:
            listener = open_listener(parent)
            opened.append(listener)
            return listener

        async def intruding_handshake(connection: socket.socket) -> FirefoxChannel:
            during.append(intrude(opened[-1].path))
            return await handshake(connection)

        with (
            mock.patch.object(ChannelListener, "open", recording_open),
            mock.patch.object(FirefoxChannel, "handshake", intruding_handshake),
        ):
            driver = await self.started()

        (listener,) = opened
        self.assertEqual(["ConnectionRefusedError"], during)
        self.assertFalse(listener.path.exists())
        self.assertFalse(listener.directory.exists())
        self.assertEqual("FileNotFoundError", intrude(listener.path))
        await driver.check_health()

    async def test_an_intruder_that_connects_first_fails_the_launch(self) -> None:
        intruders: list[socket.socket] = []
        open_listener = ChannelListener.open

        def intruded_open(parent: Path | None = None) -> ChannelListener:
            listener = open_listener(parent)
            intruder = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            intruder.connect(os.fspath(listener.path))
            intruders.append(intruder)
            return listener

        driver = FirefoxDriver(self.config())
        with mock.patch.object(ChannelListener, "open", intruded_open):
            cause = await self.refused_cause(driver)

        (intruder,) = intruders
        with intruder:
            self.assertEqual(b"", intruder.recv(1))
        self.assertIs(LaunchFailureCause.CHANNEL_REFUSED, cause)
        await self.started(driver)

    async def test_the_policies_in_the_private_install_turn_the_updater_off(
        self,
    ) -> None:
        config = self.config()

        await self.started(FirefoxDriver(config))

        install = launch_install(config.browser_home)
        self.assertEqual(install / config.platform.executable, config.executable)
        self.assertEqual(
            firefox_driver.plan_launch(config, Path("channel"), {}).policies,
            json.loads(
                (install / config.platform.distribution / POLICIES_FILE).read_text()
            ),
        )

    async def test_a_profile_from_an_earlier_experiment_starts_the_current_one(
        self,
    ) -> None:
        config = self.config()
        earlier = earlier_experiment(firefox_driver.experiment_archive())
        with mock.patch.object(firefox_driver, "experiment_archive", lambda: earlier):
            driver = await self.started(FirefoxDriver(config))
            report = await driver.startup_report()
            await driver.stop()
        self.assertIs(True, report.get(EARLIER_EXPERIMENT_MARK))

        driver = await self.started(FirefoxDriver(config))
        with FixtureServer() as server:
            tab = await driver.create_tab(server.url)
            await asyncio.sleep(SIDELOAD_CHECK_WATCH_SECONDS)
            self.assertEqual(server.url, await driver.get_url(tab.tab_id))
        await driver.check_health()
        self.assertNotIn(EARLIER_EXPERIMENT_MARK, await driver.startup_report())

    def failed_checks(self, config: FirefoxDriverConfig) -> dict[str, FailedCheck]:
        wrong = FirefoxRelease(config.release.version, "19990101000000")
        other_build = (
            FirefoxBuild.SIGNED
            if config.build is FirefoxBuild.PATCHED
            else FirefoxBuild.PATCHED
        )
        on_disk = read_patch_manifest(config.app)
        serial_checks = (
            {
                "serial block": FailedCheck(
                    LaunchFailureCause.PATCH_MANIFEST_MISMATCH,
                    report={"patches": without_serial_block(on_disk)},
                )
            }
            if on_disk is not None
            and firefox_driver.plan_launch(config, Path("channel"), {}).web_serial
            else {}
        )
        return {
            **serial_checks,
            "release": FailedCheck(
                LaunchFailureCause.BROWSER_VERSION_MISMATCH,
                config={"release": wrong},
                release_on_disk=wrong,
            ),
            "patch manifest": FailedCheck(
                LaunchFailureCause.PATCH_MANIFEST_MISMATCH,
                config={"build": other_build, "machine_identity": None},
            ),
            "updater": FailedCheck(
                LaunchFailureCause.UPDATER_ENABLED, driver=WithoutUpdatePolicy
            ),
            "experiments": FailedCheck(
                LaunchFailureCause.EXPERIMENTS_DISABLED,
                config={
                    "extra_prefs": {
                        **config.extra_prefs,
                        "extensions.experiments.enabled": False,
                    }
                },
            ),
            "headless": FailedCheck(
                LaunchFailureCause.NOT_HEADLESS, report={"headless": False}
            ),
            "automation flag": FailedCheck(
                LaunchFailureCause.AUTOMATION_FLAGGED, report={"inAutomation": True}
            ),
            "remote protocol": FailedCheck(
                LaunchFailureCause.REMOTE_PROTOCOL_ACTIVE,
                report={"marionetteRunning": True},
            ),
            "report origin": FailedCheck(
                LaunchFailureCause.CHANNEL_REFUSED, report={"pid": 0}
            ),
        }

    async def test_every_failed_launch_check_stops_the_browser_and_its_scratch(
        self,
    ) -> None:
        check_report = firefox_driver.check_startup_report
        for name, check in self.failed_checks(self.config()).items():
            with self.subTest(check=name):
                channels = self.root / f"channels-{self.runs}"
                channels.mkdir(mode=0o700)
                config = self.config(channel_parent=channels, **check.config)
                driver = check.driver(config)

                def altered_report(
                    report: object,
                    checked: FirefoxDriverConfig,
                    pid: int,
                    web_serial: bool = False,
                    change: dict[str, object] = check.report,
                ) -> object:
                    assert isinstance(report, dict)
                    return check_report({**report, **change}, checked, pid, web_serial)

                with (
                    mock.patch.object(
                        firefox_driver, "check_startup_report", altered_report
                    ),
                    mock.patch.object(
                        firefox_driver,
                        "read_release",
                        return_value=check.release_on_disk or config.release,
                    ),
                ):
                    cause = await self.refused_cause(driver)

                self.assertIs(check.cause, cause)
                self.assertTrue(driver.tree, "the browser started a process tree")
                self.assertEqual([], surviving(driver.tree))
                self.assertEqual([], list(channels.iterdir()))
                self.assertEqual([], list((config.browser_home / "tmp").iterdir()))


@serial_live(reason="asserts refused launch finishes within HANDSHAKE_TIMEOUT_SECONDS")
@engine_neutral
class FirefoxExperimentRefusalLiveTests(FirefoxCase):
    async def test_refused_experiments_fail_within_the_deadline_without_dump(
        self,
    ) -> None:
        config = self.config()
        refused = dataclasses.replace(
            config,
            extra_prefs={**config.extra_prefs, "extensions.experiments.enabled": False},
        )

        began = time.monotonic()
        cause = await self.refused_cause(FirefoxDriver(refused))
        elapsed = time.monotonic() - began

        self.assertIs(LaunchFailureCause.EXPERIMENTS_DISABLED, cause)
        self.assertLess(elapsed, HANDSHAKE_TIMEOUT_SECONDS)
        self.assertNotIn(
            "browser.dom.window.dump.enabled",
            (config.profile_dir / "user.js").read_text(),
        )
        driver = await self.started(FirefoxDriver(config))
        await asyncio.sleep(ACCEPTED_EXPERIMENT_WATCH_SECONDS)
        self.assertTrue(experiment_path(config.profile_dir).exists())
        await driver.check_health()


@parallel_live
@engine_neutral
class FirefoxFreshTabTests(FirefoxCase):
    async def test_a_fresh_tab_loads_only_what_the_driver_asks_for(self) -> None:
        server = self.enterContext(FixtureServer())
        navigated: list[tuple[str, str]] = []
        browsing = firefox_browsing(self.config())
        browsing.set_navigation_handler(
            lambda tab_id, url: navigated.append((tab_id, url))
        )
        await browsing.start()
        self.addAsyncCleanup(browsing.stop)

        for jar in (None, PRIVATE_JAR):
            with self.subTest(jar=jar):
                navigated.clear()
                await browsing.create_tab(jar=jar)
                page = (await browsing.create_tab(server.url, jar=jar)).tab_id
                await browsing.create_tab(jar=jar)

                self.assertEqual([(page, server.url)], navigated)
                self.assertEqual(server.url, await browsing.get_url(page))

    async def test_a_page_in_a_fresh_tab_keeps_the_size_it_loaded_with(self) -> None:
        server = self.enterContext(FixtureServer(KEPT_SIZE_PROBE))
        browsing = firefox_browsing(self.config())
        await browsing.start()
        self.addAsyncCleanup(browsing.stop)

        for jar in (None, PRIVATE_JAR):
            with self.subTest(jar=jar):
                server.reported.clear()
                await browsing.create_tab(server.probe_url, jar=jar)
                report = await server.report()

                assert isinstance(report, dict), report
                self.assertEqual(report["loaded"], report["settled"], report)
                self.assertEqual(0, report["resized"], report)


@parallel_live
@engine_neutral
class FirefoxSupervisionLiveTests(InProcessLiveHarness, unittest.TestCase):
    def browser_tree(self) -> dict[int, str]:
        records = [
            record for record in PsProcessTable().snapshot() if not record.defunct
        ]
        argument = f" -profile {self.profile_dir}"
        children: dict[int, list[int]] = {}
        for record in records:
            children.setdefault(record.parent_pid, []).append(record.pid)
        by_pid = {record.pid: record for record in records}
        pending = [record.pid for record in records if argument in record.command]
        tree: dict[int, str] = {}
        while pending:
            pid = pending.pop()
            if pid not in tree:
                tree[pid] = by_pid[pid].command
                pending.extend(children.get(pid, ()))
        return tree

    def main_pid(self) -> int:
        tree = self.browser_tree()
        parents = {
            record.pid: record.parent_pid for record in PsProcessTable().snapshot()
        }
        (main,) = [pid for pid in tree if parents.get(pid) not in tree]
        return main

    def content_pids(self) -> list[int]:
        return [
            pid
            for pid, command in self.browser_tree().items()
            if "-isForBrowser" in command
        ]

    def alive(self, pids: list[int]) -> set[int]:
        live = {
            record.pid for record in PsProcessTable().snapshot() if not record.defunct
        }
        return set(pids) & live

    def test_only_a_failed_liveness_probe_restarts_the_browser(self) -> None:
        broker = self.in_process_broker()
        broker._supervision = SupervisionPolicy(watchdog_interval=WATCHDOG_SECONDS)
        with RunningBroker(broker, start_browser=False) as running:
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "open", self.pages.index_url)
            generation = running.broker._browser_generation
            content = self.content_pids()
            self.assertTrue(content)

            for pid in content:
                os.kill(pid, signal.SIGKILL)
            time.sleep(CONTENT_CRASH_WATCH_SECONDS)

            self.assertEqual(generation, running.broker._browser_generation)
            self.assertEqual("running", running.broker._browser_state.value)
            self.session_result(session, "open", self.pages.next_url)
            self.assertEqual(
                {"url": self.pages.next_url},
                self.session_result(session, "get", "url"),
            )

            crashed = list(self.browser_tree())
            os.kill(self.main_pid(), signal.SIGKILL)
            deadline = time.monotonic() + RESTART_TIMEOUT_SECONDS
            while (
                running.broker._browser_generation == generation
                or running.broker._browser_state.value != "running"
            ):
                self.assertLess(time.monotonic(), deadline, "browser did not restart")
                time.sleep(0.5)

            self.assertEqual(set(), self.alive(crashed))
            self.assertEqual(
                {"url": self.pages.next_url},
                self.session_result(session, "get", "url"),
            )
            self.stop_browser()
        self.assertEqual({}, self.browser_tree())


if __name__ == "__main__":
    unittest.main()
