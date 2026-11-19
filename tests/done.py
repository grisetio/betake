from __future__ import annotations

import fnmatch
import re
import shlex
import subprocess
import sys
from collections.abc import Callable, Iterable, Mapping, Sequence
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
REQUIRED_CHECK = "tier1"
LIVE_GATE_PATHS = (
    "src/betake/driver.py",
    "src/betake/firefox_*.py",
    "src/betake/firefox_experiment/*",
    "src/betake/observation.py",
    "src/betake/reference.py",
    "src/betake/read_refs.py",
    "src/betake/output_bounds.py",
    "src/betake/frames.py",
    "src/betake/aria_roles.py",
    "src/betake/page_*.py",
    "src/betake/look.py",
    "src/betake/look_image.py",
    "src/betake/readability.js",
    "src/betake/told_apart.py",
    "engine/firefox/patches/*",
    "engine/firefox/series",
    "engine/playwright/*",
    "tests/live_*.py",
    "tests/test_live_*.py",
)
LISTED_LIVE_GATE_PATHS = 3

Runner = Callable[[Sequence[str]], tuple[int, str]]


UNITTEST_FAILURE = re.compile(r"^(?:FAIL|ERROR): (\S+) \(([^)\s]+)\)", re.MULTILINE)
FAILED_IMPORT = "unittest.loader._FailedTest"
UNIT_COMMAND = ("ci/tier1", "unit")


def rerun(command: Sequence[str]) -> str:
    return f"rerun it alone with devenv shell -- {shlex.join(command)}"


def failing_modules(output: str) -> list[str]:
    modules = (
        test if where.startswith(FAILED_IMPORT) else where.split(".", 1)[0]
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
        "devenv shell -- ruff format src tests engine fixes the format lines; fix the rest",
    ),
    Step("lock", ("uv", "lock", "--check"), "run devenv shell -- uv lock"),
    Step("typecheck", ("typecheck",)),
    Step("go", ("ci/tier1", "go")),
    Step("unit", UNIT_COMMAND),
)


@dataclass(frozen=True)
class Worktree:
    tracked: frozenset[str]
    added_on_branch: Mapping[str, str] = field(default_factory=dict)
    changed: frozenset[str] | None = frozenset()
    signed: frozenset[str] = frozenset()

    def holds_runtime_data(self, path: str) -> bool:
        return is_runtime_artifact(path) or path in self.signed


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


def merge_base(root: Path) -> str | None:
    found = subprocess.run(
        ["git", "merge-base", "HEAD", BASE_REF],
        cwd=root,
        check=False,
        capture_output=True,
        text=True,
    )
    return found.stdout.strip() if found.returncode == 0 else None


def additions(log: str) -> dict[str, str]:
    added: dict[str, str] = {}
    commit = ""
    for line in log.splitlines():
        if line.startswith("\x00"):
            commit = line.removeprefix("\x00")
        elif line:
            added.setdefault(line, commit)
    return added


def stored_objects(
    paths: Iterable[str], indexed: frozenset[str], added: Mapping[str, str]
) -> list[tuple[str, str]]:
    return [
        *(
            (path, f":{path}" if path in indexed else f"HEAD:{path}")
            for path in sorted(paths)
        ),
        *((path, f"{commit}:{path}") for path, commit in added.items()),
    ]


def signed_paths(root: Path, objects: Sequence[tuple[str, str]]) -> frozenset[str]:
    output = subprocess.run(
        ["git", "cat-file", "--batch", "-Z"],
        cwd=root,
        check=True,
        capture_output=True,
        input=b"".join(f"{name}\x00".encode() for _, name in objects),
    ).stdout
    signed: set[str] = set()
    offset = 0
    for path, _ in objects:
        end = output.index(b"\x00", offset)
        header = output[offset:end].split(b" ")
        offset = end + 1
        if header[-1] in (b"missing", b"ambiguous"):
            continue
        size = int(header[2])
        if header[1] == b"blob" and contains_runtime_artifact_signature(
            output[offset : offset + size]
        ):
            signed.add(path)
        offset += size + 1
    return frozenset(signed)


