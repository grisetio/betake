from __future__ import annotations

import asyncio
import contextlib
import time
import unittest
from pathlib import Path
from typing import Final, cast

from benchmark.efficiency.usage import process_records
from benchmark.engine.builds import find_app
from tests.firefox_live_support import FirefoxCase, FixtureServer
from tests.live_adapter import AdapterError, LiveAdapter
from tests.live_engines import Platform, engine_neutral, quarantined, serial_live
from tests.outside_state_support import (
    changes,
    outside_state,
    update_directories,
    user_home,
)

CRASH_URL: Final = "about:crashcontent"
CONTENT_PROCESS_FLAG: Final = "-isForBrowser"
CRASH_TIMEOUT_SECONDS: Final = 15.0
DOM_CONTENT_LOADED: Final = "domcontentloaded"
HOME_SUFFIX: Final = "-home"
LAUNCH_INSTALL_DIRECTORY: Final = "install"


def browser_home(profile_dir: Path) -> Path:
    return profile_dir.with_name(f"{profile_dir.name}{HOME_SUFFIX}")


def content_processes(browser_pid: int) -> frozenset[int]:
    records = [record for record in process_records() if not record.defunct]
    children: dict[int, list[int]] = {}
    for record in records:
        children.setdefault(record.parent_pid, []).append(record.pid)
    commands = {record.pid: record.command for record in records}
    found: set[int] = set()
    pending = [browser_pid]
    while pending:
        pid = pending.pop()
        if CONTENT_PROCESS_FLAG in commands.get(pid, ""):
            found.add(pid)
        pending.extend(children.get(pid, ()))
    return frozenset(found)


@serial_live("snapshots host user home for outside writes")
@engine_neutral
class FirefoxOutsideWritesTests(FirefoxCase):
    async def crash_a_content_process(self, driver: LiveAdapter, url: str) -> None:
        browser_pid = driver.browser_pid
        assert browser_pid is not None
        tab = await driver.create_tab(url)
        seen = set(content_processes(browser_pid))
        self.assertTrue(seen, "the page runs in a content process")
        navigation = asyncio.ensure_future(
            driver.navigate(tab.tab_id, CRASH_URL, wait_until=DOM_CONTENT_LOADED)
        )
        deadline = time.monotonic() + CRASH_TIMEOUT_SECONDS
        while seen <= (running := content_processes(browser_pid)):
            self.assertLess(time.monotonic(), deadline, "no content process crashed")
            seen |= running
            await asyncio.sleep(0.2)
        navigation.cancel()
        with contextlib.suppress(asyncio.CancelledError, AdapterError):
            await navigation
        reloaded = await driver.create_tab(url)
        self.assertEqual(url, reloaded.url)

    @quarantined(579, Platform.LINUX)
    async def test_a_content_crash_changes_nothing_outside_betakes_state(
        self,
    ) -> None:
        config = self.config()
        home = browser_home(Path(cast("str", config["profile_dir"])))
        app = find_app(Path(cast("str", config["browser_dir"])))
        install = home / LAUNCH_INSTALL_DIRECTORY
        before = outside_state(user_home(), app, installs=(install,))
        with FixtureServer() as server:
            driver = await self.started(self.adapter(config))
            await self.crash_a_content_process(driver, server.url)
            await driver.stop()

        after = outside_state(user_home(), app, installs=(install,))
        self.assertEqual([], changes(before, after))
        redirected = update_directories(home / "Library" / "Caches", install)
        self.assertTrue(
            any(directory.is_dir() for directory in redirected),
            "Firefox kept its update directory in betake's state",
        )


if __name__ == "__main__":
    unittest.main()
