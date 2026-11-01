from __future__ import annotations

import json
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

from live_web.firefox_channel import CHANNEL_ENV
from live_web.firefox_driver import (
    DRIVER_PREFS,
    EXECUTABLE_IN_APP,
    EXPERIMENT_FILES,
    EXTENSION_ID,
    PATCH_GATES,
    FirefoxBuild,
    FirefoxDriverConfig,
    FirefoxRelease,
    check_startup_report,
    executable_path,
    plan_launch,
    prepare_profile,
    read_release,
)
from live_web.launch_failures import LaunchCheckError, LaunchFailureCause

RELEASE = FirefoxRelease("153.6.0", "20261022211647")
PID = 4242
CLEAN_REPORT: dict[str, object] = {
    "pid": PID,
    "version": RELEASE.version,
    "buildId": RELEASE.build_id,
    "experimentsEnabled": True,
    "updaterDisabled": True,
    "updatesCheckable": False,
    "marionetteRunning": False,
    "remoteAgentRunning": False,
    "inAutomation": False,
    "headless": True,
    "patches": None,
}
PATCH_MANIFEST = {"format": 1, "tag": "FIREFOX_159_0", "patches": []}


class LaunchPlanTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.app = self.root / "browser" / "Firefox.app"
        (self.app / EXECUTABLE_IN_APP).parent.mkdir(parents=True)
        (self.app / EXECUTABLE_IN_APP).touch()
        resources = self.app / "Contents" / "Resources"
        resources.mkdir()
        (resources / "application.ini").write_text(
            f"[App]\nVersion={RELEASE.version}\nBuildID={RELEASE.build_id}\n"
        )

    def config(self, build: FirefoxBuild = FirefoxBuild.SIGNED) -> FirefoxDriverConfig:
        return FirefoxDriverConfig(
            profile_dir=self.root / "profile",
            browser_dir=self.root / "browser",
            build=build,
            release=RELEASE,
            profile_authority_path=self.root / "authority.json",
            extra_prefs={"media.navigator.streams.fake": True},
        )

    def test_the_browser_directory_or_the_app_itself_names_the_build(self) -> None:
        executable = str(self.app / EXECUTABLE_IN_APP)

        self.assertEqual(executable, executable_path(self.root / "browser"))
        self.assertEqual(executable, executable_path(self.app))
        self.assertEqual(RELEASE, read_release(self.app))

    def test_the_browser_starts_headless_on_its_profile_with_no_remote(self) -> None:
        launch = plan_launch(self.config(), self.root / "channel", {})

        self.assertEqual(
            (
                str(self.app / EXECUTABLE_IN_APP),
                "-headless",
                "-no-remote",
                "-profile",
                str(self.root / "profile"),
            ),
            launch.arguments[:5],
        )
        self.assertNotIn("-marionette", launch.arguments)
        self.assertNotIn("--remote-debugging-port", launch.arguments)
        if sys.platform == "darwin":
            self.assertEqual(
                ("-EnterprisePoliciesEnabled", "true", "-DisableAppUpdate", "true"),
                launch.arguments[5:],
            )

    def test_the_environment_carries_the_channel_and_a_scratch_home(self) -> None:
        environ = {
            "PATH": "/usr/bin",
            "MOZ_MARIONETTE": "1",
            "MOZ_REMOTE_SETTINGS_DEVTOOLS": "1",
            "MOZ_HEADLESS_DRAG": "1",
            "XRE_PROFILE_PATH": "/elsewhere",
            CHANNEL_ENV: "/stale",
        }

        environment = plan_launch(
            self.config(), self.root / "channel", environ
        ).environment

        home = str(self.root / "profile-home")
        self.assertEqual(
            {
                "PATH": "/usr/bin",
                "HOME": home,
                "CFFIXED_USER_HOME": home,
                "TMPDIR": str(self.root / "profile-home" / "tmp"),
                "MOZ_CRASHREPORTER_DISABLE": "1",
                CHANNEL_ENV: str(self.root / "channel"),
            },
            environment,
        )

    def test_only_the_patched_build_receives_its_patch_gates(self) -> None:
        patched = plan_launch(self.config(FirefoxBuild.PATCHED), self.root / "c", {})
        signed = plan_launch(self.config(FirefoxBuild.SIGNED), self.root / "c", {})

        self.assertLessEqual(PATCH_GATES.items(), patched.environment.items())
        self.assertFalse(
            [name for name in signed.environment if name.startswith("MOZ_HEADLESS_")]
        )

    def test_patch_gates_outside_the_headless_namespace_are_refused(self) -> None:
        with self.assertRaisesRegex(ValueError, "MOZ_MARIONETTE"):
            FirefoxDriverConfig(
                profile_dir=self.root / "profile",
                browser_dir=self.root / "browser",
                build=FirefoxBuild.PATCHED,
                release=RELEASE,
                profile_authority_path=self.root / "authority.json",
                patch_gates={"MOZ_MARIONETTE": "1"},
            )

    def test_the_profile_sideloads_the_experiment_and_writes_its_prefs(self) -> None:
        config = self.config()
        launch = plan_launch(config, self.root / "channel", {})

        prepare_profile(config, launch)
        xpi = config.profile_dir / "extensions" / f"{EXTENSION_ID}.xpi"
        first = xpi.stat().st_mtime_ns
        prepare_profile(config, launch)

        self.assertEqual(first, xpi.stat().st_mtime_ns)
        with zipfile.ZipFile(xpi) as archive:
            self.assertEqual(list(EXPERIMENT_FILES), archive.namelist())
            manifest = json.loads(archive.read("manifest.json"))
        self.assertEqual(
            EXTENSION_ID, manifest["browser_specific_settings"]["gecko"]["id"]
        )
        self.assertIn("liveweb", manifest["experiment_apis"])
        user_js = (config.profile_dir / "user.js").read_text()
        for name, value in {
            **DRIVER_PREFS,
            "media.navigator.streams.fake": True,
        }.items():
            self.assertIn(
                f"user_pref({json.dumps(name)}, {json.dumps(value)});", user_js
            )
        self.assertNotIn("marionette", user_js)
        self.assertNotIn("remote.", user_js)
        self.assertEqual(0o700, config.profile_dir.stat().st_mode & 0o777)


