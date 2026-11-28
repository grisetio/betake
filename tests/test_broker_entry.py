from __future__ import annotations

import os
import subprocess
import sys
import tempfile
import unittest
from collections.abc import Callable
from pathlib import Path

BINARY_VARIABLE = "BETAKE_BROKER_BIN"
SEARCH_PATH = "/usr/bin:/bin"
START_TIMEOUT_SECONDS = 60
ROOT = "<root>"
ARGUMENT_REFUSAL = (
    "betake-broker: the only argument is --controllable-clock; "
    "every setting is read from the environment\n"
)
FIREFOX_RELEASE = "[App]\nVersion=140.0\nBuildID=20260101000000\n"


def place_firefox_build(browser_dir: Path) -> None:
    app = browser_dir / "Firefox.app" if sys.platform == "darwin" else browser_dir
    executable = (
        app / "Contents" / "MacOS" / "firefox"
        if sys.platform == "darwin"
        else app / "firefox"
    )
    resources = app / "Contents" / "Resources" if sys.platform == "darwin" else app
    executable.parent.mkdir(parents=True)
    executable.write_text("")
    resources.mkdir(parents=True, exist_ok=True)
    (resources / "application.ini").write_text(FIREFOX_RELEASE)


def broker_binary() -> Path:
    named = os.environ.get(BINARY_VARIABLE)
    if named:
        return Path(named).absolute()
    raise RuntimeError(
        f"{BINARY_VARIABLE} is unset; run devenv shell -- ci/tier1 unit, which "
        f"builds betake-broker with cargo, or set {BINARY_VARIABLE} to a "
        "betake-broker binary"
    )


class RefusedLaunchTests(unittest.TestCase):
    def refusal(
        self,
        arguments: tuple[str, ...],
        changes: dict[str, str | None],
        prepare: Callable[[Path], None] = lambda root: None,
    ) -> tuple[int, bytes, str, list[str]]:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            prepare(root)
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

    def test_a_socket_path_holding_an_ordinary_file_is_refused_in_one_line(
        self,
    ) -> None:
        def prepare(root: Path) -> None:
            place_firefox_build(root / "browser")
            (root / "broker.sock").write_text("not a socket")

        status, output, error, _ = self.refusal((), {}, prepare)

        self.assertEqual(
            (
                1,
                b"",
                (
                    "betake-broker: BETAKE_SOCKET_PATH must hold a path where the "
                    f"broker can create its socket: {ROOT}/broker.sock\n"
                ),
            ),
            (status, output, error),
        )


if __name__ == "__main__":
    unittest.main()
