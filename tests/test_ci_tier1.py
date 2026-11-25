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

    def linked_outputs(self, directory: Path, *bin_names: str) -> tuple[Path, Path]:
        out = directory / "out"
        (out / "bin").mkdir(parents=True)
        for name in bin_names:
            (out / "bin" / name).symlink_to(binary())
        skill = directory / "skill"
        skill.mkdir()
        (skill / "SKILL.md").write_bytes(SKILL_PATH.read_bytes())
        out_link = directory / "result"
        out_link.symlink_to(out)
        skill_link = directory / "result-skill"
        skill_link.symlink_to(skill)
        return out_link, skill_link

    def test_a_linked_skill_output_that_holds_only_skill_md_passes(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            outputs = self.linked_outputs(Path(directory), "betake")
            status, stderr = self.run_package(*outputs)
            problems = [
                line for line in stderr.splitlines() if line.startswith("package:")
            ]
            self.assertEqual((0, []), (status, problems))

    def test_a_linked_skill_output_names_each_file_beside_skill_md(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            out, skill = self.linked_outputs(Path(directory))
            (skill / "notes").mkdir()
            (skill / "notes" / "draft").write_bytes(b"")
            self.assertEqual(
                (
                    1,
                    (
                        "package: the workspace has the binary target betake and "
                        f"{out}/bin lacks it; make nix/package.nix build and "
                        "install it\n"
                        "package: the skill output must hold only SKILL.md, and it "
                        f"also holds:\n{skill}/notes\n{skill}/notes/draft\n"
                    ),
                ),
                self.run_package(out, skill),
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
