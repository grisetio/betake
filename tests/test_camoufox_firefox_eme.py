from __future__ import annotations

import asyncio
import dataclasses
import time
import unittest
from pathlib import Path
from typing import Any, Final

from live_web.firefox_driver import (
    PATCH_GATES,
    FirefoxDriver,
    FirefoxDriverConfig,
    find_app,
    read_release,
)
from live_web.firefox_private import PROFILE_NAME, PrivateFirefoxDriver
from tests.firefox_build_support import (
    LAUNCH_TIMEOUT_SECONDS,
    MOZILLA_APP_ENV,
    FixtureServer,
    app_from_environment,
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
)
from tests.firefox_live_support import FIREFOX_ENGINES, FirefoxCase
from tests.live_engines import (
    Engine,
    LiveEngineCase,
    LiveEngineSetupError,
    engine_specific,
)
from tests.outside_requests import OutsideRequestRecorder

CAMOUFOX_REPLACEMENT: Final = "#289"
PRIVATE_RUN: Final = "private"
PRIVATE_JAR: Final = "eme"
GMP_CHECK_SECONDS: Final = 75.0
GMP_INSTALL_SETTLE_SECONDS: Final = 3.0
PREFS_POLL_SECONDS: Final = 0.5


def mozilla_app(patched: Path) -> Path:
    mozilla = app_from_environment(MOZILLA_APP_ENV)
    if mozilla is None:
        raise LiveEngineSetupError(
            f"set {MOZILLA_APP_ENV} to Mozilla's signed build of the patched release"
        )
    if read_release(mozilla).version != read_release(patched).version:
        raise LiveEngineSetupError(
            f"{MOZILLA_APP_ENV} is not Mozilla's build of the patched release"
        )
    return mozilla


@engine_specific(Engine.FIREFOX_PATCHED, covered_by=CAMOUFOX_REPLACEMENT)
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


@engine_specific(*FIREFOX_ENGINES, covered_by=CAMOUFOX_REPLACEMENT)
class EmeOffTests(FirefoxCase):
    def media_config(self, recorder: OutsideRequestRecorder) -> FirefoxDriverConfig:
        config = self.config()
        return dataclasses.replace(
            config,
            extra_prefs={**config.extra_prefs, **media_plugin_prefs(recorder.port)},
        )

    async def eme_answers(
        self,
        driver: FirefoxDriver,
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

    async def test_neither_browser_answers_widevine_or_fetches_a_cdm(self) -> None:
        with (
            OutsideRequestRecorder(GMP_SERVICE_HOSTS) as recorder,
            FixtureServer() as site,
        ):
            config = self.media_config(recorder)
            main = await self.started(FirefoxDriver(config))
            private = PrivateFirefoxDriver(config)
            await self.started(private)
            assert private.scratch is not None
            private_profile = private.scratch / PROFILE_NAME
            reports = {
                "main": await self.eme_answers(main, site, "main"),
                "private": await self.eme_answers(
                    private, site, PRIVATE_RUN, PRIVATE_JAR
                ),
            }
            plugins = dict(
                zip(
                    reports,
                    await asyncio.gather(
                        self.media_plugins_after_gmp_check(config.profile_dir),
                        self.media_plugins_after_gmp_check(private_profile),
                    ),
                    strict=True,
                )
            )
            await private.stop()
            await main.stop()

        for browser, report in reports.items():
            with self.subTest(browser=browser):
                self.assertEqual(
                    {EME_OFF_ANSWER}, set(key_system_answers(report, WIDEVINE).values())
                )
                self.assertEqual(
                    {"openh264_fetched": True, "cdm_prefs": [], "cdm_files": []},
                    plugins[browser],
                )


if __name__ == "__main__":
    unittest.main()
