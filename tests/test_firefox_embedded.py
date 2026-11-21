from __future__ import annotations

import io
import unittest
import zipfile
from collections.abc import Sequence
from unittest import mock

from betake import firefox_viewer, page_scripts
from betake.firefox_driver import EXPERIMENT_FILES, experiment_archive
from tests.firefox_embedded import (
    REGENERATE,
    archive_differences,
    fixtures,
    present,
)


def repacked(members: Sequence[tuple[str, bytes]]) -> bytes:
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", zipfile.ZIP_STORED) as archive:
        for name, content in members:
            archive.writestr(
                zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0)), content
            )
    return buffer.getvalue()


def members() -> list[tuple[str, bytes]]:
    with zipfile.ZipFile(io.BytesIO(experiment_archive())) as archive:
        return [(name, archive.read(name)) for name in archive.namelist()]


class EmbeddedFixtureTests(unittest.TestCase):
    def test_checked_in_files_are_what_the_python_adapter_holds(self) -> None:
        expected = fixtures()
        found = present()

        self.assertEqual(sorted(expected), sorted(found), f"run {REGENERATE}")
        for relative, content in expected.items():
            with self.subTest(file=relative):
                self.assertEqual(content, found[relative], f"run {REGENERATE}")

    def test_a_script_the_adapter_newly_imports_or_defines_needs_a_fixture(
        self,
    ) -> None:
        with (
            mock.patch.object(
                firefox_viewer,
                "MAIN_TEXT_SCRIPT",
                page_scripts.MAIN_TEXT_SCRIPT,
                create=True,
            ),
            mock.patch.object(firefox_viewer, "ZOOM_SOURCE", "() => 1", create=True),
        ):
            missing = fixtures().keys() - present().keys()

        self.assertEqual(
            {"scripts/MAIN_TEXT_SCRIPT.js", "scripts/ZOOM_SOURCE.js"}, missing
        )

    def test_a_script_imported_under_another_name_keeps_its_shared_name(
        self,
    ) -> None:
        with mock.patch.object(
            firefox_viewer,
            "ARTICLE_SCRIPT",
            page_scripts.MAIN_TEXT_SCRIPT,
            create=True,
        ):
            missing = fixtures().keys() - present().keys()

        self.assertEqual({"scripts/MAIN_TEXT_SCRIPT.js"}, missing)


class ArchiveComparisonTests(unittest.TestCase):
    def test_a_stored_archive_of_the_same_members_has_no_difference(self) -> None:
        self.assertEqual([], archive_differences(repacked(members())))

    def test_changed_bytes_order_and_date_are_each_reported(self) -> None:
        original = members()
        first, content = original[0]
        dated = io.BytesIO()
        with zipfile.ZipFile(dated, "w") as archive:
            for name, body in original:
                archive.writestr(
                    zipfile.ZipInfo(name, date_time=(2026, 11, 20, 0, 0, 0)), body
                )

        self.assertEqual(
            [f"{first} differs in its bytes"],
            archive_differences(repacked([(first, content + b" "), *original[1:]])),
        )
        self.assertEqual(
            [
                f"members are {[*EXPERIMENT_FILES[1:], first]}, not {[*EXPERIMENT_FILES]}"
            ],
            archive_differences(repacked([*original[1:], original[0]])),
        )
        self.assertEqual(
            [f"{name} differs in its date_time" for name in EXPERIMENT_FILES],
            archive_differences(dated.getvalue()),
        )


if __name__ == "__main__":
    unittest.main()
