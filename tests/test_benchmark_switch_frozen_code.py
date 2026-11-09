from __future__ import annotations

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

from benchmark.switch.broker_main import BROKER_MODULE, broker_command
from benchmark.switch.frozen_code import frozen_code, frozen_module


class FrozenCodeTests(unittest.TestCase):
    def test_the_broker_runs_a_read_only_copy_that_shadows_the_checkout(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory)
            (source / "benchmark").mkdir()
            (source / "src" / "live_web").mkdir(parents=True)
            (source / "benchmark" / "__init__.py").write_text("")
            (source / "benchmark" / "probe.py").write_text(
                "import sys, live_web, benchmark\n"
                "print(benchmark.__file__, live_web.__file__, sys.argv[1:])\n"
            )
            (source / "src" / "live_web" / "__init__.py").write_text("")
            with frozen_code(source) as code:
                completed = subprocess.run(
                    frozen_module(code, "benchmark.probe", ["--flag"]),
                    capture_output=True,
                    text=True,
                    check=True,
                )
                writable = os.access(
                    code / "benchmark" / "probe.py", os.W_OK
                ) or os.access(code / "benchmark", os.W_OK)
                copied = code
                benchmark_file, live_web_file, arguments = completed.stdout.split(
                    " ", 2
                )

            self.assertFalse(writable)
            self.assertFalse(copied.exists())
            self.assertTrue(benchmark_file.startswith(str(copied)))
            self.assertTrue(live_web_file.startswith(str(copied / "src")))
            self.assertEqual("['--flag']", arguments.strip())

    def test_the_broker_command_uses_the_frozen_copy_when_given(self) -> None:
        command = broker_command(sites=["<loopback>"], code=Path("/frozen"))

        self.assertIn("/frozen", command)
        self.assertIn(BROKER_MODULE, command)
        self.assertEqual(["--site", "<loopback>"], command[-2:])
        self.assertIn("-I", command)


if __name__ == "__main__":
    unittest.main()
