from __future__ import annotations

import stat
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from live_web.protected_fs import (
    ProtectedPathError,
    ensure_private_directory,
    verify_private_directory,
    replace_keeping_backup,
    verify_private_file,
    write_once,
)


class ProtectedDirectoryTests(unittest.TestCase):
    def test_ensure_private_directory_creates_and_converges_mode(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "nested" / "private"

            ensure_private_directory(path)
            self.assertTrue(path.is_dir())
            self.assertEqual(0o700, stat.S_IMODE(path.lstat().st_mode))

            path.chmod(0o755)
            ensure_private_directory(path)
            self.assertEqual(0o700, stat.S_IMODE(path.lstat().st_mode))

    def test_verifiers_reject_wrong_types_modes_and_symlinks(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            private_directory = root / "private"
            private_directory.mkdir(mode=0o700)
            private_directory.chmod(0o700)
            private_file = root / "record.json"
            private_file.write_bytes(b"record")
            private_file.chmod(0o600)

            verify_private_directory(private_directory)
            verify_private_file(private_file)

            cases = (
                (verify_private_directory, private_file),
                (verify_private_file, private_directory),
                (verify_private_directory, root / "missing-directory"),
                (verify_private_file, root / "missing-file"),
            )
            for verify, path in cases:
                with (
                    self.subTest(path=path),
                    self.assertRaises((OSError, ProtectedPathError)),
                ):
                    verify(path)

            private_directory.chmod(0o755)
            private_file.chmod(0o644)
            with self.assertRaises(ProtectedPathError):
                verify_private_directory(private_directory)
            with self.assertRaises(ProtectedPathError):
                verify_private_file(private_file)

            private_directory.chmod(0o700)
            private_file.chmod(0o600)
            directory_link = root / "directory-link"
            file_link = root / "file-link"
            directory_link.symlink_to(private_directory, target_is_directory=True)
            file_link.symlink_to(private_file)
            with self.assertRaises(ProtectedPathError):
                verify_private_directory(directory_link)
            with self.assertRaises(ProtectedPathError):
                verify_private_file(file_link)


class ProtectedWriteTests(unittest.TestCase):
    def test_write_once_installs_mode_0600_without_replacing_existing_bytes(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            root.chmod(0o755)
            path = root / "record.json"

            self.assertTrue(write_once(path, b"first\n"))
            self.assertEqual(b"first\n", path.read_bytes())
            self.assertEqual(0o700, stat.S_IMODE(root.lstat().st_mode))
            self.assertEqual(0o600, stat.S_IMODE(path.lstat().st_mode))

            self.assertFalse(write_once(path, b"second\n"))
            self.assertEqual(b"first\n", path.read_bytes())
            self.assertEqual([], list(root.glob(".record.json.*.tmp")))

    def test_write_once_loses_a_creation_race_without_replacing_the_winner(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            root.chmod(0o700)
            path = root / "record.json"

            def install_winner(_source: Path, target: Path) -> None:
                Path(target).write_bytes(b"winner\n")
                Path(target).chmod(0o600)
                raise FileExistsError

            with mock.patch(
                "live_web.protected_fs.os.link", side_effect=install_winner
            ):
                installed = write_once(path, b"loser\n")

            self.assertFalse(installed)
            self.assertEqual(b"winner\n", path.read_bytes())
            self.assertEqual([], list(root.glob(".record.json.*.tmp")))


if __name__ == "__main__":
    unittest.main()


class ReplaceKeepingBackupTests(unittest.TestCase):
    def test_replacement_keeps_every_previous_record_beside_the_target(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            root.chmod(0o700)
            target = root / "record.json"
            target.write_bytes(b"first")
            target.chmod(0o600)

            first_backup = replace_keeping_backup(target, b"second", "v1.bak")
            second_backup = replace_keeping_backup(target, b"third", "v1.bak")

            self.assertEqual(b"third", target.read_bytes())
            self.assertEqual(b"first", first_backup.read_bytes())
            self.assertEqual(b"second", second_backup.read_bytes())
            self.assertNotEqual(first_backup, second_backup)
            for record in (target, first_backup, second_backup):
                self.assertEqual(0o600, stat.S_IMODE(record.lstat().st_mode))
            self.assertEqual([], list(root.glob(".record.json.*.tmp")))
