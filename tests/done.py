from __future__ import annotations

import fnmatch
import os
import re
import shlex
import subprocess
import sys
import threading
from collections.abc import Callable, Iterable, Mapping, Sequence
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from pathlib import Path

from tests.runtime_artifact_test_support import (
    contains_runtime_artifact_signature,
    is_runtime_artifact,
)

REPOSITORY_ROOT = Path(__file__).resolve().parents[1]
BASE_REF = "origin/main"
SCRATCH_DIRECTORY = ".work/"
DONE_COMMAND = "devenv shell -- ci/done"
LIVE_COMMAND = "devenv shell -- ci/live"
REQUIRED_CHECK = "tier1"
LIVE_GATE_PATHS = (
    "crates/betake-cdp/*",
    "crates/betake-chrome-adapter/*",
    "crates/betake-firefox/*",
    "crates/betake-firefox-adapter/*",
    "crates/betake-image/*",
    "crates/betake-lab-adapter/*",
    "crates/betake-observation/*",
    "crates/betake-page/*",
    "crates/betake-page-data/*",
    "crates/betake-webkit/*",
    "crates/betake-webkit-adapter/*",
    "src/betake/firefox_experiment/*",
    "src/betake/readability.js",
    "engine/firefox/patches/*",
    "engine/firefox/series",
    "engine/playwright/*",
    "tests/live_*.py",
    "tests/test_live_*.py",
)
PACKAGE_COMMAND = ("ci/tier1", "package")
PACKAGE_STEP = shlex.join(PACKAGE_COMMAND)
PACKAGE_PATHS = (
    "flake.nix",
    "nix/*",
    "devenv.lock",
    "Cargo.toml",
    "Cargo.lock",
    "crates/*",
    "fixtures/firefox/scripts/*",
    "src/betake/firefox_experiment/*",
    "src/betake/readability.js",
    "tailnet/*",
)
UNPACKAGED_PATHS = (
    "src/betake/firefox_experiment/AGENTS.md",
    "tailnet/AGENTS.md",
)
LISTED_PATHS = 3

Runner = Callable[[Sequence[str]], tuple[int, str]]


BINARY_VARIABLES = (
    ("BETAKE_BIN", "betake"),
    ("BETAKE_BROKER_BIN", "betake-broker"),
    ("BETAKE_FIREFOX_ADAPTER_BIN", "betake-firefox-adapter"),
    ("BETAKE_BOUNDARY_BIN", "betake-boundary"),
    ("BETAKE_FAKE_ADAPTER_BIN", "betake-fake-adapter"),
)

UNITTEST_FAILURE = re.compile(r"^(?:FAIL|ERROR): (\S+) \(([^)\s]+)\)", re.MULTILINE)
FAILED_IMPORT = "unittest.loader._FailedTest"
UNIT_COMMAND = ("ci/tier1", "unit")


def rerun(command: Sequence[str]) -> str:
    return f"rerun it alone with devenv shell -- {shlex.join(command)}"


def failing_modules(output: str) -> list[str]:
    modules = (
        test
        if where.startswith(FAILED_IMPORT)
        else where.removeprefix("tests.").split(".", 1)[0]
        for test, where in UNITTEST_FAILURE.findall(output)
    )
    return list(dict.fromkeys(f"tests.{module}" for module in modules))


@dataclass(frozen=True)
class Step:
    name: str
    command: tuple[str, ...]
    remedy: str = ""

    def failure(self, output: str) -> str:
        return f"{self.name} failed; {self.remedy or self.next_step(output)}, then {DONE_COMMAND}"

    def next_step(self, output: str) -> str:
        if self.command != UNIT_COMMAND:
            return rerun(self.command)
        modules = failing_modules(output)
        if not modules or not all(
            module.removeprefix("tests.").startswith("test_") for module in modules
        ):
            return rerun(self.command)
        return f"rerun them with devenv shell -- uv run python -m unittest {' '.join(modules)}"


