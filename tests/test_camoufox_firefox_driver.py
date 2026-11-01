from __future__ import annotations

import asyncio
import dataclasses
import os
import signal
import socket
import subprocess
import time
import unittest
from pathlib import Path
from unittest import mock

from live_web.browser_processes import PsProcessTable
from live_web.firefox_channel import ChannelListener, FirefoxChannel
from live_web.firefox_driver import (
    POLICY_ARGUMENTS,
    FirefoxDriver,
    FirefoxLaunch,
)
from live_web.launch_failures import LaunchFailureCause
from live_web.supervision import SupervisionPolicy
from tests.broker_test_support import RunningBroker
from tests.camoufox_live_support import CamoufoxLiveHarness
from tests.firefox_live_support import FIREFOX_ENGINES, FirefoxCase, FixtureServer
from tests.live_engines import engine_specific

CAMOUFOX_LAUNCH_TESTS = "tests.test_camoufox_driver.CamoufoxLifecycleTests"
CAMOUFOX_RECOVERY_TESTS = "tests.test_camoufox_recovery.CamoufoxRecoveryTests"
REFUSED_LAUNCH_TIMEOUT_SECONDS = 60.0
WATCHDOG_SECONDS = 1.0
CONTENT_CRASH_WATCH_SECONDS = 5.0
RESTART_TIMEOUT_SECONDS = 90.0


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


def intrude(path: Path) -> str:
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as intruder:
        try:
            intruder.connect(os.fspath(path))
        except OSError as error:
            return type(error).__name__
        return "connected"


class WithoutUpdatePolicy(FirefoxDriver):
    def plan_launch(self, channel: Path) -> FirefoxLaunch:
        launch = super().plan_launch(channel)
        arguments = tuple(
            argument
            for argument in launch.arguments
            if argument not in POLICY_ARGUMENTS
        )
        return dataclasses.replace(launch, arguments=arguments)


@engine_specific(*FIREFOX_ENGINES, covered_by=CAMOUFOX_LAUNCH_TESTS)
class FirefoxChannelLiveTests(FirefoxCase):
    async def test_nothing_listens_and_the_only_outside_socket_is_the_channel(
        self,
    ) -> None:
        with FixtureServer() as server:
            driver = await self.started()
            tab = await driver.create_tab(server.url)
            self.assertEqual(server.url, tab.url)
            pid = driver.browser_pid
            assert pid is not None
            tree = await asyncio.to_thread(descendants, pid)
            network = await asyncio.to_thread(open_files, tree, "-i")
            unix = await asyncio.to_thread(open_files, tree, "-U")
            broker = {
                file.device
                for file in await asyncio.to_thread(open_files, [os.getpid()], "-U")
            }
            report = await driver.startup_report()

        self.assertGreater(len(tree), 1)
        self.assertEqual([], [file for file in network if "(LISTEN)" in file.name])
        self.assertEqual(
            [],
            [
                file
                for file in network
                if file.protocol == "UDP" and "->" not in file.name
            ],
        )
        self.assertEqual([], [file for file in unix if not file.name.startswith("->")])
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

    async def test_disabled_experiments_and_an_enabled_updater_have_own_causes(
        self,
    ) -> None:
        disabled = FirefoxDriver(
            self.config(
                extra_prefs={
                    **self.config().extra_prefs,
                    "extensions.experiments.enabled": False,
                },
                launch_timeout=REFUSED_LAUNCH_TIMEOUT_SECONDS,
            )
        )
        updating = WithoutUpdatePolicy(self.config())

        self.assertIs(
            LaunchFailureCause.EXPERIMENTS_DISABLED, await self.refused_cause(disabled)
        )
        self.assertIs(
            LaunchFailureCause.UPDATER_ENABLED, await self.refused_cause(updating)
        )


@engine_specific(*FIREFOX_ENGINES, covered_by=CAMOUFOX_RECOVERY_TESTS)
class FirefoxSupervisionLiveTests(CamoufoxLiveHarness, unittest.TestCase):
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
        broker = self.broker()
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
