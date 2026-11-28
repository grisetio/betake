from __future__ import annotations

import fnmatch
import re
import shlex
import shutil
import subprocess
import tempfile
import threading
import unittest
from collections.abc import Sequence
from pathlib import Path

from tests.done import (
    BASE_REF,
    BINARY_VARIABLES,
    DONE_COMMAND,
    LIVE_COMMAND,
    LIVE_GATE_PATHS,
    PACKAGE_COMMAND,
    PACKAGE_PATHS,
    REPOSITORY_ROOT,
    STEP_LANES,
    STEPS,
    Worktree,
    binary_build,
    check,
    live_gate_paths,
    read_worktree,
    runtime_problems,
    scratch_problems,
)
from tests.runtime_artifact_test_support import SQLITE_MAGIC

ENTER_TEST = re.compile(r"enterTest = ''\n(.*?)\n\s*'';", re.DOTALL)


class FakeRunner:
    def __init__(self, failing: str = "", output: str = "") -> None:
        self.failing = failing
        self.output = output
        self.ran: list[tuple[str, ...]] = []
        self._lock = threading.Lock()

    def __call__(self, command: Sequence[str]) -> tuple[int, str]:
        with self._lock:
            self.ran.append(tuple(command))
        if shlex.join(command) == self.failing:
            return 1, self.output
        return 0, "noise that a passing step prints\n"


def clean(changed: frozenset[str] = frozenset()) -> Worktree:
    return Worktree(frozenset({"tests/done.py"}), changed=changed)


class RuntimeDataTests(unittest.TestCase):
    def test_runtime_names_are_refused_with_the_command_that_untracks_them(
        self,
    ) -> None:
        worktree = Worktree(frozenset({"profile/cookies.sqlite", "src/a.py"}))
        self.assertEqual(
            [
                (
                    "profile/cookies.sqlite: runtime data; "
                    "untrack it with git rm --cached -- profile/cookies.sqlite"
                )
            ],
            runtime_problems(worktree),
        )

    def test_runtime_data_committed_on_the_branch_must_leave_its_commit(self) -> None:
        worktree = Worktree(
            frozenset(), added_on_branch={"capture/page.html": "abc1234"}
        )
        self.assertEqual(
            [
                (
                    "capture/page.html: runtime data added in commit abc1234; "
                    f"remove it from that commit with git rebase -i {BASE_REF}"
                )
            ],
            runtime_problems(worktree),
        )

    def test_signed_paths_are_refused(self) -> None:
        worktree = Worktree(
            frozenset({"store.bin", "a.py"}), signed=frozenset({"store.bin"})
        )
        self.assertEqual(
            ["store.bin: runtime data; untrack it with git rm --cached -- store.bin"],
            runtime_problems(worktree),
        )


class ScratchTests(unittest.TestCase):
    def test_tracked_scratch_is_refused(self) -> None:
        worktree = Worktree(frozenset({".work/task/notes.md", "work/x.py"}))
        self.assertEqual(
            [
                (
                    ".work/task/notes.md: scratch; "
                    "untrack it with git rm --cached -- .work/task/notes.md"
                )
            ],
            scratch_problems(worktree),
        )


class LiveGateTests(unittest.TestCase):
    def test_browser_code_needs_the_live_gate(self) -> None:
        changed = {
            "crates/betake-observation/src/find.rs",
            "src/betake/firefox_experiment/page.js",
            "engine/firefox/patches/0001-x.patch",
            "boundary/frames.py",
            "docs/decisions/testing.md",
        }
        self.assertEqual(
            [
                "crates/betake-observation/src/find.rs",
                "engine/firefox/patches/0001-x.patch",
                "src/betake/firefox_experiment/page.js",
            ],
            live_gate_paths(changed),
        )

    def test_every_live_gate_and_package_pattern_matches_a_tracked_path(self) -> None:
        tracked = subprocess.run(
            ["git", "ls-files"],
            cwd=REPOSITORY_ROOT,
            check=True,
            capture_output=True,
            text=True,
        ).stdout.splitlines()
        for pattern in (*LIVE_GATE_PATHS, *PACKAGE_PATHS):
            with self.subTest(pattern=pattern):
                self.assertTrue(
                    any(fnmatch.fnmatchcase(path, pattern) for path in tracked)
                )


