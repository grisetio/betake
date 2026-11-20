from __future__ import annotations

import json
import os
import stat
import subprocess
import tempfile
import unittest
from collections.abc import Callable
from datetime import UTC, datetime, timedelta
from pathlib import Path
from unittest import mock

from betake.capture_store import CaptureStore, CaptureStoreError

_REPOSITORY = Path(__file__).resolve().parents[1]
_NOW = datetime(2026, 9, 24, 12, tzinfo=UTC)
_EPOCH = datetime(1970, 1, 1, tzinfo=UTC)
_HOUR = timedelta(hours=1)
_DAY = timedelta(days=1)
_STORES = (
    ("captures", "", False, None),
    ("looks", ".png", False, None),
    ("downloads", "", True, "statement-2026-03.csv"),
)


def _micros(moment: datetime) -> int:
    return (moment - _EPOCH) // timedelta(microseconds=1)


def _clock(now: list[datetime]) -> Callable[[], datetime]:
    return lambda: now[0]


def _built_example() -> Path:
    built = subprocess.run(
        [
            "cargo",
            "build",
            "--locked",
            "--quiet",
            "--package",
            "betake-artifacts",
            "--example",
            "artifact_store",
            "--message-format",
            "json",
        ],
        cwd=_REPOSITORY,
        check=True,
        capture_output=True,
        text=True,
    )
    for line in built.stdout.splitlines():
        message = json.loads(line)
        if message.get("reason") == "compiler-artifact" and message.get("executable"):
            return Path(message["executable"])
    raise AssertionError("cargo built no artifact_store example")


class ArtifactStoreLanguageTests(unittest.TestCase):
    example: Path

    @classmethod
    def setUpClass(cls) -> None:
        cls.example = _built_example()

    def rust(self, kind: str, path: Path, steps: list[dict[str, object]]) -> object:
        completed = subprocess.run(
            [self.example, kind, path],
            input=json.dumps(steps),
            check=True,
            capture_output=True,
            text=True,
        )
        return json.loads(completed.stdout)

    def test_rust_lists_expires_and_purges_what_python_wrote(self) -> None:
        for kind, suffix, named, name in _STORES:
            with self.subTest(kind=kind), tempfile.TemporaryDirectory() as directory:
                path = Path(directory) / kind
                now = [_NOW]
                store = CaptureStore.open(
                    path, wall_clock=_clock(now), suffix=suffix, named=named
                )
                first = store.write(b"first", name=name)
                now[0] = _NOW + _HOUR
                second = store.write(b"second", name=name)
                orphan = path / ("." + "c" * 32 + ".tmp")
                orphan.write_bytes(b"partial")
                orphan.chmod(0o600)
                written_ns = _micros(_NOW) * 1_000
                os.utime(orphan, ns=(written_ns, written_ns))
                (path / "unrelated").write_bytes(b"leave alone")

                self.assertEqual(
                    [
                        None,
                        sorted([[first, name], [second, name]]),
                        23 * 60 * 60 * 1_000_000_000,
                        2,
                        [[second, name]],
                        1,
                        [],
                    ],
                    self.rust(
                        kind,
                        path,
                        [
                            {"op": "open", "at": _micros(_NOW + _HOUR)},
                            {"op": "list", "at": _micros(_NOW + _HOUR)},
                            {"op": "next-expiry", "at": _micros(_NOW + _HOUR)},
                            {"op": "expire", "at": _micros(_NOW + _DAY)},
                            {"op": "list", "at": _micros(_NOW + _DAY)},
                            {"op": "purge"},
                            {"op": "list", "at": _micros(_NOW + _DAY)},
                        ],
                    ),
                )
                self.assertEqual(["unrelated"], [p.name for p in path.iterdir()])

    def test_python_reads_expires_and_purges_what_rust_wrote(self) -> None:
        for kind, suffix, named, name in _STORES:
            with self.subTest(kind=kind), tempfile.TemporaryDirectory() as directory:
                path = Path(directory) / kind
                first, second = "a" * 32, "b" * 32

                written = self.rust(
                    kind,
                    path,
                    [
                        {"op": "open", "at": _micros(_NOW)},
                        *(
                            {
                                "op": "write",
                                "at": _micros(at),
                                "id": artifact_id,
                                "name": name,
                                "content": content,
                            }
                            for at, artifact_id, content in (
                                (_NOW, first, "first"),
                                (_NOW + _HOUR, second, "second"),
                            )
                        ),
                    ],
                )

                now = [_NOW + _HOUR]
                store = CaptureStore.open(
                    path, wall_clock=_clock(now), suffix=suffix, named=named
                )
                artifacts = [store.path_of(first, name), store.path_of(second, name)]
                self.assertEqual([None, *map(str, artifacts)], written)
                self.assertEqual(
                    [b"first", b"second"], [a.read_bytes() for a in artifacts]
                )
                self.assertEqual(0o700, stat.S_IMODE(path.lstat().st_mode))
                self.assertEqual(
                    [(True, 0o600), (True, 0o600)],
                    [
                        (stat.S_ISREG(mode), stat.S_IMODE(mode))
                        for mode in (a.lstat().st_mode for a in artifacts)
                    ],
                )
                self.assertEqual(_micros(_NOW) * 1_000, artifacts[0].stat().st_mtime_ns)
                self.assertEqual(23 * 60 * 60, store.seconds_until_next_expiry())
                now[0] = _NOW + _DAY
                self.assertEqual(1, store.expire())
                self.assertEqual(1, store.purge())
                self.assertEqual([], list(path.iterdir()))

    def test_both_refuse_a_symlinked_artifact_in_the_same_words(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "captures"
            CaptureStore.open(path, wall_clock=lambda: _NOW)
            target = Path(directory) / "outside"
            target.write_bytes(b"keep")
            (path / ("a" * 32)).symlink_to(target)

            with self.assertRaises(CaptureStoreError) as refused:
                CaptureStore.open(path, wall_clock=lambda: _NOW)

            self.assertEqual(
                [{"error": str(refused.exception)}],
                self.rust("captures", path, [{"op": "open", "at": _micros(_NOW)}]),
            )
            self.assertEqual(b"keep", target.read_bytes())
            self.assertTrue((path / ("a" * 32)).is_symlink())

    def test_python_publishes_a_symlink_swapped_in_for_its_temporary(self) -> None:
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
