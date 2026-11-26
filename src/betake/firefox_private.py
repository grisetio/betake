from __future__ import annotations

import asyncio
import contextlib
import dataclasses
import shutil
import subprocess
import sys
import tempfile
from collections.abc import Callable, Iterator, Mapping
from pathlib import Path
from typing import Final, cast

from .browser_processes import BrowserProcesses
from .driver import DriverTab, LaunchConfiguration, invalid_target
from .firefox_channel import FirefoxChannel
from .firefox_driver import FirefoxDriver, FirefoxDriverConfig, MachineSource
from .firefox_media_plugins import carry_media_plugins
from .protected_fs import ensure_private_directory
from .protocol import ProtocolError
from .protocol.errors import BROWSER_CRASHED

PROFILE_NAME: Final = "profile"
STOPPED_SUFFIX: Final = ".stopped"


def scratch_directory() -> Path:
    return Path(tempfile.mkdtemp())


def remove_scratch(scratch: Path) -> None:
    if sys.platform == "darwin":
        subprocess.run(
            ["/bin/chmod", "-RN", str(scratch)], check=False, capture_output=True
        )
    shutil.rmtree(scratch, ignore_errors=True)


@dataclasses.dataclass(eq=False)
class _Jar:
    context: int
    tabs: set[str] = dataclasses.field(default_factory=set)
    opening: int = 0


