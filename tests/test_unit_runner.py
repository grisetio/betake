from __future__ import annotations

import os
import unittest
from collections.abc import Sequence
from pathlib import Path
from unittest import mock

from tests.unit_runner import (
    WORKERS_ENV,
    ShardResult,
    default_workers,
    pack_shards,
    parse_args,
    run_unit_suite,
    unit_modules,
)


class UnitRunnerTests(unittest.TestCase):
    def test_unit_modules_excludes_live_modules_and_finds_unit_suites(self) -> None:
        modules = unit_modules()
        self.assertIn("tests.test_ci_live", modules)
        self.assertIn("tests.test_engine_declarations", modules)
        self.assertFalse(
            any(module.startswith("tests.test_live_") for module in modules)
        )

    def test_pack_shards_balances_heavy_modules_longest_first(self) -> None:
        weights = {"a": 10.0, "b": 9.0, "c": 5.0, "d": 4.0}
        shards = pack_shards(["a", "b", "c", "d"], workers=2, weights=weights)
        self.assertEqual([["a", "d"], ["b", "c"]], shards)

    def test_default_workers_honors_environment_override(self) -> None:
        self.assertEqual(3, default_workers({WORKERS_ENV: "3"}))
        with mock.patch.object(os, "cpu_count", return_value=12):
            self.assertEqual(8, default_workers({}))
            self.assertEqual(8, default_workers({WORKERS_ENV: "invalid"}))

    def test_parse_args_splits_workers_from_unittest_passthrough(self) -> None:
        self.assertEqual(
            (4, ["-k", "foo"]), parse_args(["--workers", "4", "-k", "foo"])
        )
        self.assertEqual((None, []), parse_args([]))

    def test_run_unit_suite_gives_each_worker_its_own_tmpdir_and_fails_on_zero_tests(
        self,
    ) -> None:
        seen_dirs: list[Path] = []

        def fake_runner(modules: Sequence[str], scratch: Path) -> ShardResult:
            seen_dirs.append(scratch)
            return ShardResult(
                modules=tuple(modules),
                returncode=0,
                output="Ran 2 tests in 0.01s\n",
                tests=2,
                duration_seconds=0.01,
            )

        status, results = run_unit_suite(
            ["tests.test_a", "tests.test_b", "tests.test_c"],
            workers=2,
            runner=fake_runner,
        )
        self.assertEqual(0, status)
        self.assertEqual(2, len(results))
        self.assertEqual(2, len(set(seen_dirs)))

        def empty_runner(modules: Sequence[str], _scratch: Path) -> ShardResult:
            return ShardResult(tuple(modules), 0, "", 0, 0.01)

        bad_status, _ = run_unit_suite(["tests.test_a"], workers=1, runner=empty_runner)
        self.assertEqual(1, bad_status)


if __name__ == "__main__":
    unittest.main()
