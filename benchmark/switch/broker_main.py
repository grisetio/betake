from __future__ import annotations

import argparse
import json
import os
import sys
import time
from collections.abc import AsyncIterator, Awaitable, Callable, Mapping, Sequence
from contextlib import (
    AbstractAsyncContextManager,
    AbstractContextManager,
    ExitStack,
    asynccontextmanager,
)
from dataclasses import dataclass
from pathlib import Path
from typing import Final
from unittest import mock

from benchmark.switch.frozen_code import frozen_module
from benchmark.switch.urls import site_url
from benchmark.synthetic_identity import measured_as
from betake import camoufox_driver, installation
from betake.broker import Broker
from betake.challenges import ChallengeHandler
from betake.device_identity import (
    BROWSER_CHROME_HEIGHT,
    DEVICE_PREFERENCES,
    MENU_BAR_HEIGHT,
    STOCK_MACOS_RESERVED_SCREEN_HEIGHT,
    WINDOW_HEIGHT,
    WINDOW_WIDTH,
)
from betake.driver import DriverPageLoad
from betake.firefox_driver import (
    TAB_NAVIGATED_EVENT,
    TAB_OPENED_EVENT,
    FirefoxDriver,
)
from betake.firefox_signals import FirefoxPageLoads
from betake.handoff import Handoff, HandoffServer
from betake.installation import BROKER_ENGINE_ENV, BrokerEngine
from betake.journal import JournalEvent, PageLoadEvent
from betake.machine_identity import (
    DATA_DIR_ENV,
    MachineIdentity,
    identity_path,
    load_machine_identity,
)
from betake.page_classifier import registrable_site
from betake.page_loads import PageLoadTracker
from betake.protected_fs import replace_private_file
from betake.protocol import ProtocolError
from betake.protocol.errors import SITE_BLOCKED

FRAME_RATE_PREF: Final = "layout.frame_rate"
LOCALE_PREFIX: Final = "locale:"


BLANK_PAGE: Final = "about:blank"
NO_URL: Final = frozenset({"", BLANK_PAGE})
NO_SITE: Final = "no site"
NAVIGATION_EVENTS: Final = frozenset({TAB_OPENED_EVENT, TAB_NAVIGATED_EVENT})
BROKER_MODULE: Final = "benchmark.switch.broker_main"
LOAD_FILE_MODE: Final = 0o600
LOAD_FILE_FLAGS: Final = os.O_WRONLY | os.O_APPEND | os.O_CREAT | os.O_NOFOLLOW


class FileNotice:
    def __init__(self, path: Path, viewer: Path | None = None) -> None:
        self.path = path
        self.viewer = viewer
        self.count = 0

    def record(self, site: str, url: str) -> None:
        self.count += 1
        record = {"count": self.count, "site": site}
        replace_private_file(self.path, json.dumps(record).encode())
        if self.viewer is not None:
            replace_private_file(self.viewer, json.dumps({"url": url}).encode())

    def observing(self) -> AbstractContextManager[object]:
        admit = HandoffServer.admit

        async def admitted(server: HandoffServer, handoff: Handoff) -> str:
            url = await admit(server, handoff)
            self.record(handoff.site, url)
            return url

        return mock.patch.object(HandoffServer, "admit", admitted)


