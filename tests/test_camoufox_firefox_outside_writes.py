from __future__ import annotations

import asyncio
import contextlib
import time
import unittest
from typing import Final

from live_web.browser_processes import PsProcessTable
from live_web.driver import LoadState
from live_web.firefox_driver import FirefoxDriver, FirefoxDriverConfig
from live_web.firefox_install import launch_install
from live_web.protocol.errors import ProtocolError
from tests.firefox_live_support import FIREFOX_ENGINES, FirefoxCase, FixtureServer
from tests.live_engines import engine_specific
from tests.outside_state_support import (
    changes,
    outside_state,
    update_directories,
    user_home,
)

CAMOUFOX_REPLACEMENT: Final = "#289"
CRASH_URL: Final = "about:crashcontent"
CONTENT_PROCESS_FLAG: Final = "-isForBrowser"
CRASH_TIMEOUT_SECONDS: Final = 15.0


def content_processes(browser_pid: int) -> frozenset[int]:
    records = [record for record in PsProcessTable().snapshot() if not record.defunct]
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


@engine_specific(*FIREFOX_ENGINES, covered_by=CAMOUFOX_REPLACEMENT)
class FirefoxOutsideWritesTests(FirefoxCase):
    async def crash_a_content_process(self, driver: FirefoxDriver, url: str) -> None:
        browser_pid = driver.browser_pid
        assert browser_pid is not None
        tab = await driver.create_tab(url)
        seen = set(content_processes(browser_pid))
        self.assertTrue(seen, "the page runs in a content process")
        navigation = asyncio.ensure_future(
            driver.navigate(
                tab.tab_id, CRASH_URL, wait_until=LoadState.DOM_CONTENT_LOADED
            )
        )
        deadline = time.monotonic() + CRASH_TIMEOUT_SECONDS
        while seen <= (running := content_processes(browser_pid)):
            self.assertLess(time.monotonic(), deadline, "no content process crashed")
            seen |= running
            await asyncio.sleep(0.2)
        navigation.cancel()
        with contextlib.suppress(asyncio.CancelledError, ProtocolError):
            await navigation
        reloaded = await driver.create_tab(url)
        self.assertEqual(url, reloaded.url)

    async def test_a_content_crash_changes_nothing_outside_live_webs_state(
        self,
    ) -> None:
        config: FirefoxDriverConfig = self.config()
        install = launch_install(config.browser_home)
        before = outside_state(user_home(), config.app, installs=(install,))
        with FixtureServer() as server:
            driver = await self.started(FirefoxDriver(config))
            await self.crash_a_content_process(driver, server.url)
            await driver.stop()

        after = outside_state(user_home(), config.app, installs=(install,))
        self.assertEqual([], changes(before, after))
        redirected = update_directories(
            config.browser_home / "Library" / "Caches", install
        )
        self.assertTrue(
            any(directory.is_dir() for directory in redirected),
            "Firefox kept its update directory in live-web's state",
        )


if __name__ == "__main__":
    unittest.main()
