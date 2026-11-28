from __future__ import annotations

import asyncio
import time
import unittest
from pathlib import Path
from typing import Any, Final, cast

from tests.firefox_app import find_app
from tests.firefox_build_support import (
    IOREG,
    LAUNCH_TIMEOUT_SECONDS,
    FixtureServer,
    read_input_idle_seconds,
    run_browser,
)
from tests.firefox_eme import (
    CLEAR_KEY,
    DECIDED_EME,
    EME_OFF_ANSWER,
    EME_PAGE,
    EME_REPORT,
    GMP_SERVICE_HOSTS,
    GRANTED,
    WIDEVINE,
    basic_answer,
    cdm_files,
    cdm_prefs,
    configuration_answers,
    eme_outcome,
    eme_page,
    eme_report_name,
    key_system_answers,
    media_plugin_prefs,
    openh264_download_ended,
    saved_prefs,
)
from tests.firefox_live_support import (
    AdapterConfig,
    FirefoxCase,
    mozilla_app,
    needs_mozilla_build,
)
from tests.live_adapter import LiveAdapter
from tests.live_engines import (
    Engine,
    LiveEngineCase,
    Platform,
    engine_neutral,
    engine_specific,
    platform_specific,
    quarantined,
    serial_live,
)
from tests.outside_requests import OutsideRequestRecorder

PATCHED_FIREFOX_ISSUE: Final = "#289"
PRIVATE_RUN: Final = "private"
PRIVATE_JAR: Final = "eme"
GMP_CHECK_SECONDS: Final = 75.0
GMP_INSTALL_SETTLE_SECONDS: Final = 3.0
PREFS_POLL_SECONDS: Final = 0.5
OPENH264_HOST: Final = "ciscobinary.openh264.org"
OPENH264_PLUGIN_ID: Final = "gmp-gmpopenh264"
OPENH264_VERSION_PREF: Final = f"media.{OPENH264_PLUGIN_ID}.version"
IDLE_FETCH_SECONDS: Final = 30.0
IDLE_WAIT_SECONDS: Final = 150.0
PATCH_GATES: Final = {
    "MOZ_HEADLESS_MOUSE_BUTTONS": "1",
    "MOZ_HEADLESS_DRAG": "1",
    "MOZ_HEADLESS_REFRESH_RATE": "60",
    "MOZ_HEADLESS_VSYNC_EARLY": "0.13,0.4,0.9",
    "MOZ_HEADLESS_CLICK_COUNT": "500",
    "MOZ_HEADLESS_FRAME_CAPTURE": "1",
    "MOZ_HEADLESS_SERIAL_BLOCKED": "1",
}


def profile_of(config: AdapterConfig) -> Path:
    return Path(cast("str", config["profile_dir"]))


def private_profile(adapter: LiveAdapter) -> Path:
    main = {str(adapter.profile_dir), str(adapter.profile_dir.resolve())}
    for record in adapter.browsers():
        tokens = record.command.split()
        profile = tokens[tokens.index("-profile") + 1]
        if profile not in main:
            return Path(profile)
    raise AssertionError("no private browser runs")


async def idle_past_the_fetch(started: float) -> bool:
    deadline = started + IDLE_WAIT_SECONDS
    while time.monotonic() < deadline:
        idle = await asyncio.to_thread(read_input_idle_seconds)
        uptime = time.monotonic() - started
        if idle is not None and min(idle, uptime) >= IDLE_FETCH_SECONDS:
            return True
        await asyncio.sleep(PREFS_POLL_SECONDS)
    return False


def openh264_files(profile: Path) -> list[str]:
    return sorted(
        path.relative_to(profile).as_posix()
        for path in (profile / OPENH264_PLUGIN_ID).rglob("*")
        if path.is_file()
    )


@serial_live("checks display state and runs long EME/Mozilla parity probes")
@engine_specific(Engine.FIREFOX_PATCHED, covered_by=PATCHED_FIREFOX_ISSUE)
@needs_mozilla_build
class MozillaBuildEmeParityTests(LiveEngineCase, unittest.TestCase):
    patched: Path
    mozilla: Path

    @classmethod
    def setUpClass(cls) -> None:
        super().setUpClass()
        cls.patched = find_app(cls.engine.browser_dir)
        cls.mozilla = mozilla_app(cls.patched)

    def eme_report(self, app: Path) -> dict[str, Any]:
        result = run_browser(
            app,
            variables=PATCH_GATES,
            page=EME_PAGE,
            wait_for=EME_REPORT,
            steps=None,
            prefs=DECIDED_EME,
        )
        return result.reports[EME_REPORT]

    def test_eme_answers_as_decided_and_as_on_mozillas_build(self) -> None:
        mozilla = self.eme_report(self.mozilla)
        patched = self.eme_report(self.patched)

        for build, report in (("mozilla", mozilla), ("patched", patched)):
            with self.subTest(build=build):
                self.assertEqual(
                    {EME_OFF_ANSWER}, set(key_system_answers(report, WIDEVINE).values())
                )
                self.assertEqual(GRANTED, basic_answer(report, CLEAR_KEY))
        self.assertEqual(configuration_answers(mozilla), configuration_answers(patched))
        self.assertEqual(eme_outcome(mozilla), eme_outcome(patched))


