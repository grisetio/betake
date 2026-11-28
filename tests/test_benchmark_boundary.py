from __future__ import annotations

import ast
import asyncio
import dataclasses
import json
import os
import re
import subprocess
import sys
import tempfile
import tomllib
import unittest
from collections.abc import Iterator
from pathlib import Path
from typing import cast

from benchmark import binaries, handoff_viewer, isolation, trace
from benchmark.engine import builds, device, live, stream
from benchmark.engine.firefox_launch import FixtureServer
from benchmark.engine.scoring import BASELINE, CANDIDATE, REFERENCE, RESULTS_SCHEMA
from benchmark.handoff_viewer import ScriptedViewer
from benchmark.synthetic_identity import SYNTHETIC_IDENTITY_RECORD
from betake import firefox_driver
from betake.adapter.firefox import RELEASE_LINE_ENV, RELEASE_TAG, ReleaseLine
from betake.diagnostics import DiagnosticStage
from betake.driver import (
    DriverPoint,
    PathPoint,
    PointerButton,
    PointerMove,
    PointerPath,
    PointerPress,
)
from betake.firefox_identity import firefox_presentation
from betake.registry import HANDOFF_PERSON_ACTIVE_SECONDS
from tests import live_engines, presented_device_case
from tests.fake_binaries import RECORD_ENV, issued, launched, write_fake_binaries
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY
from tests.presented_device import MOVE_INTERVAL_SECONDS, MOVE_POINTS
from tests.test_benchmark_engine import StreamView
from tests.test_presented_device import report

