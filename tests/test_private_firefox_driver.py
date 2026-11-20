from __future__ import annotations

import asyncio
import itertools
import tempfile
import unittest
from collections.abc import Mapping
from pathlib import Path
from typing import cast
from unittest import mock

from betake.browser_processes import BrowserProcesses, CloseOutcome
from betake.driver import DriverPageOpened, DriverTab
from betake.firefox_channel import FirefoxChannel
from betake.firefox_driver import (
    TAB_CLOSED_EVENT,
    TAB_OPENED_EVENT,
    FirefoxBuild,
    FirefoxDriver,
    FirefoxDriverConfig,
    FirefoxRelease,
    _Running,
    launch_prefs,
)
from betake.firefox_media_plugins import OPENH264
from betake.firefox_private import (
    PrivateFirefoxDriver,
    remove_scratch,
    scratch_directory,
)
from betake.private_browsing import PrivateBrowsing, firefox_browsing
from betake.protocol import ProtocolError
from betake.tab_state import TabLoad, TabState
from tests.test_firefox_media_plugins import (
    OPENH264_DIR,
    OPENH264_VERSION_LINE,
    install_openh264,
)

RELEASE = FirefoxRelease("159.0", "20261027000000")


class OpenChannel:
    is_open = True


class RunningProcess:
    pid = 4242


class ExitingProcess:
    pid = 4343

    def __init__(self) -> None:
        self.exited = asyncio.Event()

    async def wait(self) -> int:
        await self.exited.wait()
        return 0


class ClosingChannel:
    is_open = True

    async def close(self) -> None:
        self.is_open = False


def firefox_config(root: Path) -> FirefoxDriverConfig:
    return FirefoxDriverConfig(
        profile_dir=root / "data" / "profile",
        browser_dir=root / "browser",
        build=FirefoxBuild.PATCHED,
        release=RELEASE,
        profile_authority_path=root / "data" / "profile-authority.json",
        extra_prefs={"media.navigator.streams.fake": True},
    )


class RecordingPrivateDriver(PrivateFirefoxDriver):
    def __init__(self, root: Path) -> None:
        self.scratch_root = root / "scratch"
        super().__init__(firefox_config(root), scratch=self.new_scratch)
        self.calls: list[tuple[str, Mapping[str, object]]] = []
        self._jar_ids = itertools.count(6)
        self._handle_ids = itertools.count(1)

    def new_scratch(self) -> Path:
        self.scratch_root.mkdir(mode=0o700)
        return self.scratch_root

    def pretend_running(self) -> None:
        self._running = _Running(
            cast("asyncio.subprocess.Process", RunningProcess()),
            cast("FirefoxChannel", OpenChannel()),
            None,
        )

    async def _call(
        self, method: str, params: Mapping[str, object] | None = None
    ) -> object:
        params = params or {}
        self.calls.append((method, params))
        if method == "open_jar":
            return {"jar": next(self._jar_ids)}
        if method == "open_jar_tab":
            return {
                "tab": str(next(self._handle_ids)),
                "url": "about:blank",
                "title": "",
                "jar": params["jar"],
            }
        return {}

    def calls_to(self, method: str) -> list[Mapping[str, object]]:
        return [params for name, params in self.calls if name == method]


class PrivateFirefoxProfileTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.driver = RecordingPrivateDriver(self.root)

    async def test_the_private_profile_is_scratch_outside_the_installation(
        self,
    ) -> None:
        await self.driver._claim_profile()

        scratch = self.driver.scratch
        assert scratch is not None
        self.assertEqual(scratch / "profile", self.driver._config.profile_dir)
        self.assertTrue(scratch.is_relative_to(self.driver.scratch_root))
        self.assertFalse(scratch.is_relative_to(self.root / "data"))
        self.assertIsNone(self.driver._profile_lock)
        self.assertEqual(
            {"media.navigator.streams.fake": True}, self.driver._config.extra_prefs
        )
        self.assertEqual(RELEASE, self.driver._config.release)
        self.assertIs(FirefoxBuild.PATCHED, self.driver._config.build)

        self.driver._release_profile_lock()

        self.assertIsNone(self.driver.scratch)
        self.assertFalse(scratch.exists())
        self.assertEqual([], list((self.root / "data").glob("*")))

    async def test_the_private_profile_carries_no_mark_of_the_installation(
        self,
    ) -> None:
        data = self.root / "data"
        scratch = scratch_directory()
        self.addCleanup(remove_scratch, scratch)
        install_openh264(data / "profile")
        await self.driver._claim_profile()
        self.addCleanup(self.driver._release_profile_lock)

        installations = {str(data), str(data.resolve())}
        contents = b"".join(
            path.read_bytes()
            for path in self.driver.scratch_root.rglob("*")
            if path.is_file()
        )
        prefs = "".join(map(str, launch_prefs(self.driver._config).values()))
        self.assertEqual(
            Path(tempfile.gettempdir()).resolve(), scratch.parent.resolve()
        )
        self.assertRegex(scratch.name, r"\Atmp[A-Za-z0-9_]+\Z")
        for installation in installations:
            with self.subTest(installation=installation):
                self.assertNotIn(installation.encode(), contents)
                self.assertNotIn(installation, prefs)

    async def test_the_private_browser_never_reaps_a_leftover_process(self) -> None:
        with mock.patch.object(
            BrowserProcesses, "reap_leftovers", autospec=True
        ) as reap:
            await self.driver._claim_profile()

        reap.assert_not_called()

    async def test_the_private_profile_reuses_the_main_profiles_openh264(
        self,
    ) -> None:
        main = self.root / "data" / "profile"
        install_openh264(main)

        await self.driver._claim_profile()

        private = self.driver._config.profile_dir
        self.assertEqual(
            sorted(OPENH264.files),
            sorted(path.name for path in (private / OPENH264_DIR).iterdir()),
        )
        self.assertEqual(
            sorted(["gmp-gmpopenh264", "prefs.js"]),
            sorted(path.name for path in private.iterdir()),
        )
        self.assertIn(OPENH264_VERSION_LINE, (private / "prefs.js").read_text())
        self.driver._release_profile_lock()
        self.assertTrue((main / OPENH264_DIR / "libgmpopenh264.dylib").is_file())

    async def test_a_main_profile_without_openh264_leaves_the_private_one_empty(
        self,
    ) -> None:
        await self.driver._claim_profile()

        private = self.driver._config.profile_dir
        self.assertTrue(private.is_dir())
        self.assertEqual([], list(private.iterdir()))
        self.driver._release_profile_lock()

    async def test_an_exited_browser_moves_its_profile_aside_until_removal(
        self,
    ) -> None:
        await self.driver._claim_profile()
        scratch = self.driver.scratch
        assert scratch is not None

        self.driver._retire_scratch()
        self.driver._retire_scratch()

        retired = self.driver.scratch
        assert retired is not None
        self.assertFalse(scratch.exists())
        self.assertEqual(scratch.parent, retired.parent)
        self.assertTrue((retired / "profile").is_dir())

        self.driver._release_profile_lock()

        self.assertFalse(retired.exists())
        self.assertEqual([], list(self.root.glob("scratch*")))

    async def started(self, process: ExitingProcess) -> Path:
        driver = self.driver

        async def launched(_driver: FirefoxDriver) -> None:
            await driver._claim_profile()
            driver._running = _Running(
                cast("asyncio.subprocess.Process", process),
                cast("FirefoxChannel", ClosingChannel()),
                None,
            )

        with mock.patch.object(FirefoxDriver, "start", launched):
            await driver.start()
        profile = driver._config.profile_dir
        self.assertTrue(profile.is_dir())
        return profile

    async def test_a_browser_that_exits_on_its_own_leaves_no_profile(self) -> None:
        process = ExitingProcess()
        profile = await self.started(process)

        process.exited.set()
        for _ in range(10):
            await asyncio.sleep(0)

        self.assertFalse(profile.exists())
        self.assertIsNone(self.driver.scratch)
        self.assertEqual([], list(self.root.glob("scratch*")))
        await self.driver.stop()

    async def test_a_stop_whose_browser_does_not_exit_still_removes_the_profile(
        self,
    ) -> None:
        profile = await self.started(ExitingProcess())

        with (
            mock.patch.object(
                BrowserProcesses,
                "close",
                autospec=True,
                return_value=CloseOutcome(exited=False),
            ),
            self.assertRaises(ProtocolError),
        ):
            await self.driver.stop()

        self.assertFalse(profile.exists())
        self.assertIsNone(self.driver.scratch)
        self.assertEqual([], list(self.root.glob("scratch*")))

    async def test_a_stop_cancelled_while_jars_close_still_removes_the_profile(
        self,
    ) -> None:
        profile = await self.started(ExitingProcess())
        released = asyncio.Event()

        async def slow_jar_close() -> None:
            try:
                await asyncio.Event().wait()
            except asyncio.CancelledError:
                await released.wait()

        jar = asyncio.create_task(slow_jar_close())
        self.driver._closing_jars.add(jar)
        stop = asyncio.create_task(self.driver.stop())
        for _ in range(5):
            await asyncio.sleep(0)

        stop.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await stop

        self.assertFalse(profile.exists())
        self.assertIsNone(self.driver.scratch)
        self.assertIsNone(self.driver._exit_watch)
        self.assertEqual([], list(self.root.glob("scratch*")))
        released.set()
        await asyncio.gather(jar, return_exceptions=True)

    async def test_a_scratch_inside_the_persistent_profile_is_refused(self) -> None:
        inside = self.root / "data" / "profile" / "scratch"
        driver = PrivateFirefoxDriver(
            firefox_config(self.root),
            scratch=lambda: (inside.mkdir(parents=True), inside)[1],
        )

        with self.assertRaises(ProtocolError):
            await driver._claim_profile()
        self.assertFalse(inside.exists())
        self.assertIsNone(driver.scratch)

    async def test_the_private_browser_keeps_drm_content_off(self) -> None:
        await self.driver._claim_profile()

        self.assertIs(False, launch_prefs(self.driver._config)["media.eme.enabled"])
        self.driver._release_profile_lock()

    async def test_the_private_browser_reports_no_launch_of_its_own(self) -> None:
        self.assertIsNone(self.driver.launch_configuration())
        self.assertFalse(self.driver.running)


class PrivateFirefoxJarTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.driver = RecordingPrivateDriver(Path(directory.name))
        self.driver.pretend_running()

    async def settled(self) -> None:
        for _ in range(5):
            await asyncio.sleep(0)

    async def test_each_session_opens_one_jar_for_all_its_tabs(self) -> None:
        first = await self.driver.create_tab(jar="first")
        sibling = await self.driver.create_tab(jar="first")
        other = await self.driver.create_tab(jar="second")

        self.assertEqual(2, len(self.driver.calls_to("open_jar")))
        self.assertEqual(
            [{"jar": 6}, {"jar": 6}, {"jar": 7}],
            [{"jar": call["jar"]} for call in self.driver.calls_to("open_jar_tab")],
        )
        self.assertEqual(3, len({first.tab_id, sibling.tab_id, other.tab_id}))
        self.assertEqual(("first", "second"), self.driver.private_jars())

    async def test_the_last_closed_tab_discards_the_jar_and_the_next_starts_fresh(
        self,
    ) -> None:
        first = await self.driver.create_tab(jar="session")
        second = await self.driver.create_tab(jar="session")

        await self.driver.close_tab(first.tab_id)
        await self.settled()
        self.assertEqual([], self.driver.calls_to("close_jar"))

        await self.driver.close_tab(second.tab_id)
        await self.settled()
        self.assertEqual([{"jar": 6}], self.driver.calls_to("close_jar"))
        self.assertEqual((), self.driver.private_jars())

        await self.driver.create_tab(jar="session")
        self.assertEqual({"jar": 7}, self.driver.calls_to("open_jar_tab")[-1])

    async def session_tabs(self) -> TabState:
        tabs = TabState(
            self.driver, workspace_limit=8, on_tab_invalidated=lambda _owner, _tab: None
        )
        await tabs.open()
        return tabs

    async def test_reclaiming_a_session_discards_its_private_jar(self) -> None:
        tabs = await self.session_tabs()
        await tabs.create("session", private=True)
        await tabs.create("session", private=True)

        await tabs.reclaim("session")
        await self.settled()

        self.assertEqual([{"jar": 6}], self.driver.calls_to("close_jar"))
        self.assertEqual((), self.driver.private_jars())

    async def test_forgetting_a_session_discards_its_private_jar(self) -> None:
        tabs = await self.session_tabs()
        await tabs.create("session", private=True)

        await tabs.forget("session")
        await self.settled()

        self.assertEqual([{"jar": 6}], self.driver.calls_to("close_jar"))
        self.assertEqual((), self.driver.private_jars())
        self.assertEqual({}, await tabs.remembered())

    async def test_a_private_tab_reopened_after_reclamation_opens_a_fresh_jar(
        self,
    ) -> None:
        tabs = await self.session_tabs()
        tab = await tabs.create("session", private=True)
        await tabs.reclaim("session")
        await self.settled()

        reopened = await tabs.resolve("session", tab.tab_id, load=TabLoad.BLANK)

        self.assertEqual(tab.tab_id, reopened.tab_id)
        self.assertEqual(
            [{"jar": 6}, {"jar": 7}],
            [{"jar": call["jar"]} for call in self.driver.calls_to("open_jar_tab")],
        )
        self.assertEqual(("session",), self.driver.private_jars())

    def run_restartable(self) -> None:
        self.driver._running = _Running(
            cast("asyncio.subprocess.Process", ExitingProcess()),
            cast("FirefoxChannel", ClosingChannel()),
            None,
        )

    async def restart(self) -> None:
        async def relaunched(_driver: FirefoxDriver) -> None:
            self.run_restartable()

        with (
            mock.patch.object(
                BrowserProcesses,
                "close",
                autospec=True,
                return_value=CloseOutcome(exited=True),
            ),
            mock.patch.object(FirefoxDriver, "start", relaunched),
        ):
            await self.driver.recover()
        self.addAsyncCleanup(self.driver._stop_exit_watch)

    async def test_a_private_tab_reopened_after_a_restart_opens_a_fresh_jar(
        self,
    ) -> None:
        self.run_restartable()
        tabs = await self.session_tabs()
        tab = await tabs.create("session", private=True)
        await tabs.record_navigation(
            "session", DriverTab(tab.tab_id, "https://a.test/page", "")
        )

        await tabs.suspend()
        await self.restart()
        await tabs.open()
        reopened = await tabs.resolve("session", tab.tab_id, load=TabLoad.RESTORED)

        self.assertEqual(tab.tab_id, reopened.tab_id)
        self.assertEqual([], self.driver.calls_to("close_jar"))
        self.assertEqual(2, len(self.driver.calls_to("open_jar")))
        self.assertEqual(
            [{"jar": 6}, {"jar": 7}],
            [{"jar": call["jar"]} for call in self.driver.calls_to("open_jar_tab")],
        )
        self.assertEqual(
            ["https://a.test/page"],
            [call["url"] for call in self.driver.calls_to("navigate")],
        )
        self.assertEqual(("session",), self.driver.private_jars())

    async def test_a_pop_up_joins_its_jar_and_holds_it_open(self) -> None:
        async def opened(event: DriverPageOpened) -> None:
            pass

        self.driver.set_page_opened_handler(opened)
        opener = await self.driver.create_tab(jar="session")
        self.driver._on_event(
            {
                "name": TAB_OPENED_EVENT,
                "tab": "9",
                "opener": self.driver._handle(opener.tab_id),
                "url": "about:blank",
                "title": "",
                "jar": 6,
            }
        )
        await self.settled()

        await self.driver.close_tab(opener.tab_id)
        await self.settled()
        self.assertEqual([], self.driver.calls_to("close_jar"))

        self.driver._on_event({"name": TAB_CLOSED_EVENT, "tab": "9"})
        await self.settled()
        self.assertEqual([{"jar": 6}], self.driver.calls_to("close_jar"))

    async def test_a_private_tab_needs_a_jar_and_a_signed_in_tab_refuses_one(
        self,
    ) -> None:
        with self.assertRaises(ProtocolError):
            await self.driver.create_tab()
        with tempfile.TemporaryDirectory() as directory:
            main = FirefoxDriver(firefox_config(Path(directory)))
            with self.assertRaises(ProtocolError):
                await main.create_tab(jar="session")

    async def test_a_stopped_browser_opens_no_jar(self) -> None:
        self.driver._running = None

        with self.assertRaises(ProtocolError):
            await self.driver.create_tab(jar="session")
        self.assertEqual([], self.driver.calls_to("open_jar"))


class FirefoxBrowsingTests(unittest.TestCase):
    def test_both_browsers_share_one_config_and_one_tab_numbering(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            config = firefox_config(Path(directory))
            browsing = firefox_browsing(config, idle_stop_seconds=1.0)

        self.assertIsInstance(browsing, PrivateBrowsing)
        main = cast("FirefoxDriver", browsing._main)
        private = cast("PrivateFirefoxDriver", browsing._private)
        self.assertIsInstance(private, PrivateFirefoxDriver)
        self.assertIs(config, main._config)
        self.assertIs(config, private._persistent_config)
        self.assertIs(main._tab_numbers, private._tab_numbers)


if __name__ == "__main__":
    unittest.main()
