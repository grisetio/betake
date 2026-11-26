from __future__ import annotations

import json
import os
import time
from collections.abc import AsyncIterator, Awaitable, Callable, Mapping, Sequence
from contextlib import (
    AbstractAsyncContextManager,
    ExitStack,
    asynccontextmanager,
)
from dataclasses import dataclass
from pathlib import Path
from typing import Final
from unittest import mock

from benchmark.trace import load_moment
from betake.broker import Broker
from betake.firefox_driver import (
    TAB_NAVIGATED_EVENT,
    TAB_OPENED_EVENT,
    FirefoxDriver,
)
from betake.firefox_signals import FirefoxPageLoads
from betake.journal import JournalEvent, PageLoadEvent
from betake.page_classifier import registrable_site
from betake.protocol import ProtocolError
from betake.protocol.errors import SITE_BLOCKED
from tests.site_urls import site_url

BLANK_PAGE: Final = "about:blank"
NO_URL: Final = frozenset({"", BLANK_PAGE})
NO_SITE: Final = "no site"
NAVIGATION_EVENTS: Final = frozenset({TAB_OPENED_EVENT, TAB_NAVIGATED_EVENT})
LOAD_FILE_MODE: Final = 0o600
LOAD_FILE_FLAGS: Final = os.O_WRONLY | os.O_APPEND | os.O_CREAT | os.O_NOFOLLOW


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


Load = Mapping[str, str | None]


class JournalUnreadable(RuntimeError):
    pass


def committed_loads(path: Path) -> list[Load]:
    try:
        data = path.read_bytes()
    except FileNotFoundError:
        return []
    except OSError as error:
        raise JournalUnreadable(f"the load file is unreadable: {error}") from error
    loads: list[Load] = []
    for line in data.split(b"\n")[:-1]:
        try:
            record = json.loads(line)
            site, at = record["site"], int(record["at"])
        except (ValueError, KeyError, TypeError) as error:
            raise JournalUnreadable(f"the load file is torn: {error}") from error
        loads.append(
            {
                "site": site if isinstance(site, str) else None,
                "page_class": None,
                "vendor": None,
                "challenge_outcome": None,
                "at": load_moment(at),
            }
        )
    return loads


Commit = Callable[[str], None]


def on_commits(stack: ExitStack, loaded: Commit, navigated: Commit) -> None:
    firefox_loaded = FirefoxPageLoads.loaded
    firefox_event = FirefoxDriver._on_event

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
