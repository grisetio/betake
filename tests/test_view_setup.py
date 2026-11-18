from __future__ import annotations

import io
import unittest
from pathlib import Path
from unittest import mock

from betake import cli
from betake.cli import main
from betake.client import ClientResult
from betake.tailnet_node import TailnetSettings
from betake.view_setup import HARNESS_SESSION, NO_HELPER, NOT_INTERACTIVE


class TTY(io.StringIO):
    def isatty(self) -> bool:
        return True


class SetupTests(unittest.TestCase):
    def run_setup(
        self, stdin: io.StringIO, stdout: io.StringIO, environ: dict[str, str]
    ) -> tuple[int, str, list[object]]:
        dispatched: list[object] = []
        err = io.StringIO()
        status = main(
            ["setup"],
            dispatch=lambda command: (
                dispatched.append(command)
                or ClientResult("setup", {"report": "Identity"})
            ),
            stdin=stdin,
            stdout=stdout,
            stderr=err,
            environ=environ,
        )
        return status, err.getvalue(), dispatched

    def test_setup_refuses_without_terminals(self) -> None:
        for stdin, stdout in (
            (io.StringIO(), TTY()),
            (TTY(), io.StringIO()),
            (io.StringIO(), io.StringIO()),
        ):
            with self.subTest(stdin=stdin.isatty(), stdout=stdout.isatty()):
                status, err, dispatched = self.run_setup(stdin, stdout, {})
                self.assertEqual(2, status)
                self.assertIn(NOT_INTERACTIVE, err)
                self.assertEqual([], dispatched)

    def test_setup_refuses_inside_a_harness_session(self) -> None:
        for stdin, stdout in ((TTY(), TTY()), (io.StringIO(), io.StringIO())):
            with self.subTest(terminal=stdin.isatty()):
                status, err, dispatched = self.run_setup(
                    stdin, stdout, {"BETAKE_SESSION": "session-agent"}
                )
                self.assertEqual(2, status)
                self.assertIn(HARNESS_SESSION, err)
                self.assertEqual([], dispatched)

    def test_setup_without_a_helper_says_how_to_configure_one(self) -> None:
        stdout = TTY()
        with mock.patch.object(cli, "run_tailnet_setup") as helper:
            status, err, dispatched = self.run_setup(TTY(), stdout, {})
        self.assertEqual(1, status)
        self.assertEqual(f"betake: error: {NO_HELPER}\n", err)
        self.assertEqual("", stdout.getvalue())
        self.assertEqual([], dispatched)
        helper.assert_not_called()

    def test_the_machine_identity_report_needs_no_terminal(self) -> None:
        dispatched: list[object] = []
        out = io.StringIO()
        status = main(
            ["machine", "identity"],
            dispatch=lambda command: (
                dispatched.append(command)
                or ClientResult("machine identity", {"report": "Identity"})
            ),
            stdin=io.StringIO(),
            stdout=out,
            stderr=io.StringIO(),
            environ={"BETAKE_SESSION": "session-agent"},
        )
        self.assertEqual(0, status)
        self.assertEqual(
            ["machine.setup"], [getattr(sent, "operation", None) for sent in dispatched]
        )
        self.assertIn("Identity", out.getvalue())

    def test_tailnet_setup_runs_the_helper_on_the_terminal(self) -> None:
        with mock.patch.object(cli, "run_tailnet_setup", return_value=0) as helper:
            status, err, dispatched = self.run_setup(
                TTY(),
                TTY(),
                {
                    "BETAKE_TAILNET_HELPER": "/bin/betake-tailnet",
                    "BETAKE_DATA_DIR": "/state",
                },
            )
        self.assertEqual(0, status, err)
        self.assertEqual([], dispatched)
        settings = TailnetSettings(Path("/bin/betake-tailnet"), Path("/state/tailnet"))
        helper.assert_called_once_with(settings)
        self.assertEqual(
            ["/bin/betake-tailnet", "setup", "-state", "/state/tailnet"],
            settings.command("setup"),
        )


if __name__ == "__main__":
    unittest.main()
