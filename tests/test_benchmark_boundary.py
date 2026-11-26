from __future__ import annotations

import ast
import dataclasses
import json
import os
import subprocess
import sys
import tempfile
import tomllib
import unittest
from collections.abc import Iterator
from pathlib import Path

from benchmark import binaries, handoff_viewer, isolation, trace
from benchmark.engine import builds
from benchmark.synthetic_identity import SYNTHETIC_IDENTITY_RECORD
from betake import firefox_driver, installation
from betake.diagnostics import DiagnosticStage
from betake.firefox_identity import firefox_presentation
from betake.firefox_releases import RELEASE_LINE_ENV, ReleaseLine
from betake.registry import HANDOFF_PERSON_ACTIVE_SECONDS
from betake.session import SESSION_ENVIRONMENT_VARIABLE
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY

REPOSITORY = Path(__file__).resolve().parents[1]
BENCHMARK = REPOSITORY / "benchmark"
PACKAGE = "betake"
SUPPORT = "tests"
IMPORTERS = frozenset({"__import__", "import_module"})
WRITE_VARIABLE = "BETAKE_WRITE_ENGINE_LAUNCH"
EME_PREF = "media.eme.enabled"
IN_PROCESS = {
    "benchmark/engine/stream.py": (
        "the stream metric times the driver's own frames and forwarded input, "
        "which no command returns; it moves when the Firefox adapter runs as a "
        "process the benchmark can speak to"
    ),
}
TEST_SUPPORT = {
    "benchmark/engine/__main__.py": {"tests.live_engines"},
    "benchmark/engine/builds.py": {"tests.live_engines"},
    "benchmark/engine/extract.py": {"tests.firefox_lines"},
    "benchmark/engine/live.py": {
        "tests.firefox_build_support",
        "tests.firefox_lines",
        "tests.live_engines",
        "tests.live_gate",
    },
    "benchmark/engine/stream.py": {
        "tests.firefox_build_support",
        "tests.live_engines",
        "tests.machine_identity_fixtures",
    },
}
BETAKE_FREE_HARNESSES = ("benchmark", "benchmark.viewbench")
STARTS_WITHOUT_BETAKE = (
    "import runpy, sys\n"
    "sys.modules['betake'] = None\n"
    "sys.argv = [sys.argv[1], '--help']\n"
    "runpy.run_module(sys.argv[0], run_name='__main__')\n"
)


def imported(tree: ast.AST) -> Iterator[str]:
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            yield from (alias.name for alias in node.names)
        elif isinstance(node, ast.ImportFrom) and node.level == 0 and node.module:
            yield node.module
        elif isinstance(node, ast.Call):
            called = node.func
            name = (
                called.id
                if isinstance(called, ast.Name)
                else called.attr
                if isinstance(called, ast.Attribute)
                else None
            )
            if name in IMPORTERS and node.args:
                first = node.args[0]
                if isinstance(first, ast.Constant) and isinstance(first.value, str):
                    yield first.value


def importers_of(package: str) -> dict[str, set[str]]:
    found: dict[str, set[str]] = {}
    for path in sorted(BENCHMARK.rglob("*.py")):
        modules = {
            module
            for module in imported(ast.parse(path.read_text(encoding="utf-8")))
            if module.split(".", 1)[0] == package
        }
        if modules:
            found[path.relative_to(REPOSITORY).as_posix()] = modules
    return found


def launch_identity_from_the_driver() -> dict[str, object]:
    identity = dataclasses.replace(SYNTHETIC_IDENTITY, refresh_rate=builds.REFRESH_RATE)
    presentation = firefox_presentation(identity)
    return {
        "variables": {
            **firefox_driver.PATCH_GATES,
            **presentation.patch_gates,
            **presentation.environment,
        },
        "prefs": {
            **presentation.prefs,
            EME_PREF: firefox_driver.DRIVER_PREFS[EME_PREF],
            firefox_driver.GPU_PROCESS_PREF: firefox_driver.DRIVER_PREFS[
                firefox_driver.GPU_PROCESS_PREF
            ],
        },
    }


def recorded(document: object) -> str:
    return json.dumps(document, indent=2, sort_keys=True) + "\n"


class IsolationTests(unittest.TestCase):
    def test_only_the_listed_benchmark_modules_import_betake(self) -> None:
        self.assertEqual(sorted(IN_PROCESS), sorted(importers_of(PACKAGE)))

    def test_only_the_engine_benchmark_leans_on_test_support(self) -> None:
        self.assertEqual(TEST_SUPPORT, importers_of(SUPPORT))

    def test_the_agent_and_view_harnesses_start_without_betake(self) -> None:
        environment = {
            name: value
            for name, value in os.environ.items()
            if not name.startswith("BETAKE_")
        }
        for harness in BETAKE_FREE_HARNESSES:
            with self.subTest(harness=harness):
                started = subprocess.run(
                    [sys.executable, "-c", STARTS_WITHOUT_BETAKE, harness],
                    cwd=REPOSITORY,
                    env=environment,
                    capture_output=True,
                    text=True,
                    timeout=120,
                    check=False,
                )
                self.assertEqual(0, started.returncode, started.stderr)
                self.assertIn(f"python -m {harness}", started.stdout)