STEPS = (
    Step(
        "lint",
        ("ci/tier1", "lint"),
        "devenv shell -- ruff format tests fixes the format lines; fix the rest",
    ),
    Step("lock", ("uv", "lock", "--check"), "run devenv shell -- uv lock"),
    Step("typecheck", ("typecheck",)),
    Step("go", ("ci/tier1", "go")),
    Step(
        "rust-lint",
        ("ci/tier1", "rust-lint"),
        "devenv shell -- cargo fmt fixes the format lines; fix the rest",
    ),
    Step("rust-test", ("ci/tier1", "rust-test")),
    Step("unit", UNIT_COMMAND),
    Step("boundary", ("ci/tier1", "boundary")),
    Step("broker-boundary", ("ci/tier1", "broker-boundary")),
)


@dataclass(frozen=True)
class Worktree:
    tracked: frozenset[str]
    added_on_branch: Mapping[str, str] = field(default_factory=dict)
    changed: frozenset[str] | None = frozenset()
    signed: frozenset[str] = frozenset()
    signed_on_branch: Mapping[str, str] = field(default_factory=dict)
    clean_in_head: frozenset[str] = frozenset()

    def holds_runtime_data(self, path: str) -> bool:
        return (
            is_runtime_artifact(path)
            or path in self.signed
            or path in self.signed_on_branch
        )

    def runtime_commit(self, path: str) -> str | None:
        if path in self.signed_on_branch:
            return self.signed_on_branch[path]
        if is_runtime_artifact(path):
            return self.added_on_branch.get(path)
        return None

    def unstages(self, path: str) -> bool:
        return path in self.clean_in_head and not is_runtime_artifact(path)


def git(root: Path, *arguments: str) -> str:
    return subprocess.run(
        ["git", "-c", "core.quotePath=false", *arguments],
        cwd=root,
        check=True,
        capture_output=True,
        text=True,
    ).stdout


def entries(output: str) -> frozenset[str]:
    return frozenset(entry for entry in output.split("\x00") if entry)


def blobs(output: str) -> dict[str, str]:
    return {
        path: blob for blob, path in (entry.split("\t", 1) for entry in entries(output))
    }


def merge_base(root: Path) -> str | None:
    found = subprocess.run(
        ["git", "merge-base", "HEAD", BASE_REF],
        cwd=root,
        check=False,
        capture_output=True,
        text=True,
    )
    return found.stdout.strip() if found.returncode == 0 else None


@dataclass(frozen=True)
class Write:
    commit: str
    status: str
    blob: str
    path: str


def branch_writes(log: str) -> list[Write]:
    writes: list[Write] = []
    commit = ""
    for line in log.splitlines():
        if line.startswith("\x00"):
            commit = line.removeprefix("\x00")
        elif line.startswith(":"):
            change, path = line.split("\t", 1)
            *_, blob, status = change.split(" ")
            if status != "D":
                writes.append(Write(commit, status, blob, path))
    return writes


def signed_blobs(root: Path, stored: Iterable[str]) -> frozenset[str]:
    names = sorted(set(stored))
    output = subprocess.run(
        ["git", "cat-file", "--batch", "-Z"],
        cwd=root,
        check=True,
        capture_output=True,
        input=b"".join(f"{name}\x00".encode() for name in names),
    ).stdout
    signed: set[str] = set()
    offset = 0
    for name in names:
        end = output.index(b"\x00", offset)
        header = output[offset:end].split(b" ")
        offset = end + 1
        if header[-1] in (b"missing", b"ambiguous"):
            continue
        size = int(header[2])
        if header[1] == b"blob" and contains_runtime_artifact_signature(
            output[offset : offset + size]
        ):
            signed.add(name)
        offset += size + 1
    return frozenset(signed)


