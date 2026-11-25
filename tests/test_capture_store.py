from __future__ import annotations

import os
import re
import stat
import tempfile
import unittest
from datetime import UTC, datetime, timedelta
from pathlib import Path
from unittest import mock

from betake.capture_store import CaptureStore, CaptureStoreError

_NOW = datetime(2026, 9, 24, 12, tzinfo=UTC)


class CaptureStoreTests(unittest.TestCase):
    def test_write_returns_opaque_id_for_private_regular_artifact(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "captures"
            store = CaptureStore.open(path, wall_clock=lambda: _NOW)

            artifact_id = store.write(b"sensitive artifact")

            self.assertRegex(artifact_id, re.compile(r"\A[0-9a-f]{32}\Z"))
            self.assertEqual(b"sensitive artifact", (path / artifact_id).read_bytes())
            self.assertEqual(0o700, stat.S_IMODE(path.lstat().st_mode))
            artifact = path / artifact_id
            self.assertTrue(stat.S_ISREG(artifact.lstat().st_mode))
            self.assertEqual(0o600, stat.S_IMODE(artifact.lstat().st_mode))

    def test_suffixed_store_names_and_expires_only_its_own_artifacts(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "looks"
            now = [_NOW]
            store = CaptureStore.open(path, wall_clock=lambda: now[0], suffix=".png")
            artifact_id = store.write(b"image")
            foreign = path / ("0" * 32)
            foreign.write_bytes(b"other")
            os.chmod(foreign, 0o644)

            artifact = store.path_of(artifact_id)
            self.assertEqual(path / f"{artifact_id}.png", artifact)
            self.assertEqual(b"image", artifact.read_bytes())
            self.assertEqual(0o600, stat.S_IMODE(artifact.lstat().st_mode))
            with self.assertRaises(ValueError):
                store.path_of("../" + artifact_id)

            now[0] += timedelta(days=2)
            self.assertEqual(1, store.expire())
            self.assertFalse(artifact.exists())
            self.assertTrue(foreign.exists())

    def test_named_store_keeps_a_safe_name_after_the_opaque_id(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "downloads"
            now = [_NOW]
            store = CaptureStore.open(path, wall_clock=lambda: now[0], named=True)
            artifact_id = store.write(b"date,amount\n", name="statement-2026-03.csv")
            foreign = path / ("0" * 32)
            foreign.write_bytes(b"other")
            os.chmod(foreign, 0o644)

            artifact = store.path_of(artifact_id, "statement-2026-03.csv")
            self.assertRegex(artifact_id, re.compile(r"\A[0-9a-f]{32}\Z"))
            self.assertEqual(path / f"{artifact_id}-statement-2026-03.csv", artifact)
            self.assertEqual(b"date,amount\n", artifact.read_bytes())
            self.assertEqual(0o600, stat.S_IMODE(artifact.lstat().st_mode))
            self.assertEqual(1, store.purge())
            self.assertFalse(artifact.exists())
            self.assertTrue(foreign.exists())

            kept = store.path_of(store.write(b"x", name="a.txt"), "a.txt")
            now[0] += timedelta(days=2)
            self.assertEqual(1, store.expire())
            self.assertFalse(kept.exists())

    def test_named_store_refuses_unsafe_or_missing_names(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            named = CaptureStore.open(
                Path(directory) / "downloads", wall_clock=lambda: _NOW, named=True
            )
            plain = CaptureStore.open(
                Path(directory) / "captures", wall_clock=lambda: _NOW
            )

            for name in ("", ".profile", "a/b", "..", "x" * 101, "report.", "é.txt"):
                with self.subTest(name=name), self.assertRaises(ValueError):
                    named.write(b"x", name=name)
            with self.assertRaises(ValueError):
                named.write(b"x")
            with self.assertRaises(ValueError):
                plain.write(b"x", name="a.txt")
            with self.assertRaises(ValueError):
                named.path_of("0" * 32)
            self.assertEqual([], list((Path(directory) / "downloads").iterdir()))

    def test_open_expires_only_artifacts_at_least_24_hours_old(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "captures"
            now = [_NOW]
            store = CaptureStore.open(path, wall_clock=lambda: now[0])
            artifact_id = store.write(b"sensitive artifact")

            now[0] = _NOW.replace(day=23)
            CaptureStore.open(path, wall_clock=lambda: now[0])
            self.assertTrue((path / artifact_id).exists())

            now[0] = _NOW.replace(hour=11)
            CaptureStore.open(path, wall_clock=lambda: now[0])
            self.assertTrue((path / artifact_id).exists())

            now[0] = _NOW.replace(day=25)
            CaptureStore.open(path, wall_clock=lambda: now[0])
            self.assertFalse((path / artifact_id).exists())

    def test_seconds_until_next_expiry_returns_earliest_artifact_delay(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "captures"
            now = [_NOW]
            store = CaptureStore.open(path, wall_clock=lambda: now[0])

            self.assertIsNone(store.seconds_until_next_expiry())
            first_id = store.write(b"first")
            first_mtime_ns = (path / first_id).stat().st_mtime_ns
            now[0] += timedelta(hours=1)
            second_id = store.write(b"second")

            self.assertLess(first_mtime_ns, (path / second_id).stat().st_mtime_ns)
            self.assertEqual(23 * 60 * 60, store.seconds_until_next_expiry())

    def test_open_expires_abandoned_temporary_artifacts(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "captures"
            now = [_NOW]
            CaptureStore.open(path, wall_clock=lambda: now[0])
            orphan = path / ("." + "b" * 32 + ".tmp")
            orphan.write_bytes(b"partial sensitive artifact")
            orphan.chmod(0o600)
            old_ns = int((_NOW - timedelta(hours=25)).timestamp() * 1_000_000_000)
            os.utime(orphan, ns=(old_ns, old_ns))

            CaptureStore.open(path, wall_clock=lambda: now[0])

            self.assertFalse(orphan.exists())

    def test_purge_removes_artifacts_and_returns_the_count(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "captures"
            store = CaptureStore.open(path, wall_clock=lambda: _NOW)
            artifact_ids = {
                store.write(b"first"),
                store.write(b"second"),
            }
            abandoned_temporary = path / ("." + "c" * 32 + ".tmp")
            abandoned_temporary.write_bytes(b"partial")
            abandoned_temporary.chmod(0o600)
            unrelated = path / "unrelated"
            unrelated.write_bytes(b"leave alone")

            self.assertEqual(2, store.purge())
            self.assertEqual(
                [], [name for name in artifact_ids if (path / name).exists()]
            )
            self.assertFalse(abandoned_temporary.exists())
            self.assertEqual(b"leave alone", unrelated.read_bytes())

    def test_write_accepts_25_mib_and_rejects_larger_candidates(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "captures"
            store = CaptureStore.open(path, wall_clock=lambda: _NOW)
            limit = 25 * 1024 * 1024

            artifact_id = store.write(b"x" * limit)

            self.assertEqual(limit, (path / artifact_id).stat().st_size)
            with self.assertRaisesRegex(ValueError, "25 MiB"):
                store.write(b"x" * (limit + 1))
            self.assertEqual([artifact_id], [p.name for p in path.iterdir()])

    def test_open_rejects_a_symlinked_store_directory(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            target = root / "actual"
            target.mkdir(mode=0o700)
            link = root / "captures"
            link.symlink_to(target, target_is_directory=True)

            with self.assertRaises(CaptureStoreError):
                CaptureStore.open(link, wall_clock=lambda: _NOW)

            self.assertTrue(link.is_symlink())
            self.assertEqual([], list(target.iterdir()))

    def test_purge_rejects_symlink_artifact_without_touching_its_target(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            path = root / "captures"
            store = CaptureStore.open(path, wall_clock=lambda: _NOW)
            target = root / "outside"
            target.write_bytes(b"keep")
            target.chmod(0o600)
            artifact_link = path / ("a" * 32)
            artifact_link.symlink_to(target)

            with self.assertRaises(CaptureStoreError):
                store.purge()

            self.assertEqual(b"keep", target.read_bytes())
            self.assertTrue(artifact_link.is_symlink())

    def test_write_signals_storage_failure_and_removes_temporary_file(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "captures"
            store = CaptureStore.open(path, wall_clock=lambda: _NOW)

            for operation in ("write", "link"):
                with (
                    self.subTest(operation=operation),
                    mock.patch(
                        f"betake.capture_store.os.{operation}",
                        side_effect=OSError("disk full"),
                    ),
                    self.assertRaises(CaptureStoreError),
                ):
                    store.write(b"sensitive artifact")

                self.assertEqual([], list(path.iterdir()))

    def test_write_publishes_a_symlink_swapped_in_for_its_temporary(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "captures"
            store = CaptureStore.open(path, wall_clock=lambda: _NOW)
            target = Path(directory) / "outside"
            target.write_bytes(b"keep")
            link = os.link

            def swap_then_link(
                source: str,
                destination: str,
                *,
                src_dir_fd: int,
                dst_dir_fd: int,
                follow_symlinks: bool,
            ) -> None:
                os.unlink(source, dir_fd=src_dir_fd)
                os.symlink(target, source, dir_fd=src_dir_fd)
                link(
                    source,
                    destination,
                    src_dir_fd=src_dir_fd,
                    dst_dir_fd=dst_dir_fd,
                    follow_symlinks=follow_symlinks,
                )

            with mock.patch.object(os, "link", side_effect=swap_then_link):
                artifact_id = store.write(b"written")

            published = store.path_of(artifact_id)
            self.assertTrue(published.is_symlink())
            self.assertEqual(b"keep", published.read_bytes())
            self.assertEqual([published], list(path.iterdir()))


if __name__ == "__main__":
    unittest.main()
