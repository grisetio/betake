from __future__ import annotations

import hashlib
import json
import os
import subprocess
import tempfile
import unittest
from collections.abc import Mapping, Sequence
from pathlib import Path

REPOSITORY_ROOT = Path(__file__).resolve().parents[1]

TIER1 = REPOSITORY_ROOT / "ci" / "tier1"
SKILL_PATH = REPOSITORY_ROOT / "boundary" / "cli" / "skill.md"
SKILL_HASH_HEX = 16
TAGS = "-tags=ts_omit_peerapiserver,ts_omit_portmapper"
WORKSPACE_BINARY = "betake-fixture"
METADATA = json.dumps(
    {"packages": [{"targets": [{"name": WORKSPACE_BINARY, "kind": ["bin"]}]}]}
)
GOT = "sha256-mibghizKFySgfxI3qp7+PFHpFmzsBmeix5b7tpsV0RY="
MISMATCH = (
    "error: hash mismatch in fixed-output derivation "
    "'/nix/store/q-betake-tailnet-0.1.0-go-modules-r4.drv':\n"
    "         specified: sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\n"
    f"            got:    {GOT}\n"
    "error: Cannot build '/nix/store/p-betake-tailnet-0.1.0.drv'.\n"
)


def built(variable: str, binary: str) -> Path:
    named = os.environ.get(variable)
    if not named:
        raise RuntimeError(
            f"{variable} is unset; run devenv shell -- ci/tier1 unit, which builds "
            f"{binary} with cargo, or set {variable} to a {binary} binary"
        )
    return Path(named).absolute()


