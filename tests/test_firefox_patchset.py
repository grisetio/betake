from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from typing import Any

from tests.firefox_build_support import (
    BEHAVIOURS,
    ENGINE_DIR,
    REPOSITORY,
    SERIAL_BLOCKED_PATCH,
    load_patchset,
)

patchset = load_patchset()

BASE_LINES = [f"line {number}" for number in range(1, 41)]
GIT_IDENTITY = ["-c", "user.name=test", "-c", "user.email=test@invalid"]


def git(directory: Path, *arguments: str) -> str:
    return subprocess.run(
        ["git", *GIT_IDENTITY, "-C", str(directory), *arguments],
        capture_output=True,
        text=True,
        check=True,
    ).stdout


PATCH_MANIFEST = "betake-patches.json"
MACOS_RESOURCES = "Contents/Resources"
LINUX_RESOURCES = "."
RUST_MANIFEST_SOURCE = "crates/betake-firefox/src/launch/platform.rs"
RUST_RESOURCES_SOURCE = "crates/betake-firefox/src/preparation/platform.rs"


class SyntheticSource:
    def __init__(self, root: Path) -> None:
        self.repository = root / "source"
        self.engine = root / "engine"
        self.repository.mkdir()
        (self.engine / "patches").mkdir(parents=True)
        git(self.repository, "init", "-q")
        (self.repository / "widget").mkdir()
        self.write_base()
        git(self.repository, "add", ".")
        git(self.repository, "commit", "-q", "-m", "base")
        self.base = git(self.repository, "rev-parse", "HEAD").strip()
        (self.engine / "REVISION").write_text(f"FIREFOX_1_0_RELEASE {self.base}\n")
        self.names: list[str] = []

    def write_base(self) -> None:
        for name in ("a.cpp", "b.cpp"):
            (self.repository / "widget" / name).write_text("\n".join(BASE_LINES) + "\n")

    def add_patch(self, number: int, file: str, line: int, gate: str | None) -> str:
        git(self.repository, "checkout", "-q", "--detach", self.base)
        path = self.repository / "widget" / file
        lines = path.read_text().splitlines()
        lines.insert(line, f'if (getenv("{gate or "UNGATED"}")) {{ change {number}; }}')
        path.write_text("\n".join(lines) + "\n")
        trailer = f"\n\nLive-Web-Gate: {gate}" if gate else ""
        git(self.repository, "commit", "-q", "-a", "-m", f"Change {number}{trailer}")
        produced = git(
            self.repository,
            "format-patch",
            "--zero-commit",
            "--no-signature",
            "-N",
            "--start-number",
            str(number),
            "-o",
            str(self.engine / "patches"),
            "HEAD~1..HEAD",
        ).split()
        name = Path(produced[0]).name
        self.names.append(name)
        (self.engine / "series").write_text("\n".join(self.names) + "\n")
        git(self.repository, "checkout", "-q", "--detach", self.base)
        return name

    def check(self, *extra: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [
                sys.executable,
                str(ENGINE_DIR / "patchset.py"),
                "--engine-dir",
                str(self.engine),
                "check",
                "--source",
                str(self.repository),
                *extra,
            ],
            capture_output=True,
            text=True,
            check=False,
        )


class CheckToolTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.source = SyntheticSource(Path(directory.name))

    def test_independent_gated_patches_pass_alone_and_together(self) -> None:
        self.source.add_patch(1, "a.cpp", 5, "MOZ_HEADLESS_ONE")
        self.source.add_patch(2, "a.cpp", 30, "MOZ_HEADLESS_TWO")
        self.source.add_patch(3, "b.cpp", 10, "MOZ_HEADLESS_THREE")

        result = self.source.check()

        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        cases = [line.split("\t")[1] for line in result.stdout.splitlines()]
        self.assertEqual(len(cases), 3 + 6 + 2)
        self.assertIn("all in reverse order", cases)

    def test_a_broken_patch_fails_the_check(self) -> None:
        self.source.add_patch(1, "a.cpp", 5, "MOZ_HEADLESS_ONE")
        broken = self.source.add_patch(2, "b.cpp", 10, "MOZ_HEADLESS_TWO")
        target = self.source.engine / "patches" / broken
        target.write_text(target.read_text().replace(" line 9\n", " line nine\n"))

        result = self.source.check()

        self.assertNotEqual(result.returncode, 0)
        failed = [line for line in result.stdout.splitlines() if "\tFAILED\t" in line]
        self.assertIn(
            f"{Path(broken).stem} alone", [line.split("\t")[1] for line in failed]
        )
        self.assertTrue(all(Path(broken).stem in line for line in failed))

    def test_patches_that_share_context_fail_the_check(self) -> None:
        self.source.add_patch(1, "a.cpp", 10, "MOZ_HEADLESS_ONE")
        self.source.add_patch(2, "a.cpp", 12, "MOZ_HEADLESS_TWO")

        result = self.source.check()

        self.assertNotEqual(result.returncode, 0)
        self.assertRegex(result.stdout, r"rule\t.*share context in widget/a\.cpp")

    def test_an_ungated_patch_fails_the_check(self) -> None:
        name = self.source.add_patch(1, "a.cpp", 5, None)

        result = self.source.check()

        self.assertNotEqual(result.returncode, 0)
        self.assertIn(
            f"rule\t{Path(name).stem}: declares no Live-Web-Gate", result.stdout
        )

    def test_a_patch_left_out_of_the_series_is_refused(self) -> None:
        self.source.add_patch(1, "a.cpp", 5, "MOZ_HEADLESS_ONE")
        self.source.add_patch(2, "b.cpp", 5, "MOZ_HEADLESS_TWO")
        (self.source.engine / "series").write_text(self.source.names[0] + "\n")

        result = self.source.check()

        self.assertEqual(result.returncode, 2)
        self.assertIn("patches missing from series", result.stderr)

    def test_a_file_missing_at_the_ref_fails_the_patch(self) -> None:
        self.source.add_patch(1, "a.cpp", 5, "MOZ_HEADLESS_ONE")
        (self.source.repository / "widget" / "a.cpp").unlink()

        result = self.source.check()

        self.assertNotEqual(result.returncode, 0)
        self.assertIn("missing at", result.stdout)


class ManifestTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.source = SyntheticSource(self.root)
        self.first = self.source.add_patch(1, "a.cpp", 5, "MOZ_HEADLESS_ONE")
        self.second = self.source.add_patch(2, "b.cpp", 5, "MOZ_HEADLESS_TWO")
        self.app_dir = self.root / "dist"
        (self.app_dir / "Nightly.app" / "Contents" / "Resources").mkdir(parents=True)

    def apply(self, *names: str) -> None:
        for name in names:
            git(
                self.source.repository,
                "am",
                "-q",
                str(self.source.engine / "patches" / name),
            )

    def write(self) -> dict[str, Any]:
        patch_set = patchset.PatchSet.load(self.source.engine)
        tag, revision = patch_set.pinned()
        patchset.write_manifest(
            patch_set, self.source.repository, tag, revision, self.app_dir
        )
        return patchset.read_manifest(self.app_dir / "Nightly.app")

    def test_manifest_lists_exactly_the_applied_patches(self) -> None:
        self.apply(self.second)

        manifest = self.write()

        patch = patchset.Patch.load(self.source.engine / "patches" / self.second)
        self.assertEqual(manifest["tag"], "FIREFOX_1_0_RELEASE")
        self.assertEqual(manifest["revision"], self.source.base)
        self.assertEqual(
            manifest["patches"],
            [
                {
                    "name": patch.name,
                    "subject": "Change 2",
                    "gates": ["MOZ_HEADLESS_TWO"],
                    "sha256": patch.sha256,
                    "bugzilla": None,
                }
            ],
        )

    def test_manifest_keeps_the_order_of_application(self) -> None:
        self.apply(self.second, self.first)

        manifest = self.write()

        self.assertEqual(
            [patch["name"] for patch in manifest["patches"]],
            [Path(self.second).stem, Path(self.first).stem],
        )

    def test_a_change_outside_the_series_is_refused(self) -> None:
        self.apply(self.first)
        (self.source.repository / "widget" / "b.cpp").write_text("local edit\n")
        git(self.source.repository, "commit", "-q", "-a", "-m", "local edit")

        with self.assertRaisesRegex(patchset.PatchSetError, "matches no patch"):
            self.write()

    def test_uncommitted_changes_are_refused(self) -> None:
        self.apply(self.first)
        (self.source.repository / "widget" / "b.cpp").write_text("local edit\n")

        with self.assertRaisesRegex(patchset.PatchSetError, "uncommitted"):
            self.write()


class TreeManifestTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.source = SyntheticSource(self.root)
        self.first = self.source.add_patch(1, "a.cpp", 5, "MOZ_HEADLESS_ONE")
        self.second = self.source.add_patch(2, "b.cpp", 5, "MOZ_HEADLESS_TWO")
        self.tree = self.root / "unpacked"
        self.app_dir = self.root / "Applications"
        (self.app_dir / "Nightly.app" / "Contents" / "Resources").mkdir(parents=True)

    def unpack_with(self, *names: str) -> None:
        shutil.copytree(
            self.source.repository, self.tree, ignore=shutil.ignore_patterns(".git")
        )
        for name in names:
            subprocess.run(
                ["patch", "-s", "-p1", "--fuzz=0", "-i", str(self.patch(name))],
                cwd=self.tree,
                check=True,
            )

    def patch(self, name: str) -> Path:
        return self.source.engine / "patches" / name

    def write(self) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [
                sys.executable,
                str(ENGINE_DIR / "patchset.py"),
                "--engine-dir",
                str(self.source.engine),
                "tree-manifest",
                "--source",
                str(self.tree),
                "--app-dir",
                str(self.app_dir),
            ],
            capture_output=True,
            text=True,
            check=False,
        )

    def test_a_tree_patched_without_git_gets_the_series_manifest(self) -> None:
        self.unpack_with(self.second, self.first)

        result = self.write()

        self.assertEqual(result.returncode, 0, result.stderr)
        patch_set = patchset.PatchSet.load(self.source.engine)
        self.assertEqual(
            patchset.read_manifest(self.app_dir / "Nightly.app"),
            patchset.manifest_document(*patch_set.pinned(), patch_set.patches),
        )
        self.assertEqual(
            result.stdout.strip(),
            str(patchset.manifest_path(self.app_dir / "Nightly.app")),
        )

    def test_a_tree_missing_a_patch_gets_no_manifest(self) -> None:
        self.unpack_with(self.first)

        result = self.write()

        self.assertEqual(result.returncode, 2)
        self.assertIn(f"does not carry {Path(self.second).stem}", result.stderr)
        self.assertFalse(patchset.manifest_path(self.app_dir / "Nightly.app").exists())

    def test_a_linux_install_gets_the_manifest_beside_its_executable(self) -> None:
        self.unpack_with(self.first, self.second)
        shutil.rmtree(self.app_dir)
        self.app_dir.mkdir()
        (self.app_dir / "firefox").write_bytes(b"")

        result = self.write()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            result.stdout.strip(), str(self.app_dir / patchset.MANIFEST_NAME)
        )

    def test_the_driver_reads_the_manifest_the_build_writes(self) -> None:
        experiment = (
            REPOSITORY / "src" / "betake" / "firefox_experiment" / "parent.js"
        ).read_text()
        adapter = (REPOSITORY / RUST_MANIFEST_SOURCE).read_text()
        resources = (REPOSITORY / RUST_RESOURCES_SOURCE).read_text()

        for resource, app in (
            (MACOS_RESOURCES, Path("Nightly.app")),
            (LINUX_RESOURCES, Path("firefox")),
        ):
            with self.subTest(app=app):
                self.assertEqual(
                    app / resource / PATCH_MANIFEST,
                    patchset.manifest_path(app),
                )
        self.assertIn(f'"{MACOS_RESOURCES}"', resources)
        self.assertEqual(PATCH_MANIFEST, patchset.MANIFEST_NAME)
        self.assertIn(f'PATCH_MANIFEST: &str = "{patchset.MANIFEST_NAME}"', adapter)
        self.assertIn(f'"{patchset.MANIFEST_NAME}"', experiment)


