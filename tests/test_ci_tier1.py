from __future__ import annotations

import os
import subprocess
import tempfile
import unittest
from collections.abc import Mapping, Sequence
from pathlib import Path

from tests.done import REPOSITORY_ROOT

TIER1 = REPOSITORY_ROOT / "ci" / "tier1"
TAGS = "-tags=ts_omit_peerapiserver,ts_omit_portmapper"
GOT = "sha256-mibghizKFySgfxI3qp7+PFHpFmzsBmeix5b7tpsV0RY="
MISMATCH = (
    "error: hash mismatch in fixed-output derivation "
    "'/nix/store/q-betake-tailnet-0.1.0-go-modules-r4.drv':\n"
    "         specified: sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\n"
    f"            got:    {GOT}\n"
    "error: Cannot build '/nix/store/p-betake-tailnet-0.1.0.drv'.\n"
)


def write_program(directory: Path, name: str, script: str) -> None:
    program = directory / name
    program.write_text(f"#!/usr/bin/env bash\n{script}")
    program.chmod(0o755)


class PackageStepTests(unittest.TestCase):
    def setUp(self) -> None:
        self.directory = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.programs = self.directory / "programs"
        self.programs.mkdir()

    def run_package(
        self, *arguments: str | Path, env: Mapping[str, str] | None = None
    ) -> tuple[int, str]:
        completed = subprocess.run(
            ["bash", str(TIER1), "package", *map(str, arguments)],
            cwd=REPOSITORY_ROOT,
            env={
                **os.environ,
                "PATH": f"{self.programs}{os.pathsep}{os.environ['PATH']}",
                "GOFLAGS": TAGS,
                **(env or {}),
            },
            capture_output=True,
            text=True,
            check=False,
        )
        return completed.returncode, completed.stderr

    def output(self, name: str, binaries: Sequence[str] = ()) -> Path:
        out = self.directory / name
        (out / "bin").mkdir(parents=True)
        for binary in binaries:
            write_program(out / "bin", binary, "exit 0\n")
        return out

    def built_with(self, tags: str) -> None:
        write_program(
            self.programs,
            "go",
            f"printf '%s\\n' \"$3: go1.26.5\" $'\\tbuild\\t-compiler=gc' $'\\tbuild\\t{tags}'\n",
        )

    def helper_build_fails_with(self, log: str) -> None:
        betake = self.output("betake")
        (self.directory / "log").write_text(log)
        write_program(
            self.programs,
            "nix",
            f"""case "${{@: -1}}" in
.#default) echo {betake} ;;
*) cat {self.directory / "log"} >&2; exit 1 ;;
esac
""",
        )

    def test_an_output_that_is_not_a_directory_is_refused(self) -> None:
        missing = self.directory / "missing"
        regular = self.directory / "file"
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

    def test_a_package_output_without_the_helper_output_is_refused(self) -> None:
        self.assertEqual(
            (
                2,
                (
                    "package: pass the betake-tailnet output after the package output, "
                    "or no argument to build both\n"
                ),
            ),
            self.run_package(self.output("betake")),
        )

    def test_a_helper_output_that_is_not_a_directory_is_refused(self) -> None:
        missing = self.directory / "missing"
        self.assertEqual(
            (
                2,
                (
                    f"package: {missing} is not a directory; pass the betake-tailnet output "
                    "after the package output, or no argument to build both\n"
                ),
            ),
            self.run_package(self.output("betake"), missing),
        )

    def test_a_helper_output_without_the_helper_names_it(self) -> None:
        tailnet = self.output("tailnet")
        _, stderr = self.run_package(self.output("betake"), tailnet)
        self.assertIn(
            f"package: {tailnet}/bin lacks betake-tailnet; "
            "make nix/tailnet.nix build and install cmd/betake-tailnet\n",
            stderr,
        )

    def test_a_helper_built_with_other_tags_names_both(self) -> None:
        self.built_with("-tags=ts_omit_portmapper")
        tailnet = self.output("tailnet", ["betake-tailnet"])
        _, stderr = self.run_package(self.output("betake"), tailnet)
        self.assertIn(
            "package: betake-tailnet was built with -tags=ts_omit_portmapper "
            f"and GOFLAGS sets {TAGS}; "
            "give nix/tailnet.nix the tags of nix/tailnet-tags.nix\n",
            stderr,
        )

    def test_a_helper_built_with_the_dev_shell_tags_passes_that_check(self) -> None:
        self.built_with(TAGS)
        tailnet = self.output("tailnet", ["betake-tailnet"])
        _, stderr = self.run_package(self.output("betake"), tailnet)
        self.assertNotIn("betake-tailnet", stderr)

    def test_a_stale_vendor_hash_names_the_value_to_set(self) -> None:
        self.helper_build_fails_with(MISMATCH)
        self.assertEqual(
            (
                1,
                (
                    f"package: the Go modules of tailnet/go.mod and tailnet/go.sum hash to {GOT}; "
                    f"set vendorHash in nix/tailnet.nix to {GOT}\n"
                ),
            ),
            self.run_package(),
        )

    def test_another_helper_build_failure_shows_the_build_log(self) -> None:
        self.helper_build_fails_with("error: builder failed\n")
        self.assertEqual((1, "error: builder failed\n"), self.run_package())


if __name__ == "__main__":
    unittest.main()
