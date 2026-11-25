from __future__ import annotations

import subprocess
import tempfile
import unittest
from pathlib import Path

from tests.done import REPOSITORY_ROOT

TIER1 = REPOSITORY_ROOT / "ci" / "tier1"


class PackageStepTests(unittest.TestCase):
    def run_package(self, out: Path) -> tuple[int, str]:
        completed = subprocess.run(
            ["bash", str(TIER1), "package", str(out)],
            cwd=REPOSITORY_ROOT,
            capture_output=True,
            text=True,
            check=False,
        )
        return completed.returncode, completed.stderr

    def test_an_output_that_is_not_a_directory_is_refused(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            missing = Path(directory) / "missing"
            regular = Path(directory) / "file"
            regular.write_bytes(b"")
            for out in (missing, regular):
                with self.subTest(out=out.name):
                    self.assertEqual(
                        (
                            2,
                            (
                                f"package: {out} is not a directory; "
                                "pass the package output, or no argument to build it\n"
                            ),
                        ),
                        self.run_package(out),
                    )


if __name__ == "__main__":
    unittest.main()
