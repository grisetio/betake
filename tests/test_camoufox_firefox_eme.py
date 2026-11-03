from __future__ import annotations

import unittest
from collections.abc import Mapping
from pathlib import Path
from typing import Any, Final

from live_web.firefox_driver import PATCH_GATES, find_app, read_release
from tests.firefox_build_support import (
    MOZILLA_APP_ENV,
    app_from_environment,
    run_browser,
)
from tests.firefox_eme import (
    CDM_HOSTS,
    EME_PAGE,
    EME_REPORT,
    EME_SETTINGS,
    WIDEVINE_ON,
    basic_widevine_answer,
    configuration_answers,
    eme_outcome,
    media_plugin_prefs,
)
from tests.live_engines import (
    Engine,
    LiveEngineCase,
    LiveEngineSetupError,
    engine_specific,
)
from tests.outside_requests import OutsideRequestRecorder

CAMOUFOX_REPLACEMENT: Final = "#289"
GRANTED: Final = "granted"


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

    def eme_report(self, app: Path, setting: Mapping[str, object]) -> dict[str, Any]:
        with OutsideRequestRecorder(CDM_HOSTS) as recorder:
            result = run_browser(
                app,
                variables=PATCH_GATES,
                page=EME_PAGE,
                wait_for=EME_REPORT,
                steps=None,
                prefs={**media_plugin_prefs(recorder.port), **setting},
            )
        return result.reports[EME_REPORT]

    def test_every_key_system_and_configuration_answers_as_on_mozillas_build(
        self,
    ) -> None:
        for name, setting in EME_SETTINGS.items():
            with self.subTest(setting=name):
                mozilla = self.eme_report(self.mozilla, setting)
                patched = self.eme_report(self.patched, setting)

                if name == WIDEVINE_ON:
                    self.assertEqual(GRANTED, basic_widevine_answer(mozilla))
                self.assertEqual(
                    configuration_answers(mozilla), configuration_answers(patched)
                )
                self.assertEqual(eme_outcome(mozilla), eme_outcome(patched))


if __name__ == "__main__":
    unittest.main()
