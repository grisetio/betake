from __future__ import annotations

import dataclasses
import itertools
import os
import tempfile
import unittest
from collections.abc import Callable
from pathlib import Path
from typing import Any

from live_web.browser_processes import launched_profile
from live_web.camoufox_driver import (
    CamoufoxDriver,
    CamoufoxDriverConfig,
    CamoufoxLaunch,
    CamoufoxProxy,
    PrivateCamoufoxDriver,
    executable_path,
)
from live_web.protocol.errors import (
    BROWSER_CRASHED,
    INVALID_TARGET,
    PROFILE_IN_USE,
    ProtocolError,
)
from tests.browser_process_fakes import FAST, FakeProcessTable, record
from tests.test_camoufox_driver import (
    FakeContext,
    FakeTransport,
    make_browser_dir,
    seed_identity,
)

DRIVER_PID = 7_000
BROWSER_PID = 7_001


class FakeBrowser:
    def __init__(self) -> None:
        self.contexts: list[FakeContext] = []
        self.handlers: dict[str, list[Callable[[Any], object]]] = {}
        self.context_options: list[dict[str, object]] = []

    def on(self, event: str, handler: Callable[[Any], object]) -> None:
        self.handlers.setdefault(event, []).append(handler)

    async def new_context(self, **options: object) -> FakeContext:
        self.context_options.append(options)
        context = FakeContext()
        self.contexts.append(context)
        return context

    def disconnect(self) -> None:
        for handler in self.handlers.get("disconnected", ()):
            handler(self)


class FakePrivateTransport:
    def __init__(self, table: FakeProcessTable, profile: Path) -> None:
        self.table = table
        self.profile = profile
        self.launches: list[CamoufoxLaunch] = []
        self.browser: FakeBrowser | None = None
        self.shutdowns = 0
        self.executable = ""

    async def launch_browser(self, launch: CamoufoxLaunch) -> FakeBrowser:
        self.launches.append(launch)
        self.table.records[DRIVER_PID] = record(DRIVER_PID, os.getpid(), "node cli.js")
        self.table.records[BROWSER_PID] = record(
            BROWSER_PID,
            DRIVER_PID,
            f"{launch.executable_path} -no-remote -profile {self.profile} "
            "-juggler-pipe about:blank",
        )
        self.table.records[BROWSER_PID + 1] = record(
            BROWSER_PID + 1, BROWSER_PID, "plugin-container -contentproc"
        )
        self.browser = FakeBrowser()
        return self.browser

    def driver_pid(self) -> int | None:
        return DRIVER_PID

    async def shutdown_browser(self) -> None:
        self.shutdowns += 1
        self.table.exit_all(DRIVER_PID, BROWSER_PID, BROWSER_PID + 1)


class PrivateCamoufoxDriverTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        self._temporary = tempfile.TemporaryDirectory()
        self.root = Path(self._temporary.name)
        seed_identity(self.root)
        self.config = CamoufoxDriverConfig(
            profile_dir=self.root / "profile",
            browser_dir=make_browser_dir(self.root),
            identity_path=self.root / "state" / "identity.json",
            profile_authority_path=self.root / "runtime" / "profile-authority.json",
            shutdown_policy=FAST,
        )
        self.table = FakeProcessTable()

    def tearDown(self) -> None:
        self._temporary.cleanup()

    def driver(
        self, profile: Path | None = None
    ) -> tuple[PrivateCamoufoxDriver, FakePrivateTransport]:
        transport = FakePrivateTransport(
            self.table, profile or Path("/tmp/playwright_firefoxdev_profile-test")
        )
        return (
            PrivateCamoufoxDriver(
                self.config, transport=transport, process_table=self.table
            ),
            transport,
        )

    async def test_start_launches_without_a_profile_and_leaves_state_untouched(
        self,
    ) -> None:
        identity = self.config.identity_path
        before = (identity.read_bytes(), identity.stat().st_mtime_ns)
        driver, transport = self.driver()

        await driver.start()

        (launch,) = transport.launches
        self.assertIsNone(launch.user_data_dir)
        self.assertEqual(
            executable_path(self.config.browser_dir), launch.executable_path
        )
        self.assertTrue(driver.running)
        self.assertEqual(before, (identity.read_bytes(), identity.stat().st_mtime_ns))
        self.assertFalse(self.config.profile_dir.exists())
        self.assertFalse(self.config.profile_authority_path.exists())

        await driver.stop()

        self.assertFalse(driver.running)
        self.assertEqual(1, transport.shutdowns)
        self.assertNotIn(BROWSER_PID, self.table.records)

    async def test_start_carries_the_test_network_settings_to_launch(self) -> None:
        proxy = CamoufoxProxy("http://127.0.0.1:4100")
        self.config = dataclasses.replace(
            self.config, proxy=proxy, update_media_plugins=False
        )
        driver, transport = self.driver()

        await driver.start()

        (launch,) = transport.launches
        self.assertEqual(proxy, launch.proxy)
        self.assertIs(False, launch.update_media_plugins)
        await driver.stop()

    async def test_a_launch_that_opens_the_persistent_profile_is_refused(
        self,
    ) -> None:
        driver, transport = self.driver(self.config.profile_dir)

        with self.assertRaises(ProtocolError) as raised:
            await driver.start()

        self.assertEqual(PROFILE_IN_USE, raised.exception.code)
        self.assertFalse(driver.running)
        self.assertEqual(1, transport.shutdowns)
        self.assertNotIn(BROWSER_PID, self.table.records)

    async def test_each_jar_is_one_context_closed_with_its_last_page(self) -> None:
        driver, transport = self.driver()
        await driver.start()
        assert transport.browser is not None

        first = await driver.create_tab(jar="session-1")
        second = await driver.create_tab(jar="session-1")
        other = await driver.create_tab(jar="session-2")

        self.assertEqual(2, len(transport.browser.contexts))
        self.assertEqual(("session-1", "session-2"), driver.private_jars())
        self.assertEqual(
            [{"ignore_https_errors": False}] * 2, transport.browser.context_options
        )
        jar, other_jar = transport.browser.contexts
        self.assertEqual(2, len(jar.pages))
        self.assertEqual(1, len(other_jar.pages))

        await driver.close_tab(first.tab_id)
        self.assertNotIn(("close",), jar.calls)
        await driver.close_tab(second.tab_id)
        await driver.close_tab(other.tab_id)
        await driver.create_tab(jar="session-1")

        self.assertIn(("close",), jar.calls)
        self.assertIn(("close",), other_jar.calls)
        self.assertEqual(3, len(transport.browser.contexts))
        self.assertEqual(("session-1",), driver.private_jars())
        await driver.stop()

    async def test_a_tab_needs_a_jar_and_the_signed_in_browser_keeps_none(
        self,
    ) -> None:
        driver, _ = self.driver()
        await driver.start()

        with self.assertRaises(ProtocolError) as private:
            await driver.create_tab()
        with self.assertRaises(ProtocolError) as signed_in:
            await CamoufoxDriver(self.config, transport=FakeTransport()).create_tab(
                jar="session-1"
            )

        self.assertEqual(INVALID_TARGET, private.exception.code)
        self.assertEqual(INVALID_TARGET, signed_in.exception.code)
        await driver.stop()

    async def test_a_disconnected_browser_closes_its_pages_and_fails_health(
        self,
    ) -> None:
        driver, transport = self.driver()
        closed: list[str] = []
        driver.set_page_closed_handler(closed.append)
        await driver.start()
        assert transport.browser is not None
        tab = await driver.create_tab(jar="session-1")
        await driver.check_health()

        transport.browser.disconnect()

        self.assertFalse(driver.running)
        self.assertEqual([tab.tab_id], closed)
        with self.assertRaises(ProtocolError) as raised:
            await driver.check_health()
        self.assertEqual(BROWSER_CRASHED, raised.exception.code)

        await driver.start()
        self.assertTrue(driver.running)
        self.assertEqual(2, len(transport.launches))
        await driver.stop()

    async def test_shared_numbering_keeps_tab_ids_unique_across_browsers(
        self,
    ) -> None:
        numbers = itertools.count(1)
        self.assertEqual(1, next(numbers))
        driver = PrivateCamoufoxDriver(
            self.config,
            transport=FakePrivateTransport(
                self.table, Path("/tmp/playwright_firefoxdev_profile-test")
            ),
            process_table=self.table,
            tab_numbers=numbers,
        )
        await driver.start()

        self.assertEqual("tab-2", (await driver.create_tab(jar="session-1")).tab_id)
        self.assertEqual(3, next(numbers))
        self.assertEqual("tab-4", (await driver.create_tab(jar="session-2")).tab_id)
        await driver.stop()


class LaunchedProfileTests(unittest.TestCase):
    def test_the_first_pinned_browser_below_the_driver_names_the_profile(
        self,
    ) -> None:
        executable = "/pinned/camoufox"
        table = FakeProcessTable(
            record(10, 1, "node cli.js"),
            record(11, 10, f"{executable} -contentproc -profile /wrong"),
            record(12, 10, f"{executable} -no-remote -profile /tmp/pw-1 -juggler"),
            record(13, 12, f"{executable} -no-remote -profile /tmp/pw-2 -juggler"),
            record(20, 1, f"{executable} -no-remote -profile /tmp/elsewhere"),
            record(14, 10, "/other/camoufox -no-remote -profile /tmp/other"),
        )

        self.assertEqual(Path("/tmp/pw-1"), launched_profile(table, 10, executable))
        self.assertIsNone(launched_profile(table, 20, executable))
        self.assertIsNone(launched_profile(table, 99, executable))


if __name__ == "__main__":
    unittest.main()
