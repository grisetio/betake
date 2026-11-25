from __future__ import annotations

import subprocess
import tempfile
import unittest
from pathlib import Path

from boundary.cli.cases import SKILL_PATH
from boundary.cli.run import binary
from boundary.cli.skill_hash import file_hash, mismatch
from tests.done import REPOSITORY_ROOT

TIER1 = REPOSITORY_ROOT / "ci" / "tier1"


class PackageStepTests(unittest.TestCase):
    def run_package(self, *outputs: Path) -> tuple[int, str]:
        completed = subprocess.run(
            ["bash", str(TIER1), "package", *map(str, outputs)],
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

    def test_a_skill_output_that_is_not_a_directory_is_refused(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            regular = out / "file"
            regular.write_bytes(b"")
            self.assertEqual(
                (
                    2,
                    (
                        f"package: pass the package's skill output after {out}, "
                        "or no argument to build both\n"
                    ),
                ),
                self.run_package(out),
            )
            self.assertEqual(
                (
                    2,
                    (
                        f"package: {regular} is not a directory; pass the package's "
                        f"skill output after {out}, or no argument to build both\n"
                    ),
                ),
                self.run_package(out, regular),
            )


class SkillHashTests(unittest.TestCase):
    def test_the_hello_of_betake_carries_the_hash_of_its_skill(self) -> None:
        self.assertIsNone(mismatch(binary(), SKILL_PATH))

    def test_a_skill_file_from_another_build_is_named(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            other = Path(directory) / "SKILL.md"
            other.write_bytes(SKILL_PATH.read_bytes() + b"\n")
            executable = binary()
            self.assertEqual(
                (
                    f"package: {executable} sends skill_hash {file_hash(SKILL_PATH)} "
                    f"in its hello, and {other} hashes to {file_hash(other)}; build "
                    "both from the one render_skill in crates/betake-cli"
                ),
                mismatch(executable, other),
            )


if __name__ == "__main__":
    unittest.main()