class PrivateFirefoxDriver(FirefoxDriver):
    def __init__(
        self,
        config: FirefoxDriverConfig,
        *,
        tab_numbers: Iterator[int] | None = None,
        scratch: Callable[[], Path] = scratch_directory,
        machine: MachineSource | None = None,
    ) -> None:
        super().__init__(config, tab_numbers=tab_numbers, machine=machine)
        self._persistent_config = config
        self._new_scratch = scratch
        self._scratch: Path | None = None
        self._jars: dict[str, _Jar] = {}
        self._tab_jars: dict[str, str] = {}
        self._jar_lock = asyncio.Lock()
        self._closing_jars: set[asyncio.Task[None]] = set()
        self._exit_watch: asyncio.Future[None] | None = None

    @property
    def running(self) -> bool:
        running = self._running
        return running is not None and running.channel.is_open

    @property
    def scratch(self) -> Path | None:
        return self._scratch

    def launch_configuration(self) -> LaunchConfiguration | None:
        return None

    async def _observe_machine(self, channel: FirefoxChannel) -> None:
        return

    async def _claim_profile(self) -> None:
        scratch = self._new_scratch()
        profile = scratch / PROFILE_NAME
        persistent = self._persistent_config.profile_dir.resolve()
        if profile.resolve().is_relative_to(persistent):
            remove_scratch(scratch)
            raise ProtocolError(
                BROWSER_CRASHED, "the private profile lies inside the persistent one"
            )
        self._scratch = scratch
        self._config = dataclasses.replace(
            self._persistent_config,
            profile_dir=profile,
            home_dir=scratch / "home",
            app_copy_home=self._persistent_config.app_copy_home
            or self._persistent_config.browser_home,
            profile_authority_path=scratch / "authority",
        )
        self._processes = BrowserProcesses(
            profile, policy=self._persistent_config.shutdown_policy
        )
        ensure_private_directory(profile)
        carry_media_plugins(persistent, profile)

    async def start(self) -> None:
        await super().start()
        running = self._running
        if running is not None:
            self._exit_watch = asyncio.ensure_future(
                self._remove_after_exit(running.process)
            )

    def _release_profile_lock(self) -> None:
        super()._release_profile_lock()
        self._remove_scratch()

    def _retire_scratch(self) -> None:
        scratch = self._scratch
        if scratch is None or scratch.name.endswith(STOPPED_SUFFIX):
            return
        retired = scratch.with_name(scratch.name + STOPPED_SUFFIX)
        with contextlib.suppress(OSError):
            self._scratch = scratch.rename(retired)

    def _remove_scratch(self) -> None:
        self._retire_scratch()
        scratch, self._scratch = self._scratch, None
        if scratch is not None:
            remove_scratch(scratch)

    async def _remove_after_exit(self, process: asyncio.subprocess.Process) -> None:
        await process.wait()
        self._remove_scratch()

    async def _stop_exit_watch(self) -> None:
        watch, self._exit_watch = self._exit_watch, None
        if watch is not None:
            watch.cancel()
            await asyncio.gather(watch, return_exceptions=True)

    async def _release_after_failed_launch(self) -> bool:
        try:
            return await super()._release_after_failed_launch()
        finally:
            self._remove_scratch()

    async def _teardown(
        self, *, shutdown_failure_detail: str | None, require_exit: bool
    ) -> None:
        self._jars.clear()
        self._tab_jars.clear()
        closing = tuple(self._closing_jars)
        self._closing_jars.clear()
        for task in closing:
            task.cancel()
        try:
            await asyncio.gather(*closing, return_exceptions=True)
            await super()._teardown(
                shutdown_failure_detail=shutdown_failure_detail,
                require_exit=require_exit,
            )
        finally:
            try:
                await self._stop_exit_watch()
            finally:
                self._remove_scratch()

    async def create_tab(
        self,
        url: str | None = None,
        *,
        tab_id: str | None = None,
        jar: str | None = None,
    ) -> DriverTab:
        if jar is None:
            raise invalid_target("a private tab needs its session's jar")
        held = await self._open_jar(jar)
        try:
            tab = await self._open_tab(
                "open_jar_tab", {"jar": held.context}, url, tab_id
            )
            self._register(tab.tab_id, held.context)
            return tab
        finally:
            held.opening -= 1
            self._release_jar(jar, held)

    def private_jars(self) -> tuple[str, ...]:
        return tuple(self._jars)

    async def _open_jar(self, name: str) -> _Jar:
        async with self._jar_lock:
            if not self.running:
                raise ProtocolError(
                    BROWSER_CRASHED, "the private browser is not running"
                )
            held = self._jars.get(name)
            if held is None:
                opened = await self._call("open_jar")
                context = (
                    cast("dict[str, object]", opened).get("jar")
                    if isinstance(opened, dict)
                    else None
                )
                if not isinstance(context, int):
                    raise ProtocolError(
                        BROWSER_CRASHED, "the private browser could not open a jar"
                    )
                held = _Jar(context)
                self._jars[name] = held
            held.opening += 1
            return held

    def _jar_named(self, context: object) -> str | None:
        for name, held in self._jars.items():
            if held.context == context:
                return name
        return None

    def _register(self, tab_id: str, context: object) -> None:
        name = self._jar_named(context)
        if name is not None and tab_id in self._tabs:
            self._jars[name].tabs.add(tab_id)
            self._tab_jars[tab_id] = name

    def _on_tab_opened(self, handle: str, message: Mapping[str, object]) -> None:
        super()._on_tab_opened(handle, message)
        tab_id = self._handles.get(handle)
        if tab_id is not None and tab_id not in self._tab_jars:
            self._register(tab_id, message.get("jar"))

    def _forget(self, tab_id: str) -> None:
        super()._forget(tab_id)
        name = self._tab_jars.pop(tab_id, None)
        held = None if name is None else self._jars.get(name)
        if name is not None and held is not None:
            held.tabs.discard(tab_id)
            self._release_jar(name, held)

    def _release_jar(self, name: str, held: _Jar) -> None:
        if self._jars.get(name) is not held or held.tabs or held.opening:
            return
        del self._jars[name]
        task = asyncio.get_running_loop().create_task(self._close_jar(held.context))
        self._closing_jars.add(task)
        task.add_done_callback(self._closing_jars.discard)

    async def _close_jar(self, context: int) -> None:
        if self.running:
            with contextlib.suppress(Exception):
                await self._call("close_jar", {"jar": context})
