from __future__ import annotations

import contextlib
import inspect
import io
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

from tests.live_engines import (
    BROWSER_DIR_ENVS,
    BROWSER_OUTPUT_ENV,
    DEFAULT_ENGINE,
    ENGINE_DRIVERS,
    ENGINE_ENV,
    LIVE_PATTERN,
    LIVE_SUITE_ENV,
    TESTS_DIR,
    Engine,
    EngineNeutral,
    EngineSpecific,
    LiveEngineCase,
    LiveEngineSetupError,
    PublicTarget,
    browser_output_dir,
    declaration_of,
    live_engine,
    live_modules,
    skip_reason,
)
from tests.live_gate import EngineResult, GateOutcome, GateResult, gate_engine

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
                if not isinstance(declaration := declaration_of(case), EngineSpecific)
                or engine in declaration.engines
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


if __name__ == "__main__":
    unittest.main()