class CanaryTests(unittest.TestCase):
    def test_canary_checks_the_beta_and_the_current_esr_tags(self) -> None:
        details = {
            "LATEST_FIREFOX_DEVEL_VERSION": "160.0b3",
            "FIREFOX_ESR": "153.6.0esr",
            "FIREFOX_ESR_NEXT": "",
        }

        self.assertEqual(
            patchset.canary_refs(details),
            ["FIREFOX_160_0b3_RELEASE", "FIREFOX_153_6_0esr_RELEASE"],
        )

    def test_canary_prefers_the_next_esr_while_one_exists(self) -> None:
        details = {
            "LATEST_FIREFOX_DEVEL_VERSION": "176.0b1",
            "FIREFOX_ESR": "153.12.0esr",
            "FIREFOX_ESR_NEXT": "175.0esr",
        }

        self.assertEqual(patchset.canary_refs(details)[1], "FIREFOX_175_0esr_RELEASE")

    def test_an_unrecognised_version_is_refused(self) -> None:
        with self.assertRaises(patchset.PatchSetError):
            patchset.version_tag("160.0-rc")


class RepositorySeriesTests(unittest.TestCase):
    def test_the_series_keeps_the_rules(self) -> None:
        patch_set = patchset.PatchSet.load()

        self.assertEqual(patch_set.rule_violations(), [])
        self.assertTrue(patch_set.patches)

    def test_the_pin_names_a_tag_and_its_commit(self) -> None:
        tag, revision = patchset.PatchSet.load().pinned()

        self.assertRegex(tag, r"^FIREFOX_\d+_\d+(_\d+)?(esr)?_RELEASE$")
        self.assertRegex(revision, r"^[0-9a-f]{40}$")

    def test_the_pin_follows_the_rapid_release_line(self) -> None:
        tag, _ = patchset.PatchSet.load().pinned()

        self.assertNotIn("esr", tag.lower())

    def test_every_patch_has_a_behaviour_test(self) -> None:
        tested = {behaviour.patch_number for behaviour in BEHAVIOURS}
        tested.add(SERIAL_BLOCKED_PATCH)
        numbers = {
            patch.name.partition("-")[0] for patch in patchset.PatchSet.load().patches
        }

        self.assertEqual(set(), numbers - tested)

    def test_every_patch_is_format_patch_output_with_a_zero_commit(self) -> None:
        for patch in patchset.PatchSet.load().patches:
            with self.subTest(patch=patch.name):
                self.assertTrue(
                    patch.path.read_text().startswith(
                        "From 0000000000000000000000000000000000000000 "
                    )
                )
                self.assertRegex(patch.name, r"^\d{4}-")


FAKE_CURL = """#!/bin/sh
while [ $# -gt 0 ]; do
  if [ "$1" = -o ]; then
    printf 'not the pinned build' > "$2"
  fi
  shift
done
"""


def fake_tool(directory: Path, name: str, script: str) -> None:
    tool = directory / name
    _ = tool.write_text(script)
    tool.chmod(0o755)


