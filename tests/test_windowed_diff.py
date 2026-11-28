from __future__ import annotations

import argparse
import copy
import json
import os
import signal
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from typing import Any

from benchmark.engine.builds import EXECUTABLE_IN_APP, RESOURCES_IN_APP
from tests.hang_guard import HANG_GUARD_SECONDS
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY
from tests.windowed_diff import (
    ABSENT,
    CHANNEL_ENV,
    HDR_QUERY,
    HISTORY_FLOODING_PAGE,
    POLICIES_FILE,
    WATCHDOG,
    WINDOW_ENV,
    Kind,
    Mode,
    adapter_config,
    checked_out,
    classify,
    comparable,
    differences,
    differs,
    event_summary,
    identity_checks,
    launch_arguments,
    launch_plan,
    launch_variables,
    main_display,
    noise_floor,
    page_plan,
    prepare_install,
    probe_config,
    render,
    summary,
    uncompared,
    without_origin,
    zone_name,
)

REPOSITORY = Path(__file__).resolve().parent.parent
IDENTITY = SYNTHETIC_IDENTITY
SCREEN = IDENTITY["screen"]
AVAILABLE = IDENTITY["available"]
GRAPHICS = IDENTITY["graphics"]
NONLOCAL_CONNECTIONS_ENV = "MOZ_DISABLE_NONLOCAL_CONNECTIONS"
PATCH_GATES = {
    "MOZ_HEADLESS_MOUSE_BUTTONS": "1",
    "MOZ_HEADLESS_DRAG": "1",
    "MOZ_HEADLESS_REFRESH_RATE": "60",
    "MOZ_HEADLESS_VSYNC_EARLY": "0.13,0.4,0.9",
    "MOZ_HEADLESS_CLICK_COUNT": "500",
    "MOZ_HEADLESS_FRAME_CAPTURE": "1",
    "MOZ_HEADLESS_SERIAL_BLOCKED": "1",
}
POLICY_ARGUMENTS = (
    "-DisableAppUpdate",
    "true",
    "-ExtensionSettings__driver@betake.invalid__updates_disabled",
    "true",
)
DRIVER_PREFS: dict[str, object] = {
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


def device_pixels(points: int) -> str:
    return str(points * IDENTITY["pixel_ratio"])


IDENTITY_GATES = {
    "MOZ_HEADLESS_WIDTH": device_pixels(SCREEN["width"]),
    "MOZ_HEADLESS_HEIGHT": device_pixels(SCREEN["height"]),
    "MOZ_HEADLESS_COLOR_DEPTH": str(IDENTITY["colour_depth"]),
    "MOZ_HEADLESS_HDR": "1" if IDENTITY["hdr"] else "0",
    "MOZ_HEADLESS_REFRESH_RATE": str(IDENTITY["refresh_rate"]),
}


def window_report() -> dict[str, Any]:
    return {
        "screen": {
            "width": SCREEN["width"],
            "height": SCREEN["height"],
            "availLeft": AVAILABLE["left"],
            "availTop": AVAILABLE["top"],
            "availWidth": AVAILABLE["width"],
            "availHeight": AVAILABLE["height"],
            "colorDepth": IDENTITY["colour_depth"],
            "pixelDepth": IDENTITY["colour_depth"],
            "orientation": "landscape-primary",
        },
        "window": {
            "screenX": 0,
            "screenY": 25,
            "screenLeft": 0,
            "screenTop": 25,
            "outerWidth": 1280,
            "outerHeight": 741,
            "innerWidth": 1280,
            "innerHeight": 656,
            "mozInnerScreenX": 0,
            "mozInnerScreenY": 110,
            "devicePixelRatio": IDENTITY["pixel_ratio"],
            "visualViewport": [1280, 656, 1],
        },
        "media": {
            HDR_QUERY: IDENTITY["hdr"],
            "(color-gamut: p3)": True,
            "(color: 10)": True,
            "(prefers-color-scheme: dark)": False,
        },
        "focus": {
            "hasFocus": True,
            "visibilityState": "visible",
            "hidden": False,
            "timeline": [["pageshow", True, "visible"]],
        },
        "frames": [1000 / IDENTITY["refresh_rate"]] * 30,
        "timers": [10.2] * 20,
        "events": [],
        "fonts": {"checked": len(IDENTITY["fonts"]), "missing": []},
    }


def record(label: str, mode: Mode, **changes: Any) -> dict[str, Any]:
    reports: dict[str, Any] = {
        "window": window_report(),
        "detect": {
            "rafMedianMs": 1000 / IDENTITY["refresh_rate"],
            "navigator": {
                "webdriver": False,
                "hardwareConcurrency": IDENTITY["logical_cores"],
            },
            "webgl": {
                "unmaskedVendor": GRAPHICS and GRAPHICS["vendor"],
                "unmaskedRenderer": GRAPHICS and GRAPHICS["renderer"],
            },
            "globals": ["Array", "Object"],
        },
        "default-static": {
            "firstScriptMs": 41.7,
            "href": "ORIGIN/tells.html",
            "timing": {
                "shallowMs": 1.21,
                "deepMs": 9.84,
                "ratio": 8.1,
                "nowStep": 0.02,
            },
        },
        "default-dynamic": {
            "events": [],
            "mutations": [],
            "inspectorHits": [],
            "stackHits": [],
            "debuggerPauses": [],
            "rafQuartiles": [9.9, 10.0, 10.1],
        },
        "page": {
            "log": [],
            "idleFrames": [10.0] * 30,
            "display": {"colorDepth": IDENTITY["colour_depth"]},
        },
        "plan": {"pages": 4, "windows": 1},
    }
    for path, value in changes.items():
        target = reports
        *parents, leaf = path.split("__")
        for name in parents:
            target = target[name]
        target[leaf] = value
    return {
        "label": label,
        "mode": mode.value,
        "conditions": {"seconds": 30.0, "displaysAsleep": [False, False]},
        "reports": reports,
        "harness": {"processes": 9, "memoryMib": 700},
    }


def headless_runs(count: int = 2) -> list[dict[str, object]]:
    return [comparable(record(f"headless-{n}", Mode.HEADLESS)) for n in range(count)]


class PlanTests(unittest.TestCase):
    def test_the_windowed_plan_sends_no_input(self) -> None:
        self.assertEqual(
            [page.steps for page in page_plan(Mode.WINDOWED)],
            [()] * len(page_plan(Mode.WINDOWED)),
        )

    def test_the_headless_plan_drives_the_window_and_input_pages(self) -> None:
        driven = [page.page for page in page_plan(Mode.HEADLESS) if page.steps]

        self.assertEqual(driven, ["window.html", "input.html"])

    def test_both_modes_open_the_same_pages_for_the_same_reports(self) -> None:
        def pages(mode: Mode) -> list[tuple[str, tuple[str, ...]]]:
            return [(page.page, page.reports) for page in page_plan(mode)]

        self.assertEqual(pages(Mode.HEADLESS), pages(Mode.WINDOWED))

    def test_every_planned_page_is_a_loopback_fixture_page(self) -> None:
        config = probe_config("http://127.0.0.1:4321", Mode.WINDOWED, IDENTITY)

        for page in config["pages"]:
            self.assertTrue(page["url"].startswith("http://127.0.0.1:4321/"))
            fixture = (
                REPOSITORY
                / "tests"
                / "firefox_fixtures"
                / page["url"].rsplit("/", 1)[1]
            )
            self.assertTrue(fixture.is_file(), fixture)


SCRATCH = Path("/tmp/betake-windowed-test")


class EventShapeTests(unittest.TestCase):
    def test_page_events_give_the_window_offset_from_screen_and_client(
        self,
    ) -> None:
        events = [
            {
                "type": "pointermove",
                "screenX": 622,
                "clientX": 620,
                "offsetX": 620,
                "screenY": 547,
                "clientY": 460,
            },
            {"type": "pointermove", "offsetX": 2, "offsetY": 87},
            {"type": "focus"},
        ]

        self.assertEqual(event_summary(events)["offsets"], ["2,87"])


class PlanOrderTests(unittest.TestCase):
    def test_the_history_flooding_page_runs_last_in_both_modes(self) -> None:
        for mode in Mode:
            self.assertEqual(page_plan(mode)[-1].page, HISTORY_FLOODING_PAGE)


class LaunchTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        directory = tempfile.TemporaryDirectory()
        cls.addClassCleanup(directory.cleanup)
        cls.root = Path(directory.name)
        cls.app = cls.root / "Nightly.app"
        (cls.app / EXECUTABLE_IN_APP).parent.mkdir(parents=True)
        (cls.app / EXECUTABLE_IN_APP).write_bytes(b"firefox")
        (cls.app / RESOURCES_IN_APP).mkdir(parents=True, exist_ok=True)

    def config(
        self, probe: dict[str, object] | None = None, scratch: Path = SCRATCH
    ) -> dict[str, object]:
        return adapter_config(self.app, scratch, IDENTITY, probe or {})

    def plan(self, environ: dict[str, str] | None = None) -> dict[str, Any]:
        return launch_plan(self.config(), {} if environ is None else environ)

    def test_only_the_headless_launch_passes_the_headless_flag(self) -> None:
        planned = self.plan()["arguments"]

        self.assertIn("-headless", launch_arguments(planned, Mode.HEADLESS))
        self.assertNotIn("-headless", launch_arguments(planned, Mode.WINDOWED))

    def test_both_modes_share_every_other_argument(self) -> None:
        planned = self.plan()["arguments"]
        headless = launch_arguments(planned, Mode.HEADLESS)

        self.assertEqual(
            [argument for argument in headless if argument != "-headless"],
            launch_arguments(planned, Mode.WINDOWED),
        )

    @unittest.skipUnless(sys.platform == "darwin", "the fake build is a macOS app")
    def test_policies_reach_the_browser_through_its_install_not_its_arguments(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            planned = launch_plan(self.config(scratch=Path(directory) / "scratch"))
            arguments = launch_arguments(planned["arguments"], Mode.WINDOWED)

            executable = prepare_install(
                self.app, Path(arguments[0]), planned["policies"]
            )
            install = Path(planned["environment"]["HOME"]) / "install"
            policies = json.loads(
                (
                    install / RESOURCES_IN_APP / "distribution" / POLICIES_FILE
                ).read_text()
            )["policies"]

        self.assertEqual(install / EXECUTABLE_IN_APP, executable)
        self.assertIs(policies["DisableAppUpdate"], True)
        self.assertEqual(str(executable), arguments[0])
        self.assertFalse(set(POLICY_ARGUMENTS[::2]) & set(arguments))

    def test_the_launch_uses_every_production_driver_pref(self) -> None:
        prefs = self.plan()["prefs"]

        for name, value in DRIVER_PREFS.items():
            self.assertEqual(prefs[name], value, name)
        self.assertIs(prefs["media.eme.enabled"], False)

    def test_the_identity_reaches_the_browser_without_the_driver_placement(
        self,
    ) -> None:
        variables = launch_variables(self.plan())

        self.assertEqual(
            variables["MOZ_HEADLESS_COLOR_DEPTH"], str(IDENTITY["colour_depth"])
        )
        self.assertEqual(variables["TZ"], IDENTITY["time_zone"])
        self.assertEqual(variables[NONLOCAL_CONNECTIONS_ENV], "1")
        gates = {**PATCH_GATES, **IDENTITY_GATES}
        for name, value in gates.items():
            self.assertEqual(variables[name], value, name)
        self.assertNotIn(WINDOW_ENV, variables)
        self.assertNotIn(CHANNEL_ENV, variables)

    def test_no_variable_forces_headless_mode_on_the_windowed_launch(self) -> None:
        variables = launch_variables(
            self.plan({"MOZ_HEADLESS": "1", "MOZ_HEADLESS_WIDTH": "1", "XRE_X": "1"})
        )

        self.assertNotIn("MOZ_HEADLESS", variables)
        self.assertNotIn("XRE_X", variables)
        self.assertEqual(
            variables["MOZ_HEADLESS_WIDTH"], device_pixels(SCREEN["width"])
        )

    def test_the_browser_home_stays_in_the_run_scratch(self) -> None:
        variables = launch_variables(self.plan())

        self.assertEqual(variables["HOME"], str(SCRATCH / "profile-home"))
        self.assertEqual(variables["TMPDIR"], str(SCRATCH / "profile-home" / "tmp"))

    def test_popups_open_as_tabs_so_the_run_keeps_one_window(self) -> None:
        prefs = self.plan()["prefs"]

        self.assertEqual(prefs["browser.link.open_newwindow"], 3)
        self.assertEqual(prefs["browser.link.open_newwindow.restriction"], 0)

    def test_the_prefs_keep_the_identity_and_loopback_settings(self) -> None:
        prefs = launch_plan(self.config({"server": "x"}), {})["prefs"]

        self.assertEqual(
            prefs["layout.css.devPixelsPerPx"], f"{IDENTITY['pixel_ratio']}.0"
        )
        self.assertEqual(prefs["network.proxy.http"], "127.0.0.1")
        self.assertEqual(prefs["betake.probe.config"], '{"server": "x"}')


class ComparisonTests(unittest.TestCase):
    def test_a_value_both_headless_runs_share_differs_when_the_window_changes_it(
        self,
    ) -> None:
        self.assertTrue(differs(24, [30, 30]))
        self.assertFalse(differs(30, [30, 30]))

    def test_numbers_that_vary_count_only_outside_their_headless_spread(self) -> None:
        self.assertFalse(differs(12.0, [10.0, 11.0]))
        self.assertFalse(differs(9.0, [10.0, 11.0]))
        self.assertTrue(differs(12.5, [10.0, 11.0]))

    def test_other_values_that_vary_between_headless_runs_are_not_compared(
        self,
    ) -> None:
        self.assertFalse(differs(["c"], [["a"], ["b"]]))

    def test_a_value_missing_from_one_mode_differs(self) -> None:
        self.assertTrue(differs(ABSENT, [1, 1]))

    def test_identical_modes_show_no_difference(self) -> None:
        windowed = comparable(record("windowed", Mode.WINDOWED))

        self.assertEqual(differences(headless_runs(), windowed), [])

    def test_a_window_change_is_listed_with_its_class(self) -> None:
        windowed = comparable(
            record("windowed", Mode.WINDOWED, window__screen__availTop=33)
        )

        [difference] = differences(headless_runs(), windowed)
        self.assertEqual(difference.path, "window.screen.availTop")
        self.assertEqual(difference.kind, Kind.PREF)
        self.assertEqual(difference.windowed, 33)
        self.assertEqual(difference.headless, (AVAILABLE["top"],) * 2)

    def test_the_origin_of_each_run_is_replaced(self) -> None:
        self.assertEqual(
            without_origin({"href": "http://127.0.0.1:5/a"}, "http://127.0.0.1:5"),
            {"href": "ORIGIN/a"},
        )

    def test_frame_series_compare_as_a_refresh_rate(self) -> None:
        flat = comparable(record("headless", Mode.HEADLESS))

        self.assertEqual(flat["window.frames.refreshRate"], IDENTITY["refresh_rate"])
        self.assertNotIn("window.frames", flat)

    def test_the_window_chrome_is_compared_as_its_own_value(self) -> None:
        flat = comparable(record("headless", Mode.HEADLESS))

        self.assertEqual(flat["window.window.chrome"], [0, 85])


class NoiseTests(unittest.TestCase):
    def test_identical_headless_runs_have_no_noise(self) -> None:
        self.assertEqual(noise_floor(headless_runs(3)), [[], [], []])

    def test_a_stray_headless_value_shows_against_the_others(self) -> None:
        runs = headless_runs(2) + [
            comparable(record("odd", Mode.HEADLESS, window__screen__colorDepth=24))
        ]

        self.assertEqual(noise_floor(runs), [[], [], ["window.screen.colorDepth"]])

    def test_varying_lists_are_reported_as_not_compared(self) -> None:
        runs = [
            comparable(record("a", Mode.HEADLESS, detect__globals=["a"])),
            comparable(record("b", Mode.HEADLESS, detect__globals=["b"])),
        ]

        self.assertEqual(uncompared(runs), ["detect.globals"])


class ClassificationTests(unittest.TestCase):
    def test_each_class_has_a_known_path(self) -> None:
        cases = {
            "window.events.counts.pointermove": Kind.DRIVER,
            "input.page.log.pressed": Kind.DRIVER,
            "tells.static.historyFlood.reached": Kind.DRIVER,
            "tells.static.href": Kind.DRIVER,
            "tells.static.webgpu": Kind.PATCH,
            "tells.static.webgpu.vendor": Kind.PATCH,
            "window.window.screenX": Kind.EXPECTED,
            "tells.dynamic.geometry": Kind.EXPECTED,
            "window.focus.hasFocus": Kind.EXPECTED,
            "harness.memoryMib": Kind.EXPECTED,
            "window.window.devicePixelRatio": Kind.PREF,
            "detect.screen.width": Kind.PREF,
            "tells.static.screen.colorDepth": Kind.PREF,
            "window.media.(color: 10)": Kind.PREF,
            "window.frames.refreshRate": Kind.PREF,
            "detect.media.(prefers-color-scheme: dark)": Kind.PREF,
            "window.screen.availTop": Kind.PREF,
            "window.media.(color-gamut: p3)": Kind.UNEXPLAINED,
            "detect.navigator.webdriver": Kind.UNEXPLAINED,
            "window.window.chrome": Kind.UNEXPLAINED,
        }

        self.assertEqual({path: classify(path)[0] for path in cases}, cases)

    def test_an_unexplained_difference_says_so(self) -> None:
        self.assertEqual(
            classify("detect.navigator.webdriver"),
            (Kind.UNEXPLAINED, "no rule explains it"),
        )


MACHINE: dict[str, Any] = {
    "display": {
        "pixelRatio": IDENTITY["pixel_ratio"],
        "refreshHz": float(IDENTITY["refresh_rate"]),
    },
    "timeZone": IDENTITY["time_zone"],
}


class IdentityTests(unittest.TestCase):
    def checks(
        self, windowed: dict[str, Any], machine: dict[str, Any]
    ) -> dict[str, bool | None]:
        return {
            check.value: check.agrees
            for check in identity_checks(IDENTITY, comparable(windowed), machine)
        }

    def test_a_machine_that_matches_the_identity_agrees_everywhere(self) -> None:
        agreed = self.checks(record("windowed", Mode.WINDOWED), MACHINE)

        self.assertEqual(set(agreed.values()), {True}, agreed)

    def test_a_different_available_screen_disagrees(self) -> None:
        agreed = self.checks(
            record("windowed", Mode.WINDOWED, window__screen__availTop=38), MACHINE
        )

        self.assertEqual(
            [name for name, agrees in agreed.items() if not agrees],
            ["available screen"],
        )

    def test_a_frame_rate_within_one_hertz_agrees(self) -> None:
        frames = [1000 / (IDENTITY["refresh_rate"] + 1)] * 30

        agreed = self.checks(
            record("windowed", Mode.WINDOWED, window__frames=frames), MACHINE
        )

        self.assertTrue(agreed["refresh rate"])

    def test_missing_fonts_disagree(self) -> None:
        fonts = {"checked": 2, "missing": ["SF Pro"]}

        agreed = self.checks(
            record("windowed", Mode.WINDOWED, window__fonts=fonts), MACHINE
        )

        self.assertFalse(agreed["fonts missing on this machine"])

    def test_values_the_machine_did_not_report_stay_unknown(self) -> None:
        agreed = self.checks(
            record("windowed", Mode.WINDOWED), {"display": None, "timeZone": None}
        )

        self.assertIsNone(agreed["pixel ratio"])
        self.assertIsNone(agreed["display refresh rate"])
        self.assertIsNone(agreed["time zone"])

    def test_the_main_display_gives_its_pixel_ratio_and_rate(self) -> None:
        profile = {
            "SPDisplaysDataType": [
                {
                    "spdisplays_ndrvs": [
                        {
                            "spdisplays_main": "spdisplays_no",
                            "_spdisplays_pixels": "1 x 1",
                        },
                        {
                            "spdisplays_main": "spdisplays_yes",
                            "_spdisplays_pixels": "3024 x 1964",
                            "_spdisplays_resolution": "1512 x 982 @ 120.00Hz",
                        },
                    ]
                }
            ]
        }

        self.assertEqual(
            main_display(profile),
            {
                "pixels": [3024, 1964],
                "points": [1512, 982],
                "pixelRatio": 2,
                "refreshHz": 120.0,
            },
        )

    def test_a_profile_without_a_main_display_gives_nothing(self) -> None:
        self.assertIsNone(main_display({"SPDisplaysDataType": [{}]}))

    def test_the_zone_comes_from_the_local_time_link(self) -> None:
        self.assertEqual(
            zone_name("/var/db/timezone/zoneinfo/Europe/Paris"), "Europe/Paris"
        )
        self.assertIsNone(zone_name("/etc/other"))


class SummaryTests(unittest.TestCase):
    def test_a_headless_session_reports_noise_without_differences(self) -> None:
        records = [record(f"headless-{n}", Mode.HEADLESS) for n in range(3)]

        result = summary(records, IDENTITY, MACHINE)

        self.assertNotIn("differences", result)
        self.assertEqual(
            result["noise"]["leaveOneOut"], {f"headless-{n}": [] for n in range(3)}
        )

    def test_a_windowed_session_lists_classified_differences_and_the_identity(
        self,
    ) -> None:
        windowed = record("windowed", Mode.WINDOWED)
        windowed["reports"]["window"]["window"]["innerHeight"] = 600
        records = [
            record("headless-1", Mode.HEADLESS),
            windowed,
            record("headless-2", Mode.HEADLESS),
        ]

        result = summary(records, IDENTITY, MACHINE)

        self.assertEqual(
            [(d["path"], d["kind"]) for d in result["differences"]],
            [
                ("window.window.chrome", Kind.UNEXPLAINED.value),
                ("window.window.innerHeight", Kind.EXPECTED.value),
            ],
        )
        self.assertTrue(all(check["agrees"] for check in result["identity"]))

    def test_the_windowed_window_is_checked_for_consistency(self) -> None:
        windowed = record("windowed", Mode.WINDOWED)

        result = summary([windowed], IDENTITY, MACHINE)

        self.assertIn(
            "no pointer event reached the page",
            result["consistency"]["windowed"]["offsets"],
        )


class RenderTests(unittest.TestCase):
    def test_the_printout_names_each_difference_with_its_class(self) -> None:
        windowed = record("windowed", Mode.WINDOWED, window__screen__availTop=38)
        records = [record("headless-1", Mode.HEADLESS), windowed]

        printed = render(summary(records, IDENTITY, MACHINE))

        self.assertIn(
            f"[{Kind.PREF.value}] window.screen.availTop: windowed 38", printed
        )
        self.assertIn("identity available screen:", printed)


class OutputTests(unittest.TestCase):
    def test_run_data_may_not_land_in_tracked_files(self) -> None:
        with self.assertRaises(argparse.ArgumentTypeError):
            checked_out(str(REPOSITORY / "docs" / "runs"))

    def test_run_data_may_land_in_the_scratch_tree_or_outside(self) -> None:
        self.assertEqual(
            checked_out(str(REPOSITORY / ".work" / "x")), REPOSITORY / ".work" / "x"
        )
        with tempfile.TemporaryDirectory() as directory:
            self.assertEqual(checked_out(directory), Path(directory).resolve())


OUTLASTING_THE_HANG_GUARD = round(2 * HANG_GUARD_SECONDS)


@unittest.skipUnless(sys.platform == "darwin", "the watchdog runs macOS tool paths")
class WatchdogTests(unittest.TestCase):
    def group(self) -> int:
        outlasting = f"/bin/sleep {OUTLASTING_THE_HANG_GUARD}"
        leader = subprocess.Popen(
            ["/bin/sh", "-c", f"{outlasting} & {outlasting} &"],
            start_new_session=True,
        )
        leader.wait()
        self.addCleanup(self.reap, leader.pid)
        self.assertTrue(self.alive(leader.pid))
        return leader.pid

    def reap(self, group: int) -> None:
        try:
            os.killpg(group, signal.SIGKILL)
        except ProcessLookupError:
            pass

    def watch(self, parent: int, group: int, limit: int, scratch: Path) -> None:
        subprocess.run(
            [
                "/bin/sh",
                "-c",
                WATCHDOG,
                "watchdog",
                str(parent),
                str(group),
                str(limit),
                str(scratch),
            ],
            check=True,
            timeout=HANG_GUARD_SECONDS,
        )

    def scratch(self, name: str) -> Path:
        root = Path(tempfile.mkdtemp())
        self.addCleanup(subprocess.run, ["/bin/rm", "-rf", str(root)], check=False)
        scratch = root / name
        (scratch / "profile").mkdir(parents=True)
        return scratch

    def dead_pid(self) -> int:
        process = subprocess.Popen(["/usr/bin/true"])
        process.wait()
        return process.pid

    def alive(self, group: int) -> bool:
        return (
            subprocess.run(
                ["pgrep", "-g", str(group)], capture_output=True, check=False
            ).returncode
            == 0
        )

    def test_a_vanished_runner_closes_the_browser_and_removes_its_scratch(self) -> None:
        browser = self.group()
        scratch = self.scratch("betake-windowed-abc")

        self.watch(self.dead_pid(), browser, OUTLASTING_THE_HANG_GUARD, scratch)

        self.assertFalse(self.alive(browser))
        self.assertFalse(scratch.exists())

    def test_the_deadline_closes_the_browser_of_a_runner_that_still_waits(self) -> None:
        browser = self.group()
        scratch = self.scratch("betake-windowed-abc")

        self.watch(os.getpid(), browser, 1, scratch)

        self.assertFalse(self.alive(browser))
        self.assertTrue(scratch.exists())

    def test_only_a_scratch_directory_of_this_tool_is_removed(self) -> None:
        browser = self.group()
        scratch = self.scratch("profile-of-someone")

        self.watch(self.dead_pid(), browser, OUTLASTING_THE_HANG_GUARD, scratch)

        self.assertTrue(scratch.exists())


class FixtureTests(unittest.TestCase):
    def test_the_window_fixture_reports_every_value_the_diff_reads(self) -> None:
        page = (REPOSITORY / "tests" / "firefox_fixtures" / "window.html").read_text()
        report = window_report()

        for name in (*report, *report["screen"], *report["window"], *report["focus"]):
            self.assertIn(name, page)

    def test_a_copy_of_a_report_is_not_changed_by_comparison(self) -> None:
        original = record("headless", Mode.HEADLESS)
        kept = copy.deepcopy(original)

        comparable(original)

        self.assertEqual(original, kept)


if __name__ == "__main__":
    unittest.main()
