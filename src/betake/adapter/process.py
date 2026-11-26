from __future__ import annotations

import asyncio
import contextlib
import json
import os
import sys
from collections.abc import Callable, Mapping, Sequence
from pathlib import Path
from typing import Final

from .proxy import AdapterLink, AdapterReceiver

ADAPTER_COMMAND_ENV: Final = "BETAKE_ADAPTER_COMMAND"
CONFIG_OPTION: Final = "--config"
READ_BYTES: Final = 1 << 16
EXIT_SECONDS: Final = 30.0


def default_adapter_command() -> tuple[str, ...]:
    return (sys.executable, "-m", "betake.adapter.firefox")


def adapter_command_from_environment(
    environ: Mapping[str, str] = os.environ,
) -> tuple[str, ...]:
    value = environ.get(ADAPTER_COMMAND_ENV)
    if not value:
        return default_adapter_command()
    try:
        command = json.loads(value)
    except ValueError as error:
        raise RuntimeError(
            f"{ADAPTER_COMMAND_ENV} must be a JSON array of strings"
        ) from error
    if (
        not isinstance(command, list)
        or not command
        or not all(isinstance(part, str) and part for part in command)
    ):
        raise RuntimeError(f"{ADAPTER_COMMAND_ENV} must be a JSON array of strings")
    return tuple(command)


class ProcessLink:
    def __init__(
        self, process: asyncio.subprocess.Process, receiver: AdapterReceiver
    ) -> None:
        self.process = process
        self._receiver = receiver
        self._reading = asyncio.get_running_loop().create_task(self._read())

    async def _read(self) -> None:
        stdout = self.process.stdout
        assert stdout is not None
        try:
            while data := await stdout.read(READ_BYTES):
                self._receiver.received(data)
        finally:
            self._receiver.lost()

    def write(self, data: bytes) -> None:
        stdin = self.process.stdin
        if stdin is not None and not stdin.is_closing():
            stdin.write(data)

    def flush(self) -> None:
        return None

    async def close(self) -> None:
        stdin = self.process.stdin
        if stdin is not None and not stdin.is_closing():
            stdin.close()
        try:
            await asyncio.wait_for(self.process.wait(), EXIT_SECONDS)
        except TimeoutError:
            with contextlib.suppress(ProcessLookupError):
                self.process.kill()
            await self.process.wait()
        with contextlib.suppress(asyncio.CancelledError):
            await self._reading


class ProcessLauncher:
    def __init__(
        self, command: Sequence[str], write_config: Callable[[], Path]
    ) -> None:
        self._command = tuple(command)
        self._write_config = write_config
        self.process: asyncio.subprocess.Process | None = None

    async def __call__(self, receiver: AdapterReceiver) -> AdapterLink:
        config = self._write_config()
        process = await asyncio.create_subprocess_exec(
            *self._command,
            CONFIG_OPTION,
            str(config),
            stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE,
            start_new_session=True,
        )
        self.process = process
        return ProcessLink(process, receiver)
