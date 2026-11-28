from __future__ import annotations

import json
import unittest
from dataclasses import replace
from pathlib import Path

from tests.firefox_build_support import (
    BEHAVIOURS,
    CADENCE_BEHAVIOUR,
    CADENCE_INTERVAL_MS,
    CADENCE_RATE_VARIABLES,
    CLICK_COUNT_BEHAVIOUR,
    DRIVER_GPU_PROCESS,
    ENGINE_DIR,
    FRAME_CAPTURE_BEHAVIOUR,
    MOZILLA_APP_ENV,
    PATCHED_APP_ENV,
    SERIAL_BLOCKED_PATCH,
    SERIAL_HARDWARE_MARKERS,
    SERIAL_MARKER_MISSING,
    SERIAL_NOT_REQUESTED,
    STOCK_CADENCE_FOLLOWS_THE_DISPLAY,
    Behaviour,
    app_from_environment,
    detection_report,
    double_clicks,
    environment_differences,
    read_displays_asleep,
    read_manifest,
    run_browser,
    serial_blocked_problems,
    serial_run,
    series_manifest,
)
from tests.firefox_webgpu import STOCK_WINDOWED_ADAPTER, webgpu_report
from tests.presented_device import early_frames, grid_offsets

PATCHED_APP = app_from_environment(PATCHED_APP_ENV)
MOZILLA_APP = app_from_environment(MOZILLA_APP_ENV)


def manifest_patch(app: Path, number: str) -> dict[str, object]:
    manifest = read_manifest(app)
    for patch in manifest["patches"]:
        if patch["name"].startswith(f"{number}-"):
            return patch
    raise AssertionError(f"the build's manifest carries no patch {number}")


def stock_problems(
    case: unittest.TestCase, behaviour: Behaviour, app: Path, *, enabled: bool
) -> list[str]:
    if behaviour.stock_follows_the_display and not read_displays_asleep():
        case.skipTest(STOCK_CADENCE_FOLLOWS_THE_DISPLAY)
    problems = behaviour.run(app, enabled=enabled)
    if behaviour.stock_follows_the_display and not read_displays_asleep():
        case.skipTest(STOCK_CADENCE_FOLLOWS_THE_DISPLAY)
    return problems


class SeriesBehaviourTests(unittest.TestCase):
    def test_every_patch_has_a_behaviour_test(self) -> None:
        tested = {behaviour.patch_number for behaviour in BEHAVIOURS}
        tested.add(SERIAL_BLOCKED_PATCH)
        numbers = {
            name.strip().partition("-")[0]
            for name in (ENGINE_DIR / "series").read_text().splitlines()
            if name.strip()
        }

        self.assertTrue(numbers)
        self.assertEqual(set(), numbers - tested)


