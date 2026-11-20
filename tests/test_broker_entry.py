from __future__ import annotations

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

BINARY_VARIABLE = "BETAKE_BROKER_BIN"
SEARCH_PATH = "/usr/bin:/bin"
START_TIMEOUT_SECONDS = 60
ROOT = "<root>"
ARGUMENT_REFUSAL = (
    "betake-broker: the only argument is --controllable-clock; "
    "every setting is read from the environment\n"
)


def broker_binary() -> Path:
    named = os.environ.get(BINARY_VARIABLE)
    if named:
        return Path(named).absolute()
    return Path(sys.executable).parent / "betake-broker"


class RefusedLaunchTests(unittest.TestCase):
    def refusal(
        self, arguments: tuple[str, ...], changes: dict[str, str | None]
    ) -> tuple[int, bytes, str, list[str]]:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            environment: dict[str, str] = {
                "PATH": SEARCH_PATH,
                "HOME": str(root / "home"),
                "BETAKE_SOCKET_PATH": str(root / "broker.sock"),
                "BETAKE_DATA_DIR": str(root / "data"),
                "BETAKE_RUNTIME_DIR": str(root / "runtime"),
                "BETAKE_FIREFOX_PATCHED_BROWSER_DIR": str(root / "browser"),
            }
            for name, value in changes.items():
                if value is None:
                    del environment[name]
                else:
                    environment[name] = value
            completed = subprocess.run(
                [str(broker_binary()), *arguments],
                env=environment,
                cwd=root,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                timeout=START_TIMEOUT_SECONDS,
                check=False,
            )
            return (
                completed.returncode,
                completed.stdout,
                completed.stderr.decode("utf-8").replace(str(root), ROOT),
                sorted(path.name for path in root.iterdir()),
            )

    def test_a_refused_launch_says_why_in_one_line_and_leaves_nothing_behind(
        self,
    ) -> None:
        cases: dict[str, tuple[tuple[str, ...], dict[str, str | None], str]] = {
            "an argument": (("--help",), {}, ARGUMENT_REFUSAL),
            "an argument beside the clock flag": (
                ("--controllable-clock", "serve"),
                {},
                ARGUMENT_REFUSAL,
            ),
            "a missing socket path": (
                (),
                {"BETAKE_SOCKET_PATH": None},
                "betake-broker: BETAKE_SOCKET_PATH is not configured\n",
            ),
            "an unknown engine": (
                (),
                {"BETAKE_BROKER_ENGINE": "chrome"},
                (
                    "betake-broker: BETAKE_BROKER_ENGINE must be unset or one of "
                    "'firefox-patched'\n"
                ),
            ),
            "a browser directory without a Firefox app": (
                (),
                {},
                (
                    "betake-broker: BETAKE_FIREFOX_PATCHED_BROWSER_DIR must hold a "
                    "patched Firefox build: expected one Firefox app in "
                    f"{ROOT}/browser\n"
                ),
            ),
        }
        for name, (arguments, changes, line) in cases.items():
            with self.subTest(name):
                self.assertEqual((1, b"", line, []), self.refusal(arguments, changes))


if __name__ == "__main__":
    unittest.main()