class CheckTests(unittest.TestCase):
    def test_outside_the_dev_shell_one_line_names_the_command(self) -> None:
        bash = shutil.which("bash")
        assert bash is not None
        with tempfile.TemporaryDirectory() as empty:
            completed = subprocess.run(
                [bash, str(REPOSITORY_ROOT / "ci" / "done")],
                env={"PATH": empty},
                check=False,
                capture_output=True,
                text=True,
            )
        self.assertEqual(
            (2, "", f"ci/done needs the dev shell; run {DONE_COMMAND}\n"),
            (completed.returncode, completed.stdout, completed.stderr),
        )

    def test_git_problems_stop_before_any_step_runs(self) -> None:
        runner = FakeRunner()
        worktree = Worktree(frozenset({"a.db", ".work/t/x"}))
        status, lines = check(lambda: worktree, runner)
        self.assertEqual(1, status)
        self.assertEqual(
            ["a.db: runtime data; untrack it with git rm --cached -- a.db"], lines
        )
        self.assertEqual([], runner.ran)

    def test_a_failing_step_shows_its_output_and_stops(self) -> None:
        runner = FakeRunner("typecheck", "tests/done.py:3:1 - error: bad\n")
        status, lines = check(clean, runner, max_workers=1)
        self.assertEqual(1, status)
        self.assertEqual(
            [
                "tests/done.py:3:1 - error: bad",
                f"typecheck failed; rerun it alone with devenv shell -- typecheck, then {DONE_COMMAND}",
            ],
            lines,
        )
        self.assertEqual(
            [("ci/tier1", "lint"), ("uv", "lock", "--check"), ("typecheck",)],
            runner.ran,
        )

    def test_concurrent_lanes_serialize_rust_and_report_first_step_in_order(
        self,
    ) -> None:
        self.assertEqual(
            [step.name for step in STEPS],
            [name for lane in STEP_LANES for name in lane],
        )
        ran_rust_test = threading.Event()
        both_started = threading.Barrier(2, timeout=5)
        runner = FakeRunner("ci/tier1 rust-lint", "clippy error\n")

        def tracked(command: Sequence[str]) -> tuple[int, str]:
            cmd = tuple(command)
            if cmd == ("ci/tier1", "rust-test"):
                ran_rust_test.set()
            if cmd == ("ci/tier1", "rust-lint"):
                both_started.wait()
                return runner(command)
            if cmd == ("ci/tier1", "unit"):
                both_started.wait()
                return 1, "unit error\n"
            return runner(command)

        status, lines = check(clean, tracked, max_workers=len(STEP_LANES))
        self.assertEqual(1, status)
        self.assertFalse(ran_rust_test.is_set())
        self.assertEqual("clippy error", lines[0])
        self.assertIn("rust-lint failed", lines[-1])

    def test_the_build_runs_once_before_every_step(self) -> None:
        runner = FakeRunner()
        build = ("cargo", "build", "--quiet", "--locked", "--bin", "betake")
        status, _ = check(clean, runner, max_workers=len(STEP_LANES), build=build)
        self.assertEqual(0, status)
        self.assertEqual(build, runner.ran[0])
        self.assertEqual(1, runner.ran.count(build))
        self.assertEqual(len(STEPS) + 1, len(runner.ran))

    def test_a_failing_build_stops_before_any_step_and_names_it(self) -> None:
        build = ("cargo", "build", "--quiet", "--locked", "--bin", "betake")
        runner = FakeRunner(shlex.join(build), "error[E0308]: mismatched types\n")
        status, lines = check(clean, runner, build=build)
        self.assertEqual(1, status)
        self.assertEqual(
            [
                "error[E0308]: mismatched types",
                f"build failed; rerun it alone with devenv shell -- {shlex.join(build)}, then {DONE_COMMAND}",
            ],
            lines,
        )
        self.assertEqual([build], runner.ran)

    def test_git_problems_stop_before_the_build(self) -> None:
        runner = FakeRunner()
        worktree = Worktree(frozenset({"a.db"}))
        check(lambda: worktree, runner, build=("cargo", "build"))
        self.assertEqual([], runner.ran)

    def test_the_build_names_only_the_unset_binaries_and_where_they_land(
        self,
    ) -> None:
        self.assertEqual(
            (
                (
                    "cargo",
                    "build",
                    "--quiet",
                    "--locked",
                    "--bin",
                    "betake-broker",
                    "--bin",
                    "betake-firefox-adapter",
                    "--bin",
                    "betake-boundary",
                    "--bin",
                    "betake-fake-adapter",
                ),
                {
                    "BETAKE_BROKER_BIN": "/cargo/debug/betake-broker",
                    "BETAKE_FIREFOX_ADAPTER_BIN": "/cargo/debug/betake-firefox-adapter",
                    "BETAKE_BOUNDARY_BIN": "/cargo/debug/betake-boundary",
                    "BETAKE_FAKE_ADAPTER_BIN": "/cargo/debug/betake-fake-adapter",
                },
            ),
            binary_build(
                {
                    "BETAKE_BIN": "/bin/betake",
                    "BETAKE_BROKER_BIN": "",
                    "CARGO_TARGET_DIR": "/cargo",
                }
            ),
        )
        self.assertEqual(
            "/repo/target/debug/betake",
            binary_build({}, Path("/repo"))[1]["BETAKE_BIN"],
        )
        every = {name: f"/bin/{name}" for name, _ in BINARY_VARIABLES}
        self.assertEqual((None, {}), binary_build(every))

    def test_a_stale_lock_names_the_command_that_updates_it(self) -> None:
        status, lines = check(clean, FakeRunner("uv lock --check", "stale\n"))
        self.assertEqual(
            (1, f"lock failed; run devenv shell -- uv lock, then {DONE_COMMAND}"),
            (status, lines[-1]),
        )

    def test_passing_hides_step_output(self) -> None:
        status, lines = check(clean, FakeRunner())
        self.assertEqual(0, status)
        self.assertEqual(2, len(lines))
        self.assertNotIn("noise", "\n".join(lines))

    def test_passing_with_browser_changes_names_the_live_gate_it_cannot_verify(
        self,
    ) -> None:
        worktree = clean(changed=frozenset({"tests/live_support.py"}))
        status, lines = check(lambda: worktree, FakeRunner())
        self.assertEqual(0, status)
        self.assertIn(f"run {LIVE_COMMAND} on each engine", lines[1])
        self.assertEqual("ci/done cannot tell whether the live gate ran.", lines[2])

    def test_passing_with_a_change_to_what_ships_names_the_package_step(
        self,
    ) -> None:
        changed = frozenset(
            {
                "crates/betake-protocol/src/lib.rs",
                "Cargo.lock",
                "nix/package.nix",
                "flake.nix",
                "devenv.lock",
                "boundary/frames.py",
                "tests/test_done.py",
            }
        )
        status, lines = check(lambda: clean(changed), FakeRunner())
        self.assertEqual(0, status)
        self.assertEqual(
            "package: Cargo.lock, crates/betake-protocol/src/lib.rs, devenv.lock "
            "and 2 more change the packaged binaries; "
            "run devenv shell -- ci/tier1 package, which needs the network.",
            lines[1],
        )
        self.assertEqual(3, len(lines))

    def test_a_change_to_embedded_data_names_the_package_step(self) -> None:
        changed = frozenset({"fixtures/firefox/scripts/SCROLL_SCRIPT.js"})
        _, lines = check(lambda: clean(changed), FakeRunner())
        self.assertEqual(
            "package: fixtures/firefox/scripts/SCROLL_SCRIPT.js change the packaged binaries; "
            "run devenv shell -- ci/tier1 package, which needs the network.",
            lines[1],
        )

    def test_a_change_to_the_go_dependencies_names_the_package_step(self) -> None:
        changed = frozenset({"tailnet/go.sum"})
        _, lines = check(lambda: clean(changed), FakeRunner())
        self.assertEqual(
            "package: tailnet/go.sum change the packaged binaries; "
            "run devenv shell -- ci/tier1 package, which needs the network.",
            lines[1],
        )

    def test_the_experiment_instructions_do_not_name_the_package_step(self) -> None:
        changed = frozenset({"src/betake/firefox_experiment/AGENTS.md"})
        _, lines = check(lambda: clean(changed), FakeRunner())
        self.assertFalse(any(line.startswith("package:") for line in lines))

    def test_the_helper_instructions_do_not_name_the_package_step(self) -> None:
        changed = frozenset({"tailnet/AGENTS.md"})
        _, lines = check(lambda: clean(changed), FakeRunner())
        self.assertFalse(any(line.startswith("package:") for line in lines))

    def test_passing_without_a_base_says_the_live_gate_is_unknown(self) -> None:
        worktree = clean()
        unknown = Worktree(worktree.tracked, changed=None)
        _, lines = check(lambda: unknown, FakeRunner())
        self.assertIn(f"{BASE_REF} is missing", lines[1])