def read_worktree(root: Path = REPOSITORY_ROOT) -> Worktree:
    listing = "--format=%(objectname)%x09%(path)"
    indexed = blobs(git(root, "ls-files", "-z", listing))
    committed = blobs(git(root, "ls-tree", "-r", "-z", listing, "HEAD"))
    tracked = frozenset(indexed | committed)
    base = merge_base(root)
    if base is None:
        stored = [*indexed.items(), *committed.items()]
        found = signed_blobs(root, (blob for _, blob in stored))
        signed = frozenset(path for path, blob in stored if blob in found)
        return Worktree(
            tracked,
            changed=None,
            signed=signed,
            clean_in_head=clean_in_head(signed, committed, found),
        )
    log = git(
        root,
        "log",
        "--reverse",
        "--no-renames",
        "--raw",
        "--diff-merges=first-parent",
        "--no-abbrev",
        "--format=%x00%h",
        f"{base}..HEAD",
    )
    changed = frozenset[str]().union(
        *(
            entries(git(root, "diff", "--no-renames", "--name-only", "-z", *compared))
            for compared in ((base,), ("--cached", base), (base, "HEAD"))
        )
    )
    untracked = entries(git(root, "ls-files", "--others", "--exclude-standard", "-z"))
    writes = branch_writes(log)
    staged = {path: blob for path, blob in indexed.items() if path in changed}
    found = signed_blobs(
        root,
        [
            *staged.values(),
            *(committed[path] for path in staged if path in committed),
            *(write.blob for write in writes),
        ],
    )
    added: dict[str, str] = {}
    signed_on_branch: dict[str, str] = {}
    for write in writes:
        if write.status == "A":
            added.setdefault(write.path, write.commit)
        if write.blob in found:
            signed_on_branch.setdefault(write.path, write.commit)
    signed = frozenset(path for path, blob in staged.items() if blob in found)
    return Worktree(
        tracked,
        added,
        changed | untracked,
        signed,
        signed_on_branch,
        clean_in_head(signed, committed, found),
    )


def clean_in_head(
    signed: frozenset[str], committed: Mapping[str, str], found: frozenset[str]
) -> frozenset[str]:
    return frozenset(
        path for path in signed if path in committed and committed[path] not in found
    )


def removal(path: str, kind: str, commit: str | None, unstages: bool = False) -> str:
    if commit is not None:
        return (
            f"{path}: {kind} added in commit {commit}; "
            f"remove it from that commit with git rebase -i {BASE_REF}"
        )
    if unstages:
        return f"{path}: {kind}; unstage it with git restore --staged -- {shlex.quote(path)}"
    return f"{path}: {kind}; untrack it with git rm --cached -- {shlex.quote(path)}"


def every_path(worktree: Worktree) -> list[str]:
    return sorted(
        worktree.tracked
        | set(worktree.added_on_branch)
        | set(worktree.signed_on_branch)
    )


def runtime_problems(worktree: Worktree) -> list[str]:
    return [
        removal(
            path,
            "runtime data",
            worktree.runtime_commit(path),
            worktree.unstages(path),
        )
        for path in every_path(worktree)
        if worktree.holds_runtime_data(path)
    ]


def scratch_problems(worktree: Worktree) -> list[str]:
    return [
        removal(path, "scratch", worktree.added_on_branch.get(path))
        for path in every_path(worktree)
        if path.startswith(SCRATCH_DIRECTORY)
    ]


def matching(changed: Iterable[str], patterns: Sequence[str]) -> list[str]:
    return sorted(
        path
        for path in changed
        if any(fnmatch.fnmatchcase(path, pattern) for pattern in patterns)
    )


def named(paths: Sequence[str]) -> str:
    listed = ", ".join(paths[:LISTED_PATHS])
    more = len(paths) - LISTED_PATHS
    return f"{listed} and {more} more" if more > 0 else listed


def live_gate_paths(changed: Iterable[str]) -> list[str]:
    return matching(changed, LIVE_GATE_PATHS)


def package_paths(changed: Iterable[str]) -> list[str]:
    return [
        path
        for path in matching(changed, PACKAGE_PATHS)
        if path not in UNPACKAGED_PATHS
    ]


def live_gate_lines(changed: frozenset[str] | None) -> list[str]:
    if changed is None:
        return [
            f"{BASE_REF} is missing, so ci/done cannot tell whether the live gate or {PACKAGE_STEP} applies."
        ]
    reached = live_gate_paths(changed)
    if not reached:
        return []
    return [
        f"live gate: {named(reached)} reach browser code; run {LIVE_COMMAND} on each engine they reach.",
        "ci/done cannot tell whether the live gate ran.",
    ]


def package_lines(changed: frozenset[str] | None) -> list[str]:
    packaged = package_paths(changed or ())
    if not packaged:
        return []
    return [
        f"package: {named(packaged)} change the packaged binaries; run devenv shell -- {PACKAGE_STEP}, which needs the network."
    ]


STEP_LANES: tuple[tuple[str, ...], ...] = (
    ("lint",),
    ("lock",),
    ("typecheck",),
    ("go",),
    ("rust-lint", "rust-test"),
    ("unit",),
    ("boundary",),
    ("broker-boundary",),
)