@unittest.skipUnless(PATCHED_APP, f"set {PATCHED_APP_ENV} to a patched Nightly.app")
class PatchedBuildTests(unittest.TestCase):
    app: Path

    @classmethod
    def setUpClass(cls) -> None:
        assert PATCHED_APP is not None
        cls.app = PATCHED_APP

    def test_manifest_lists_exactly_the_applied_series(self) -> None:
        series = series_manifest()
        manifest = read_manifest(self.app)

        self.assertEqual(
            (manifest["tag"], manifest["revision"]),
            (series["tag"], series["revision"]),
        )
        self.assertEqual(
            [(p["name"], p["sha256"], p["gates"]) for p in manifest["patches"]],
            [(p["name"], p["sha256"], p["gates"]) for p in series["patches"]],
        )

    def test_the_experiment_reads_the_same_manifest(self) -> None:
        result = run_browser(
            self.app, variables={}, page="input.html", wait_for="page", steps=[]
        )

        self.assertEqual(
            json.loads(result.reports["manifest"]["text"]),
            read_manifest(self.app),
        )

    def test_each_behaviour_holds_with_its_variable(self) -> None:
        for behaviour in BEHAVIOURS:
            with self.subTest(patch=behaviour.patch_number, prefs=behaviour.prefs):
                manifest_patch(self.app, behaviour.patch_number)

                self.assertEqual(behaviour.run(self.app, enabled=True), [])

    def test_each_patch_is_inert_without_its_variable(self) -> None:
        for behaviour in BEHAVIOURS:
            with self.subTest(patch=behaviour.patch_number, prefs=behaviour.prefs):
                manifest_patch(self.app, behaviour.patch_number)

                self.assertNotEqual(
                    stock_problems(self, behaviour, self.app, enabled=False), []
                )

    def test_presses_never_double_click_without_the_click_count_gate(self) -> None:
        manifest_patch(self.app, CLICK_COUNT_BEHAVIOUR.patch_number)

        report = CLICK_COUNT_BEHAVIOUR.report(self.app, enabled=False)

        self.assertEqual([], double_clicks(report))
        self.assertEqual(
            {1}, {e["detail"] for e in report["page"]["log"] if e["type"] == "click"}
        )

    def test_frames_stay_on_the_grid_without_the_early_frames_gate(self) -> None:
        manifest_patch(self.app, CADENCE_BEHAVIOUR.patch_number)
        strict = replace(CADENCE_BEHAVIOUR, variables=CADENCE_RATE_VARIABLES)

        idle = strict.report(self.app, enabled=True)["page"]["idleFrames"]

        self.assertEqual(0, early_frames(grid_offsets(idle, CADENCE_INTERVAL_MS)))

    def test_frame_capture_refuses_to_start_without_its_gate(self) -> None:
        manifest_patch(self.app, FRAME_CAPTURE_BEHAVIOUR.patch_number)

        report = FRAME_CAPTURE_BEHAVIOUR.report(self.app, enabled=False)

        self.assertEqual({"error": "NS_ERROR_NOT_AVAILABLE"}, report["capture"])

    def test_a_gated_serial_request_is_refused_after_the_stock_delay_without_touching_ports(
        self,
    ) -> None:
        manifest_patch(self.app, SERIAL_BLOCKED_PATCH)

        self.assertEqual([], serial_blocked_problems(serial_run(self.app, gated=True)))

    def test_without_the_serial_gate_no_port_is_requested_and_the_marker_is_missing(
        self,
    ) -> None:
        manifest_patch(self.app, SERIAL_BLOCKED_PATCH)

        run = serial_run(self.app, gated=False)
        problems = serial_blocked_problems(run)

        self.assertTrue(run.present)
        self.assertIsNone(run.request)
        self.assertIn(SERIAL_NOT_REQUESTED, problems)
        self.assertIn(SERIAL_MARKER_MISSING, problems)
        for marker in SERIAL_HARDWARE_MARKERS:
            self.assertNotIn(marker, run.log_text)

    def test_the_gpu_process_leaves_the_detection_page_unchanged(self) -> None:
        self.assertEqual(
            environment_differences(
                detection_report(self.app, DRIVER_GPU_PROCESS),
                detection_report(self.app),
            ),
            [],
        )


@unittest.skipUnless(
    PATCHED_APP and MOZILLA_APP,
    f"set {PATCHED_APP_ENV} and {MOZILLA_APP_ENV} to compare with Mozilla's build",
)
class MozillaBuildComparisonTests(unittest.TestCase):
    patched: Path
    mozilla: Path

    @classmethod
    def setUpClass(cls) -> None:
        assert PATCHED_APP is not None and MOZILLA_APP is not None
        cls.patched = PATCHED_APP
        cls.mozilla = MOZILLA_APP

    def test_detection_page_matches_without_variables(self) -> None:
        self.assertEqual(
            environment_differences(
                detection_report(self.patched), detection_report(self.mozilla)
            ),
            [],
        )

    def test_webgpu_answers_as_stock_windowed_firefox_with_the_gpu_process(
        self,
    ) -> None:
        for build, app in (("mozilla", self.mozilla), ("patched", self.patched)):
            with self.subTest(build=build):
                self.assertEqual(
                    STOCK_WINDOWED_ADAPTER, webgpu_report(app, DRIVER_GPU_PROCESS)
                )

    def test_each_behaviour_fails_on_mozillas_build(self) -> None:
        for behaviour in BEHAVIOURS:
            with self.subTest(patch=behaviour.patch_number, prefs=behaviour.prefs):
                self.assertNotEqual(
                    stock_problems(self, behaviour, self.mozilla, enabled=True), []
                )

    def test_mozillas_build_is_never_asked_for_a_port_and_lacks_the_serial_marker(
        self,
    ) -> None:
        run = serial_run(self.mozilla, gated=True)
        problems = serial_blocked_problems(run)

        self.assertTrue(run.present)
        self.assertIsNone(run.request)
        self.assertIn(SERIAL_NOT_REQUESTED, problems)
        self.assertIn(SERIAL_MARKER_MISSING, problems)


if __name__ == "__main__":
    unittest.main()