def file_hash(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()[:SKILL_HASH_HEX]


def skill_hash(executable: Path, skill: Path) -> tuple[int, str]:
    completed = subprocess.run(
        [
            built("BETAKE_BOUNDARY_BIN", "betake-boundary"),
            "skill-hash",
            executable,
            skill,
        ],
        capture_output=True,
        text=True,
        check=False,
    )
    return completed.returncode, completed.stderr


def write_program(directory: Path, name: str, script: str) -> None:
    program = directory / name
    program.write_text(f"#!/bin/sh\n{script}")
    program.chmod(0o755)


class PackageStepTests(unittest.TestCase):
    def setUp(self) -> None:
        self.directory = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.programs = self.directory / "programs"
        self.programs.mkdir()
        write_program(self.programs, "cargo", f"printf '%s\\n' '{METADATA}'\n")

    def run_package(
        self,
        *arguments: str | Path,
        env: Mapping[str, str] | None = None,
        tier1: Path = TIER1,
    ) -> tuple[int, str]:
        completed = subprocess.run(
            ["bash", str(tier1), "package", *map(str, arguments)],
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
        for program in binaries:
            write_program(out / "bin", program, "exit 0\n")
        return out

    def package_output(self) -> Path:
        return self.output("betake", [WORKSPACE_BINARY])

    def helper_output(self) -> Path:
        self.built_with(TAGS)
        return self.output("tailnet", ["betake-tailnet"])

    def skill_output(self) -> Path:
        skill = self.directory / "skill"
        skill.mkdir()
        (skill / "SKILL.md").write_bytes(SKILL_PATH.read_bytes())
        return skill

    def built_with(self, tags: str) -> None:
        write_program(
            self.programs,
            "go",
            f"printf '%s: go1.26.5\\n\\tbuild\\t-compiler=gc\\n\\tbuild\\t%s\\n' \"$3\" '{tags}'\n",
        )

    def helper_build_fails_with(self, log: str) -> None:
        betake = self.output("betake")
        (self.directory / "log").write_text(log)
        outputs = json.dumps(
            [{"outputs": {"out": str(betake), "skill": str(self.skill_output())}}]
        )
        write_program(
            self.programs,
            "nix",
            f"""for last; do :; done
case "$last" in
'.#default^out,skill') printf '%s\\n' '{outputs}' ;;
*) cat {self.directory / "log"} >&2; exit 1 ;;
esac
""",
        )

    def linked_outputs(self) -> tuple[Path, Path, Path]:
        out = self.package_output()
        (out / "bin" / "betake").symlink_to(built("BETAKE_BIN", "betake"))
        out_link = self.directory / "result"
        out_link.symlink_to(out)
        skill_link = self.directory / "result-skill"
        skill_link.symlink_to(self.skill_output())
        return out_link, self.helper_output(), skill_link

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
                    "then the package's skill output, or no argument to build them\n"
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
                    "after the package output, or no argument to build them\n"
                ),
            ),
            self.run_package(self.output("betake"), missing),
        )

    def test_package_and_helper_outputs_without_the_skill_output_are_refused(
        self,
    ) -> None:
        self.assertEqual(
            (
                2,
                (
                    "package: pass the package's skill output after the betake-tailnet "
                    "output, or no argument to build them\n"
                ),
            ),
            self.run_package(self.output("betake"), self.output("tailnet")),
        )

    def test_a_skill_output_that_is_not_a_directory_is_refused(self) -> None:
        regular = self.directory / "file"
        regular.write_bytes(b"")
        self.assertEqual(
            (
                2,
                (
                    f"package: {regular} is not a directory; pass the package's skill "
                    "output after the betake-tailnet output, or no argument to build them\n"
                ),
            ),
            self.run_package(self.output("betake"), self.output("tailnet"), regular),
        )

    def test_a_helper_output_without_the_helper_names_it(self) -> None:
        tailnet = self.output("tailnet")
        self.assertEqual(
            (
                1,
                (
                    f"package: {tailnet}/bin lacks betake-tailnet; "
                    "make nix/tailnet.nix build and install cmd/betake-tailnet\n"
                ),
            ),
            self.run_package(self.package_output(), tailnet, self.skill_output()),
        )

    def test_a_helper_built_with_other_tags_names_both(self) -> None:
        self.built_with("-tags=ts_omit_portmapper")
        tailnet = self.output("tailnet", ["betake-tailnet"])
        self.assertEqual(
            (
                1,
                (
                    "package: betake-tailnet was built with -tags=ts_omit_portmapper "
                    f"and GOFLAGS sets {TAGS}; "
                    "give nix/tailnet.nix the tags of nix/tailnet-tags.nix\n"
                ),
            ),
            self.run_package(self.package_output(), tailnet, self.skill_output()),
        )

    def test_a_helper_built_with_the_dev_shell_tags_passes(self) -> None:
        self.assertEqual(
            (0, ""),
            self.run_package(
                self.package_output(), self.helper_output(), self.skill_output()
            ),
        )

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

    def test_a_linked_skill_output_that_holds_only_skill_md_passes(self) -> None:
        status, stderr = self.run_package(*self.linked_outputs())
        problems = [line for line in stderr.splitlines() if line.startswith("package:")]
        self.assertEqual((0, []), (status, problems))

    def test_a_skill_output_named_with_a_trailing_slash_passes(self) -> None:
        out, tailnet, skill = self.linked_outputs()
        status, stderr = self.run_package(out, tailnet, f"{skill}/")
        problems = [line for line in stderr.splitlines() if line.startswith("package:")]
        self.assertEqual((0, []), (status, problems))

    def test_the_boundary_step_runs_where_the_shebang_interpreter_is_missing(
        self,
    ) -> None:
        tier1 = self.directory / "tier1"
        _, script = TIER1.read_text().split("\n", 1)
        tier1.write_text(f"#!{self.directory / 'missing' / 'env'} bash\n{script}")
        tier1.chmod(0o755)
        status, stderr = self.run_package(*self.linked_outputs(), tier1=tier1)
        self.assertEqual(0, status, stderr)

    def test_a_skill_output_path_with_glob_characters_is_accepted(self) -> None:
        out, helper, _ = self.linked_outputs()
        skill = self.directory / "skill[1]"
        skill.mkdir()
        (skill / "SKILL.md").write_bytes(SKILL_PATH.read_bytes())
        status, stderr = self.run_package(out, helper, skill)
        problems = [line for line in stderr.splitlines() if line.startswith("package:")]
        self.assertEqual((0, []), (status, problems))

    def test_an_unreadable_skill_directory_fails_the_package_check(self) -> None:
        out, helper, _ = self.linked_outputs()
        skill = self.directory / "unreadable-skill"
        skill.mkdir()
        (skill / "SKILL.md").write_bytes(SKILL_PATH.read_bytes())
        skill.chmod(0o111)
        self.addCleanup(skill.chmod, 0o700)
        status, stderr = self.run_package(out, helper, skill)
        self.assertEqual(1, status, stderr)
        self.assertIn(f"package: could not list {skill}", stderr)

    def test_a_relative_skill_output_ignores_cdpath(self) -> None:
        out, helper, _ = self.linked_outputs()
        relative = Path(".work") / f"test-cdpath-skill-{os.getpid()}"
        decoy_root = self.directory / "decoy"
        decoy_skill = decoy_root / relative
        decoy_skill.mkdir(parents=True)
        (decoy_skill / "SKILL.md").write_bytes(SKILL_PATH.read_bytes())
        (decoy_skill / "extra.txt").write_bytes(b"")
        real_skill = REPOSITORY_ROOT / relative
        real_skill.mkdir(parents=True, exist_ok=True)
        real_skill_file = real_skill / "SKILL.md"
        self.addCleanup(real_skill.rmdir)
        self.addCleanup(real_skill_file.unlink)
        real_skill_file.write_bytes(SKILL_PATH.read_bytes())
        status, stderr = self.run_package(
            out, helper, relative, env={"CDPATH": str(decoy_root)}
        )
        problems = [line for line in stderr.splitlines() if line.startswith("package:")]
        self.assertEqual((0, []), (status, problems), stderr)

    def test_a_linked_skill_output_names_each_file_beside_skill_md(self) -> None:
        out = self.output("betake")
        skill = self.directory / "result-skill"
        skill.symlink_to(self.skill_output())
        (skill / "notes").mkdir()
        (skill / "notes" / "draft").write_bytes(b"")
        self.assertEqual(
            (
                1,
                (
                    f"package: the workspace has the binary target {WORKSPACE_BINARY} "
                    f"and {out}/bin lacks it; make nix/package.nix build and "
                    "install it\n"
                    "package: the skill output must hold only SKILL.md, and it "
                    f"also holds:\n{skill}/notes\n{skill}/notes/draft\n"
                ),
            ),
            self.run_package(out, self.helper_output(), skill),
        )


