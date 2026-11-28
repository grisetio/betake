from __future__ import annotations

import ast
import json
import os
import re
import subprocess
import sys
import tomllib
import unittest
from collections.abc import Iterator
from pathlib import Path
from typing import cast

from benchmark import binaries, handoff_viewer, isolation, trace
from benchmark.synthetic_identity import SYNTHETIC_IDENTITY_RECORD
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY

REPOSITORY = Path(__file__).resolve().parents[1]
BENCHMARK = REPOSITORY / "benchmark"
SUPPORT = "tests"
IMPORTERS = frozenset({"__import__", "import_module"})
LEFT_BUTTON = "left"
BROKER_VARIABLES = REPOSITORY / "crates/betake-installation/src/environment.rs"
BROKER_ENGINES = REPOSITORY / "crates/betake-installation/src/settings.rs"
CLIENT = REPOSITORY / "crates/betake-client/src/client.rs"
VIEWER_MESSAGES = REPOSITORY / "fixtures/core/handoff/messages.json"
PARSED_TYPES = frozenset({"move", "down", "up", "moves"})
CUSTODY = REPOSITORY / "crates/betake-core/src/handoff_machine/custody.rs"
PROTOCOL_TYPES = REPOSITORY / "crates/betake-adapter-protocol/src/types.rs"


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
            "button": message.get("button", LEFT_BUTTON),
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


class HarnessTests(unittest.TestCase):
    def test_no_benchmark_module_imports_tests(self) -> None:
        self.assertEqual({}, importers_of(SUPPORT))

    def test_the_harness_starts_with_no_betake_variable_set(self) -> None:
        started = subprocess.run(
            [sys.executable, "-m", "benchmark", "--help"],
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
        self.assertEqual(0, started.returncode, started.stderr)
        self.assertIn("python -m benchmark", started.stdout)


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
                isolation.RELEASE_LINE_ENV,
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
        stages = re.findall(
            r'TargetValidation = "([a-z_]+)"', PROTOCOL_TYPES.read_text("utf-8")
        )
        active = re.findall(
            r"const PERSON_ACTIVE_SECONDS: u16 = (\d+);", CUSTODY.read_text("utf-8")
        )
        self.assertEqual(set(stages), set(trace.REFUSAL_STAGES))
        self.assertEqual([handoff_viewer.PERSON_ACTIVE_SECONDS], [float(active[0])])

    def test_the_identity_is_the_one_the_broker_reads(self) -> None:
        self.assertEqual(
            json.dumps(SYNTHETIC_IDENTITY),
            json.dumps(SYNTHETIC_IDENTITY_RECORD),
        )


if __name__ == "__main__":
    unittest.main()