class BuildScriptTests(unittest.TestCase):
    def run_build(
        self, work: Path, *steps: str, tools: Path | None = None
    ) -> subprocess.CompletedProcess[str]:
        environment = {**os.environ, "FIREFOX_WORK": str(work)}
        if tools is not None:
            environment["PATH"] = f"{tools}{os.pathsep}{environment['PATH']}"
        return subprocess.run(
            ["sh", str(ENGINE_DIR / "build.sh"), *steps],
            env=environment,
            capture_output=True,
            text=True,
            check=False,
        )

    def test_a_work_directory_in_the_tracked_tree_is_refused(self) -> None:
        result = self.run_build(REPOSITORY / "engine" / "firefox")

        self.assertEqual(result.returncode, 2)
        self.assertIn("inside the tracked tree", result.stderr)

    def test_a_work_directory_outside_the_tree_is_accepted(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            self.assertEqual(self.run_build(Path(directory)).returncode, 0)

    def test_every_mach_step_after_configure_shares_one_build_id(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            seen = work / "seen"
            mach = work / "src" / "mach"
            mach.parent.mkdir()
            _ = mach.write_text(f'#!/bin/sh\necho "$2 $MOZ_BUILD_DATE" >> {seen}\n')
            mach.chmod(0o755)
            _ = (work / "build-date").write_text("20000101000000\n")

            first = self.run_build(work, "configure", "build", "package")
            later = self.run_build(work, "package")

            self.assertEqual((first.returncode, later.returncode), (0, 0))
            steps = [line.split() for line in seen.read_text().splitlines()]
            self.assertEqual(
                [step for step, _ in steps],
                ["configure", "build", "package", "package"],
            )
            build_ids = {build_id for _, build_id in steps}
            self.assertEqual(len(build_ids), 1, steps)
            self.assertRegex(build_ids.pop(), r"^\d{14}$")
            self.assertNotIn("20000101000000", seen.read_text())

    def test_the_comparison_build_pin_names_a_task_and_a_sha256(self) -> None:
        task, sha256 = (ENGINE_DIR / "MOZILLA_BUILD").read_text().split()

        self.assertRegex(task, r"^[A-Za-z0-9_-]{22}$")
        self.assertRegex(sha256, r"^[0-9a-f]{64}$")

    def test_each_profile_pin_names_a_task_and_a_sha256(self) -> None:
        for name in ("PGO_PROFILE", "LINUX_PGO_PROFILE"):
            with self.subTest(name):
                task, sha256 = (ENGINE_DIR / name).read_text().split()

                self.assertRegex(task, r"^[A-Za-z0-9_-]{22}$")
                self.assertRegex(sha256, r"^[0-9a-f]{64}$")

    def test_a_comparison_build_with_another_hash_is_refused(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            tools, work = root / "tools", root / "work"
            tools.mkdir()
            unpacked = root / "unpacked"
            fake_tool(tools, "curl", FAKE_CURL)
            fake_tool(tools, "7zz", f"#!/bin/sh\ntouch {unpacked}\n")

            result = self.run_build(work, "mozilla", tools=tools)

            self.assertEqual(result.returncode, 1)
            self.assertIn("does not match MOZILLA_BUILD", result.stderr)
            self.assertFalse(unpacked.exists())
            self.assertFalse((work / "mozilla-add-on-devel").exists())
            self.assertFalse((work / "dl" / "mozilla").exists())

    def test_no_build_configuration_supplies_a_safe_browsing_key(self) -> None:
        for name in ("mozconfig", "mozconfig.shippable", "build.sh"):
            with self.subTest(name):
                self.assertNotIn(
                    "safebrowsing", (ENGINE_DIR / name).read_text().lower()
                )

    def test_the_build_writes_the_manifest_after_packaging(self) -> None:
        script = (ENGINE_DIR / "build.sh").read_text()

        self.assertTrue(re.search(r"^manifest\(\) \{", script, re.MULTILINE))
        self.assertIn('--app-dir "$FIREFOX_OBJDIR/dist/firefox"', script)


class ManifestDocumentTests(unittest.TestCase):
    def test_manifest_document_is_json_serialisable(self) -> None:
        patch_set = patchset.PatchSet.load()
        tag, revision = patch_set.pinned()

        document = patchset.manifest_document(tag, revision, patch_set.patches)

        self.assertEqual(
            json.loads(json.dumps(document))["format"], patchset.MANIFEST_FORMAT
        )


if __name__ == "__main__":
    unittest.main()