class StepTests(unittest.TestCase):
    def test_a_unit_failure_names_the_modules_to_rerun(self) -> None:
        output = (
            "FAIL: test_one (test_alpha.AlphaTests.test_one)\n"
            "ERROR: test_two (test_alpha.AlphaTests.test_two)\n"
            "FAIL: test_three (tests.test_unit_runner.T.test_three)\n"
            "ERROR: setUpClass (test_gamma.GammaTests)\n"
            "ERROR: test_beta (unittest.loader._FailedTest.test_beta)\n"
        )
        _, lines = check(clean, FakeRunner("ci/tier1 unit", output))
        self.assertEqual(
            "unit failed; rerun them with devenv shell -- uv run python -m unittest "
            "tests.test_alpha tests.test_unit_runner tests.test_gamma "
            f"tests.test_beta, then {DONE_COMMAND}",
            lines[-1],
        )

    def test_a_unit_failure_without_a_test_module_reruns_the_suite(self) -> None:
        _, lines = check(clean, FakeRunner("ci/tier1 unit", "Traceback\n"))
        self.assertEqual(
            "unit failed; rerun it alone with devenv shell -- ci/tier1 unit, "
            f"then {DONE_COMMAND}",
            lines[-1],
        )

    def test_the_steps_are_the_checks_devenv_test_runs(self) -> None:
        devenv = (REPOSITORY_ROOT / "devenv.nix").read_text(encoding="utf-8")
        found = ENTER_TEST.search(devenv)
        assert found is not None
        checks = {
            tuple(shlex.split(line))
            for line in found.group(1).splitlines()
            if line.strip() and not line.strip().endswith("--version")
        }
        self.assertEqual(checks, {step.command for step in STEPS} | {PACKAGE_COMMAND})