class ParityTests(unittest.TestCase):
    def test_the_launch_names_are_the_broker_s(self) -> None:
        self.assertEqual(
            (
                installation.ADDON_PATHS_ENV,
                installation.BROKER_ENGINE_ENV,
                installation.BROWSER_DIR_ENVS[
                    installation.BrokerEngine.FIREFOX_PATCHED
                ],
                installation.DISABLE_ADDONS_ENV,
                installation.FIREFOX_PREFS_ENV,
                installation.MACHINE_IDENTITY_ENV,
                installation.PHISHING_LIST_ENV,
                installation.REFUSE_NONLOCAL_CONNECTIONS_ENV,
                installation.SERVE_VIEW_ON_LOOPBACK_ENV,
                SESSION_ENVIRONMENT_VARIABLE,
                installation.BrokerEngine.FIREFOX_PATCHED.value,
            ),
            (
                isolation.ADDON_PATHS_ENV,
                isolation.BROKER_ENGINE_ENV,
                isolation.BROWSER_DIR_ENV,
                isolation.DISABLE_ADDONS_ENV,
                isolation.FIREFOX_PREFS_ENV,
                isolation.MACHINE_IDENTITY_ENV,
                isolation.PHISHING_LIST_ENV,
                isolation.REFUSE_NONLOCAL_CONNECTIONS_ENV,
                isolation.SERVE_VIEW_ON_LOOPBACK_ENV,
                isolation.SESSION_ENV,
                isolation.PATCHED_ENGINE,
            ),
        )

    def test_the_binary_names_are_the_project_s_entry_points(self) -> None:
        project = tomllib.loads((REPOSITORY / "pyproject.toml").read_text("utf-8"))
        self.assertLessEqual(
            {binaries.CLI_NAME, binaries.BROKER_NAME},
            set(project["project"]["scripts"]),
        )

    def test_a_refused_target_and_a_person_s_active_time_are_the_broker_s(
        self,
    ) -> None:
        self.assertEqual(
            {DiagnosticStage.TARGET_VALIDATION.value}, set(trace.REFUSAL_STAGES)
        )
        self.assertEqual(
            HANDOFF_PERSON_ACTIVE_SECONDS, handoff_viewer.PERSON_ACTIVE_SECONDS
        )

    def test_the_identities_are_the_ones_the_broker_reads(self) -> None:
        self.assertEqual(
            json.dumps(SYNTHETIC_IDENTITY.record()),
            json.dumps(SYNTHETIC_IDENTITY_RECORD),
        )
        self.assertEqual(
            json.dumps(
                dataclasses.replace(
                    SYNTHETIC_IDENTITY, refresh_rate=builds.REFRESH_RATE
                ).record()
            ),
            json.dumps(builds.identity_record()),
        )

    def test_a_build_is_found_and_read_as_the_driver_does(self) -> None:
        self.assertEqual(
            (
                firefox_driver.PLATFORM.executable,
                firefox_driver.PLATFORM.pattern,
                firefox_driver.APPLICATION_INI_IN_APP,
                firefox_driver.PATCH_MANIFEST_IN_APP,
            ),
            (
                builds.EXECUTABLE_IN_APP,
                builds.APP_PATTERN,
                builds.APPLICATION_INI_IN_APP,
                builds.PATCH_MANIFEST_IN_APP,
            ),
        )
        with tempfile.TemporaryDirectory() as directory:
            browser_dir = Path(directory).resolve()
            app = browser_dir / "Nightly.app"
            (app / builds.EXECUTABLE_IN_APP).parent.mkdir(parents=True)
            (app / builds.EXECUTABLE_IN_APP).write_text("")
            (app / builds.APPLICATION_INI_IN_APP).parent.mkdir(
                parents=True, exist_ok=True
            )
            (app / builds.APPLICATION_INI_IN_APP).write_text(
                "[App]\nVersion=159.0\nBuildID=20261102114232\n%not=interpolated\n"
            )
            self.assertEqual(
                firefox_driver.find_app(browser_dir), builds.find_app(browser_dir)
            )
            self.assertEqual(firefox_driver.find_app(app), builds.find_app(app))
            self.assertEqual(
                dataclasses.astuple(firefox_driver.read_release(app)),
                dataclasses.astuple(builds.read_release(app)),
            )
            (browser_dir / "Other.app" / builds.EXECUTABLE_IN_APP).parent.mkdir(
                parents=True
            )
            (browser_dir / "Other.app" / builds.EXECUTABLE_IN_APP).write_text("")
            with self.assertRaises(builds.BenchmarkError):
                builds.find_app(browser_dir)

    def test_a_build_s_release_line_is_the_one_the_broker_checks_it_against(
        self,
    ) -> None:
        self.assertEqual(
            (
                installation.RELEASE_TAG.pattern,
                RELEASE_LINE_ENV,
                {line.name: line.value for line in ReleaseLine},
            ),
            (
                builds.RELEASE_TAG.pattern,
                isolation.RELEASE_LINE_ENV,
                {line.name: line.value for line in builds.ReleaseLine},
            ),
        )

    def test_undriven_launches_present_what_the_driver_presents(self) -> None:
        current = recorded(launch_identity_from_the_driver())
        if os.environ.get(WRITE_VARIABLE) == "1":
            builds.LAUNCH_IDENTITY_PATH.parent.mkdir(parents=True, exist_ok=True)
            builds.LAUNCH_IDENTITY_PATH.write_text(current, encoding="utf-8")
        self.assertEqual(
            current,
            builds.LAUNCH_IDENTITY_PATH.read_text(encoding="utf-8"),
            f"run this test with {WRITE_VARIABLE}=1 to record the driver's launch",
        )


if __name__ == "__main__":
    unittest.main()
