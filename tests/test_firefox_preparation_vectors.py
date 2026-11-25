from __future__ import annotations

import os
import stat
import sys
import tempfile
import unittest
from pathlib import Path
from typing import cast

from betake.firefox_addons import install_addons
from betake.firefox_install import (
    MACOS,
    app_copy,
    policies_document,
    prepare_launch_install,
)
from betake.protected_fs import ProtectedPathError

from .firefox_preparation import (
    SCENARIOS,
    TEXT_PATH,
    TREES_PATH,
    recorded_scenarios,
    rendered,
    text_vectors,
    tree_vectors,
)

WRITE_VARIABLE = "BETAKE_WRITE_PREPARATION_VECTORS"
REWRITE = (
    f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run python -m "
    "unittest tests.test_firefox_preparation_vectors"
)


class PreparationVectorTests(unittest.TestCase):
    def test_the_recorded_vectors_are_what_python_prepares(self) -> None:
        recorded = recorded_scenarios()
        vectors = {
            TEXT_PATH: rendered(text_vectors()),
            TREES_PATH: rendered(tree_vectors(recorded)),
        }
        if os.environ.get(WRITE_VARIABLE) == "1":
            TEXT_PATH.parent.mkdir(parents=True, exist_ok=True)
            for path, text in vectors.items():
                path.write_text(text, encoding="utf-8")
        for path, text in vectors.items():
            with self.subTest(path=path.name):
                self.assertEqual(text, path.read_text(encoding="utf-8"), REWRITE)

    def test_every_scenario_is_recorded_once(self) -> None:
        names = [cast("str", scenario["name"]) for scenario in SCENARIOS]

        self.assertEqual(sorted(set(names)), sorted(names))
        self.assertEqual(names, list(recorded_scenarios()))


class UnportedBehaviourTests(unittest.TestCase):
    def test_a_list_index_is_whatever_int_reads(self) -> None:
        self.assertEqual(
            {"policies": {"A": ["x", None, "y"]}},
            policies_document(("-A__0", "x", "-A__ ٢ ", "y")),
        )
        self.assertEqual(
            {"policies": {"A": ["x", *[None] * 9, "y"]}},
            policies_document(("-A__0", "x", "-A__ +1_0 ", "y")),
        )

    def test_an_addon_id_is_joined_to_the_extensions_directory_as_a_path(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            addon = root / "addon"
            addon.mkdir()

            with self.assertRaisesRegex(ValueError, "Invalid name"):
                install_addons(root / "profile", {"../outside": addon})
            with self.assertRaises(IsADirectoryError):
                install_addons(root / "profile", {".": addon})

            self.assertEqual(
                str(addon), (root / "profile" / "...staged").read_text("utf-8")
            )

    @unittest.skipUnless(sys.platform == "darwin", "clonefile is APFS-only")
    def test_copying_a_linked_app_opens_the_directories_of_the_app_it_links_to(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            macos = root / "build" / "Contents" / "MacOS"
            macos.mkdir(parents=True)
            (macos / "firefox").write_bytes(b"launcher")
            macos.chmod(0o555)
            (root / "Firefox.app").symlink_to(root / "build")
            home = root / "home"

            with self.assertRaises(ProtectedPathError):
                prepare_launch_install(
                    root / "Firefox.app", home / "install", {}, MACOS, app_copy(home)
                )

            self.assertEqual(0o700, stat.S_IMODE(macos.stat().st_mode))


if __name__ == "__main__":
    unittest.main()
