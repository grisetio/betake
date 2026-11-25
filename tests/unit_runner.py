from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
import tempfile
import time
from collections.abc import Callable, Mapping, Sequence
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path

TESTS_DIR = Path(__file__).resolve().parent
REPOSITORY_ROOT = TESTS_DIR.parent
WORKERS_ENV = "BETAKE_UNIT_WORKERS"
RAN_TESTS = re.compile(r"^Ran (\d+) tests? in ", re.MULTILINE)


@dataclass(frozen=True)
class ShardResult:
    modules: tuple[str, ...]
    returncode: int
    output: str
    tests: int
    duration_seconds: float


ShardRunner = Callable[[Sequence[str], Path], ShardResult]


def unit_modules(tests_dir: Path = TESTS_DIR) -> list[str]:
    return [
        f"tests.{path.stem}"
        for path in sorted(tests_dir.glob("test_*.py"))
        if not path.name.startswith("test_live_")
    ]


def default_workers(environ: Mapping[str, str] = os.environ) -> int:
    configured = environ.get(WORKERS_ENV)
    if configured:
        try:
            value = int(configured)
        except ValueError:
            pass
        else:
            if value >= 1:
                return value
    return max(1, min(os.cpu_count() or 4, 8))


def pack_shards(
    modules: Sequence[str],
    workers: int,
    weights: Mapping[str, float] | None = None,
) -> list[list[str]]:
    if not modules:
        return []
    count = max(1, min(workers, len(modules)))
    ordered = sorted(
        modules,
        key=lambda module: (-(weights.get(module, 1.0) if weights else 1.0), module),
    )
    buckets: list[list[str]] = [[] for _ in range(count)]
    totals = [0.0] * count
    for module in ordered:
        index = min(range(count), key=lambda i: (totals[i], len(buckets[i]), i))
        buckets[index].append(module)
        totals[index] += weights.get(module, 1.0) if weights else 1.0
    return [bucket for bucket in buckets if bucket]


def module_weights(tests_dir: Path = TESTS_DIR) -> dict[str, float]:
    weights: dict[str, float] = {}
    for path in tests_dir.glob("test_*.py"):
        if path.name.startswith("test_live_"):
            continue
        try:
            weights[f"tests.{path.stem}"] = float(max(1, path.stat().st_size))
        except OSError:
            weights[f"tests.{path.stem}"] = 1.0
    return weights


def run_shard(modules: Sequence[str], scratch: Path) -> ShardResult:
    started = time.monotonic()
    env = {**os.environ, "TMPDIR": str(scratch)}
    completed = subprocess.run(
        [sys.executable, "-m", "unittest", "-q", "-b", *modules],
        cwd=REPOSITORY_ROOT,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        check=False,
    )
    match = RAN_TESTS.search(completed.stdout)
    ran = int(match.group(1)) if match else 0
    return ShardResult(
        modules=tuple(modules),
        returncode=completed.returncode,
        output=completed.stdout,
        tests=ran,
        duration_seconds=round(max(0.0, time.monotonic() - started), 3),
    )


def run_unit_suite(
    modules: Sequence[str],
    workers: int,
    runner: ShardRunner = run_shard,
    weights: Mapping[str, float] | None = None,
) -> tuple[int, list[ShardResult]]:
    shards = pack_shards(modules, workers, weights)
    if not shards:
        return 1, []
    with tempfile.TemporaryDirectory(prefix="u") as base:
        roots: list[Path] = []
        for index in range(len(shards)):
            root = Path(base) / f"w{index}"
            root.mkdir()
            roots.append(root)
        if len(shards) == 1:
            results = [runner(shards[0], roots[0])]
        else:
            with ThreadPoolExecutor(max_workers=len(shards)) as pool:
                futures = [
                    pool.submit(runner, shard, root)
                    for shard, root in zip(shards, roots, strict=True)
                ]
                results = [future.result() for future in futures]
    ok = all(result.returncode == 0 and result.tests > 0 for result in results)
    return (0 if ok else 1), results


def parse_args(argv: Sequence[str]) -> tuple[int | None, list[str]]:
    parser = argparse.ArgumentParser(prog="python -m tests.unit_runner", add_help=False)
    parser.add_argument("--workers", type=int)
    known, remainder = parser.parse_known_args(argv)
    return known.workers, remainder


def main(argv: Sequence[str] | None = None) -> int:
    workers_arg, remainder = parse_args(sys.argv[1:] if argv is None else argv)
    if remainder:
        completed = subprocess.run(
            [
                sys.executable,
                "-m",
                "unittest",
                "discover",
                "-s",
                "tests",
                "-q",
                "-b",
                *remainder,
            ],
            cwd=REPOSITORY_ROOT,
            check=False,
        )
        return completed.returncode
    modules = unit_modules()
    workers = default_workers() if workers_arg is None else max(1, workers_arg)
    started = time.monotonic()
    status, results = run_unit_suite(modules, workers, weights=module_weights())
    elapsed = time.monotonic() - started
    total_tests = sum(result.tests for result in results)
    if status != 0:
        for result in results:
            if result.returncode != 0 or result.tests == 0:
                if result.output:
                    sys.stderr.write(result.output)
                    if not result.output.endswith("\n"):
                        sys.stderr.write("\n")
                else:
                    sys.stderr.write(
                        f"unit shard exited {result.returncode} without output: "
                        f"{' '.join(result.modules)}\n"
                    )
        return 1
    print(
        f"Ran {total_tests} tests in {len(modules)} modules across "
        f"{len(results)} workers in {elapsed:.2f}s",
        file=sys.stderr,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
