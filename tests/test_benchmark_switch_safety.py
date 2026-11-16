from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

from benchmark.isolation import IsolationError
from benchmark.switch.safety import REPOSITORY, results_outside_tree


class ResultsTests(unittest.TestCase):
    def test_results_must_live_outside_the_repository(self) -> None:
        with self.assertRaises(IsolationError):
            results_outside_tree(REPOSITORY / ".work" / "results")
        with tempfile.TemporaryDirectory() as directory:
            self.assertEqual(
                Path(directory).resolve(), results_outside_tree(Path(directory))
            )


if __name__ == "__main__":
    unittest.main()
