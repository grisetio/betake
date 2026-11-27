from __future__ import annotations

import ast
import contextlib
import inspect
import io
import json
import os
import re
import subprocess
import sys
import tempfile
import unittest
from dataclasses import asdict
from pathlib import Path
from typing import Any, Final, cast
from unittest import mock

from tests.live_engines import (
    APP_COPY_HOME_ENV,
    BROWSER_DIR_ENVS,
    BROWSER_OUTPUT_ENV,
    DEFAULT_ENGINE,
    ENGINE_DRIVERS,
    ENGINE_ENV,
    FIREFOX_BUILDS,
    LIVE_ALTERNATIVES,
    LIVE_DISPLAY_AWAKE,
    LIVE_LANES,
    LIVE_PATTERN,
    LIVE_PLATFORMS,
    LIVE_QUARANTINES,
    LIVE_SUITE_ENV,
    TESTS_DIR,
    BrowsingSettings,
    Engine,
    EngineNeutral,
    EngineSpecific,
    LiveEngineCase,
    LiveEngineSetupError,
    ParallelLane,
    Platform,
    PlatformSpecific,
    PublicTarget,
    SerialLane,
    alternative_to,
    app_copy_home_dir,
    app_copy_home_for,
    browser_output_dir,
    declaration_of,
    display_awake_only,
    firefox_config,
    lane_of,
    live_engine,
    live_modules,
    parallel_live,
    platform_skip_reason,
    platform_specific,
    platforms_of,
    quarantined,
    serial_live,
    skip_reason,
)
from tests.live_firefox_adapter import (
    LIVE_ADAPTER_MODULE,
    firefox_config_from,
    live_adapter_command,
    live_adapter_config,
)
from tests.live_gate import (
    EngineResult,
    GateOutcome,
    GateResult,
    LiveClassPlan,
    QuarantineCheck,
    Unread,
    check_quarantines,
    declared_quarantines,
    default_live_workers,
    discover_live_classes,
    gate_engine,
    gate_suite,
    is_clipboard_case,
    pack_class_shards,
    print_result,
    read_issue_state,
    verdict,
    write_json_report,
)
from tests.test_installation import make_patched_build

ISSUE_REFERENCE = re.compile(r"#\d+")
LIVE_ENVIRONMENT = (
    LIVE_SUITE_ENV,
    ENGINE_ENV,
    BROWSER_OUTPUT_ENV,
    APP_COPY_HOME_ENV,
    *BROWSER_DIR_ENVS.values(),
)


def live_test_classes() -> list[type[unittest.TestCase]]:
    return [
        member
        for module in live_modules(LIVE_PATTERN)
        for _, member in inspect.getmembers(module, inspect.isclass)
        if member.__module__ == module.__name__
        and issubclass(member, unittest.TestCase)
    ]


def runs_on_this_platform(case: type) -> bool:
    return all(
        sys.platform in LIVE_PLATFORMS[ancestor].platforms
        for ancestor in case.__mro__
        if ancestor in LIVE_PLATFORMS
    )


def without_live_environment() -> dict[str, str]:
    return {
        name: value
        for name, value in os.environ.items()
        if name not in LIVE_ENVIRONMENT
    }


class LiveClassificationTests(unittest.TestCase):
    def test_every_live_test_is_engine_neutral_or_declared_engine_specific(
        self,
    ) -> None:
        classes = live_test_classes()
        declared = [case for case in classes if declaration_of(case) is not None]
        self.assertTrue(declared)
        for case in classes:
            with self.subTest(case=case.__qualname__):
                self.assertEqual(
                    issubclass(case, LiveEngineCase),
                    declaration_of(case) is not None,
                    "a live test takes its browser from the selected engine "
                    "and declares which engines it runs on",
                )

    def test_engine_specific_tests_name_their_engines_and_their_firefox_cover(
        self,
    ) -> None:
        loader = unittest.TestLoader()
        for case in live_test_classes():
            declaration = declaration_of(case)
            if not isinstance(declaration, EngineSpecific):
                continue
            with self.subTest(case=case.__qualname__):
                self.assertTrue(declaration.engines)
                self.assertLess(declaration.engines, frozenset(Engine))
                if ISSUE_REFERENCE.fullmatch(declaration.covered_by) is None:
                    self.assertTrue(
                        loader.loadTestsFromName(
                            declaration.covered_by
                        ).countTestCases()
                    )

    def test_live_modules_read_no_engine_environment_themselves(self) -> None:
        for path in sorted(TESTS_DIR.glob(LIVE_PATTERN)):
            source = path.read_text(encoding="utf-8")
            for name in (*LIVE_ENVIRONMENT, "LIVE_SUITE_ENV", "BROWSER_DIR_ENV"):
                with self.subTest(module=path.name, name=name):
                    self.assertNotIn(name, source)


class EngineSelectionTests(unittest.TestCase):
    def setUp(self) -> None:
        self._temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self._temporary.cleanup)
        self.browser_dir = Path(self._temporary.name)

    def test_an_unset_engine_selects_the_patched_build(self) -> None:
        directory = {BROWSER_DIR_ENVS[Engine.FIREFOX_PATCHED]: str(self.browser_dir)}
        unset = live_engine({LIVE_SUITE_ENV: "1", **directory})
        named = live_engine({ENGINE_ENV: "firefox-patched", **directory})
        self.assertIs(Engine.FIREFOX_PATCHED, DEFAULT_ENGINE)
        self.assertEqual(DEFAULT_ENGINE, unset.name)
        self.assertEqual(unset, named)
        self.assertEqual(self.browser_dir, named.browser_dir)
        self.assertIs(ENGINE_DRIVERS[Engine.FIREFOX_PATCHED], named.driver)

    def test_each_engine_reads_its_own_browser_directory(self) -> None:
        for engine, variable in BROWSER_DIR_ENVS.items():
            others = {
                other: str(self.browser_dir)
                for other in BROWSER_DIR_ENVS.values()
                if other != variable
            }
            with (
                self.subTest(engine=engine),
                self.assertRaisesRegex(LiveEngineSetupError, variable),
            ):
                live_engine({ENGINE_ENV: engine.value, **others})

    def test_a_browser_directory_that_does_not_exist_is_a_setup_error(self) -> None:
        variable = BROWSER_DIR_ENVS[DEFAULT_ENGINE]
        missing = self.browser_dir / "missing"
        with self.assertRaisesRegex(LiveEngineSetupError, "is not a directory"):
            live_engine({LIVE_SUITE_ENV: "1", variable: str(missing)})

    def test_an_unknown_engine_is_a_setup_error(self) -> None:
        for name in ("chromium", "camoufox"):
            with (
                self.subTest(name=name),
                self.assertRaisesRegex(LiveEngineSetupError, "names no engine"),
            ):
                live_engine({ENGINE_ENV: name})

    def test_every_engine_selects_its_registered_driver(self) -> None:
        for engine in Engine:
            environ = {
                ENGINE_ENV: engine.value,
                BROWSER_DIR_ENVS[engine]: str(self.browser_dir),
            }
            with self.subTest(engine=engine):
                self.assertIs(ENGINE_DRIVERS[engine], live_engine(environ).driver)

    def test_an_engine_without_a_driver_is_a_setup_error(self) -> None:
        environ = {
            ENGINE_ENV: Engine.FIREFOX_SIGNED.value,
            BROWSER_DIR_ENVS[Engine.FIREFOX_SIGNED]: str(self.browser_dir),
        }
        drivers = {
            engine: driver
            for engine, driver in ENGINE_DRIVERS.items()
            if engine is not Engine.FIREFOX_SIGNED
        }
        with self.assertRaisesRegex(LiveEngineSetupError, "no firefox-signed driver"):
            live_engine(environ, drivers)