def _lane_workers(cpus: int | None = None) -> int:
    budget = max(1, (os.cpu_count() or 4) if cpus is None else cpus)
    return min(len(STEP_LANES), min(4, max(1, budget // 2)))


def step_environment(
    command: Sequence[str], environ: Mapping[str, str] = os.environ
) -> dict[str, str]:
    env = dict(environ)
    budget = max(1, os.cpu_count() or 4)
    lanes = _lane_workers(budget)
    per_step = str(max(1, budget // lanes))
    cmd = tuple(command)
    if cmd == UNIT_COMMAND and "BETAKE_UNIT_WORKERS" not in env:
        env["BETAKE_UNIT_WORKERS"] = per_step
    if cmd == ("ci/tier1", "rust-test") and "NEXTEST_TEST_THREADS" not in env:
        env["NEXTEST_TEST_THREADS"] = per_step
    if (
        cmd in {("ci/tier1", "boundary"), ("ci/tier1", "broker-boundary")}
        and "BETAKE_BOUNDARY_WORKERS" not in env
    ):
        env["BETAKE_BOUNDARY_WORKERS"] = per_step
    return env


def binary_build(
    environ: Mapping[str, str], root: Path = REPOSITORY_ROOT
) -> tuple[tuple[str, ...] | None, dict[str, str]]:
    missing = [
        (variable, name)
        for variable, name in BINARY_VARIABLES
        if not environ.get(variable)
    ]
    if not missing:
        return None, {}
    target = Path(environ.get("CARGO_TARGET_DIR") or root / "target") / "debug"
    command: tuple[str, ...] = ("cargo", "build", "--quiet", "--locked")
    for _, name in missing:
        command += ("--bin", name)
    return command, {variable: str(target / name) for variable, name in missing}


def run_quietly(command: Sequence[str]) -> tuple[int, str]:
    completed = subprocess.run(
        command,
        cwd=REPOSITORY_ROOT,
        env=step_environment(command),
        check=False,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    return completed.returncode, completed.stdout


def check(
    read: Callable[[], Worktree],
    runner: Runner,
    *,
    max_workers: int | None = None,
    build: tuple[str, ...] | None = None,
) -> tuple[int, list[str]]:
    worktree = read()
    for problems in (runtime_problems(worktree), scratch_problems(worktree)):
        if problems:
            return 1, problems
    if build is not None:
        status, output = runner(build)
        if status != 0:
            step = Step("build", build)
            return 1, [*output.rstrip().splitlines(), step.failure(output)]
    steps_by_name = {step.name: step for step in STEPS}
    outcomes: dict[str, tuple[int, str]] = {}
    failed = threading.Event()
    lock = threading.Lock()

    def run_lane(names: tuple[str, ...]) -> None:
        for name in names:
            if failed.is_set():
                return
            step = steps_by_name[name]
            status, output = runner(step.command)
            with lock:
                outcomes[name] = (status, output)
            if status != 0:
                failed.set()
                return

    workers = _lane_workers() if max_workers is None else max(1, max_workers)
    if workers == 1:
        for lane in STEP_LANES:
            run_lane(lane)
            if failed.is_set():
                break
    else:
        with ThreadPoolExecutor(max_workers=workers) as pool:
            futures = [pool.submit(run_lane, lane) for lane in STEP_LANES]
            for future in futures:
                future.result()

    for step in STEPS:
        recorded = outcomes.get(step.name)
        if recorded is not None and recorded[0] != 0:
            return 1, [*recorded[1].rstrip().splitlines(), step.failure(recorded[1])]
    names = ", ".join(step.name for step in STEPS)
    return 0, [
        f"done locally: runtime data, scratch, {names} pass.",
        *live_gate_lines(worktree.changed),
        *package_lines(worktree.changed),
        f"next: open a pull request; it merges once its required {REQUIRED_CHECK} check passes.",
    ]


def main() -> int:
    build, built = binary_build(os.environ)
    os.environ.update(built)
    status, lines = check(read_worktree, run_quietly, build=build)
    print("\n".join(lines), file=sys.stdout if status == 0 else sys.stderr)
    return status


if __name__ == "__main__":
    raise SystemExit(main())
