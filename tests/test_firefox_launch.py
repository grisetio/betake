from __future__ import annotations

import asyncio
import dataclasses
import json
import stat
import subprocess
import sys
import tempfile
import unittest
import zipfile
from collections.abc import Awaitable, Callable
from pathlib import Path
from typing import NoReturn, cast

from betake.browser_processes import CloseOutcome
from betake.firefox_channel import CHANNEL_ENV
from betake.firefox_driver import (
    DRIVER_PREFS,
    EXPERIMENT_FILES,
    EXTENSION_ID,
    NONLOCAL_CONNECTIONS_ENV,
    PATCH_GATES,
    PROFILE_ADDON_SCOPE,
    SERIAL_BLOCKED_GATE,
    STARTUP_SCAN_SCOPES_PREF,
    TERMS_OF_USE_VERSION,
    FirefoxBuild,
    FirefoxDriver,
    FirefoxDriverConfig,
    FirefoxRelease,
    browser_output_target,
    check_startup_report,
    executable_path,
    plan_launch,
    prepare_profile,
    read_release,
)
from betake.firefox_identity import (
    EARLY_FRAMES_GATE,
    IDENTITY_PREFS,
    TIME_ZONE_ENV,
    WINDOW_ENV,
    EarlyFrames,
)
from betake.firefox_install import LINUX, MACOS
from betake.launch_failures import LaunchCheckError, LaunchFailureCause
from betake.machine_measure import MeasuredMachine
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY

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
ANY_DATE = "any"
MEASURED_DRIVER_PREFS: dict[str, object] = {
    "xpinstall.signatures.required": False,
    "extensions.experiments.enabled": True,
    "extensions.autoDisableScopes": 0,
    "extensions.startupScanScopes": 1,
    "termsofuse.acceptedVersion": 4,
    "termsofuse.bypassNotification": True,
    "browser.shell.checkDefaultBrowser": False,
    "browser.startup.homepage_override.mstone": "ignore",
    "startup.homepage_welcome_url": "",
    "startup.homepage_welcome_url.additional": "",
    "browser.aboutwelcome.enabled": False,
    "browser.startup.page": 0,
    "browser.sessionstore.resume_from_crash": False,
    "browser.tabs.warnOnClose": False,
    "browser.warnOnQuit": False,
    "toolkit.startup.max_resumed_crashes": -1,
    "datareporting.policy.dataSubmissionEnabled": False,
    "datareporting.healthreport.uploadEnabled": False,
    "app.shield.optoutstudies.enabled": False,
    "app.normandy.enabled": False,
    "signon.rememberSignons": False,
    "signon.autofillForms": False,
    "browser.formfill.enable": False,
    "extensions.formautofill.addresses.enabled": False,
    "extensions.formautofill.creditCards.enabled": False,
    "widget.macos.native-context-menus": False,
    "browser.download.alwaysOpenPanel": False,
    "browser.download.force_save_internally_handled_attachments": True,
    "print.always_print_silent": False,
    "print.prefer_system_dialog": False,
    "browser.toolbars.bookmarks.visibility": "never",
    "media.eme.enabled": False,
    "layers.gpu-process.allow-headless": True,
}
MEASURED_IDENTITY_PREFS = frozenset(
    {"layout.css.devPixelsPerPx", "intl.accept_languages"}
)
PATCH_MANIFEST = {"format": 1, "tag": "FIREFOX_159_0", "patches": []}
PATCH_MANIFEST_WITHOUT_SERIAL = {
    **PATCH_MANIFEST,
    "patches": [{"name": "0006-capture", "gates": ["MOZ_HEADLESS_FRAME_CAPTURE"]}],
}
SERIAL_PATCH_MANIFEST = {
    **PATCH_MANIFEST,
    "patches": [
        *PATCH_MANIFEST_WITHOUT_SERIAL["patches"],
        {"name": "0007-serial", "gates": ["MOZ_HEADLESS_SERIAL_BLOCKED"]},
    ],
}


class LaunchPlanTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.app = self.root / "browser" / "Firefox.app"
        (self.app / MACOS.executable).parent.mkdir(parents=True)
        (self.app / MACOS.executable).touch()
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
            platform=MACOS,
        )

    def test_the_browser_directory_or_the_app_itself_names_the_build(self) -> None:
        executable = str(self.app / MACOS.executable)

        self.assertEqual(executable, executable_path(self.root / "browser", MACOS))
        self.assertEqual(executable, executable_path(self.app, MACOS))
        self.assertEqual(RELEASE, read_release(self.app, MACOS))

    def test_the_browser_starts_headless_on_its_profile_with_no_remote(self) -> None:
        launch = plan_launch(self.config(), self.root / "channel", {})

        self.assertEqual(
            (
                str(self.root / "profile-home" / "install" / MACOS.executable),
                "-headless",
                "-no-remote",
                "-profile",
                str(self.root / "profile"),
            ),
            launch.arguments[:5],
        )
        self.assertNotIn("-marionette", launch.arguments)
        self.assertNotIn("--remote-debugging-port", launch.arguments)
        self.assertEqual(
            ("-ASWebAuthSessionBrokerRefreshed", "true"), launch.arguments[5:]
        )

    @unittest.skipUnless(sys.platform == "darwin", "clonefile is APFS-only")
    def test_the_policies_reach_firefox_through_the_copied_apps_distribution(
        self,
    ) -> None:
        config = self.config()
        launch = plan_launch(config, self.root / "channel", {})
        install = self.root / "profile-home" / "install"

        self.assertEqual(
            {
                "policies": {
                    "DisableAppUpdate": True,
                    "ExtensionSettings": {
                        EXTENSION_ID: {"updates_disabled": True},
                    },
                }
            },
            launch.policies,
        )

        prepare_profile(config, launch)

        self.assertEqual(install / MACOS.executable, config.executable)
        self.assertFalse(config.executable.is_symlink())
        policies = install / "Contents" / "Resources" / "distribution" / "policies.json"
        self.assertEqual(launch.policies, json.loads(policies.read_text()))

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
                "MOZ_DISABLE_SAFE_MODE_KEY": "1",
                CHANNEL_ENV: str(self.root / "channel"),
            },
            environment,
        )

    def test_neither_build_starts_in_safe_mode_when_a_key_is_held(self) -> None:
        for build in FirefoxBuild:
            with self.subTest(build=build):
                environment = plan_launch(
                    self.config(build), self.root / "channel", {}
                ).environment
                self.assertEqual("1", environment["MOZ_DISABLE_SAFE_MODE_KEY"])

    def test_both_builds_start_with_the_authentication_broker_already_refreshed(
        self,
    ) -> None:
        for build in FirefoxBuild:
            with self.subTest(build=build):
                arguments = plan_launch(
                    self.config(build), self.root / "channel", {}
                ).arguments
                flag = arguments.index("-ASWebAuthSessionBrokerRefreshed")
                self.assertEqual("true", arguments[flag + 1])

    def test_only_the_patched_build_receives_its_patch_gates(self) -> None:
        patched = plan_launch(self.config(FirefoxBuild.PATCHED), self.root / "c", {})
        signed = plan_launch(self.config(FirefoxBuild.SIGNED), self.root / "c", {})

        self.assertLessEqual(PATCH_GATES.items(), patched.environment.items())
        self.assertFalse(
            [name for name in signed.environment if name.startswith("MOZ_HEADLESS_")]
        )

    def test_the_patched_build_fires_frames_early_like_the_measured_display(
        self,
    ) -> None:
        config = dataclasses.replace(
            self.config(FirefoxBuild.PATCHED), machine_identity=SYNTHETIC_IDENTITY
        )

        environment = plan_launch(config, self.root / "c", {}).environment

        self.assertEqual("0.13,0.4,0.9", environment[EARLY_FRAMES_GATE])

    def test_early_frames_need_a_share_and_a_positive_ordered_range(self) -> None:
        for share, least, most in ((1.5, 0.4, 0.9), (0.1, 0.9, 0.4), (0.1, 0, 0.5)):
            with (
                self.subTest(share=share, least=least, most=most),
                self.assertRaises(ValueError),
            ):
                EarlyFrames(share, least, most)

    def write_patch_manifest(self, text: str | None) -> None:
        manifest = self.app / "Contents" / "Resources" / "betake-patches.json"
        if text is None:
            manifest.unlink(missing_ok=True)
        else:
            manifest.write_text(text)

    def test_web_serial_is_switched_on_only_where_its_block_gate_applies(
        self,
    ) -> None:
        blocking = json.dumps(SERIAL_PATCH_MANIFEST)
        patched = self.config(FirefoxBuild.PATCHED)
        cases = {
            "patched blocking serial": (patched, blocking, True),
            "patched without the serial patch": (
                patched,
                json.dumps(PATCH_MANIFEST_WITHOUT_SERIAL),
                False,
            ),
            "patched with an unreadable manifest": (patched, "{not json", False),
            "patched with no manifest": (patched, None, False),
            "patched without gates": (
                dataclasses.replace(patched, patch_gates={}),
                blocking,
                False,
            ),
            "patched with the serial gate off": (
                dataclasses.replace(
                    patched, patch_gates={**PATCH_GATES, SERIAL_BLOCKED_GATE: "0"}
                ),
                blocking,
                False,
            ),
            "signed": (self.config(FirefoxBuild.SIGNED), blocking, False),
        }
        for name, (config, manifest, exposed) in cases.items():
            with self.subTest(build=name):
                self.write_patch_manifest(manifest)

                launch = plan_launch(config, self.root / "c", {})
                policies = cast("dict[str, object]", launch.policies["policies"])

                self.assertEqual(
                    3 if exposed else None, policies.get("DefaultSerialGuardSetting")
                )
                self.assertEqual(exposed, launch.web_serial)
                self.assertNotIn("-DefaultSerialGuardSetting", launch.arguments)

    def test_only_a_launch_that_asks_refuses_nonlocal_connections(self) -> None:
        default = plan_launch(self.config(), self.root / "c", {})
        refusing = plan_launch(
            dataclasses.replace(self.config(), refuse_nonlocal_connections=True),
            self.root / "c",
            {NONLOCAL_CONNECTIONS_ENV: "0"},
        )

        self.assertNotIn(NONLOCAL_CONNECTIONS_ENV, default.environment)
        self.assertNotIn(
            NONLOCAL_CONNECTIONS_ENV,
            plan_launch(
                self.config(), self.root / "c", {NONLOCAL_CONNECTIONS_ENV: "1"}
            ).environment,
        )
        self.assertEqual("1", refusing.environment[NONLOCAL_CONNECTIONS_ENV])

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

    def test_production_prefs_are_the_ones_measured_against_stock_firefox(
        self,
    ) -> None:
        config = dataclasses.replace(self.config(), extra_prefs={})
        launch = plan_launch(config, self.root / "channel", {})

        self.assertEqual(MEASURED_DRIVER_PREFS, DRIVER_PREFS)
        self.assertEqual(
            {**MEASURED_DRIVER_PREFS, "termsofuse.acceptedDate": ANY_DATE},
            {
                **launch.prefs,
                "termsofuse.acceptedDate": ANY_DATE,
            },
        )
        self.assertNotIn(NONLOCAL_CONNECTIONS_ENV, launch.environment)

    def test_a_machine_identity_adds_only_the_measured_identity_prefs(self) -> None:
        config = dataclasses.replace(
            self.config(FirefoxBuild.PATCHED),
            extra_prefs={},
            machine_identity=SYNTHETIC_IDENTITY,
        )
        prefs = plan_launch(config, self.root / "channel", {}).prefs

        self.assertEqual(MEASURED_IDENTITY_PREFS, IDENTITY_PREFS)
        self.assertEqual(
            {
                **MEASURED_DRIVER_PREFS,
                "termsofuse.acceptedDate": ANY_DATE,
                "layout.css.devPixelsPerPx": "2.0",
                "intl.accept_languages": "en-NZ, mi",
            },
            {**prefs, "termsofuse.acceptedDate": ANY_DATE},
        )

    def test_a_machine_identity_sets_the_display_zone_and_window_at_launch(
        self,
    ) -> None:
        config = dataclasses.replace(
            self.config(FirefoxBuild.PATCHED), machine_identity=SYNTHETIC_IDENTITY
        )
        environment = plan_launch(
            config, self.root / "c", {TIME_ZONE_ENV: "Europe/Paris"}
        ).environment

        self.assertLessEqual(
            {
                "MOZ_HEADLESS_WIDTH": "2880",
                "MOZ_HEADLESS_HEIGHT": "1800",
                "MOZ_HEADLESS_COLOR_DEPTH": "30",
                "MOZ_HEADLESS_HDR": "1",
                "MOZ_HEADLESS_REFRESH_RATE": "100",
                "MOZ_HEADLESS_MOUSE_BUTTONS": "1",
                TIME_ZONE_ENV: "Pacific/Chatham",
                WINDOW_ENV: "0,50,2880,1648",
            }.items(),
            environment.items(),
        )

    def test_a_launch_without_a_machine_identity_presents_none(self) -> None:
        environment = plan_launch(
            self.config(FirefoxBuild.PATCHED),
            self.root / "c",
            {TIME_ZONE_ENV: "Europe/Paris"},
        ).environment

        self.assertEqual("Europe/Paris", environment[TIME_ZONE_ENV])
        self.assertNotIn(WINDOW_ENV, environment)
        self.assertNotIn("MOZ_HEADLESS_WIDTH", environment)

    def test_only_the_patched_build_presents_a_machine_identity(self) -> None:
        with self.assertRaisesRegex(ValueError, "patched build"):
            dataclasses.replace(
                self.config(FirefoxBuild.SIGNED), machine_identity=SYNTHETIC_IDENTITY
            )

    def test_the_launch_digest_changes_with_the_machine_identity(self) -> None:
        plain = FirefoxDriver(self.config(FirefoxBuild.PATCHED))
        presenting = FirefoxDriver(
            dataclasses.replace(
                self.config(FirefoxBuild.PATCHED), machine_identity=SYNTHETIC_IDENTITY
            )
        )

        before = plain.launch_configuration()
        after = presenting.launch_configuration()

        assert before is not None and after is not None
        self.assertNotEqual(before.identity_digest, after.identity_digest)

    def test_the_driver_keeps_firefoxs_network_stack_and_lets_no_page_dump(
        self,
    ) -> None:
        launched = plan_launch(self.config(), self.root / "channel", {}).prefs

        for prefs in (DRIVER_PREFS, launched):
            self.assertEqual(
                [], [name for name in prefs if name.startswith("network.http.http3.")]
            )
            self.assertNotIn("browser.dom.window.dump.enabled", prefs)

    @unittest.skipUnless(sys.platform == "darwin", "clonefile is APFS-only")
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
        self.assertIn("betake", manifest["experiment_apis"])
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

    def test_firefox_takes_in_a_changed_profile_addon_before_starting_it(
        self,
    ) -> None:
        for build in FirefoxBuild:
            with self.subTest(build=build):
                launch = plan_launch(self.config(build), self.root / "channel", {})

                self.assertEqual(
                    PROFILE_ADDON_SCOPE,
                    cast("int", launch.prefs.get(STARTUP_SCAN_SCOPES_PREF, 0))
                    & PROFILE_ADDON_SCOPE,
                )


class LinuxLaunchPlanTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.app = self.root / "lib" / "firefox"
        (self.app / "distribution" / "extensions").mkdir(parents=True)
        (self.app / "firefox").write_bytes(b"launcher")
        (self.app / "libxul.so").write_bytes(b"xul")
        (self.app / "application.ini").write_text(
            f"[App]\nVersion={RELEASE.version}\nBuildID={RELEASE.build_id}\n"
        )

    def config(self, build: FirefoxBuild = FirefoxBuild.PATCHED) -> FirefoxDriverConfig:
        return FirefoxDriverConfig(
            profile_dir=self.root / "profile",
            browser_dir=self.app,
            build=build,
            release=RELEASE,
            profile_authority_path=self.root / "authority.json",
            platform=LINUX,
        )

    def test_the_browser_starts_from_a_private_install_carrying_the_policies(
        self,
    ) -> None:
        config = self.config()
        launch = plan_launch(config, self.root / "channel", {})
        install = self.root / "profile-home" / "install"

        self.assertEqual(
            (
                str(install / "firefox"),
                "-headless",
                "-no-remote",
                "-profile",
                str(self.root / "profile"),
            ),
            launch.arguments,
        )
        self.assertEqual(install / "firefox", config.executable)
        self.assertEqual(RELEASE, read_release(config.app, LINUX))
        self.assertEqual(
            {
                "policies": {
                    "DisableAppUpdate": True,
                    "ExtensionSettings": {
                        EXTENSION_ID: {"updates_disabled": True},
                    },
                }
            },
            launch.policies,
        )

        prepare_profile(config, launch)

        policies = install / "distribution" / "policies.json"
        self.assertEqual(launch.policies, json.loads(policies.read_text()))
        self.assertFalse((install / "firefox").is_symlink())
        self.assertEqual(b"launcher", (install / "firefox").read_bytes())
        self.assertEqual(self.app / "libxul.so", (install / "libxul.so").readlink())

    def test_web_serial_is_guarded_by_policy_where_its_block_gate_applies(
        self,
    ) -> None:
        (self.app / "betake-patches.json").write_text(json.dumps(SERIAL_PATCH_MANIFEST))

        patched = plan_launch(self.config(), self.root / "c", {})
        signed = plan_launch(self.config(FirefoxBuild.SIGNED), self.root / "c", {})

        assert patched.policies is not None and signed.policies is not None
        self.assertTrue(patched.web_serial)
        self.assertEqual(
            3,
            cast("dict[str, object]", patched.policies["policies"])[
                "DefaultSerialGuardSetting"
            ],
        )
        self.assertFalse(signed.web_serial)
        self.assertNotIn(
            "DefaultSerialGuardSetting",
            cast("dict[str, object]", signed.policies["policies"]),
        )

    def test_a_machine_identity_sets_the_headless_frame_rate_on_linux(self) -> None:
        prefs = plan_launch(
            dataclasses.replace(self.config(), machine_identity=SYNTHETIC_IDENTITY),
            self.root / "c",
            {},
        ).prefs

        self.assertEqual(SYNTHETIC_IDENTITY.refresh_rate, prefs["layout.frame_rate"])

    def test_a_machine_without_a_display_presents_the_built_in_display_and_nothing_else(
        self,
    ) -> None:
        server = MeasuredMachine(
            display=None,
            fonts=("DejaVu Sans",),
            logical_cores=4,
            time_zone="Pacific/Chatham",
            languages=("en-NZ",),
        )
        plain = plan_launch(self.config(), self.root / "c", {})
        presenting = plan_launch(
            dataclasses.replace(self.config(), machine_identity=server.identity(None)),
            self.root / "c",
            {},
        )

        self.assertEqual(
            {
                **plain.environment,
                "MOZ_HEADLESS_WIDTH": "1920",
                "MOZ_HEADLESS_HEIGHT": "1080",
                "MOZ_HEADLESS_COLOR_DEPTH": "24",
                "MOZ_HEADLESS_HDR": "0",
                "MOZ_HEADLESS_REFRESH_RATE": "60",
                TIME_ZONE_ENV: "Pacific/Chatham",
                WINDOW_ENV: "0,0,1920,1080",
            },
            presenting.environment,
        )
        self.assertEqual(
            {
                **plain.prefs,
                "termsofuse.acceptedDate": ANY_DATE,
                "layout.css.devPixelsPerPx": "1.0",
                "intl.accept_languages": "en-NZ",
                "layout.frame_rate": 60,
            },
            {**presenting.prefs, "termsofuse.acceptedDate": ANY_DATE},
        )