@dataclass(frozen=True)
class LoadFile:
    path: Path

    def __call__(self, url: str) -> None:
        record = {"site": registrable_site(url), "at": time.time_ns() // 1000}
        descriptor = os.open(self.path, LOAD_FILE_FLAGS, LOAD_FILE_MODE)
        try:
            os.write(descriptor, (json.dumps(record) + "\n").encode())
        finally:
            os.close(descriptor)


Commit = Callable[[str], None]


def on_commits(stack: ExitStack, loaded: Commit, navigated: Commit) -> None:
    tracker_navigated = PageLoadTracker.navigated
    tracker_landed = PageLoadTracker.landed
    register = camoufox_driver.CamoufoxDriver._register
    firefox_loaded = FirefoxPageLoads.loaded
    firefox_event = FirefoxDriver._on_event

    def tracked(tracker: PageLoadTracker, page: object, tab_id: str, url: str) -> None:
        navigated(url)
        tracker_navigated(tracker, page, tab_id, url)

    def landed(tracker: PageLoadTracker, tab_id: str, load: DriverPageLoad) -> None:
        tracker_landed(tracker, tab_id, load)
        loaded(load.url)

    def registered(
        driver: camoufox_driver.CamoufoxDriver,
        page: camoufox_driver.CamoufoxPage,
        requested_id: str | None = None,
    ) -> str:
        tab_id = register(driver, page, requested_id)
        navigated(page.url)
        return tab_id

    def reported(
        loads: FirefoxPageLoads, tab_id: str, message: Mapping[str, object]
    ) -> None:
        firefox_loaded(loads, tab_id, message)
        url = message.get("url")
        if isinstance(url, str) and type(message.get("status")) is int:
            loaded(url)

    def event(driver: FirefoxDriver, message: Mapping[str, object]) -> None:
        url = message.get("url")
        if message.get("name") in NAVIGATION_EVENTS and isinstance(url, str):
            navigated(url)
        firefox_event(driver, message)

    stack.enter_context(mock.patch.object(PageLoadTracker, "navigated", tracked))
    stack.enter_context(mock.patch.object(PageLoadTracker, "landed", landed))
    stack.enter_context(
        mock.patch.object(camoufox_driver.CamoufoxDriver, "_register", registered)
    )
    stack.enter_context(mock.patch.object(FirefoxPageLoads, "loaded", reported))
    stack.enter_context(mock.patch.object(FirefoxDriver, "_on_event", event))


def every(commits: Sequence[Commit]) -> Commit:
    def commit(url: str) -> None:
        for each in commits:
            each(url)

    return commit


Navigation = Callable[[Broker, "str | None"], AbstractAsyncContextManager[None]]
PageLoads = Callable[[Broker, JournalEvent], None]
Execute = Callable[..., Awaitable[object]]


@dataclass
class SiteLock:
    sites: frozenset[str]
    tripped: str | None = None

    def allows(self, url: str | None) -> bool:
        return url is None or url == BLANK_PAGE or site_url(url, self.sites) is not None

    def refuse(self, url: str | None) -> None:
        if self.tripped is not None:
            raise ProtocolError(
                SITE_BLOCKED,
                "this broker loaded a page off its site and accepts no more commands",
            )
        if not self.allows(url):
            raise ProtocolError(SITE_BLOCKED, "this broker only loads its own site")

    def navigation(self, original: Navigation) -> Navigation:
        @asynccontextmanager
        async def navigation(broker: Broker, url: str | None) -> AsyncIterator[None]:
            self.refuse(url)
            async with original(broker, url):
                yield

        return navigation

    def committed(self, url: str) -> None:
        if url in NO_URL:
            return
        site = registrable_site(url)
        if site is None or site not in self.sites:
            self.tripped = self.tripped or site or NO_SITE

    def page_loads(self, original: PageLoads) -> PageLoads:
        def record(broker: Broker, event: JournalEvent) -> None:
            original(broker, event)
            if isinstance(event, PageLoadEvent) and event.site not in self.sites:
                self.tripped = self.tripped or str(event.site)

        return record

    def execute(self, original: Execute) -> Execute:
        async def execute(
            broker: Broker, *arguments: object, **options: object
        ) -> object:
            self.refuse(None)
            return await original(broker, *arguments, **options)

        return execute


def lock_sites(stack: ExitStack, sites: frozenset[str]) -> SiteLock:
    lock = SiteLock(sites)
    stack.enter_context(
        mock.patch.object(
            Broker, "_paced_navigation", lock.navigation(Broker._paced_navigation)
        )
    )
    stack.enter_context(
        mock.patch.object(
            Broker, "_record_page_load", lock.page_loads(Broker._record_page_load)
        )
    )
    stack.enter_context(
        mock.patch.object(Broker, "_execute", lock.execute(Broker._execute))
    )
    return lock


def watch_loads(
    stack: ExitStack, sites: frozenset[str], load_file: Path | None
) -> SiteLock | None:
    loaded: list[Commit] = []
    navigated: list[Commit] = []
    lock = None
    if load_file is not None:
        loaded.append(LoadFile(load_file))
    if sites:
        lock = lock_sites(stack, sites)
        loaded.append(lock.committed)
        navigated.append(lock.committed)
    if loaded:
        on_commits(stack, every(loaded), every(navigated))
    return lock


async def never_click(_handler: ChallengeHandler, _tab_id: str) -> bool:
    return False


def camoufox_config(
    config: Mapping[str, object], identity: MachineIdentity
) -> dict[str, object]:
    from camoufox.locales import handle_locales

    screen = identity.screen
    area = identity.available
    width = min(WINDOW_WIDTH, area.width)
    height = min(WINDOW_HEIGHT, area.height)
    presented = {
        key: value for key, value in config.items() if not key.startswith(LOCALE_PREFIX)
    } | {
        "navigator.hardwareConcurrency": identity.logical_cores,
        "screen.width": screen.width,
        "screen.height": screen.height,
        "screen.availLeft": 0,
        "screen.availTop": MENU_BAR_HEIGHT,
        "screen.availWidth": screen.width,
        "screen.availHeight": screen.height - STOCK_MACOS_RESERVED_SCREEN_HEIGHT,
        "screen.colorDepth": identity.colour_depth,
        "screen.pixelDepth": identity.colour_depth,
        "window.devicePixelRatio": float(identity.pixel_ratio),
        "window.outerWidth": width,
        "window.outerHeight": height,
        "window.innerWidth": width,
        "window.innerHeight": height - BROWSER_CHROME_HEIGHT,
        "window.screenX": area.left + (area.width - width) // 2,
        "window.screenY": area.top + (area.height - height) // 2,
        "timezone": identity.time_zone,
    }
    handle_locales(list(identity.languages), presented)
    return presented


def camoufox_identity(
    identity: MachineIdentity, generate: Callable[[], dict[str, object]]
) -> Callable[[], dict[str, object]]:
    def generated() -> dict[str, object]:
        record = generate()
        config = record["config"]
        assert isinstance(config, Mapping)
        return record | {"config": camoufox_config(config, identity)}

    return generated


def patched(
    stack: ExitStack,
    handoff_file: Path | None,
    strict: bool,
    identity: MachineIdentity | None = None,
    viewer_file: Path | None = None,
) -> None:
    if handoff_file is not None:
        stack.enter_context(FileNotice(handoff_file, viewer_file).observing())
    if strict:
        stack.enter_context(mock.patch.object(ChallengeHandler, "_click", never_click))
    if identity is not None:
        stack.enter_context(
            mock.patch.object(
                camoufox_driver,
                "_generate_identity",
                camoufox_identity(identity, camoufox_driver._generate_identity),
            )
        )
        stack.enter_context(
            mock.patch.object(
                camoufox_driver,
                "DEVICE_PREFERENCES",
                {**DEVICE_PREFERENCES, FRAME_RATE_PREF: identity.refresh_rate},
            )
        )


def pin_machine(stack: ExitStack, environ: Mapping[str, str]) -> None:
    if environ.get(BROKER_ENGINE_ENV) != BrokerEngine.FIREFOX_PATCHED.value:
        return
    stored = identity_path(Path(environ[DATA_DIR_ENV]))
    if not stored.exists():
        return
    machine = measured_as(load_machine_identity(stored))
    stack.enter_context(
        mock.patch.object(installation, "measure_machine", lambda: machine)
    )


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m benchmark.switch.broker_main")
    parser.add_argument("--handoff-file", type=Path)
    parser.add_argument("--handoff-viewer-file", type=Path)
    parser.add_argument("--strict-challenges", action="store_true")
    parser.add_argument("--camoufox-identity", action="store_true")
    parser.add_argument("--site", action="append", default=[])
    parser.add_argument("--load-file", type=Path)
    arguments = parser.parse_args(argv)
    identity = (
        load_machine_identity(identity_path(Path(os.environ[DATA_DIR_ENV])))
        if arguments.camoufox_identity
        else None
    )
    with ExitStack() as stack:
        patched(
            stack,
            arguments.handoff_file,
            arguments.strict_challenges,
            identity,
            arguments.handoff_viewer_file,
        )
        watch_loads(stack, frozenset(arguments.site), arguments.load_file)
        pin_machine(stack, os.environ)
        return installation.serve_installation_from_environment()


def broker_command(
    handoff_file: Path | None = None,
    strict: bool = False,
    camoufox_identity: bool = False,
    sites: Sequence[str] = (),
    viewer_file: Path | None = None,
    code: Path | None = None,
    load_file: Path | None = None,
) -> list[str]:
    arguments = [
        *(("--handoff-file", str(handoff_file)) if handoff_file else ()),
        *(("--handoff-viewer-file", str(viewer_file)) if viewer_file else ()),
        *(("--strict-challenges",) if strict else ()),
        *(("--camoufox-identity",) if camoufox_identity else ()),
        *(argument for site in sites for argument in ("--site", site)),
        *(("--load-file", str(load_file)) if load_file else ()),
    ]
    if code is not None:
        return frozen_module(code, BROKER_MODULE, arguments)
    return [sys.executable, "-m", BROKER_MODULE, *arguments]


if __name__ == "__main__":
    sys.exit(main())