class StartupReportTests(unittest.TestCase):
    def config(self, build: FirefoxBuild) -> FirefoxDriverConfig:
        root = Path("/nonexistent")
        return FirefoxDriverConfig(
            profile_dir=root / "profile",
            browser_dir=root,
            build=build,
            release=RELEASE,
            profile_authority_path=root / "authority.json",
        )

    def cause(self, report: object, build: FirefoxBuild) -> LaunchFailureCause:
        with self.assertRaises(LaunchCheckError) as caught:
            check_startup_report(report, self.config(build), PID)
        return caught.exception.cause

    def test_a_clean_signed_report_passes(self) -> None:
        self.assertIsNone(
            check_startup_report(CLEAN_REPORT, self.config(FirefoxBuild.SIGNED), PID)
        )

    def test_a_patched_report_returns_its_manifest(self) -> None:
        report = {**CLEAN_REPORT, "patches": PATCH_MANIFEST}

        self.assertEqual(
            PATCH_MANIFEST,
            check_startup_report(report, self.config(FirefoxBuild.PATCHED), PID),
        )

    def test_each_failed_check_has_its_own_cause(self) -> None:
        for change, cause in (
            ({"pid": PID + 1}, LaunchFailureCause.CHANNEL_REFUSED),
            ({"experimentsEnabled": False}, LaunchFailureCause.EXPERIMENTS_DISABLED),
            ({"updaterDisabled": False}, LaunchFailureCause.UPDATER_ENABLED),
            ({"updatesCheckable": True}, LaunchFailureCause.UPDATER_ENABLED),
            ({"marionetteRunning": True}, LaunchFailureCause.REMOTE_PROTOCOL_ACTIVE),
            ({"remoteAgentRunning": True}, LaunchFailureCause.REMOTE_PROTOCOL_ACTIVE),
            ({"inAutomation": True}, LaunchFailureCause.AUTOMATION_FLAGGED),
            ({"headless": False}, LaunchFailureCause.NOT_HEADLESS),
            ({"version": "160.0"}, LaunchFailureCause.BROWSER_VERSION_MISMATCH),
            ({"buildId": "0"}, LaunchFailureCause.BROWSER_VERSION_MISMATCH),
            ({"patches": PATCH_MANIFEST}, LaunchFailureCause.PATCH_MANIFEST_MISMATCH),
        ):
            with self.subTest(change=change):
                self.assertIs(
                    cause, self.cause({**CLEAN_REPORT, **change}, FirefoxBuild.SIGNED)
                )

    def test_a_patched_build_needs_a_readable_manifest(self) -> None:
        for patches in (
            None,
            {"unreadable": True},
            {**PATCH_MANIFEST, "format": 2},
            {**PATCH_MANIFEST, "patches": "all"},
        ):
            with self.subTest(patches=patches):
                self.assertIs(
                    LaunchFailureCause.PATCH_MANIFEST_MISMATCH,
                    self.cause(
                        {**CLEAN_REPORT, "patches": patches}, FirefoxBuild.PATCHED
                    ),
                )

    def test_a_missing_report_is_refused(self) -> None:
        self.assertIs(
            LaunchFailureCause.CHANNEL_REFUSED,
            self.cause(["not", "a", "report"], FirefoxBuild.SIGNED),
        )


if __name__ == "__main__":
    unittest.main()
