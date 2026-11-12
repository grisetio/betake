from __future__ import annotations

import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SHARED = {
    "src/betake/handoff_input.js": "tailnet/internal/view/page/input.js",
    "src/betake/handoff_viewer.css": "tailnet/internal/view/page/view.css",
}


class SharedViewerAssetTests(unittest.TestCase):
    def test_the_tailnet_page_carries_exact_copies_of_the_shared_viewer_files(
        self,
    ) -> None:
        for source, copy in SHARED.items():
            with self.subTest(copy=copy):
                self.assertEqual(
                    (ROOT / source).read_bytes(),
                    (ROOT / copy).read_bytes(),
                    f"copy {source} to {copy}",
                )


if __name__ == "__main__":
    unittest.main()