def read_worktree(root: Path = REPOSITORY_ROOT) -> Worktree:
    indexed = entries(git(root, "ls-files", "-z"))
    tracked = indexed | entries(git(root, "ls-tree", "-r", "-z", "--name-only", "HEAD"))
    base = merge_base(root)
    if base is None:
        signed = signed_paths(root, stored_objects(tracked, indexed, {}))
        return Worktree(tracked, changed=None, signed=signed)
    log = git(
        root,
        "log",
        "--reverse",
        "--no-renames",
        "--diff-filter=A",
        "--name-only",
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
    added = additions(log)
    signed = signed_paths(root, stored_objects(tracked & changed, indexed, added))
    return Worktree(tracked, added, changed | untracked, signed)


def removal(worktree: Worktree, path: str, kind: str) -> str:
    commit = worktree.added_on_branch.get(path)
    if commit is not None:
        return (
            f"{path}: {kind} added in commit {commit}; "
            f"remove it from that commit with git rebase -i {BASE_REF}"
        )
    return f"{path}: {kind}; untrack it with git rm --cached -- {shlex.quote(path)}"


def every_path(worktree: Worktree) -> list[str]:
    return sorted(worktree.tracked | set(worktree.added_on_branch))


def runtime_problems(worktree: Worktree) -> list[str]:
    return [
        removal(worktree, path, "runtime data")
        for path in every_path(worktree)
        if worktree.holds_runtime_data(path)
    ]


def scratch_problems(worktree: Worktree) -> list[str]:
    return [
        removal(worktree, path, "scratch")
        for path in every_path(worktree)
        if path.startswith(SCRATCH_DIRECTORY)
    ]


def live_gate_paths(changed: Iterable[str]) -> list[str]:
    return sorted(
        path
        for path in changed
        if any(fnmatch.fnmatchcase(path, pattern) for pattern in LIVE_GATE_PATHS)
    )


def live_gate_command() -> str:
    from tests.live_engines import DEFAULT_ENGINE

    return f"devenv shell -- uv run python -m tests.live_gate {DEFAULT_ENGINE.value}"


def live_gate_lines(changed: frozenset[str] | None) -> list[str]:
    if changed is None:
        return [
            f"{BASE_REF} is missing, so ci/done cannot tell whether the live gate applies."
        ]
    reached = live_gate_paths(changed)
    if not reached:
        return []
    listed = ", ".join(reached[:LISTED_LIVE_GATE_PATHS])
    more = len(reached) - LISTED_LIVE_GATE_PATHS
    named = f"{listed} and {more} more" if more > 0 else listed
    return [
        f"live gate: {named} reach browser code; run {live_gate_command()} on each engine they reach.",
        "ci/done cannot tell whether the live gate ran.",
    ]


def run_quietly(command: Sequence[str]) -> tuple[int, str]:
    completed = subprocess.run(
        command,
        cwd=REPOSITORY_ROOT,
        check=False,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    return completed.returncode, completed.stdout


def check(read: Callable[[], Worktree], runner: Runner) -> tuple[int, list[str]]:
    worktree = read()
    for problems in (runtime_problems(worktree), scratch_problems(worktree)):
        if problems:
            return 1, problems
    for step in STEPS:
        status, output = runner(step.command)
        if status != 0:
            return 1, [*output.rstrip().splitlines(), step.failure(output)]
    names = ", ".join(step.name for step in STEPS)
    return 0, [
        f"done locally: runtime data, scratch, {names} pass.",
        *live_gate_lines(worktree.changed),
        f"next: open a pull request; it merges once its required {REQUIRED_CHECK} check passes.",
    ]


def main() -> int:
    status, lines = check(read_worktree, run_quietly)
    print("\n".join(lines), file=sys.stdout if status == 0 else sys.stderr)
    return status


if __name__ == "__main__":
    raise SystemExit(main())