class LiveAdapterConfigTests(unittest.TestCase):
    def test_the_adapter_process_runs_the_firefox_the_suite_configured(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            settings = BrowsingSettings(
                profile_dir=root / "profile",
                profile_authority_path=root / "profile-authority.json",
                ignore_https_errors=False,
                disable_addons=True,
                idle_stop_seconds=7.5,
                firefox_prefs={"example.count": 3, "example.name": "live"},
                outside_network=True,
                browser_output=root / "browser-output.log",
                addon_paths=(root / "addon",),
                phishing_list=root / "phishing.txt",
            )
            config = firefox_config(
                FIREFOX_BUILDS[Engine.FIREFOX_PATCHED],
                make_patched_build(root),
                settings,
            )
            fields = json.loads(json.dumps(live_adapter_config(config, 7.5)))

            self.assertEqual(firefox_config_from(fields), config)
            self.assertEqual(fields["private_idle_stop_seconds"], 7.5)
            self.assertEqual(fields["engine"], "firefox-patched")
            self.assertEqual(
                live_adapter_command({}),
                (sys.executable, "-m", LIVE_ADAPTER_MODULE),
            )
            self.assertEqual(
                live_adapter_command(
                    {"BETAKE_ADAPTER_COMMAND": '["/bin/betake-firefox-adapter"]'}
                ),
                ("/bin/betake-firefox-adapter",),
            )


class BrowserOutputTests(unittest.TestCase):
    def setUp(self) -> None:
        self._temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self._temporary.cleanup)
        self.directory = Path(self._temporary.name)

    def test_live_runs_discard_browser_output_unless_a_directory_keeps_it(
        self,
    ) -> None:
        self.assertIsNone(browser_output_dir({}))
        self.assertEqual(
            self.directory,
            browser_output_dir({BROWSER_OUTPUT_ENV: str(self.directory)}),
        )

    def test_a_missing_output_directory_is_a_setup_error(self) -> None:
        missing = self.directory / "missing"
        with self.assertRaisesRegex(LiveEngineSetupError, BROWSER_OUTPUT_ENV):
            browser_output_dir({BROWSER_OUTPUT_ENV: str(missing)})

    def test_app_copy_home_keys_each_app_to_its_own_private_seed_directory(
        self,
    ) -> None:
        self.assertIsNone(app_copy_home_dir({}))
        missing = self.directory / "missing-seed"
        with self.assertRaisesRegex(LiveEngineSetupError, APP_COPY_HOME_ENV):
            app_copy_home_dir({APP_COPY_HOME_ENV: str(missing)})
        app_a = self.directory / "a" / "Firefox.app"
        app_b = self.directory / "b" / "Firefox.app"
        app_a.mkdir(parents=True)
        app_b.mkdir(parents=True)
        seed_root = self.directory / "seeds"
        seed_root.mkdir()
        first = app_copy_home_for(app_a, environ={APP_COPY_HOME_ENV: str(seed_root)})
        second = app_copy_home_for(app_b, environ={APP_COPY_HOME_ENV: str(seed_root)})
        assert first is not None and second is not None
        self.assertNotEqual(first, second)
        self.assertEqual(first, app_copy_home_for(app_a, base=seed_root))
        self.assertEqual(0o700, first.stat().st_mode & 0o777)


class LiveSkipTests(unittest.TestCase):
    patched_only = EngineSpecific(frozenset({Engine.FIREFOX_PATCHED}), "#292")

    def test_the_live_suite_runs_only_when_asked(self) -> None:
        self.assertIsNotNone(skip_reason(EngineNeutral(), {}))
        self.assertIsNone(skip_reason(EngineNeutral(), {LIVE_SUITE_ENV: "1"}))
        self.assertIsNone(skip_reason(EngineNeutral(), {ENGINE_ENV: "firefox-signed"}))
        self.assertIsNone(skip_reason(EngineNeutral(), {ENGINE_ENV: "unknown"}))

    def test_an_engine_specific_test_skips_other_engines_and_names_its_cover(
        self,
    ) -> None:
        self.assertIsNone(skip_reason(self.patched_only, {LIVE_SUITE_ENV: "1"}))
        reason = skip_reason(self.patched_only, {ENGINE_ENV: "firefox-signed"})
        self.assertIsNotNone(reason)
        self.assertIn("#292", str(reason))
        self.assertIsNone(skip_reason(self.patched_only, {ENGINE_ENV: "unknown"}))

    def test_public_targets_need_their_own_opt_in(self) -> None:
        public = PublicTarget("BETAKE_PUBLIC_FIXTURE")
        self.assertIsNotNone(skip_reason(public, {LIVE_SUITE_ENV: "1"}))
        self.assertIsNone(
            skip_reason(public, {LIVE_SUITE_ENV: "1", "BETAKE_PUBLIC_FIXTURE": "1"})
        )


class LiveGateTests(unittest.TestCase):
    def test_the_gate_fails_on_any_failure_or_undeclared_skip(self) -> None:
        passed = GateOutcome("a", "passed")
        declared = GateOutcome("b", "skipped", declared_skip=True)
        self.assertTrue(EngineResult("firefox-patched", [passed, declared]).passed_gate)
        for problem in (
            GateOutcome("c", "failed"),
            GateOutcome("c", "error"),
            GateOutcome("c", "skipped"),
        ):
            with self.subTest(outcome=problem.outcome):
                result = EngineResult("firefox-patched", [passed, declared, problem])
                self.assertFalse(result.passed_gate)
                self.assertEqual([problem], result.problems)
        self.assertFalse(EngineResult("firefox-patched", []).passed_gate)
        self.assertFalse(
            EngineResult("firefox-patched", [passed], exit_code=2).passed_gate
        )

    def test_a_failing_or_erroring_subtest_fails_the_gate(self) -> None:
        class Subtests(unittest.TestCase):
            def test_parts(self) -> None:
                for part in ("ok", "wrong", "broken"):
                    with self.subTest(part=part):
                        if part == "wrong":
                            self.fail("wrong")
                        if part == "broken":
                            raise RuntimeError("broken")

        result = GateResult(Engine.FIREFOX_PATCHED)
        with contextlib.redirect_stderr(io.StringIO()):
            Subtests("test_parts").run(result)
        gate = EngineResult(
            Engine.FIREFOX_PATCHED,
            result.outcomes,
            expected_tests=[Subtests("test_parts").id()],
        )
        self.assertFalse(gate.passed_gate)
        self.assertEqual(1, len(gate.outcomes))
        self.assertEqual([], gate.missing_tests)
        self.assertEqual([], gate.duplicate_tests)
        (entry,) = gate.problems
        self.assertEqual("error", entry.outcome)
        self.assertEqual(
            [("failed", "part='wrong'"), ("error", "part='broken'")],
            [
                (sub.outcome, sub.subtest.rsplit("(", 1)[1].rstrip(")"))
                for sub in entry.subtests
            ],
        )

    def test_completeness_fails_on_missing_duplicate_unexpected_or_fixture_errors(
        self,
    ) -> None:
        passed = GateOutcome("a", "passed")
        self.assertTrue(
            EngineResult(
                Engine.FIREFOX_PATCHED, [passed], expected_tests=["a"]
            ).passed_gate
        )
        missing = EngineResult(
            Engine.FIREFOX_PATCHED, [passed], expected_tests=["a", "b"]
        )
        self.assertFalse(missing.passed_gate)
        self.assertEqual(["b"], missing.missing_tests)
        duplicate = EngineResult(
            Engine.FIREFOX_PATCHED, [passed, passed], expected_tests=["a"]
        )
        self.assertFalse(duplicate.passed_gate)
        self.assertEqual(["a"], duplicate.duplicate_tests)
        unexpected = EngineResult(
            Engine.FIREFOX_PATCHED,
            [passed, GateOutcome("x", "passed")],
            expected_tests=["a"],
        )
        self.assertFalse(unexpected.passed_gate)
        self.assertEqual(["x"], unexpected.unexpected_tests)
        fixture = EngineResult(
            Engine.FIREFOX_PATCHED,
            [passed, GateOutcome("setUpClass (m.C)", "error", fixture_error=True)],
            expected_tests=["a"],
        )
        self.assertFalse(fixture.passed_gate)

    def test_clipboard_cases_are_ordered_first_in_the_gate_suite(self) -> None:
        cases = list(gate_suite(LIVE_PATTERN))
        self.assertTrue(cases)
        clipboard_flags = [
            is_clipboard_case(case)
            for case in cases
            if isinstance(case, unittest.TestCase)
        ]
        self.assertTrue(any(clipboard_flags))
        first_regular = clipboard_flags.index(False)
        self.assertFalse(any(clipboard_flags[first_regular:]))

    def test_json_report_serializes_timings_display_skips_and_quarantines(
        self,
    ) -> None:
        result = EngineResult(
            Engine.FIREFOX_PATCHED,
            [
                GateOutcome("a", "passed", duration_seconds=1.25, setup_seconds=0.5),
                GateOutcome(
                    "b",
                    "skipped",
                    declared_skip=True,
                    display_asleep=True,
                    duration_seconds=0.01,
                ),
            ],
            workers=2,
            duration_seconds=1.3,
            binary="python",
            expected_tests=["a", "b"],
        )
        with tempfile.TemporaryDirectory() as scratch:
            path = Path(scratch) / "report.json"
            write_json_report(path, [result], QuarantineCheck({}, {}), 1.3)
            data = json.loads(path.read_text(encoding="utf-8"))
        self.assertEqual(1, data["schema_version"])
        self.assertTrue(data["passed"])
        self.assertEqual(["b"], data["engines"][0]["display_skips"])
        self.assertEqual(2, data["engines"][0]["workers"])
        roundtripped = EngineResult.from_report_payload(
            Engine.FIREFOX_PATCHED, data["engines"][0]
        )
        self.assertEqual(result.outcomes, roundtripped.outcomes)

    def test_an_engine_without_its_browser_fails_every_live_class_at_setup(
        self,
    ) -> None:
        classes = [
            case
            for case in live_test_classes()
            if declaration_of(case) is not None
            and not isinstance(declaration_of(case), PublicTarget)
        ]
        for engine in Engine:
            applicable = {
                f"setUpClass ({case.__module__}.{case.__qualname__})"
                for case in classes
                if (
                    not isinstance(declaration := declaration_of(case), EngineSpecific)
                    or engine in declaration.engines
                )
                and runs_on_this_platform(case)
            }
            with self.subTest(engine=engine):
                result = gate_engine(
                    engine,
                    LIVE_PATTERN,
                    without_live_environment(),
                    subprocess.DEVNULL,
                )
                self.assertFalse(result.passed_gate)
                self.assertEqual(0, result.count("passed"))
                self.assertEqual([], result.undeclared_skips)
                errors = {
                    entry.test for entry in result.outcomes if entry.outcome == "error"
                }
                self.assertEqual(applicable, errors)
                self.assertTrue(
                    all(
                        BROWSER_DIR_ENVS[engine] in entry.detail
                        for entry in result.outcomes
                        if entry.outcome == "error"
                    )
                )