class DrmContentPrefTests(unittest.TestCase):
    def test_drm_content_stays_off_through_firefoxs_own_setting(self) -> None:
        self.assertIs(False, DRIVER_PREFS["media.eme.enabled"])


class TermsOfUsePrefTests(unittest.TestCase):
    def test_the_profile_accepts_the_terms_and_sets_firefox_own_bypass(self) -> None:
        self.assertEqual(
            TERMS_OF_USE_VERSION, DRIVER_PREFS["termsofuse.acceptedVersion"]
        )
        self.assertIs(True, DRIVER_PREFS["termsofuse.bypassNotification"])

    def test_the_profile_leaves_nimbus_rollouts_to_the_studies_pref(self) -> None:
        self.assertIs(False, DRIVER_PREFS["app.shield.optoutstudies.enabled"])
        for name in (
            "nimbus.rollouts.enabled",
            "messaging-system.rsexperimentloader.enabled",
        ):
            self.assertNotIn(name, DRIVER_PREFS)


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

    def test_web_serial_fails_closed_when_the_running_build_does_not_block_it(
        self,
    ) -> None:
        patched = self.config(FirefoxBuild.PATCHED)
        unblocked = {**CLEAN_REPORT, "patches": PATCH_MANIFEST_WITHOUT_SERIAL}
        blocked = {**CLEAN_REPORT, "patches": SERIAL_PATCH_MANIFEST}

        with self.assertRaises(LaunchCheckError) as caught:
            check_startup_report(unblocked, patched, PID, True)

        self.assertIs(
            LaunchFailureCause.PATCH_MANIFEST_MISMATCH, caught.exception.cause
        )
        self.assertEqual(
            SERIAL_PATCH_MANIFEST, check_startup_report(blocked, patched, PID, True)
        )
        self.assertEqual(
            PATCH_MANIFEST_WITHOUT_SERIAL,
            check_startup_report(unblocked, patched, PID, False),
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


class LaunchedProcess:
    def __init__(self) -> None:
        self.signals: list[str] = []
        self.exited = asyncio.Event()

    def terminate(self) -> None:
        self.signals.append("SIGTERM")
        self.exited.set()

    async def wait(self) -> int:
        await self.exited.wait()
        return 0


class LaunchChannel:
    def __init__(self, process: LaunchedProcess) -> None:
        self.process = process
        self.calls: list[str] = []
        self.closed = False

    @property
    def is_open(self) -> bool:
        return not self.closed

    async def call(self, method: str, *, timeout: float) -> object:
        self.calls.append(method)
        self.process.exited.set()
        return None

    async def close(self) -> None:
        self.closed = True


class LaunchProcesses:
    tracking = False

    def __init__(self) -> None:
        self.closing = asyncio.Event()
        self.may_finish = asyncio.Event()
        self.may_finish.set()
        self.closed: list[CloseOutcome] = []

    async def reap_leftovers(self, executable: str, *, profile_lock_held: bool) -> bool:
        return True

    async def adopt(self) -> None:
        pass

    async def close(
        self, shutdown: Callable[[], Awaitable[None]] | None
    ) -> CloseOutcome:
        self.closing.set()
        assert shutdown is not None
        await shutdown()
        await self.may_finish.wait()
        self.closed.append(CloseOutcome(exited=True))
        return self.closed[-1]


class BrowserOutputTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def test_the_shipped_driver_discards_what_the_browser_prints(self) -> None:
        config = FirefoxDriverConfig(
            profile_dir=self.root / "profile",
            browser_dir=self.root / "browser",
            build=FirefoxBuild.PATCHED,
            release=RELEASE,
            profile_authority_path=self.root / "authority.json",
        )
        self.assertIsNone(config.browser_output)
        with browser_output_target(None) as output:
            self.assertEqual(subprocess.DEVNULL, output)

    def test_an_output_file_keeps_every_launch_privately(self) -> None:
        path = self.root / "browser-output.log"
        script = "import sys; print('out', flush=True); print('err', file=sys.stderr)"
        for _ in range(2):
            with browser_output_target(path) as output:
                subprocess.run(
                    [sys.executable, "-c", script],
                    stdout=output,
                    stderr=output,
                    check=True,
                )

        self.assertEqual(["out", "err", "out", "err"], path.read_text().split())
        self.assertEqual(0o600, stat.S_IMODE(path.stat().st_mode))


class FailingLaunchDriver(FirefoxDriver):
    def __init__(
        self, config: FirefoxDriverConfig, processes: LaunchProcesses, connect: bool
    ) -> None:
        super().__init__(config, processes=processes)  # pyright: ignore[reportArgumentType]
        self.launched = LaunchedProcess()
        self.channel = LaunchChannel(self.launched) if connect else None

    async def _launch(self) -> NoReturn:
        self._process = self.launched  # pyright: ignore[reportAttributeAccessIssue]
        self._launch_channel = self.channel  # pyright: ignore[reportAttributeAccessIssue]
        raise LaunchCheckError(
            LaunchFailureCause.NOT_HEADLESS, "the browser is not headless"
        )


class FailedLaunchTests(LaunchPlanTests, unittest.IsolatedAsyncioTestCase):
    def failing(self, *, connect: bool) -> tuple[FailingLaunchDriver, LaunchProcesses]:
        processes = LaunchProcesses()
        return FailingLaunchDriver(self.config(), processes, connect), processes

    async def test_a_connected_launch_that_fails_a_check_is_quit_before_raising(
        self,
    ) -> None:
        driver, processes = self.failing(connect=True)

        with self.assertRaises(LaunchCheckError):
            await driver.start()

        assert driver.channel is not None
        self.assertEqual(["quit"], driver.channel.calls)
        self.assertEqual([], driver.launched.signals)
        self.assertTrue(driver.channel.closed)
        self.assertEqual(1, len(processes.closed))
        self.assertFalse((self.root / "authority.json").exists())

    async def test_a_launch_without_a_channel_is_terminated_before_raising(
        self,
    ) -> None:
        driver, processes = self.failing(connect=False)

        with self.assertRaises(LaunchCheckError):
            await driver.start()

        self.assertEqual(["SIGTERM"], driver.launched.signals)
        self.assertEqual(1, len(processes.closed))
        self.assertFalse((self.root / "authority.json").exists())

    async def test_cancelling_a_failed_launch_waits_for_the_browser_to_stop(
        self,
    ) -> None:
        driver, processes = self.failing(connect=True)
        processes.may_finish.clear()
        starting = asyncio.ensure_future(driver.start())
        await processes.closing.wait()

        starting.cancel()
        await asyncio.sleep(0)
        self.assertFalse(starting.done())
        processes.may_finish.set()

        with self.assertRaises(asyncio.CancelledError):
            await starting
        self.assertEqual(1, len(processes.closed))
        self.assertFalse((self.root / "authority.json").exists())


if __name__ == "__main__":
    unittest.main()