REPOSITORY = Path(__file__).resolve().parents[1]
BENCHMARK = REPOSITORY / "benchmark"
PACKAGE = "betake"
SUPPORT = "tests"
IMPORTERS = frozenset({"__import__", "import_module"})
BROKER_VARIABLES = REPOSITORY / "crates/betake-installation/src/environment.rs"
BROKER_ENGINES = REPOSITORY / "crates/betake-installation/src/settings.rs"
CLIENT = REPOSITORY / "crates/betake-client/src/client.rs"
VIEWER_MESSAGES = REPOSITORY / "fixtures/core/handoff/messages.json"
PARSED_TYPES = frozenset({"move", "down", "up", "moves"})
WRITE_VARIABLE = "BETAKE_WRITE_ENGINE_LAUNCH"
EME_PREF = "media.eme.enabled"
TEST_SUPPORT = {
    "benchmark/engine/device.py": {"tests.presented_device"},
    "benchmark/engine/live.py": {"tests.live_gate", "tests.outside_requests"},
}
BETAKE_FREE_HARNESSES = ("benchmark", "benchmark.engine", "benchmark.viewbench")
WITHOUT_BETAKE = (
    "import runpy, sys\n"
    "sys.modules['betake'] = None\n"
    "sys.argv = sys.argv[1:]\n"
    "runpy.run_module(sys.argv[0], run_name='__main__')\n"
)
BETAKE_BLOCKED = (
    "import importlib.abc, json, os, sys\n"
    "class Blocked(importlib.abc.MetaPathFinder):\n"
    "    def find_spec(self, name, path=None, target=None):\n"
    "        if name.split('.', 1)[0] == 'betake':\n"
    "            raise ModuleNotFoundError(f'{name} is blocked', name=name)\n"
    "sys.meta_path.insert(0, Blocked())\n"
    "import benchmark.engine.device as device\n"
    "import benchmark.engine.live as live\n"
    "measured = {'at': '-', 'load_average': [0.0] * 3, 'displays_asleep': False,"
    " 'waited_seconds': 0.0}\n"
    "def told(_runner, _build, runs):\n"
    "    for found in (runs.static, runs.dynamic, runs.headers, runs.detect):\n"
    "        found.append({})\n"
    "class Page(live.FixtureServer):\n"
    "    def __enter__(self):\n"
    "        shown = super().__enter__()\n"
    "        for name, body in ((device.IDLE_REPORT, {'now': 0.0}),"
    " (device.MOVED_REPORT, {}), (device.PRESSING_REPORT, {}),"
    " (device.RELEASED_REPORT, {}),"
    " (device.DEVICE_REPORT, json.loads(os.environ['DEVICE_REPORT']))):\n"
    "            shown.reports[name].append(body)\n"
    "        return shown\n"
    "started = live.run\n"
    "def invoked(builds, out, argv, **options):\n"
    "    print(json.dumps({role: build.engine.value for role, build in builds.items()}))\n"
    "    return started(builds, out, argv, **options)\n"
    "live.run = invoked\n"
    "live.measured_conditions = lambda _limit: dict(measured)\n"
    "live.Runner.efficiency = lambda _runner, _work: None\n"
    "live.Runner.undriven_tells = told\n"
    "live.Runner.driven_tells = told\n"
    "live.FixtureServer = Page\n"
    "device.read_displays_asleep = lambda: False\n"
    "from benchmark.engine.__main__ import main\n"
    "code = main(sys.argv[1:])\n"
    "results = json.loads(open(sys.argv[-1]).read())\n"
    "print(json.dumps(results['tells']['candidate']['consistency']))\n"
    "print(json.dumps(sorted(m for m in sys.modules if m.startswith(('betake', 'tests.live')))))\n"
    "sys.exit(code)\n"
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


def without_betake(*argv: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-c", WITHOUT_BETAKE, *argv],
        cwd=REPOSITORY,
        env={
            name: value
            for name, value in os.environ.items()
            if not name.startswith("BETAKE_")
        },
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )


def fake_build(directory: Path, manifest: object | None) -> Path:
    app = directory / "Nightly.app"
    (app / builds.EXECUTABLE_IN_APP).parent.mkdir(parents=True)
    (app / builds.EXECUTABLE_IN_APP).write_text("")
    (app / builds.APPLICATION_INI_IN_APP).parent.mkdir(parents=True, exist_ok=True)
    (app / builds.APPLICATION_INI_IN_APP).write_text(
        "[App]\nVersion=159.0\nBuildID=20261102114232\n"
    )
    if manifest is not None:
        (app / builds.PATCH_MANIFEST_IN_APP).parent.mkdir(parents=True, exist_ok=True)
        (app / builds.PATCH_MANIFEST_IN_APP).write_text(json.dumps(manifest))
    return directory


def rust_variables() -> frozenset[str]:
    return frozenset(
        re.findall(r'=> "([A-Z_]+)"', BROKER_VARIABLES.read_text(encoding="utf-8"))
    )


def point(message: dict[str, object]) -> dict[str, float]:
    return {
        "x": float(cast("float", message["x"])),
        "y": float(cast("float", message["y"])),
    }


def viewer_input(message: dict[str, object]) -> dict[str, object]:
    kind = message["type"]
    if kind == "move":
        return {"kind": "pointer_move", "point": point(message)}
    if kind in ("down", "up"):
        return {
            "kind": "pointer_press",
            "point": point(message),
            "button": message.get("button", PointerButton.LEFT.value),
            "pressed": kind == "down",
            "clicks": message.get("clicks", 1),
        }
    points = cast("list[dict[str, object]]", message["points"])
    return {
        "kind": "pointer_path",
        "points": [
            {"point": point(entry), "at_ms": float(cast("float", entry["t"]))}
            for entry in points
        ],
    }


def forwarded(event: object) -> dict[str, object]:
    if isinstance(event, PointerMove):
        return {"kind": "pointer_move", "point": dataclasses.asdict(event.point)}
    if isinstance(event, PointerPress):
        return {
            "kind": "pointer_press",
            "point": dataclasses.asdict(event.point),
            "button": event.button.value,
            "pressed": event.pressed,
            "clicks": event.clicks,
        }
    assert isinstance(event, PointerPath), event
    return {
        "kind": "pointer_path",
        "points": [
            {"point": dataclasses.asdict(entry.point), "at_ms": float(entry.at_ms)}
            for entry in event.points
        ],
    }


def parsed_vectors() -> list[tuple[dict[str, object], object]]:
    vectors = json.loads(VIEWER_MESSAGES.read_text(encoding="utf-8"))["parse"]
    parsed = []
    for vector in vectors:
        try:
            payload = json.loads(vector.get("payload", ""))
        except ValueError:
            continue
        if (
            isinstance(payload, dict)
            and isinstance(payload.get("type"), str)
            and payload["type"] in PARSED_TYPES
            and isinstance(vector["input"], dict)
            and "forward" in vector["input"]
        ):
            parsed.append((payload, vector["input"]["forward"]))
    return parsed


class SentMessages:
    def __init__(self) -> None:
        self.sent: list[dict[str, object]] = []

    def send(self, message: dict[str, object]) -> None:
        self.sent.append(message)


class ForwardedInputs:
    def __init__(self) -> None:
        self.forwarded: list[object] = []

    async def forward_input(self, _tab: str, event: object) -> None:
        self.forwarded.append(event)


def identity_case_input() -> list[object]:
    driver = ForwardedInputs()
    case = cast("presented_device_case.PresentedDeviceCase", None)
    asyncio.run(presented_device_case.PresentedDeviceCase.move(case, driver, "tab"))
    asyncio.run(presented_device_case.PresentedDeviceCase.press(case, driver, "tab"))
    return driver.forwarded


class IsolationTests(unittest.TestCase):
    def test_no_benchmark_module_imports_betake(self) -> None:
        self.assertEqual({}, importers_of(PACKAGE))

    def test_only_the_engine_benchmark_leans_on_test_support(self) -> None:
        self.assertEqual(TEST_SUPPORT, importers_of(SUPPORT))

    def test_every_harness_starts_without_betake(self) -> None:
        for harness in BETAKE_FREE_HARNESSES:
            with self.subTest(harness=harness):
                started = without_betake(harness, "--help")
                self.assertEqual(0, started.returncode, started.stderr)
                self.assertIn(f"python -m {harness}", started.stdout)

    def test_the_engine_benchmark_runs_its_default_metrics_with_betake_blocked(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            candidate = fake_build(root / "patched", {"format": 1, "patches": []})
            baseline = fake_build(root / "signed", None)
            pages = FixtureServer()
            self.enterContext(pages)
            view = StreamView(pages, viewers=1)
            self.addCleanup(view.close)
            chosen = write_fake_binaries(
                root,
                {"handoff": {"status": "succeeded", "result": {"link": view.link}}},
            )
            started = subprocess.run(
                [
                    sys.executable,
                    "-c",
                    BETAKE_BLOCKED,
                    "run",
                    "--build",
                    str(candidate),
                    "--baseline",
                    str(baseline),
                    "--tell-runs",
                    "1",
                    "--quiet-limit",
                    "0",
                    "--out",
                    str(root / "run.json"),
                ],
                cwd=REPOSITORY,
                env={
                    **{
                        name: value
                        for name, value in os.environ.items()
                        if not name.startswith("BETAKE_")
                    },
                    binaries.CLI_ENV: str(chosen.cli),
                    binaries.BROKER_ENV: str(chosen.broker),
                    RECORD_ENV: str(root),
                    "DEVICE_REPORT": json.dumps(report()),
                },
                capture_output=True,
                text=True,
                timeout=120,
                check=False,
            )
            self.assertEqual(0, started.returncode, started.stderr)
            identity = launched(root)["files"]["BETAKE_MACHINE_IDENTITY"]
            sent = [entry["argv"] for entry in issued(root)]
        self.assertEqual(
            [
                f"results: {root / 'run.json'}",
                json.dumps(
                    {
                        CANDIDATE: builds.Engine.FIREFOX_PATCHED.value,
                        BASELINE: builds.Engine.FIREFOX_SIGNED.value,
                        REFERENCE: builds.Engine.FIREFOX_SIGNED.value,
                    }
                ),
                f"tells 1/1: {REFERENCE}",
                f"tells 1/1: {CANDIDATE}",
                f"identity consistency: {CANDIDATE}",
                json.dumps(
                    device.identity_failures(
                        device.DeviceSample(report(), 0.0, False),
                        device.IDENTITY_REFRESH_RATE,
                    )
                ),
                "[]",
            ],
            started.stdout.splitlines(),
        )
        self.assertEqual(device.IDENTITY_RECORD, identity)
        self.assertEqual(
            [
                ["tab", "list"],
                ["open", device.DEVICE_PAGE, "--json"],
                ["handoff", device.DEVICE_REASON, "--json"],
            ],
            [[word.rpartition("/")[2] for word in argv] for argv in sent],
        )
        self.assertEqual(
            [
                *(["moves"] * len(MOVE_POINTS)),
                *("move", "down", "move", "up"),
            ],
            [message["type"] for message in view.received[0]],
        )

    def test_the_engine_benchmark_scores_a_recorded_run_without_betake(self) -> None:
        records = [
            {
                "role": role,
                "round": 0,
                "metric": "memory_1",
                "value": 790.0,
                "conditions": {"displays_asleep": True, "load_average": [1.0] * 3},
            }
            for role in (CANDIDATE, BASELINE)
        ]
        with tempfile.TemporaryDirectory() as directory:
            results = Path(directory) / "run.json"
            results.write_text(
                json.dumps(
                    {
                        "schema": RESULTS_SCHEMA,
                        "builds": {},
                        "records": records,
                        "tells": {},
                        "gate": None,
                    }
                )
            )
            scored = without_betake(
                "benchmark.engine", "score", "--results", str(results)
            )
        self.assertEqual(0, scored.returncode, scored.stderr)
        self.assertIn("memory_1", scored.stdout)


class ParityTests(unittest.TestCase):
    def test_the_launch_names_are_the_broker_s(self) -> None:
        self.assertLessEqual(
            {
                isolation.ADDON_PATHS_ENV,
                isolation.BROKER_ENGINE_ENV,
                isolation.BROWSER_DIR_ENV,
                isolation.DISABLE_ADDONS_ENV,
                isolation.FIREFOX_PREFS_ENV,
                isolation.MACHINE_IDENTITY_ENV,
                isolation.PHISHING_LIST_ENV,
                isolation.REFUSE_NONLOCAL_CONNECTIONS_ENV,
                isolation.SERVE_VIEW_ON_LOOPBACK_ENV,
            },
            rust_variables(),
        )
        self.assertIn(
            f'SESSION_VARIABLE: &str = "{isolation.SESSION_ENV}";',
            CLIENT.read_text(encoding="utf-8"),
        )
        self.assertIn(
            f'Self::FirefoxPatched => "{isolation.PATCHED_ENGINE}",',
            BROKER_ENGINES.read_text(encoding="utf-8"),
        )

    def test_the_viewer_messages_are_read_as_the_broker_reads_them(self) -> None:
        vectors = parsed_vectors()

        self.assertEqual(PARSED_TYPES, {payload["type"] for payload, _ in vectors})
        for payload, expected in vectors:
            with self.subTest(payload=payload):
                self.assertEqual(expected, viewer_input(payload))

    def test_the_engines_and_their_browser_variables_are_the_live_suite_s(
        self,
    ) -> None:
        self.assertEqual(
            {
                engine.value: name
                for engine, name in live_engines.BROWSER_DIR_ENVS.items()
            },
            {engine.value: name for engine, name in builds.BROWSER_DIR_ENVS.items()},
        )
        self.assertEqual(
            {engine.name: engine.value for engine in live_engines.Engine},
            {engine.name: engine.value for engine in builds.Engine},
        )
        self.assertEqual(live_engines.LIVE_PATTERN, live.LIVE_PATTERN)

    def test_a_stream_click_is_the_input_the_in_process_benchmark_sent(
        self,
    ) -> None:
        viewer = SentMessages()
        stream.click_pad(cast("ScriptedViewer", viewer))
        pad = DriverPoint(550, 400)
        self.assertEqual(
            [
                forwarded(event)
                for event in (
                    PointerMove(pad),
                    PointerPress(pad, PointerButton.LEFT, True),
                    PointerPress(pad, PointerButton.LEFT, False),
                )
            ],
            [viewer_input(message) for message in viewer.sent],
        )

    def test_the_device_input_is_the_input_the_identity_case_sent(self) -> None:
        viewer = SentMessages()
        device.move(cast("ScriptedViewer", viewer))
        device.press(cast("ScriptedViewer", viewer))
        sent = [viewer_input(message) for message in viewer.sent]
        self.assertEqual(
            [
                forwarded(
                    PointerPath(
                        (
                            PathPoint(
                                DriverPoint(*at),
                                index * (MOVE_INTERVAL_SECONDS * 1000),
                            ),
                        )
                    )
                )
                for index, at in enumerate(MOVE_POINTS)
            ],
            sent[: len(MOVE_POINTS)],
        )
        self.assertEqual(
            [forwarded(event) for event in identity_case_input()],
            [
                *(forwarded(PointerMove(DriverPoint(*at))) for at in MOVE_POINTS),
                *sent[len(MOVE_POINTS) :],
            ],
        )

    def test_the_binary_names_are_the_project_s_binaries(self) -> None:
        broker = REPOSITORY / "crates" / binaries.BROKER_NAME
        cli = tomllib.loads(
            (REPOSITORY / "crates" / "betake-cli" / "Cargo.toml").read_text("utf-8")
        )
        self.assertEqual(
            binaries.BROKER_NAME,
            tomllib.loads((broker / "Cargo.toml").read_text("utf-8"))["package"][
                "name"
            ],
        )
        self.assertTrue((broker / "src" / "main.rs").is_file())
        self.assertIn(binaries.CLI_NAME, {target["name"] for target in cli["bin"]})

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
                RELEASE_TAG.pattern,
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
