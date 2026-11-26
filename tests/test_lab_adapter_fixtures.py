from __future__ import annotations

import unittest

from tests.lab_adapter_fixtures import FIXTURE_ROOT, REGENERATE, fixtures


class LabAdapterFixtureTests(unittest.TestCase):
    def test_the_checked_in_page_code_is_what_the_python_driver_runs(self) -> None:
        expected = fixtures()
        checked_in = {
            path.relative_to(FIXTURE_ROOT).as_posix(): path.read_text(encoding="utf-8")
            for path in FIXTURE_ROOT.rglob("*")
            if path.is_file()
        }

        self.assertEqual(
            expected,
            checked_in,
            f"fixtures/lab-adapter is stale; run {REGENERATE}",
        )


if __name__ == "__main__":
    unittest.main()
