from __future__ import annotations

import unittest
from pathlib import Path

REPOSITORY = Path(__file__).resolve().parents[1]


class WebKitPinTests(unittest.TestCase):
    def test_the_webkit_crate_pin_matches_engine_webkit_pin(self) -> None:
        self.assertEqual(
            (REPOSITORY / "crates" / "betake-webkit" / "data" / "pin.json").read_text(
                encoding="utf-8"
            ),
            (REPOSITORY / "engine" / "webkit" / "pin.json").read_text(encoding="utf-8"),
        )


if __name__ == "__main__":
    unittest.main()