def run_git(root: Path, *arguments: str) -> str:
    return subprocess.run(
        [
            "git",
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
            *arguments,
        ],
        cwd=root,
        check=True,
        capture_output=True,
        text=True,
    ).stdout


def based_repository(root: Path) -> None:
    run_git(root, "init", "-q", "-b", "main")
    (root / "base.py").write_text("x = 1\n")
    (root / "old.bin").write_bytes(SQLITE_MAGIC + b"rows")
    run_git(root, "add", "base.py", "old.bin")
    run_git(root, "commit", "-q", "-m", "base")
    run_git(root, "update-ref", f"refs/remotes/{BASE_REF}", "HEAD")


UNTRACK_STORE = "store.bin: runtime data; untrack it with git rm --cached -- store.bin"
UNSTAGE_BASE = "base.py: runtime data; unstage it with git restore --staged -- base.py"


def commit_signature(root: Path, path: str) -> str:
    (root / path).write_bytes(SQLITE_MAGIC + b"rows")
    run_git(root, "add", path)
    run_git(root, "commit", "-q", "-m", "sign")
    return run_git(root, "rev-parse", "HEAD").strip()


def rewrite(path: str, commit: str) -> str:
    return (
        f"{path}: runtime data added in commit {commit}; "
        f"remove it from that commit with git rebase -i {BASE_REF}"
    )


