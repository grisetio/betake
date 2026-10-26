from __future__ import annotations

import hashlib
import unittest
from pathlib import Path

PROJECT_ROOT = Path(__file__).resolve().parents[1]
PINNED_SHA256 = "34dcab3d0832d0019f02990eed6b6124e029e8c32b9f0c6f2550544ff8dff174"


class VendoredReadabilityTests(unittest.TestCase):
    def test_the_vendored_file_is_the_pinned_upstream_release(self) -> None:
        source = (PROJECT_ROOT / "src/live_web/readability.js").read_bytes()

        self.assertEqual(PINNED_SHA256, hashlib.sha256(source).hexdigest())

    def test_the_upstream_license_and_provenance_are_recorded(self) -> None:
        license_text = (
            PROJECT_ROOT / "licenses/readability-Apache-2.0.txt"
        ).read_text()
        provenance = (PROJECT_ROOT / "UPSTREAM.md").read_text()

        self.assertIn("Apache License, Version 2.0", license_text)
        self.assertIn(PINNED_SHA256, provenance)


if __name__ == "__main__":
    unittest.main()