@serial_live("checks display state and runs long EME/Mozilla parity probes")
@engine_neutral
@platform_specific(Platform.DARWIN, needs=IOREG)
class EmeOffTests(FirefoxCase):
    async def eme_answers(
        self,
        driver: LiveAdapter,
        site: FixtureServer,
        run: str,
        jar: str | None = None,
    ) -> dict[str, Any]:
        await driver.create_tab(f"{site.base_url}/{eme_page(run)}", jar=jar)
        return await asyncio.to_thread(
            site.wait_for, eme_report_name(run), LAUNCH_TIMEOUT_SECONDS
        )

    async def media_plugins_after_gmp_check(self, profile: Path) -> dict[str, Any]:
        deadline = time.monotonic() + GMP_CHECK_SECONDS
        while not openh264_download_ended(profile) and time.monotonic() < deadline:
            await asyncio.sleep(PREFS_POLL_SECONDS)
        ended = openh264_download_ended(profile)
        await asyncio.sleep(GMP_INSTALL_SETTLE_SECONDS)
        return {
            "openh264_fetched": ended,
            "cdm_prefs": cdm_prefs(profile),
            "cdm_files": cdm_files(profile),
        }

    @quarantined(554, Platform.DARWIN)
    async def test_neither_browser_answers_widevine_or_fetches_a_cdm(self) -> None:
        with (
            OutsideRequestRecorder(GMP_SERVICE_HOSTS) as recorder,
            FixtureServer() as site,
        ):
            config = self.config(firefox_prefs=media_plugin_prefs(recorder.port))
            started = time.monotonic()
            main = await self.started(self.adapter(config))
            reports = {
                "main": await self.eme_answers(main, site, "main"),
                "private": await self.eme_answers(main, site, PRIVATE_RUN, PRIVATE_JAR),
            }
            idle = await idle_past_the_fetch(started)
            plugins = dict(
                zip(
                    reports,
                    await asyncio.gather(
                        self.media_plugins_after_gmp_check(profile_of(config)),
                        self.media_plugins_after_gmp_check(private_profile(main)),
                    ),
                    strict=True,
                )
            )
            await main.stop()

        self.assertTrue(idle, "the Mac never sat idle long enough for the fetch")
        for browser, report in reports.items():
            with self.subTest(browser=browser):
                self.assertEqual(
                    {EME_OFF_ANSWER}, set(key_system_answers(report, WIDEVINE).values())
                )
                self.assertEqual(
                    {"openh264_fetched": True, "cdm_prefs": [], "cdm_files": []},
                    plugins[browser],
                )


@serial_live("checks display state and runs long EME/Mozilla parity probes")
@engine_neutral
@platform_specific(Platform.DARWIN, needs=IOREG)
class PrivateOpenH264Tests(FirefoxCase):
    async def installed_openh264(self, profile: Path) -> str | None:
        deadline = time.monotonic() + GMP_CHECK_SECONDS
        while time.monotonic() < deadline:
            if OPENH264_VERSION_PREF in saved_prefs(profile):
                await asyncio.sleep(GMP_INSTALL_SETTLE_SECONDS)
                return saved_prefs(profile)[OPENH264_VERSION_PREF]
            await asyncio.sleep(PREFS_POLL_SECONDS)
        return None

    @quarantined(554, Platform.DARWIN)
    async def test_a_private_browser_reuses_the_main_profiles_openh264(self) -> None:
        with OutsideRequestRecorder((*GMP_SERVICE_HOSTS, OPENH264_HOST)) as recorder:
            config = self.config(firefox_prefs=media_plugin_prefs(recorder.port))
            main = await self.started(self.adapter(config))
            version = await self.installed_openh264(profile_of(config))
            installed = openh264_files(profile_of(config))
            recorder.take()
            started = time.monotonic()
            await main.create_tab(None, jar=PRIVATE_JAR)
            private = private_profile(main)
            idle = await idle_past_the_fetch(started)
            await asyncio.sleep(GMP_INSTALL_SETTLE_SECONDS)
            requests = recorder.take()
            carried = openh264_files(private)
            private_version = saved_prefs(private).get(OPENH264_VERSION_PREF)
            await main.stop()

        self.assertIsNotNone(version, "the main browser never installed OpenH264")
        self.assertTrue(idle, "the Mac never sat idle long enough for the fetch")
        self.assertEqual(
            [],
            [
                request.host
                for request in requests
                if request.host.split(":")[0] in (*GMP_SERVICE_HOSTS, OPENH264_HOST)
            ],
        )
        self.assertEqual(installed, carried)
        self.assertEqual(version, private_version)


if __name__ == "__main__":
    unittest.main()
