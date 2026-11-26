from __future__ import annotations

import argparse
import asyncio
import itertools
import json
import os
import signal
import sys
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path
from typing import Final, cast

from ..firefox_driver import FirefoxDriver, FirefoxDriverConfig
from ..firefox_page import FirefoxTarget
from ..firefox_private import PrivateFirefoxDriver
from ..installation import (
    InstallationPaths,
    firefox_driver_config,
    measures_machine,
    paths_from_adapter_config,
    setup_firefox_installation,
)
from ..machine_setup import MachineSetup, SetupReport
from ..private_browsing import PrivateBrowsing
from .bindings import TokenBinding
from .process import CONFIG_OPTION
from .server import AdapterServer, EngineDescription, LaunchPreparation

READ_BYTES: Final = 1 << 16


def _target_token(target: object) -> str:
    if not isinstance(target, FirefoxTarget):
        raise TypeError("expected a FirefoxTarget")
    return json.dumps([target.frame, target.document, target.handle])


def _target(token: str) -> object:
    frame, document, handle = json.loads(token)
    if not (
        type(frame) is int and isinstance(document, str) and isinstance(handle, str)
    ):
        raise ValueError("the token names no Firefox element")
    return FirefoxTarget(frame, document, handle)


FIREFOX_TARGETS: Final = TokenBinding(_target_token, _target)


@dataclass(frozen=True)
class FirefoxLaunch:
    paths: InstallationPaths
    config: FirefoxDriverConfig
    machine: MachineSetup | None

    def prepare(self) -> None:
        setup_firefox_installation(self.paths, self.config, self.machine)

    def take_reports(self) -> tuple[SetupReport, ...]:
        return () if self.machine is None else self.machine.take_reports()


@dataclass(frozen=True)
class FirefoxAdapter:
    browsing: PrivateBrowsing
    main: FirefoxDriver
    private: PrivateFirefoxDriver
    launch: LaunchPreparation | None
    engine: EngineDescription

    def network_requests(self, tab_id: str) -> frozenset[str]:
        driver = self.private if self.browsing.is_private(tab_id) else self.main
        return driver.network_requests(tab_id)

    async def round_trip(self) -> None:
        await asyncio.gather(self.main.round_trip(), self.private.round_trip())

    def serve(self, write: Callable[[bytes], None]) -> AdapterServer:
        server = AdapterServer(
            self.browsing,
            write,
            self.engine,
            targets=FIREFOX_TARGETS,
            launch=self.launch,
            network_requests=self.network_requests,
            serial_input=True,
            barrier=self.round_trip,
        )
        self.main.set_report_handler(server.drain)
        self.private.set_report_handler(server.drain)
        return server


def firefox_adapter(
    paths: InstallationPaths, machine: MachineSetup | None
) -> FirefoxAdapter:
    config = firefox_driver_config(paths)
    tab_numbers = itertools.count(1)
    main = FirefoxDriver(config, tab_numbers=tab_numbers, machine=machine)
    private = PrivateFirefoxDriver(config, tab_numbers=tab_numbers, machine=machine)
    return FirefoxAdapter(
        PrivateBrowsing(
            main, private, idle_stop_seconds=paths.private_idle_stop_seconds
        ),
        main,
        private,
        FirefoxLaunch(paths, config, machine),
        EngineDescription(paths.engine.value, config.release.version),
    )


def configured_adapter(paths: InstallationPaths) -> FirefoxAdapter:
    return firefox_adapter(
        paths, MachineSetup(paths.data_dir) if measures_machine(paths) else None
    )


class _Input(asyncio.Protocol):
    def __init__(self, server: AdapterServer, ended: asyncio.Event) -> None:
        self._server = server
        self._ended = ended

    def data_received(self, data: bytes) -> None:
        self._server.feed(data)
        if self._server.closed:
            self._ended.set()

    def eof_received(self) -> bool:
        self._ended.set()
        return False

    def connection_lost(self, exc: Exception | None) -> None:
        self._ended.set()


async def serve(adapter: FirefoxAdapter, input_fd: int, output_fd: int) -> int:
    loop = asyncio.get_running_loop()
    output, _ = await loop.connect_write_pipe(
        asyncio.Protocol, os.fdopen(output_fd, "wb", buffering=0)
    )
    output = cast("asyncio.WriteTransport", output)
    server = adapter.serve(output.write)
    ended = asyncio.Event()
    await loop.connect_read_pipe(
        lambda: _Input(server, ended), os.fdopen(input_fd, "rb", buffering=0)
    )
    await ended.wait()
    await server.ended()
    output.close()
    return 0


def config_path(description: str, arguments: list[str] | None) -> Path:
    parser = argparse.ArgumentParser(description=description)
    parser.add_argument(CONFIG_OPTION, type=Path, required=True)
    return cast("Path", parser.parse_args(arguments).config)


def serve_standard_streams(adapter: Callable[[], FirefoxAdapter]) -> int:
    input_fd, output_fd = os.dup(0), os.dup(1)
    os.dup2(os.open(os.devnull, os.O_RDONLY), 0)
    os.dup2(2, 1)
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    return asyncio.run(serve(adapter(), input_fd, output_fd))


def main(arguments: list[str] | None = None) -> int:
    config = config_path(
        "The betake adapter for the patched Firefox, over standard input and output.",
        arguments,
    )
    paths = paths_from_adapter_config(config.read_text(encoding="utf-8"))
    return serve_standard_streams(lambda: configured_adapter(paths))


if __name__ == "__main__":
    sys.exit(main())