class StoredContentTests(unittest.TestCase):
    def test_only_changed_paths_are_read_for_sqlite_content(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            based_repository(root)
            (root / "store.bin").write_bytes(SQLITE_MAGIC + b"rows")
            run_git(root, "add", "store.bin")
            self.assertEqual([UNTRACK_STORE], runtime_problems(read_worktree(root)))

    def test_without_a_base_every_tracked_file_is_read(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            based_repository(root)
            run_git(root, "update-ref", "-d", f"refs/remotes/{BASE_REF}")
            self.assertEqual(
                ["old.bin: runtime data; untrack it with git rm --cached -- old.bin"],
                runtime_problems(read_worktree(root)),
            )

    def test_a_staged_blob_hidden_by_a_clean_file_is_refused(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            based_repository(root)
            (root / "store.bin").write_bytes(SQLITE_MAGIC + b"rows")
            run_git(root, "add", "store.bin")
            (root / "store.bin").write_text("clean\n")
            (root / "base.py").write_bytes(SQLITE_MAGIC)
            run_git(root, "add", "base.py")
            (root / "base.py").write_text("x = 1\n")
            self.assertEqual(
                [UNSTAGE_BASE, UNTRACK_STORE],
                runtime_problems(read_worktree(root)),
            )

    def test_a_staged_blob_over_clean_content_in_head_is_unstaged(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            based_repository(root)
            (root / "base.py").write_bytes(SQLITE_MAGIC)
            run_git(root, "add", "base.py")
            (root / "base.py").write_text("x = 2\n")
            self.assertEqual([UNSTAGE_BASE], runtime_problems(read_worktree(root)))

    def test_a_blob_added_then_deleted_on_the_branch_is_refused(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            based_repository(root)
            (root / "store.bin").write_bytes(SQLITE_MAGIC + b"rows")
            run_git(root, "add", "store.bin")
            run_git(root, "commit", "-q", "-m", "add")
            run_git(root, "rm", "-q", "store.bin")
            run_git(root, "commit", "-q", "-m", "delete")
            worktree = read_worktree(root)
            commit = worktree.added_on_branch["store.bin"]
            self.assertEqual(
                [
                    (
                        f"store.bin: runtime data added in commit {commit}; "
                        f"remove it from that commit with git rebase -i {BASE_REF}"
                    )
                ],
                runtime_problems(worktree),
            )

    def test_a_signature_in_head_hidden_by_a_clean_index_is_refused(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            based_repository(root)
            commit = commit_signature(root, "store.bin")
            (root / "store.bin").write_text("clean\n")
            run_git(root, "add", "store.bin")
            self.assertEqual(
                [rewrite("store.bin", commit)], runtime_problems(read_worktree(root))
            )

    def test_a_signature_written_by_a_later_commit_then_deleted_is_refused(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            based_repository(root)
            (root / "store.bin").write_text("clean\n")
            run_git(root, "add", "store.bin")
            run_git(root, "commit", "-q", "-m", "add")
            commit = commit_signature(root, "store.bin")
            run_git(root, "rm", "-q", "store.bin")
            run_git(root, "commit", "-q", "-m", "delete")
            self.assertEqual(
                [rewrite("store.bin", commit)], runtime_problems(read_worktree(root))
            )

    def test_a_signature_written_by_a_merge_then_deleted_is_refused(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            based_repository(root)
            run_git(root, "checkout", "-q", "-b", "side")
            (root / "store.bin").write_text("clean\n")
            run_git(root, "add", "store.bin")
            run_git(root, "commit", "-q", "-m", "side")
            run_git(root, "checkout", "-q", "main")
            run_git(root, "merge", "-q", "--no-ff", "--no-commit", "side")
            commit = commit_signature(root, "store.bin")
            run_git(root, "rm", "-q", "store.bin")
            run_git(root, "commit", "-q", "-m", "delete")
            self.assertEqual(
                [rewrite("store.bin", commit)], runtime_problems(read_worktree(root))
            )

    def test_a_committed_signature_untracked_from_the_index_needs_a_rewrite(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            based_repository(root)
            commit = commit_signature(root, "base.py")
            run_git(root, "rm", "-q", "--cached", "base.py")
            self.assertEqual(
                [rewrite("base.py", commit)], runtime_problems(read_worktree(root))
            )


class ReadWorktreeTests(unittest.TestCase):
    def test_reads_tracked_paths_branch_additions_and_changes(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            run_git(root, "init", "-q", "-b", "main")
            (root / "base.py").write_text("x = 1\n")
            run_git(root, "add", "base.py")
            run_git(root, "commit", "-q", "-m", "base")
            run_git(root, "update-ref", f"refs/remotes/{BASE_REF}", "HEAD")
            (root / "kept.db").write_text("rows")
            run_git(root, "add", "-f", "kept.db")
            run_git(root, "commit", "-q", "-m", "add")
            run_git(root, "rm", "-q", "--cached", "kept.db")
            (root / "staged.py").write_text("y = 1\n")
            run_git(root, "add", "staged.py")
            (root / "loose.py").write_text("z = 1\n")
            worktree = read_worktree(root)
            self.assertEqual(
                frozenset({"base.py", "kept.db", "staged.py"}), worktree.tracked
            )
            self.assertEqual(["kept.db"], list(worktree.added_on_branch))
            self.assertEqual(
                frozenset({"kept.db", "staged.py", "loose.py"}), worktree.changed
            )

    def test_a_missing_base_leaves_the_changes_unknown(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            run_git(root, "init", "-q", "-b", "main")
            (root / "base.py").write_text("x = 1\n")
            run_git(root, "add", "base.py")
            run_git(root, "commit", "-q", "-m", "base")
            self.assertIsNone(read_worktree(root).changed)


if __name__ == "__main__":
    unittest.main()
