from __future__ import annotations

import unittest

from tests.firefox_page_replay import FIXTURE_ROOT
from tests.firefox_page_vectors import generated, recorded_files, rederived

REGENERATE = "devenv shell -- uv run python -m tests.firefox_page_vectors"
RECORDED_PAGES = ("dialog", "form", "frames", "pdf", "shadow", "table")


class FirefoxPageVectorTests(unittest.TestCase):
    def test_the_scripted_vectors_are_what_the_python_adapter_derives(self) -> None:
        for name, text in generated().items():
            with self.subTest(name=name):
                self.assertEqual(
                    text,
                    (FIXTURE_ROOT / name).read_text(encoding="utf-8"),
                    f"{name} is stale; run {REGENERATE}",
                )

    def test_each_recorded_reply_sits_beside_what_python_derives_from_it(self) -> None:
        paths = recorded_files()
        self.assertEqual(RECORDED_PAGES, tuple(path.stem for path in paths))
        for path in paths:
            with self.subTest(page=path.stem):
                self.assertEqual(
                    rederived(path),
                    path.read_text(encoding="utf-8"),
                    f"{path.name} is stale; run {REGENERATE}",
                )


if __name__ == "__main__":
    unittest.main()