class SkillHashTests(unittest.TestCase):
    def test_the_hello_of_betake_carries_the_hash_of_its_skill(self) -> None:
        self.assertEqual((0, ""), skill_hash(built("BETAKE_BIN", "betake"), SKILL_PATH))

    def test_a_skill_file_from_another_build_is_named(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            other = Path(directory) / "SKILL.md"
            other.write_bytes(SKILL_PATH.read_bytes() + b"\n")
            executable = built("BETAKE_BIN", "betake")
            self.assertEqual(
                (
                    1,
                    (
                        f"package: {executable} sends skill_hash "
                        f"{file_hash(SKILL_PATH)} in its hello, and {other} hashes "
                        f"to {file_hash(other)}; build both from the one "
                        "render_skill in crates/betake-cli\n"
                    ),
                ),
                skill_hash(executable, other),
            )


BINARY_VARIABLES = (
    "BETAKE_BIN",
    "BETAKE_BROKER_BIN",
    "BETAKE_FIREFOX_ADAPTER_BIN",
    "BETAKE_BOUNDARY_BIN",
)


class BinaryBuildTests(unittest.TestCase):
    def setUp(self) -> None:
        self.directory = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.programs = self.directory / "programs"
        self.programs.mkdir()
        self.calls = self.directory / "calls"
        self.target = self.directory / "target"
        write_program(self.programs, "cargo", f'echo "cargo $*" >> {self.calls}\n')
        write_program(
            self.programs,
            "python",
            'printf "python %s %s %s %s\\n" "$BETAKE_BIN" "$BETAKE_BROKER_BIN" '
            f'"$BETAKE_FIREFOX_ADAPTER_BIN" "$BETAKE_BOUNDARY_BIN" >> {self.calls}\n',
        )

    def run_unit(self, env: Mapping[str, str]) -> list[str]:
        inherited = {
            name: value
            for name, value in os.environ.items()
            if name not in BINARY_VARIABLES
        }
        subprocess.run(
            ["bash", str(TIER1), "unit"],
            cwd=REPOSITORY_ROOT,
            env={
                **inherited,
                "PATH": f"{self.programs}{os.pathsep}{os.environ['PATH']}",
                "CARGO_TARGET_DIR": str(self.target),
                **env,
            },
            check=True,
        )
        return self.calls.read_text().splitlines()

    def test_one_cargo_build_makes_every_unset_binary(self) -> None:
        debug = self.target / "debug"
        self.assertEqual(
            [
                (
                    "cargo build --quiet --locked --bin betake-broker "
                    "--bin betake-firefox-adapter --bin betake-boundary"
                ),
                (
                    f"python /bin/betake {debug}/betake-broker "
                    f"{debug}/betake-firefox-adapter {debug}/betake-boundary"
                ),
            ],
            self.run_unit({"BETAKE_BIN": "/bin/betake"}),
        )

    def test_no_cargo_build_runs_when_every_binary_is_named(self) -> None:
        named = {name: f"/bin/{name}" for name in BINARY_VARIABLES}
        self.assertEqual(
            [
                (
                    "python /bin/BETAKE_BIN /bin/BETAKE_BROKER_BIN "
                    "/bin/BETAKE_FIREFOX_ADAPTER_BIN /bin/BETAKE_BOUNDARY_BIN"
                )
            ],
            self.run_unit(named),
        )


if __name__ == "__main__":
    unittest.main()
