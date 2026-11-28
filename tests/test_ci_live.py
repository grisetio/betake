from __future__ import annotations

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

from tests.addon_support import CONSENT_O_MATIC_PATH_ENV, UBLOCK_PATH_ENV
from tests.broker_client import CLI_ENV
from tests.firefox_build_support import MOZILLA_APP_ENV
from tests.live import CALLER_VARIABLES, gate_arguments, gate_environment
from tests.live_adapter import ADAPTER_BIN_ENV
from tests.live_engines import (
    ADAPTER_COMMAND_ENV,
    BROKER_BIN_ENV,
    BROWSER_DIR_ENVS,
    BROWSER_OUTPUT_ENV,
    DEFAULT_ENGINE,
    ENGINE_ENV,
    LIVE_SUITE_ENV,
    Engine,
)
from tests.live_gate import (
    LIVE_WORKERS_ENV,
    EngineResult,
    GateOutcome,
    QuarantineCheck,
    verdict,
)

REPOSITORY_ROOT = Path(__file__).resolve().parents[1]

BROKER_VARIABLES = {
    "BETAKE_DATA_DIR": "/home/user/.local/share/betake",
    "BETAKE_RUNTIME_DIR": "/run/betake",
    "BETAKE_SOCKET_PATH": "/run/betake/broker.sock",
    "BETAKE_SESSION": "session",
    "BETAKE_ADDON_PATHS": "/addons/ublock",
    "BETAKE_UBLOCK_PHISHING_LIST": "/lists/phishing.txt",
    "BETAKE_TAILNET_HELPER": "/bin/betake-tailnet",
    ENGINE_ENV: Engine.FIREFOX_SIGNED.value,
    LIVE_SUITE_ENV: "1",
}
PASSED = GateOutcome("a", "passed")
NO_QUARANTINES = QuarantineCheck(closed={}, unread={})


class GateEnvironmentTests(unittest.TestCase):
    def test_only_the_paths_a_caller_gives_the_gate_survive(self) -> None:
        given = {
            **{name: f"/given/{name}" for name in CALLER_VARIABLES},
            "PATH": "/bin",
            "HOME": "/home/user",
        }
        self.assertEqual(given, gate_environment({**given, **BROKER_VARIABLES}))

    def test_cli_broker_and_adapter_override_variables_survive(self) -> None:
        overrides = {
            CLI_ENV: "/bin/betake",
            BROKER_BIN_ENV: "/bin/betake-broker",
            ADAPTER_BIN_ENV: "/bin/betake-firefox-adapter",
            ADAPTER_COMMAND_ENV: '["/bin/betake-firefox-adapter"]',
        }
        self.assertEqual(overrides, gate_environment({**overrides, **BROKER_VARIABLES}))

    def test_the_caller_names_browsers_add_ons_mozilla_and_output(self) -> None:
        self.assertEqual(
            {
                *BROWSER_DIR_ENVS.values(),
                UBLOCK_PATH_ENV,
                CONSENT_O_MATIC_PATH_ENV,
                MOZILLA_APP_ENV,
                BROWSER_OUTPUT_ENV,
                LIVE_WORKERS_ENV,
            },
            CALLER_VARIABLES,
        )


class GateArgumentTests(unittest.TestCase):
    def test_without_an_engine_the_default_engine_runs(self) -> None:
        self.assertEqual([DEFAULT_ENGINE.value], gate_arguments([]))
        self.assertEqual(
            [DEFAULT_ENGINE.value, "--pattern", "test_live_smoke.py"],
            gate_arguments(["--pattern", "test_live_smoke.py"]),
        )

    def test_named_engines_pass_through(self) -> None:
        named = [Engine.FIREFOX_SIGNED.value, "--pattern", "test_live_smoke.py"]
        self.assertEqual(named, gate_arguments(named))


class VerdictTests(unittest.TestCase):
    def test_the_last_line_names_the_engines_that_passed_or_failed(self) -> None:
        patched = EngineResult(Engine.FIREFOX_PATCHED, [PASSED])
        signed = EngineResult(Engine.FIREFOX_SIGNED, [GateOutcome("b", "failed")])
        self.assertEqual(
            "live gate passed: firefox-patched", verdict([patched], NO_QUARANTINES)
        )
        self.assertEqual(
            "live gate failed: firefox-signed",
            verdict([patched, signed], NO_QUARANTINES),
        )
        closed = QuarantineCheck(closed={528: ["a"]}, unread={})
        self.assertEqual(
            "live gate failed: closed quarantines", verdict([patched], closed)
        )


class EntryPointTests(unittest.TestCase):
    def test_a_run_without_its_browser_fails_by_status_and_last_line(self) -> None:
        bash = shutil.which("bash")
        assert bash is not None
        environment = {
            name: value
            for name, value in os.environ.items()
            if name not in BROWSER_DIR_ENVS.values()
        }
        completed = subprocess.run(
            [
                bash,
                str(REPOSITORY_ROOT / "ci" / "live"),
                "--pattern",
                "test_live_smoke.py",
            ],
            env={**environment, **BROKER_VARIABLES},
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
            check=False,
        )
        self.assertEqual(
            (1, f"live gate failed: {DEFAULT_ENGINE.value}"),
            (completed.returncode, completed.stdout.splitlines()[-1]),
        )

    def test_one_cargo_build_makes_the_unset_binaries_and_the_broker_adapter(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            calls = directory / "calls"
            for name, script in (
                ("cargo", f'echo "cargo $*" >> {calls}'),
                (
                    "python",
                    (
                        f'echo "python $BETAKE_BIN $BETAKE_BROKER_BIN '
                        f'$BETAKE_FIREFOX_ADAPTER_BIN" >> {calls}'
                    ),
                ),
            ):
                program = directory / name
                program.write_text(f"#!/bin/sh\n{script}\n")
                program.chmod(0o755)
            inherited = {
                name: value
                for name, value in os.environ.items()
                if name not in {CLI_ENV, BROKER_BIN_ENV}
            }
            subprocess.run(
                ["bash", str(REPOSITORY_ROOT / "ci" / "live")],
                env={
                    **inherited,
                    "PATH": f"{directory}{os.pathsep}{os.environ['PATH']}",
                    "CARGO_TARGET_DIR": str(directory / "target"),
                    ADAPTER_BIN_ENV: "/bin/adapter",
                },
                check=True,
            )
            debug = directory / "target" / "debug"
            self.assertEqual(
                [
                    (
                        "cargo build --quiet --locked --bin betake --bin betake-broker "
                        "--bin betake-firefox-adapter"
                    ),
                    f"python {debug}/betake {debug}/betake-broker /bin/adapter",
                ],
                calls.read_text().splitlines(),
            )


if __name__ == "__main__":
    unittest.main()