def live_test_methods() -> dict[object, tuple[type[unittest.TestCase], str]]:
    loader = unittest.TestLoader()
    return {
        getattr(case, name): (case, name)
        for case in live_test_classes()
        for name in loader.getTestCaseNames(case)
    }


def gate_of(*cases: unittest.TestCase, platform: str = "darwin") -> EngineResult:
    result = GateResult(Engine.FIREFOX_PATCHED, platform)
    with contextlib.redirect_stderr(io.StringIO()):
        unittest.TestSuite(cases).run(result)
    return EngineResult(Engine.FIREFOX_PATCHED, result.outcomes)


class QuarantineTests(unittest.TestCase):
    def test_every_quarantine_names_an_issue_and_its_platforms(self) -> None:
        quarantines = {
            (f"{case.__qualname__}.{name}", quarantine)
            for method, (case, name) in live_test_methods().items()
            for quarantine in LIVE_QUARANTINES.get(method, ())
        }
        self.assertTrue(quarantines)
        for test, quarantine in quarantines:
            with self.subTest(test=test, issue=quarantine.issue):
                self.assertGreater(quarantine.issue, 0)
                self.assertTrue(quarantine.platforms)
                self.assertLessEqual(quarantine.platforms, frozenset(Platform))
        self.assertEqual(
            {quarantine.issue for _, quarantine in quarantines},
            set(declared_quarantines(LIVE_PATTERN)),
        )

    def test_a_quarantined_result_is_reported_without_failing_the_gate(
        self,
    ) -> None:
        result = EngineResult(
            Engine.FIREFOX_PATCHED,
            [
                GateOutcome("a", "passed"),
                GateOutcome("b", "failed", quarantine=528),
                GateOutcome("c", "error", quarantine=528),
                GateOutcome("d", "passed", quarantine=529),
            ],
        )
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            print_result(result)
        self.assertTrue(result.passed_gate)
        self.assertEqual([], result.problems)
        self.assertEqual(
            [
                (
                    "firefox-patched: 1 passed, 0 failed, 0 skipped (0 declared, "
                    "0 undeclared), 3 quarantined"
                ),
                "  quarantined #528, failed: b",
                "  quarantined #528, error: c",
                "  quarantined #529, passed: d",
            ],
            output.getvalue().splitlines(),
        )

    def test_a_run_of_only_quarantined_failures_passes_but_not_one_that_ran_nothing(
        self,
    ) -> None:
        for outcomes, passed in (
            ([GateOutcome("a", "failed", quarantine=521)], True),
            ([GateOutcome("a", "skipped", declared_skip=True)], False),
            ([GateOutcome("a", "skipped", declared_skip=True, quarantine=521)], False),
            ([], False),
        ):
            with self.subTest(outcomes=outcomes):
                result = EngineResult(Engine.FIREFOX_PATCHED, outcomes)
                self.assertEqual(passed, result.passed_gate)

    def test_a_quarantine_holds_for_every_case_only_on_its_platforms(self) -> None:
        with mock.patch.dict(LIVE_QUARANTINES):

            class Flaky(unittest.TestCase):
                @quarantined(528, Platform.DARWIN)
                def test_cases(self) -> None:
                    for case in ("ok", "late", "broken"):
                        with self.subTest(case=case):
                            if case == "late":
                                self.fail("late")
                            if case == "broken":
                                raise RuntimeError("broken")

                def test_steady(self) -> None:
                    pass

            for platform, issue in (("darwin", 528), ("linux", None)):
                with self.subTest(platform=platform):
                    gate = gate_of(
                        Flaky("test_cases"), Flaky("test_steady"), platform=platform
                    )
                    failed = [
                        entry for entry in gate.outcomes if entry.outcome != "passed"
                    ]
                    self.assertEqual(1, len(failed))
                    self.assertEqual(issue, failed[0].quarantine)
                    self.assertEqual(
                        ["failed", "error"],
                        [sub.outcome for sub in failed[0].subtests],
                    )
                    self.assertEqual(issue is not None, gate.passed_gate)

    def test_each_platform_reports_its_own_quarantine_of_one_test(self) -> None:
        with mock.patch.dict(LIVE_QUARANTINES):

            class Flaky(unittest.TestCase):
                @quarantined(528, Platform.DARWIN)
                @quarantined(570, Platform.LINUX)
                def test_late(self) -> None:
                    self.fail("late")

            for platform, issue in (("darwin", 528), ("linux", 570)):
                with self.subTest(platform=platform):
                    gate = gate_of(Flaky("test_late"), platform=platform)
                    self.assertEqual(
                        [issue], [entry.quarantine for entry in gate.quarantined]
                    )
                    self.assertTrue(gate.passed_gate)
            with self.assertRaises(ValueError):
                quarantined(529, Platform.LINUX)(Flaky.test_late)

    def test_a_closed_quarantine_issue_fails_the_gate_and_an_unread_one_shows(
        self,
    ) -> None:
        offline = Unread("error connecting to api.github.com")
        states: dict[int, str | Unread] = {
            521: "OPEN",
            528: "CLOSED",
            529: offline,
            554: offline,
            555: Unread("gh exited 1"),
        }
        check = check_quarantines(
            {521: ["a"], 528: ["b", "c"], 529: ["d"], 554: ["e"], 555: ["f"]},
            states.__getitem__,
        )
        self.assertFalse(check.passed)
        self.assertEqual(
            [
                "quarantine #528 is closed; remove it from b, c",
                (
                    "quarantine issues unchecked (error connecting to api.github.com):"
                    " #529, #554"
                ),
                "quarantine issues unchecked (gh exited 1): #555",
            ],
            check.lines(),
        )
        open_or_unread = check_quarantines({521: ["a"], 529: ["d"]}, states.__getitem__)
        self.assertTrue(open_or_unread.passed)

    def test_an_issue_unread_without_gh_says_gh_is_missing(self) -> None:
        with mock.patch.dict(os.environ, {"PATH": ""}):
            self.assertEqual(Unread("gh is not on PATH"), read_issue_state(528))

    def test_an_issue_unread_by_gh_carries_the_first_line_gh_printed(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            gh = Path(scratch) / "gh"
            gh.write_text(
                "#!/bin/sh\nprintf '\\nnot logged in\\nrun gh auth login\\n' >&2\n"
                "exit 4\n",
                encoding="utf-8",
            )
            gh.chmod(0o700)
            with mock.patch.dict(os.environ, {"PATH": scratch}):
                self.assertEqual(Unread("not logged in"), read_issue_state(528))


class PlatformDeclarationTests(unittest.TestCase):
    darwin_only = PlatformSpecific(frozenset({Platform.DARWIN}), "/usr/sbin/ioreg")

    def test_every_platform_declaration_names_some_platforms_on_a_live_case(
        self,
    ) -> None:
        declared = {
            f"{case.__qualname__}.{name}": declaration
            for case, name in live_test_methods().values()
            if (declaration := platforms_of(case(name))) is not None
        }
        self.assertTrue(declared)
        for item in LIVE_PLATFORMS:
            with self.subTest(item=item.__qualname__):
                self.assertTrue(
                    not isinstance(item, type) or issubclass(item, LiveEngineCase)
                )
        for test, declaration in declared.items():
            with self.subTest(test=test):
                self.assertTrue(declaration.platforms)
                self.assertLess(declaration.platforms, frozenset(Platform))
                self.assertTrue(declaration.needs)

    def test_a_platform_specific_test_skips_other_platforms_and_names_its_need(
        self,
    ) -> None:
        self.assertIsNone(platform_skip_reason(self.darwin_only, "darwin"))
        reason = platform_skip_reason(self.darwin_only, "linux")
        self.assertIsNotNone(reason)
        self.assertIn("/usr/sbin/ioreg", str(reason))

    def test_a_declared_platform_skip_is_reported_but_never_passes_the_gate_alone(
        self,
    ) -> None:
        for platform in ("darwin", "linux"):
            with (
                self.subTest(platform=platform),
                mock.patch.dict(LIVE_PLATFORMS),
                mock.patch.dict(LIVE_QUARANTINES),
                mock.patch.object(sys, "platform", platform),
            ):
                set_up: list[str] = []

                @platform_specific(Platform.DARWIN, needs="/usr/sbin/ioreg")
                class DisplayState(unittest.TestCase):
                    ran = set_up

                    @classmethod
                    def setUpClass(cls) -> None:
                        cls.ran.append(cls.__name__)

                    def test_reads(self) -> None:
                        pass

                class Clipboard(unittest.TestCase):
                    @platform_specific(Platform.DARWIN, needs="osascript")
                    @quarantined(528, Platform.DARWIN)
                    def test_probe(self) -> None:
                        self.fail("late")

                    def test_typed(self) -> None:
                        pass

                class Derived(DisplayState):
                    pass

                tests = (
                    DisplayState("test_reads"),
                    Derived("test_reads"),
                    Clipboard("test_probe"),
                    Clipboard("test_typed"),
                )
                gate = gate_of(*tests, platform=platform)
                darwin = platform == "darwin"
                self.assertEqual(["DisplayState", "Derived"] if darwin else [], set_up)
                self.assertEqual(
                    (
                        ["passed", "passed", "failed", "passed"]
                        if darwin
                        else ["skipped", "skipped", "skipped", "passed"]
                    ),
                    [entry.outcome for entry in gate.outcomes],
                )
                self.assertEqual(
                    [] if darwin else [test.id() for test in tests[:3]],
                    [entry.test for entry in gate.platform_skips],
                )
                self.assertEqual([], gate.undeclared_skips)
                self.assertTrue(gate.passed_gate)
                self.assertEqual(
                    [528] if darwin else [],
                    [entry.quarantine for entry in gate.quarantined],
                )
                for entry in gate.platform_skips:
                    self.assertTrue(entry.declared_skip)
                    self.assertEqual("darwin", entry.platforms)
                    self.assertIn(f"{platform} is outside", entry.detail)
                only_skips = gate_of(*tests[:3], platform=platform)
                self.assertEqual(darwin, only_skips.passed_gate)

    def test_the_gate_lists_each_declared_platform_skip(self) -> None:
        result = EngineResult(
            Engine.FIREFOX_PATCHED,
            [
                GateOutcome("a", "passed"),
                GateOutcome("b", "skipped", declared_skip=True, platforms="darwin"),
            ],
        )
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            print_result(result)
        self.assertEqual(
            [
                (
                    "firefox-patched: 1 passed, 0 failed, 1 skipped (1 declared, "
                    "0 undeclared), 0 quarantined"
                ),
                "  declared for darwin: b",
            ],
            output.getvalue().splitlines(),
        )


class AlternativeSkipTests(unittest.TestCase):
    def test_every_alternative_names_a_test_of_its_class_that_names_it_back(
        self,
    ) -> None:
        methods = live_test_methods()
        alternatives = [
            (case, name, LIVE_ALTERNATIVES[method])
            for method, (case, name) in methods.items()
            if method in LIVE_ALTERNATIVES
        ]
        self.assertTrue(alternatives)
        for case, name, alternative in alternatives:
            with self.subTest(test=f"{case.__qualname__}.{name}"):
                named = getattr(case, alternative, None)
                self.assertIn(named, methods)
                self.assertEqual(name, LIVE_ALTERNATIVES.get(named))

    def test_a_skip_is_declared_while_its_alternative_runs_but_not_when_both_skip(
        self,
    ) -> None:
        with mock.patch.dict(LIVE_ALTERNATIVES):

            class Display(unittest.TestCase):
                state = "asleep"

                @alternative_to("test_awake")
                def test_asleep(self) -> None:
                    if self.state != "asleep":
                        self.skipTest(self.state)

                @alternative_to("test_asleep")
                def test_awake(self) -> None:
                    if self.state != "awake":
                        self.skipTest(self.state)

            for state, passed in (("asleep", True), ("awake", True), ("woke", False)):
                with self.subTest(state=state):
                    Display.state = state
                    gate = gate_of(Display("test_asleep"), Display("test_awake"))
                    self.assertEqual(passed, gate.passed_gate)
                    self.assertEqual(
                        0 if passed else 2, len(gate.undeclared_skips), gate.outcomes
                    )

    def test_the_gate_lists_each_skip_whose_alternative_ran(self) -> None:
        result = EngineResult(
            Engine.FIREFOX_PATCHED,
            [
                GateOutcome("awake", "passed"),
                GateOutcome("asleep", "skipped", alternative="awake"),
            ],
        )
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            print_result(result)
        self.assertEqual(
            [
                (
                    "firefox-patched: 1 passed, 0 failed, 1 skipped (1 declared, "
                    "0 undeclared), 0 quarantined"
                ),
                "  skipped while awake ran: asleep",
            ],
            output.getvalue().splitlines(),
        )


ASLEEP: Final = "the display is asleep"


class DisplayAwakeSkipTests(unittest.TestCase):
    def test_every_display_declaration_is_on_a_live_test_with_a_reason(
        self,
    ) -> None:
        live = {
            f"{case.__qualname__}.{name}" for case, name in live_test_methods().values()
        }
        declared = {
            getattr(method, "__qualname__", repr(method)): reason
            for method, reason in LIVE_DISPLAY_AWAKE.items()
        }
        self.assertTrue(declared.keys() & live)
        for test, reason in declared.items():
            with self.subTest(test=test):
                self.assertIn(test, live)
                self.assertTrue(reason)

    def test_a_skip_while_the_display_sleeps_is_declared_but_any_other_is_not(
        self,
    ) -> None:
        with mock.patch.dict(LIVE_DISPLAY_AWAKE):

            class Drawing(unittest.TestCase):
                reason = ""

                @display_awake_only(ASLEEP)
                def test_rate(self) -> None:
                    if self.reason:
                        self.skipTest(self.reason)

                def test_steady(self) -> None:
                    pass

            for reason, passed in (("", True), (ASLEEP, True), ("no ioreg", False)):
                with self.subTest(reason=reason):
                    Drawing.reason = reason
                    gate = gate_of(Drawing("test_rate"), Drawing("test_steady"))
                    self.assertEqual(passed, gate.passed_gate, gate.outcomes)
                    self.assertEqual(
                        [Drawing("test_rate").id()] if reason == ASLEEP else [],
                        [entry.test for entry in gate.display_skips],
                    )
                    self.assertEqual(
                        [] if passed else [Drawing("test_rate").id()],
                        [entry.test for entry in gate.undeclared_skips],
                    )
            Drawing.reason = ASLEEP
            self.assertFalse(gate_of(Drawing("test_rate")).passed_gate)

    def test_an_undeclared_skip_without_a_reason_fails_the_gate(self) -> None:
        class Undeclared(unittest.TestCase):
            @unittest.skip(None)  # pyright: ignore[reportArgumentType]
            def test_rate(self) -> None:
                pass

            def test_steady(self) -> None:
                pass

        gate = gate_of(Undeclared("test_rate"), Undeclared("test_steady"))
        self.assertFalse(gate.passed_gate, gate.outcomes)
        self.assertEqual(
            [Undeclared("test_rate").id()],
            [entry.test for entry in gate.undeclared_skips],
        )

    def test_a_whole_run_passes_with_the_display_awake_and_asleep(self) -> None:
        with (
            mock.patch.dict(LIVE_DISPLAY_AWAKE),
            mock.patch.dict(LIVE_ALTERNATIVES),
        ):

            class Display(unittest.TestCase):
                asleep = False

                @alternative_to("test_awake")
                def test_asleep(self) -> None:
                    if not self.asleep:
                        self.skipTest("awake")

                @alternative_to("test_asleep")
                def test_awake(self) -> None:
                    if self.asleep:
                        self.skipTest("asleep")

                @display_awake_only(ASLEEP)
                def test_streamed_rate(self) -> None:
                    if self.asleep:
                        self.skipTest(ASLEEP)

                def test_steady(self) -> None:
                    pass

            tests = [
                Display(name)
                for name in (
                    "test_asleep",
                    "test_awake",
                    "test_streamed_rate",
                    "test_steady",
                )
            ]
            quarantines = QuarantineCheck({}, {})
            for asleep in (False, True):
                with self.subTest(asleep=asleep):
                    Display.asleep = asleep
                    ran = gate_of(*tests)
                    result = EngineResult(
                        Engine.FIREFOX_PATCHED,
                        [
                            GateOutcome.from_dict(json.loads(json.dumps(asdict(entry))))
                            for entry in ran.outcomes
                        ],
                    )
                    output = io.StringIO()
                    with contextlib.redirect_stdout(output):
                        print_result(result)
                    asleep_id, awake_id, streamed_id, _ = (test.id() for test in tests)
                    skipped = (
                        [
                            f"  skipped while {asleep_id} ran: {awake_id}",
                            f"  skipped while the display sleeps: {streamed_id}",
                        ]
                        if asleep
                        else [f"  skipped while {awake_id} ran: {asleep_id}"]
                    )
                    self.assertEqual(
                        [
                            (
                                f"firefox-patched: {3 - asleep} passed, 0 failed, "
                                f"{1 + asleep} skipped ({1 + asleep} declared, "
                                "0 undeclared), 0 quarantined"
                            ),
                            *skipped,
                        ],
                        output.getvalue().splitlines(),
                    )
                    self.assertEqual(
                        "live gate passed: firefox-patched",
                        verdict([result], quarantines),
                    )


HOST_PROBE_MODULES: Final = frozenset(
    {
        "tests.macos_windows",
        "tests.outside_state_support",
        "tests.windowed_diff",
    }
)
HOST_PROBE_NAMES: Final = frozenset(
    {
        "pasteboard_change_count",
        "PASTEBOARD_PROBE",
        "osascript",
        "on_screen_windows",
        "watched_windows",
        "outside_state",
        "read_displays_asleep",
        "displays_asleep",
        "DISPLAY_SLEEP_COMMAND",
        "ioreg",
        "CGWindowList",
    }
)
PARALLEL_PROBE_EXEMPTIONS: Final[dict[str, str]] = {}


def _ast_names(node: ast.AST) -> set[str]:
    names: set[str] = set()
    for child in ast.walk(node):
        if isinstance(child, ast.Name):
            names.add(child.id)
        elif isinstance(child, ast.Attribute):
            names.add(child.attr)
        elif isinstance(child, ast.Constant) and isinstance(child.value, str):
            for probe in ("osascript", "ioreg", "CGWindowList"):
                if probe in child.value:
                    names.add(probe)
    return names


def _source_host_probes(
    source: str, filename: str = "<string>"
) -> tuple[set[str], dict[str, set[str]]]:
    tree = ast.parse(source, filename=filename)
    tainted: set[str] = set(HOST_PROBE_NAMES)
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for alias in node.names:
                if alias.name in HOST_PROBE_MODULES:
                    tainted.add(alias.asname or alias.name.split(".")[-1])
        elif isinstance(node, ast.ImportFrom) and node.module:
            module_match = node.module in HOST_PROBE_MODULES or (
                node.module == "tests"
                and any(
                    f"tests.{alias.name}" in HOST_PROBE_MODULES for alias in node.names
                )
            )
            for alias in node.names:
                if module_match or alias.name in HOST_PROBE_NAMES:
                    tainted.add(alias.asname or alias.name)
    functions = [
        node
        for node in tree.body
        if isinstance(node, ast.FunctionDef | ast.AsyncFunctionDef)
    ]
    changed = True
    while changed:
        changed = False
        for func in functions:
            if func.name not in tainted and (_ast_names(func) & tainted):
                tainted.add(func.name)
                changed = True
    class_hits: dict[str, set[str]] = {}
    for node in tree.body:
        if isinstance(node, ast.ClassDef):
            class_hits[node.name] = _ast_names(node) & tainted
    return tainted, class_hits


def _module_host_probes(path: Path) -> tuple[set[str], dict[str, set[str]]]:
    return _source_host_probes(path.read_text(encoding="utf-8"), str(path))


def _case_host_probes(case: type, cache: dict[Path, dict[str, set[str]]]) -> set[str]:
    hits: set[str] = set()
    for ancestor in case.__mro__:
        if ancestor is object or ancestor is unittest.TestCase:
            continue
        mod = sys.modules.get(ancestor.__module__)
        mod_file = None if mod is None else getattr(mod, "__file__", None)
        if not mod_file:
            continue
        path = Path(mod_file)
        if path not in cache:
            _, cache[path] = _module_host_probes(path)
        hits |= cache[path].get(ancestor.__name__, set())
    return hits


class LaneDeclarationTests(unittest.TestCase):
    def test_every_live_class_declares_an_execution_lane(self) -> None:
        for case in live_test_classes():
            if not issubclass(case, LiveEngineCase):
                continue
            with self.subTest(case=case.__qualname__):
                lane = lane_of(case)
                self.assertIsNotNone(
                    lane,
                    f"{case.__module__}.{case.__qualname__} must declare "
                    "@parallel_live or @serial_live(reason=...)",
                )
                if isinstance(lane, SerialLane):
                    self.assertTrue(lane.reason.strip())

    def test_parallel_live_classes_do_not_use_host_global_probes(self) -> None:
        loader = unittest.TestLoader()
        cache: dict[Path, dict[str, set[str]]] = {}
        for module in live_modules(LIVE_PATTERN):
            for _, case in inspect.getmembers(module, inspect.isclass):
                if (
                    case.__module__ != module.__name__
                    or not issubclass(case, LiveEngineCase)
                    or not isinstance(lane_of(case), ParallelLane)
                ):
                    continue
                full_name = f"{case.__module__}.{case.__qualname__}"
                if full_name in PARALLEL_PROBE_EXEMPTIONS:
                    continue
                with self.subTest(case=full_name):
                    self.assertEqual(
                        set(),
                        _case_host_probes(case, cache),
                        f"{full_name} uses host-global probes and must be @serial_live",
                    )
                    methods = [
                        getattr(case, name) for name in loader.getTestCaseNames(case)
                    ]
                    self.assertFalse(
                        any(method in LIVE_DISPLAY_AWAKE for method in methods),
                        f"{full_name} uses @display_awake_only and must be @serial_live",
                    )

    def test_ast_guard_catches_aliases_reverse_helper_chains_and_inheritance(
        self,
    ) -> None:
        source = (
            "from tests.firefox_build_support import read_displays_asleep as rda\n"
            "def outer(): return inner()\n"
            "def inner(): return rda()\n"
            "class Base:\n"
            "    def probe(self): return outer()\n"
            "class Direct:\n"
            "    def test_x(self): return rda()\n"
            "class LocalImport:\n"
            "    def test_y(self):\n"
            "        from tests.firefox_build_support import read_displays_asleep as local_rda\n"
            "        return local_rda()\n"
        )
        _, hits = _source_host_probes(source)
        self.assertIn("outer", hits["Base"])
        self.assertIn("rda", hits["Direct"])
        self.assertIn("local_rda", hits["LocalImport"])

    def test_skipped_subtests_and_setupclass_skiptest_preserve_exact_once_accounting(
        self,
    ) -> None:
        with (
            mock.patch.dict(LIVE_QUARANTINES),
            mock.patch.dict(LIVE_DISPLAY_AWAKE),
        ):

            class SubtestSkip(unittest.TestCase):
                @quarantined(528, Platform.DARWIN)
                def test_parts(self) -> None:
                    with self.subTest(part="skipped"):
                        self.skipTest("not declared")

            class SubtestDisplayAsleep(unittest.TestCase):
                @display_awake_only(ASLEEP)
                def test_parts(self) -> None:
                    with self.subTest(part="asleep"):
                        self.skipTest(ASLEEP)

            class SetupSkip(unittest.TestCase):
                @classmethod
                def setUpClass(cls) -> None:
                    raise unittest.SkipTest("class skipped")

                def test_one(self) -> None:
                    pass

            sub_gate = gate_of(SubtestSkip("test_parts"), platform="darwin")
            self.assertEqual(1, len(sub_gate.outcomes))
            self.assertEqual(SubtestSkip("test_parts").id(), sub_gate.outcomes[0].test)
            self.assertEqual("failed", sub_gate.outcomes[0].outcome)
            self.assertTrue(sub_gate.outcomes[0].undeclared_subtest_skip)
            self.assertFalse(sub_gate.passed_gate)

            asleep_gate = gate_of(SubtestDisplayAsleep("test_parts"), platform="darwin")
            self.assertEqual(1, len(asleep_gate.outcomes))
            self.assertEqual(
                [SubtestDisplayAsleep("test_parts").id()],
                [entry.test for entry in asleep_gate.display_skips],
            )

            class_gate = gate_of(SetupSkip("test_one"))
            self.assertFalse(class_gate.passed_gate)
            self.assertEqual([], class_gate.unexpected_tests)

    def test_malformed_worker_report_payloads_raise_value_error(self) -> None:
        for bad in (
            {"outcomes": [None]},
            {"outcomes": [{"test": "a", "outcome": "bogus"}]},
            {
                "outcomes": [
                    {"test": "a", "outcome": "skipped", "declared_skip": "false"}
                ]
            },
            {"outcomes": [{"test": "a", "outcome": "passed", "detail": []}]},
            {
                "outcomes": [
                    {"test": "a", "outcome": "passed", "duration_seconds": 10**400}
                ]
            },
            {"outcomes": [], "expected_tests": [42]},
            {"outcomes": "not-a-list"},
            "not-an-object",
        ):
            with self.subTest(bad=bad), self.assertRaises((ValueError, TypeError)):
                EngineResult.from_report_payload(Engine.FIREFOX_PATCHED, bad)

    def test_exit_code_one_without_quarantined_failure_fails_the_gate(self) -> None:
        passed = GateOutcome("a", "passed")
        self.assertFalse(
            EngineResult(
                Engine.FIREFOX_PATCHED, [passed], exit_code=1, expected_tests=["a"]
            ).passed_gate
        )
        quarantined_fail = GateOutcome("a", "failed", quarantine=528)
        self.assertTrue(
            EngineResult(
                Engine.FIREFOX_PATCHED,
                [quarantined_fail],
                exit_code=1,
                expected_tests=["a"],
            ).passed_gate
        )

    def test_live_lane_sharding_keeps_classes_whole_and_defaults_safely(self) -> None:
        plans = [
            LiveClassPlan("m.Big", ("a", "b", "c", "d"), True, False),
            LiveClassPlan("m.Med", ("e", "f"), True, False),
            LiveClassPlan("m.Small", ("g",), True, False),
        ]
        shards = pack_class_shards(plans, workers=2)
        self.assertEqual(2, len(shards))
        self.assertEqual(
            {plan.class_id for plan in plans},
            {plan.class_id for shard in shards for plan in shard},
        )
        self.assertEqual(4, default_live_workers(platform="darwin", environ={}))
        self.assertEqual(2, default_live_workers(platform="linux", environ={}))
        self.assertEqual(
            3,
            default_live_workers(
                platform="darwin", environ={"BETAKE_LIVE_WORKERS": "3"}
            ),
        )
        discovered = discover_live_classes(LIVE_PATTERN)
        self.assertTrue(any(plan.parallel for plan in discovered))
        self.assertTrue(any(not plan.parallel for plan in discovered))
        self.assertTrue(discovered[0].clipboard)
        self.assertTrue(all(plan.weight > 0 for plan in discovered))

        weighted = [
            LiveClassPlan("m.SlowFew", ("a", "b"), True, False, weight=280.0),
            LiveClassPlan(
                "m.FastMany",
                tuple(f"t{i}" for i in range(10)),
                True,
                False,
                weight=60.0,
            ),
            LiveClassPlan("m.MedA", ("c", "d", "e"), True, False, weight=120.0),
            LiveClassPlan("m.MedB", ("f", "g", "h"), True, False, weight=100.0),
        ]
        weighted_shards = pack_class_shards(weighted, workers=2)
        self.assertEqual(
            [{"m.SlowFew"}, {"m.MedA", "m.MedB", "m.FastMany"}],
            [{plan.class_id for plan in shard} for shard in weighted_shards],
        )

        with mock.patch.dict(LIVE_LANES):

            @parallel_live
            class P(unittest.TestCase):
                pass

            @serial_live("uses clipboard")
            class S(unittest.TestCase):
                pass

            self.assertIsInstance(lane_of(P), ParallelLane)
            self.assertEqual(SerialLane("uses clipboard"), lane_of(S))

    def test_shared_firefox_case_reuses_driver_and_discards_unhealthy(self) -> None:
        import asyncio

        from tests import firefox_live_support, live_engines

        created: list[object] = []
        closed_tabs: list[str] = []
        stopped: list[object] = []
        loops: list[int] = []
        fail_health = {"next": False}

        class FakeDriver:
            def __init__(self, config: object) -> None:
                self.config = config
                self._tabs: dict[str, str] = {}
                created.append(self)

            async def start(self) -> None:
                return None

            async def close_tab(self, tab_id: str) -> None:
                closed_tabs.append(tab_id)
                self._tabs.pop(tab_id, None)

            async def check_health(self) -> None:
                if fail_health["next"]:
                    fail_health["next"] = False
                    raise RuntimeError("wedged")

            async def stop(self) -> None:
                stopped.append(self)

        class FakeEngine:
            name = Engine.FIREFOX_PATCHED
            browser_dir = Path("/tmp")

        class SharedCase(firefox_live_support.FirefoxCase):
            shared_driver = True

            def _config_under(
                self, base: Path, run: int, **changes: object
            ) -> firefox_live_support.FirefoxDriverConfig:
                return cast(
                    "firefox_live_support.FirefoxDriverConfig", (base, run, changes)
                )

            async def test_1_opens_tab(self) -> None:
                loops.append(id(asyncio.get_running_loop()))
                driver = await self.started()
                driver._tabs["t1"] = "h1"

            async def test_2_reuses_and_fails_health(self) -> None:
                loops.append(id(asyncio.get_running_loop()))
                driver = await self.started()
                self.assertIs(created[0], driver)
                driver._tabs["t2"] = "h2"
                fail_health["next"] = True

            async def test_3_restarts_after_discard(self) -> None:
                loops.append(id(asyncio.get_running_loop()))
                driver = await self.started()
                self.assertEqual(2, len(created))
                self.assertIs(created[1], driver)

        suite = unittest.TestLoader().loadTestsFromTestCase(SharedCase)
        result = unittest.TestResult()
        with (
            mock.patch.object(firefox_live_support, "FirefoxDriver", FakeDriver),
            mock.patch.object(live_engines, "live_engine", return_value=FakeEngine()),
            mock.patch.object(
                firefox_live_support, "kill_browsers_launched_under", return_value=[]
            ),
            mock.patch.object(
                live_engines, "kill_browsers_launched_under", return_value=[]
            ),
            mock.patch.object(live_engines, "assert_no_outside_requests"),
        ):
            suite.run(result)

        self.assertTrue(result.wasSuccessful(), (result.errors, result.failures))
        self.assertEqual(1, len(set(loops)))
        self.assertEqual(["t1", "t2"], closed_tabs)
        self.assertEqual(created, stopped)

    def serving_brokers(self, driver: object) -> tuple[type, list[Any]]:
        from typing import Self

        from tests.broker_test_support import RunningBroker
        from tests.in_process_broker import Broker, SQLiteJournal
        from tests.live_support import START_BROWSER_ENV

        processes: list[Any] = []

        class ServingBroker:
            def __init__(
                self,
                socket_path: Path,
                log_path: Path,
                journal_path: Path,
                environ: dict[str, str],
                *,
                kept: bool = False,
            ) -> None:
                self.socket_path = socket_path
                self.journal_path = journal_path
                self.start_browser = environ.get(START_BROWSER_ENV) == "1"
                self.kept = kept
                self.broker: Broker | None = None
                self.serving: RunningBroker | None = None
                self.stops = 0
                processes.append(self)

            @property
            def alive(self) -> bool:
                return self.serving is not None

            def start(self) -> None:
                if self.serving is not None:
                    return
                self.journal_path.parent.parent.mkdir(
                    mode=0o700, parents=True, exist_ok=True
                )
                self.broker = Broker(
                    self.socket_path,
                    driver=cast("Any", driver),
                    journal_factory=lambda: SQLiteJournal.open(
                        self.journal_path.parent
                    ),
                    serve_view_on_loopback=True,
                    harness_control=True,
                )
                self.serving = RunningBroker(
                    self.broker, start_browser=self.start_browser
                ).__enter__()

            def stop(self) -> None:
                serving, self.serving = self.serving, None
                if serving is not None:
                    serving.__exit__(None, None, None)
                    self.stops += 1

            def __enter__(self) -> Self:
                self.start()
                return self

            def __exit__(self, *args: object) -> None:
                if not self.kept:
                    self.stop()

        return ServingBroker, processes

    def run_live_case(self, case: type, serving: type) -> unittest.TestResult:
        from tests import live_engines, live_support

        suite = unittest.TestLoader().loadTestsFromTestCase(case)
        result = unittest.TestResult()
        with (
            mock.patch("pwd.getpwuid", return_value=mock.Mock(pw_dir="/home/user")),
            mock.patch.object(live_support, "BrokerProcess", serving),
            mock.patch.object(live_engines, "live_engine", return_value=object()),
            mock.patch.object(
                live_support, "kill_browsers_launched_under", return_value=[]
            ),
            mock.patch.object(
                live_engines, "kill_browsers_launched_under", return_value=[]
            ),
            mock.patch.object(live_engines, "assert_no_outside_requests"),
        ):
            suite.run(result)
        return result

    def test_shared_live_harness_reuses_broker_resets_tabs_and_discards_on_error(
        self,
    ) -> None:
        from tests import live_support
        from tests.broker_test_support import FakeDriver, RunningBroker

        serving, processes = self.serving_brokers(FakeDriver())
        ports: list[str] = []
        sessions_seen: list[str] = []

        class SharedBrokerCase(live_support.LiveHarness, unittest.TestCase):
            shared_broker = True

            def launch_environment(self) -> dict[str, str]:
                return {}

            def test_1_starts_and_tracks_session(self) -> None:
                with self.broker():
                    ports.append(self.pages.index_url)
                    sessions_seen.append(self.session_name())
                    (self.data_dir / "downloads").mkdir(exist_ok=True)
                    (self.data_dir / "downloads" / "leftover.txt").write_text("x")
                    (self.root / "uploads").mkdir(exist_ok=True)
                    (self.root / "uploads" / "upload.txt").write_text("u")
                    self.stop_broker()

            def test_2_reuses_broker_and_sees_clean_dirs(self) -> None:
                with self.broker():
                    self.assertEqual(1, len(processes))
                    self.assertTrue(processes[0].alive)
                    self.assertEqual([], list((self.data_dir / "downloads").iterdir()))
                    self.assertFalse((self.root / "uploads").exists())
                    ports.append(self.pages.index_url)
                    sessions_seen.append(self.session_name())
                    RunningBroker.of(processes[0].broker).stop_browser()

            def test_3_restarts_after_unhealthy_reset(self) -> None:
                with self.broker():
                    self.assertEqual(2, len(processes))
                    ports.append(self.pages.index_url)
                    sessions_seen.append(self.session_name())

        result = self.run_live_case(SharedBrokerCase, serving)

        self.assertTrue(result.wasSuccessful(), (result.errors, result.failures))
        self.assertEqual(3, len(set(ports)))
        self.assertEqual(3, len(set(sessions_seen)))
        self.assertEqual([1, 1], [process.stops for process in processes])

    def test_live_harness_restarts_explicit_browser_across_sequential_brokers(
        self,
    ) -> None:
        from typing import ClassVar, Self

        from tests import in_process_broker, live_engines
        from tests.in_process_broker import Broker

        launches: list[object] = []

        class TrackingRunningBroker:
            _entered: ClassVar[dict[int, TrackingRunningBroker]] = {}

            @classmethod
            def of(cls, broker: object) -> TrackingRunningBroker:
                return cls._entered[id(broker)]

            def __init__(self, broker: object, *, start_browser: bool = True) -> None:
                self.broker = broker

            def __enter__(self) -> Self:
                self._entered[id(self.broker)] = self
                return self

            def launch_browser(self, timeout: float = 5) -> None:
                launches.append(self.broker)

            def stop_browser(self, timeout: float = 5) -> None:
                return None

            def __exit__(self, *args: object) -> None:
                self._entered.pop(id(self.broker), None)

        class TwoBrokerCase(in_process_broker.InProcessLiveHarness, unittest.TestCase):
            def in_process_broker(self) -> Broker:
                self.in_process = cast("Broker", object())
                return self.in_process

            def test_two_direct_brokers_both_launch(self) -> None:
                with TrackingRunningBroker(self.in_process_broker()):
                    self.start_browser()
                with TrackingRunningBroker(self.in_process_broker()):
                    self.start_browser()

        suite = unittest.TestLoader().loadTestsFromTestCase(TwoBrokerCase)
        result = unittest.TestResult()
        with (
            mock.patch("pwd.getpwuid", return_value=mock.Mock(pw_dir="/home/user")),
            mock.patch.object(
                in_process_broker, "RunningBroker", TrackingRunningBroker
            ),
            mock.patch.object(live_engines, "live_engine", return_value=object()),
            mock.patch.object(
                live_engines, "kill_browsers_launched_under", return_value=[]
            ),
            mock.patch.object(live_engines, "assert_no_outside_requests"),
        ):
            suite.run(result)

        self.assertTrue(result.wasSuccessful(), (result.errors, result.failures))
        self.assertEqual(2, len(launches))
        self.assertIsNot(launches[0], launches[1])

    def test_shared_live_harness_ends_sessions_without_leaking_blank_tabs(
        self,
    ) -> None:
        from tests import live_support
        from tests.broker_test_support import FakeDriver
        from tests.test_look import blank_png

        fake_driver = FakeDriver()
        fake_driver.view_png = blank_png(320, 200)
        fake_driver.view_size = (320, 200)
        serving, processes = self.serving_brokers(fake_driver)
        urls_after_tests: list[list[str]] = []
        looks_after_tests: list[tuple[int, int]] = []

        class RealBrokerSharedCase(live_support.LiveHarness, unittest.TestCase):
            shared_broker = True

            def launch_environment(self) -> dict[str, str]:
                return {}

            def tearDown(self) -> None:
                super().tearDown()
                urls_after_tests.append(
                    sorted(tab.url for tab in fake_driver.tabs.values())
                )
                broker = processes[0].broker
                looks_after_tests.append(
                    (len(broker._look_frames), len(broker._look_history))
                )

            def test_1_opens_tabs(self) -> None:
                with self.broker():
                    session = self.session_name()
                    self.session_result(session, "tab", "new", self.pages.index_url)
                    self.session_result(session, "tab", "new", self.pages.next_url)
                    self.session_result(session, "look")

            def test_2_opens_a_tab_after_the_reset(self) -> None:
                with self.broker():
                    session = self.session_name()
                    self.session_result(session, "tab", "new", self.pages.index_url)

        result = self.run_live_case(RealBrokerSharedCase, serving)

        self.assertTrue(result.wasSuccessful(), (result.errors, result.failures))
        self.assertEqual([[], []], urls_after_tests)
        self.assertEqual([(0, 0), (0, 0)], looks_after_tests)
        self.assertEqual(1, len(processes))

    def test_shared_live_harness_discards_broker_whose_browser_fails_its_probe(
        self,
    ) -> None:
        from tests import live_support
        from tests.broker_test_support import FakeDriver

        fake_driver = FakeDriver()
        serving, processes = self.serving_brokers(fake_driver)

        class WedgedSharedCase(live_support.LiveHarness, unittest.TestCase):
            shared_broker = True

            def launch_environment(self) -> dict[str, str]:
                return {}

            def test_1_wedges_the_browser_without_a_session(self) -> None:
                with self.broker():
                    fake_driver.crash()

            def test_2_runs_on_a_fresh_broker(self) -> None:
                fake_driver.healthy = True
                with self.broker():
                    self.assertEqual(2, len(processes))
                    session = self.session_name()
                    self.session_result(session, "tab", "new", self.pages.index_url)

        result = self.run_live_case(WedgedSharedCase, serving)

        self.assertTrue(result.wasSuccessful(), (result.errors, result.failures))
        self.assertEqual([1, 1], [process.stops for process in processes])

    def test_shared_live_harness_discards_broker_on_open_cooldown(self) -> None:
        import asyncio

        from tests import live_support
        from tests.broker_test_support import FakeDriver

        serving, processes = self.serving_brokers(FakeDriver())

        class CooldownSharedCase(live_support.LiveHarness, unittest.TestCase):
            shared_broker = True

            def launch_environment(self) -> dict[str, str]:
                return {}

            def test_1_trips_loopback_cooldown(self) -> None:
                with self.broker():
                    broker = processes[-1].broker

                    async def trip() -> None:
                        broker._pacing.challenged("<loopback>")

                    asyncio.run_coroutine_threadsafe(
                        trip(), processes[-1].serving.loop
                    ).result(5)

            def test_2_restarts_with_clean_pacing_and_opens_tab(self) -> None:
                with self.broker():
                    self.assertEqual(2, len(processes))
                    session = self.session_name()
                    self.session_result(session, "tab", "new", self.pages.index_url)

        result = self.run_live_case(CooldownSharedCase, serving)

        self.assertTrue(result.wasSuccessful(), (result.errors, result.failures))
        self.assertEqual([1, 1], [process.stops for process in processes])

    def test_failed_setup_cleans_up_fixture_pages_and_running_broker_threads(
        self,
    ) -> None:
        import threading

        from tests import live_engines, live_support
        from tests.broker_test_support import RunningBroker
        from tests.in_process_broker import Broker

        captured: dict[str, threading.Thread] = {}

        class FailingBroker:
            async def start(self) -> None:
                raise RuntimeError("socket bind failed")

            async def close(self) -> None:
                return None

        class FailingSetupCase(live_support.LiveHarness, unittest.TestCase):
            def setUp(self) -> None:
                super().setUp()
                captured["pages_thread"] = self.pages._thread
                running = RunningBroker(
                    cast("Broker", FailingBroker()),
                    start_browser=False,
                )
                captured["broker_thread"] = running.thread
                running.__enter__()

            def test_never_runs(self) -> None:
                pass

        suite = unittest.TestLoader().loadTestsFromTestCase(FailingSetupCase)
        result = unittest.TestResult()
        with (
            mock.patch("pwd.getpwuid", return_value=mock.Mock(pw_dir="/home/user")),
            mock.patch.object(live_engines, "live_engine", return_value=object()),
            mock.patch.object(live_engines, "assert_no_outside_requests"),
        ):
            suite.run(result)

        self.assertEqual(1, len(result.errors))
        self.assertFalse(captured["pages_thread"].is_alive())
        self.assertFalse(captured["broker_thread"].is_alive())

    def test_shared_firefox_case_bounds_stuck_stop_and_cleans_up_after_debug(
        self,
    ) -> None:
        import asyncio

        from tests import firefox_live_support, live_engines

        sweeps: list[Path] = []
        stopped: list[object] = []

        class StuckStopDriver:
            def __init__(self, config: object) -> None:
                self.config = config
                self._tabs: dict[str, str] = {}

            async def start(self) -> None:
                return None

            async def close_tab(self, tab_id: str) -> None:
                self._tabs.pop(tab_id, None)

            async def check_health(self) -> None:
                raise RuntimeError("wedged")

            async def stop(self) -> None:
                await asyncio.Event().wait()

        class CleanDriver:
            def __init__(self, config: object) -> None:
                self.config = config
                self._tabs: dict[str, str] = {}

            async def start(self) -> None:
                return None

            async def close_tab(self, tab_id: str) -> None:
                self._tabs.pop(tab_id, None)

            async def check_health(self) -> None:
                return None

            async def stop(self) -> None:
                stopped.append(self)

        class FakeEngine:
            name = Engine.FIREFOX_PATCHED
            browser_dir = Path("/tmp")

        class StuckSharedCase(firefox_live_support.FirefoxCase):
            shared_driver = True

            def _config_under(
                self, base: Path, run: int, **changes: object
            ) -> firefox_live_support.FirefoxDriverConfig:
                return cast(
                    "firefox_live_support.FirefoxDriverConfig", (base, run, changes)
                )

            async def test_hits_stuck_stop(self) -> None:
                await self.started()

        def record_sweep(root: Path) -> list[object]:
            sweeps.append(root)
            return []

        suite = unittest.TestLoader().loadTestsFromTestCase(StuckSharedCase)
        result = unittest.TestResult()
        with (
            mock.patch.object(
                firefox_live_support, "SHARED_DRIVER_RESET_TIMEOUT_SECONDS", 0.05
            ),
            mock.patch.object(firefox_live_support, "FirefoxDriver", StuckStopDriver),
            mock.patch.object(live_engines, "live_engine", return_value=FakeEngine()),
            mock.patch.object(
                firefox_live_support,
                "kill_browsers_launched_under",
                side_effect=record_sweep,
            ),
            mock.patch.object(
                live_engines, "kill_browsers_launched_under", return_value=[]
            ),
            mock.patch.object(live_engines, "assert_no_outside_requests"),
        ):
            suite.run(result)

        self.assertTrue(result.wasSuccessful(), (result.errors, result.failures))
        self.assertTrue(sweeps)

        class DebugSharedCase(firefox_live_support.FirefoxCase):
            shared_driver = True
            engine = cast("Any", FakeEngine())

            def _config_under(
                self, base: Path, run: int, **changes: object
            ) -> firefox_live_support.FirefoxDriverConfig:
                return cast(
                    "firefox_live_support.FirefoxDriverConfig", (base, run, changes)
                )

            async def test_runs_under_debug(self) -> None:
                await self.started()

        with (
            mock.patch.object(firefox_live_support, "FirefoxDriver", CleanDriver),
            mock.patch.object(
                firefox_live_support, "kill_browsers_launched_under", return_value=[]
            ),
            mock.patch.object(
                live_engines, "kill_browsers_launched_under", return_value=[]
            ),
        ):
            DebugSharedCase("test_runs_under_debug").debug()

        self.assertEqual(1, len(stopped))
        self.assertIsNone(DebugSharedCase.__dict__.get("_shared_driver"))
        self.assertIsNone(DebugSharedCase.__dict__.get("_shared_runner"))

        import time

        delayed_sweeps: list[bool] = []
        finally_completed = False

        class DelayCancelDriver:
            def __init__(self, config: object) -> None:
                self.config = config
                self._tabs: dict[str, str] = {}

            async def start(self) -> None:
                return None

            async def close_tab(self, tab_id: str) -> None:
                self._tabs.pop(tab_id, None)

            async def check_health(self) -> None:
                raise RuntimeError("wedged")

            async def stop(self) -> None:
                nonlocal finally_completed
                try:
                    await asyncio.Event().wait()
                finally:
                    await asyncio.sleep(5.0)
                    finally_completed = True

        class DelayCancelCase(firefox_live_support.FirefoxCase):
            shared_driver = True

            def _config_under(
                self, base: Path, run: int, **changes: object
            ) -> firefox_live_support.FirefoxDriverConfig:
                return cast(
                    "firefox_live_support.FirefoxDriverConfig", (base, run, changes)
                )

            async def test_discard_and_teardown_bound_delay_cancel(self) -> None:
                await self.started()

        started_at = time.monotonic()

        def record_timed_sweep(root: Path) -> list[object]:
            delayed_sweeps.append(finally_completed)
            return []

        delay_suite = unittest.TestLoader().loadTestsFromTestCase(DelayCancelCase)
        delay_result = unittest.TestResult()
        with (
            mock.patch.object(
                firefox_live_support, "SHARED_DRIVER_RESET_TIMEOUT_SECONDS", 0.02
            ),
            mock.patch.object(firefox_live_support, "FirefoxDriver", DelayCancelDriver),
            mock.patch.object(live_engines, "live_engine", return_value=FakeEngine()),
            mock.patch.object(
                firefox_live_support,
                "kill_browsers_launched_under",
                side_effect=record_timed_sweep,
            ),
            mock.patch.object(
                live_engines, "kill_browsers_launched_under", return_value=[]
            ),
            mock.patch.object(live_engines, "assert_no_outside_requests"),
        ):
            delay_suite.run(delay_result)
        elapsed = time.monotonic() - started_at

        self.assertTrue(
            delay_result.wasSuccessful(), (delay_result.errors, delay_result.failures)
        )
        self.assertTrue(delayed_sweeps)
        self.assertFalse(delayed_sweeps[0])
        self.assertFalse(finally_completed)
        self.assertLess(elapsed, 4.0)

        failing_roots: list[Path] = []
        failing_cleanups: list[str] = []

        class FailingDebugCase(firefox_live_support.FirefoxCase):
            shared_driver = True
            engine = cast("Any", FakeEngine())

            def _config_under(
                self, base: Path, run: int, **changes: object
            ) -> firefox_live_support.FirefoxDriverConfig:
                return cast(
                    "firefox_live_support.FirefoxDriverConfig", (base, run, changes)
                )

            async def test_fails_under_debug(self) -> None:
                failing_roots.append(self.root)
                self.addCleanup(failing_cleanups.append, "ran")
                await self.started()
                raise RuntimeError("boom")

        with (
            mock.patch.object(firefox_live_support, "FirefoxDriver", CleanDriver),
            mock.patch.object(
                firefox_live_support, "kill_browsers_launched_under", return_value=[]
            ),
            mock.patch.object(
                live_engines, "kill_browsers_launched_under", return_value=[]
            ),
            self.assertRaisesRegex(RuntimeError, "boom"),
        ):
            FailingDebugCase("test_fails_under_debug").debug()

        self.assertEqual(["ran"], failing_cleanups)
        self.assertFalse(failing_roots[0].exists())
        self.assertIsNone(FailingDebugCase.__dict__.get("_shared_driver"))
        self.assertIsNone(FailingDebugCase.__dict__.get("_shared_runner"))

        suite_roots: list[Path] = []
        suite_cleanups: list[str] = []

        class SuiteDebugCase(firefox_live_support.FirefoxCase):
            shared_driver = True

            def _config_under(
                self, base: Path, run: int, **changes: object
            ) -> firefox_live_support.FirefoxDriverConfig:
                return cast(
                    "firefox_live_support.FirefoxDriverConfig", (base, run, changes)
                )

            async def test_fails_under_suite_debug(self) -> None:
                suite_roots.append(self.root)
                self.addCleanup(suite_cleanups.append, "ran")
                await self.started()
                raise RuntimeError("suite-boom")

        with (
            mock.patch.object(firefox_live_support, "FirefoxDriver", CleanDriver),
            mock.patch.object(live_engines, "live_engine", return_value=FakeEngine()),
            mock.patch.object(
                firefox_live_support, "kill_browsers_launched_under", return_value=[]
            ),
            mock.patch.object(
                live_engines, "kill_browsers_launched_under", return_value=[]
            ),
            mock.patch.object(live_engines, "assert_no_outside_requests"),
            self.assertRaisesRegex(RuntimeError, "suite-boom"),
        ):
            unittest.TestLoader().loadTestsFromTestCase(SuiteDebugCase).debug()

        self.assertEqual(["ran"], suite_cleanups)
        self.assertFalse(suite_roots[0].exists())
        self.assertIsNone(SuiteDebugCase.__dict__.get("_shared_driver"))
        self.assertIsNone(SuiteDebugCase.__dict__.get("_shared_runner"))

        runner = firefox_live_support._SharedRunner()

        async def slow_asyncgen():
            try:
                yield 1
            finally:
                try:
                    await asyncio.sleep(0.25)
                except asyncio.CancelledError:
                    await asyncio.sleep(0.25)

        async def prime_gen() -> object:
            gen = slow_asyncgen()
            await gen.__anext__()
            return gen

        kept = runner.run(prime_gen())
        close_started = time.monotonic()
        runner.close(drain_timeout=0.02)
        close_elapsed = time.monotonic() - close_started
        _ = kept
        self.assertLess(close_elapsed, 0.15)

    def test_running_broker_cleans_up_loop_and_thread_on_close_error(self) -> None:
        from tests.broker_test_support import RunningBroker
        from tests.in_process_broker import Broker

        class FailingCloseBroker:
            async def start(self) -> None:
                return None

            async def close(self) -> None:
                raise RuntimeError("close failed")

        running = RunningBroker(
            cast("Broker", FailingCloseBroker()),
            start_browser=False,
        )
        with self.assertRaisesRegex(RuntimeError, "close failed"), running:
            pass
        self.assertFalse(running.thread.is_alive())
        self.assertTrue(running.loop.is_closed())


if __name__ == "__main__":
    unittest.main()
