from __future__ import annotations

import asyncio
import dataclasses
import os
import signal
import socket
import subprocess
import threading
import time
import unittest
from pathlib import Path
from typing import Final, Self, cast

from benchmark.efficiency.usage import process_records
from tests.firefox_live_support import FirefoxCase, FixtureServer
from tests.live_engines import (
    Platform,
    engine_neutral,
    parallel_live,
    platform_specific,
    serial_live,
)
from tests.live_support import LiveHarness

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
CONTENT_CRASH_WATCH_SECONDS = 20.0
RESTART_TIMEOUT_SECONDS = 90.0
HANDSHAKE_TIMEOUT_SECONDS: Final = 10.0
CHANNEL_NAME: Final = "channel"
CHANNEL_POLL_SECONDS: Final = 0.001
CHANNEL_WATCH_SECONDS: Final = 120.0
EXPERIMENTS_PREF: Final = "extensions.experiments.enabled"
EXTENSION_ID: Final = "driver@betake.invalid"
CHANNEL_REFUSED: Final = "channel_refused"
EXPERIMENTS_DISABLED: Final = "experiments_disabled"
PORT_RANGE_SYSCTL: Final = (
    "sysctl",
    "-n",
    "net.inet.ip.portrange.first",
    "net.inet.ip.portrange.last",
)


def experiment_path(profile_dir: Path) -> Path:
    return profile_dir / "extensions" / f"{EXTENSION_ID}.xpi"


def descendants(root: int) -> list[int]:
    records = [record for record in process_records() if not record.defunct]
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


class ChannelWatch:
    def __init__(self, parent: Path, *, intrude_first: bool = False) -> None:
        self.parent = parent
        self.intrude_first = intrude_first
        self.paths: list[Path] = []
        self.intruders: list[socket.socket] = []
        self._stop = threading.Event()
        self._thread = threading.Thread(target=self._watch, daemon=True)

    def _watch(self) -> None:
        deadline = time.monotonic() + CHANNEL_WATCH_SECONDS
        while not self._stop.is_set() and time.monotonic() < deadline:
            for path in self.parent.glob(f"*/{CHANNEL_NAME}"):
                if path in self.paths:
                    continue
                self.paths.append(path)
                if self.intrude_first:
                    intruder = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                    intruder.connect(os.fspath(path))
                    self.intruders.append(intruder)
                return
            time.sleep(CHANNEL_POLL_SECONDS)

    def __enter__(self) -> Self:
        self._thread.start()
        return self

    def __exit__(self, *exc: object) -> None:
        self._stop.set()
        self._thread.join(5)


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
            adapter_pid = driver.adapter_pid
            assert adapter_pid is not None
            adapter = {
                file.device
                for file in await asyncio.to_thread(open_files, [adapter_pid], "-U")
            }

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
            1, len([file for file in unix if file.name.removeprefix("->") in adapter])
        )

    async def test_a_second_connection_is_refused_during_and_after_the_handshake(
        self,
    ) -> None:
        channels = self.root / "channels"
        channels.mkdir(mode=0o700)
        with ChannelWatch(channels) as watch:
            driver = await self.started(
                self.adapter(self.config(channel_parent=str(channels)))
            )

        (path,) = watch.paths
        self.assertFalse(path.exists())
        self.assertFalse(path.parent.exists())
        self.assertEqual("FileNotFoundError", intrude(path))
        await driver.check_health()

    async def test_an_intruder_that_connects_first_fails_the_launch(self) -> None:
        channels = self.root / "channels"
        channels.mkdir(mode=0o700)
        driver = self.adapter(self.config(channel_parent=str(channels)))
        with ChannelWatch(channels, intrude_first=True) as watch:
            cause = await self.refused_cause(driver)

        (intruder,) = watch.intruders
        with intruder:
            self.assertEqual(b"", intruder.recv(1))
        self.assertEqual(CHANNEL_REFUSED, cause)
        await self.started(driver)


