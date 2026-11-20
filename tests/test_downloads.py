from __future__ import annotations

import unittest

from betake.capture_store import ARTIFACT_NAME, MAX_CAPTURE_BYTES
from betake.downloads import (
    DOWNLOAD_MAX_BYTES,
    DOWNLOAD_NAME_MAX_CHARS,
    download_name,
    download_type,
)


class DownloadNameTests(unittest.TestCase):
    def test_keeps_a_plain_name(self) -> None:
        self.assertEqual(
            "statement-2026-03.csv", download_name("statement-2026-03.csv")
        )

    def test_folds_and_replaces_characters_a_path_could_misread(self) -> None:
        cases = {
            "Rechnung März 2026.pdf": "Rechnung_Marz_2026.pdf",
            "../../.ssh/authorized_keys": "authorized_keys",
            "C:\\Users\\me\\report.xlsx": "report.xlsx",
            ".bashrc": "download.bashrc",
            "a\x00b;rm -rf $HOME.txt": "a_b_rm_-rf_HOME.txt",
            "報告.pdf": "download.pdf",
            "notes.-txt-": "notes.txt",
        }
        for suggested, expected in cases.items():
            with self.subTest(suggested=suggested):
                self.assertEqual(expected, download_name(suggested))

    def test_falls_back_when_nothing_safe_is_left(self) -> None:
        for suggested in ("", "...", "///", "報告", "-_-"):
            with self.subTest(suggested=suggested):
                self.assertEqual("download", download_name(suggested))

    def test_shortens_a_long_name_but_keeps_its_extension(self) -> None:
        name = download_name("x" * 300 + ".tar.gz")

        self.assertEqual(DOWNLOAD_NAME_MAX_CHARS, len(name))
        self.assertTrue(name.endswith("x.gz"))
        self.assertEqual(DOWNLOAD_NAME_MAX_CHARS, len(download_name("y" * 300)))

    def test_every_result_is_a_safe_artifact_name(self) -> None:
        for suggested in ("a" * 99 + "-" + "b" * 50 + ".", "-" * 200 + "z", "é" * 300):
            with self.subTest(suggested=suggested[:20]):
                self.assertIsNotNone(ARTIFACT_NAME.fullmatch(download_name(suggested)))


class DownloadTypeTests(unittest.TestCase):
    def test_prefers_the_declared_media_type_without_parameters(self) -> None:
        self.assertEqual("text/csv", download_type("Text/CSV; charset=utf-8", "a.bin"))

    def test_guesses_from_the_name_when_nothing_useful_was_declared(self) -> None:
        for declared in (None, "", "application/octet-stream", "not a type"):
            with self.subTest(declared=declared):
                self.assertEqual("application/pdf", download_type(declared, "a.pdf"))

    def test_falls_back_to_octet_stream(self) -> None:
        self.assertEqual("application/octet-stream", download_type(None, "download"))


class DownloadLimitTests(unittest.TestCase):
    def test_a_download_has_the_same_size_limit_as_a_capture(self) -> None:
        self.assertEqual(MAX_CAPTURE_BYTES, DOWNLOAD_MAX_BYTES)


if __name__ == "__main__":
    unittest.main()
