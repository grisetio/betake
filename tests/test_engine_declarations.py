from __future__ import annotations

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
from typing import Final
from unittest import mock

from tests.live_engines import (
    BROWSER_DIR_ENVS,
    BROWSER_OUTPUT_ENV,
    DEFAULT_ENGINE,
    ENGINE_DRIVERS,
    ENGINE_ENV,
    FIREFOX_BUILDS,
    LIVE_ALTERNATIVES,
    LIVE_DISPLAY_AWAKE,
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
    Platform,
    PlatformSpecific,
    PublicTarget,
    alternative_to,
    browser_output_dir,
    declaration_of,
    display_awake_only,
    firefox_config,
    live_engine,
    live_modules,
    platform_skip_reason,
    platform_specific,
    platforms_of,
    quarantined,
    skip_reason,
)
from tests.live_firefox_adapter import firefox_config_from, live_adapter_config
from tests.live_gate import (
    EngineResult,
    GateOutcome,
    GateResult,
    QuarantineCheck,
    Unread,
    check_quarantines,
    declared_quarantines,
    gate_engine,
    print_result,
    read_issue_state,
    verdict,
)
from tests.test_installation import make_patched_build

ISSUE_REFERENCE = re.compile(r"#\d+")
LIVE_ENVIRONMENT = (
    LIVE_SUITE_ENV,
    ENGINE_ENV,
    BROWSER_OUTPUT_ENV,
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
            self.assertEqual(fields["idle_stop_seconds"], 7.5)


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
        gate = EngineResult(Engine.FIREFOX_PATCHED, result.outcomes)
        self.assertFalse(gate.passed_gate)
        self.assertEqual(
            [("failed", "part='wrong'"), ("error", "part='broken'")],
            [
                (entry.outcome, entry.test.rsplit("(", 1)[1].rstrip(")"))
                for entry in gate.problems
            ],
        )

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
                    self.assertEqual(
                        [("failed", issue), ("error", issue)],
                        [(entry.outcome, entry.quarantine) for entry in failed],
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
                            GateOutcome(**json.loads(json.dumps(asdict(entry))))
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


if __name__ == "__main__":
    unittest.main()