@serial_live(reason="asserts refused launch finishes within HANDSHAKE_TIMEOUT_SECONDS")
@engine_neutral
class FirefoxExperimentRefusalLiveTests(FirefoxCase):
    async def test_refused_experiments_fail_within_the_deadline_without_dump(
        self,
    ) -> None:
        config = self.config()
        profile_dir = Path(cast("str", config["profile_dir"]))
        refused = {
            **config,
            "firefox_prefs": {
                **cast("dict[str, object]", config["firefox_prefs"]),
                EXPERIMENTS_PREF: False,
            },
        }

        began = time.monotonic()
        cause = await self.refused_cause(self.adapter(refused))
        elapsed = time.monotonic() - began

        self.assertEqual(EXPERIMENTS_DISABLED, cause)
        self.assertLess(elapsed, HANDSHAKE_TIMEOUT_SECONDS)
        self.assertNotIn(
            "browser.dom.window.dump.enabled",
            (profile_dir / "user.js").read_text(),
        )
        driver = await self.started(self.adapter(config))
        await asyncio.sleep(ACCEPTED_EXPERIMENT_WATCH_SECONDS)
        self.assertTrue(experiment_path(profile_dir).exists())
        await driver.check_health()


@parallel_live
@engine_neutral
class FirefoxFreshTabTests(FirefoxCase):
    async def test_a_fresh_tab_loads_only_what_the_driver_asks_for(self) -> None:
        server = self.enterContext(FixtureServer())
        navigated: list[tuple[str, str]] = []
        browsing = self.adapter()
        browsing.set_navigation_handler(
            lambda tab_id, url: navigated.append((tab_id, url))
        )
        await self.started(browsing)

        for jar in (None, PRIVATE_JAR):
            with self.subTest(jar=jar):
                navigated.clear()
                await browsing.create_tab(None, jar=jar)
                page = (await browsing.create_tab(server.url, jar=jar)).tab_id
                await browsing.create_tab(None, jar=jar)

                self.assertEqual([(page, server.url)], navigated)
                self.assertEqual(server.url, await browsing.get_url(page))

    async def test_a_page_in_a_fresh_tab_keeps_the_size_it_loaded_with(self) -> None:
        server = self.enterContext(FixtureServer(KEPT_SIZE_PROBE))
        browsing = await self.started()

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
class FirefoxSupervisionLiveTests(LiveHarness, unittest.TestCase):
    def browser_tree(self) -> dict[int, str]:
        records = [record for record in process_records() if not record.defunct]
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
        parents = {record.pid: record.parent_pid for record in process_records()}
        (main,) = [pid for pid in tree if parents.get(pid) not in tree]
        return main

    def content_pids(self) -> list[int]:
        return [
            pid
            for pid, command in self.browser_tree().items()
            if "-isForBrowser" in command
        ]

    def alive(self, pids: list[int]) -> set[int]:
        live = {record.pid for record in process_records() if not record.defunct}
        return set(pids) & live

    def test_only_a_failed_liveness_probe_restarts_the_browser(self) -> None:
        with self.broker():
            session = self.session_name()
            self.session_result(session, "open", self.pages.index_url)
            generation = self.browser_generation()
            content = self.content_pids()
            self.assertTrue(content)

            for pid in content:
                os.kill(pid, signal.SIGKILL)
            time.sleep(CONTENT_CRASH_WATCH_SECONDS)

            self.assertEqual(generation, self.browser_generation())
            self.assertEqual("running", self.browser_state())
            self.session_result(session, "open", self.pages.next_url)
            self.assertEqual(
                {"url": self.pages.next_url},
                self.session_result(session, "get", "url"),
            )

            crashed = list(self.browser_tree())
            os.kill(self.main_pid(), signal.SIGKILL)
            deadline = time.monotonic() + RESTART_TIMEOUT_SECONDS
            while (
                self.browser_generation() == generation
                or self.browser_state() != "running"
            ):
                self.assertLess(time.monotonic(), deadline, "browser did not restart")
                time.sleep(0.5)

            self.assertEqual(set(), self.alive(crashed))
            self.assertEqual(
                {"url": self.pages.next_url},
                self.session_result(session, "get", "url"),
            )
            self.stop_broker()
        self.assertEqual({}, self.browser_tree())


if __name__ == "__main__":
    unittest.main()
