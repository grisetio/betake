from __future__ import annotations

import dataclasses
import tempfile
import unittest
from pathlib import Path

from tests import firefox_app

REPOSITORY = Path(__file__).resolve().parents[1]
RUST_PLATFORM = REPOSITORY / "crates/betake-firefox/src/preparation/platform.rs"


class FirefoxAppTests(unittest.TestCase):
    def test_a_build_is_found_and_read_as_the_driver_does(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            browser_dir = Path(directory).resolve()
            app = browser_dir / "Nightly.app"
            (app / firefox_app.EXECUTABLE_IN_APP).parent.mkdir(parents=True)
            (app / firefox_app.EXECUTABLE_IN_APP).write_text("")
            (app / firefox_app.APPLICATION_INI_IN_APP).parent.mkdir(
                parents=True, exist_ok=True
            )
            (app / firefox_app.APPLICATION_INI_IN_APP).write_text(
                "[App]\nVersion=159.0\nBuildID=20261102114232\n%not=interpolated\n"
            )
            platform = RUST_PLATFORM.read_text("utf-8")
            self.assertIn(f'"{firefox_app.EXECUTABLE_IN_APP}"', platform)
            self.assertIn(f'"{firefox_app.APP_PATTERN}"', platform)
            self.assertEqual(app, firefox_app.find_app(browser_dir))
            self.assertEqual(app, firefox_app.find_app(app))
            self.assertEqual(
                ("159.0", "20261102114232"),
                dataclasses.astuple(firefox_app.read_release(app)),
            )
            other = browser_dir / "Other.app" / firefox_app.EXECUTABLE_IN_APP
            other.parent.mkdir(parents=True)
            other.write_text("")
            with self.assertRaises(firefox_app.AppError):
                firefox_app.find_app(browser_dir)


if __name__ == "__main__":
    unittest.main()
