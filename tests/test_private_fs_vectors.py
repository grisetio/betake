from __future__ import annotations

import json
import os
import stat
import tempfile
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path

from betake.protected_fs import (
    ProtectedPathError,
    ensure_private_directory,
    replace_private_file,
    verify_private_directory,
    verify_private_file,
    write_once,
)

VECTORS_PATH = (
    Path(__file__).resolve().parents[1] / "fixtures" / "private-fs" / "checks.json"
)
WRITE_VARIABLE = "BETAKE_WRITE_PRIVATE_FS_VECTORS"
UMASK = 0o022
ROOT = "{root}"
DIRECTORY = "directory"
FILE = "file"
SYMLINK = "symlink"
OLD = b"old\n"
NEW = b"new \xff\x00 bytes\n"


@dataclass(frozen=True)
class Entry:
    path: str
    kind: str
    mode: int = 0
    content: bytes = b""
    target: str = ""

    def record(self) -> dict[str, str]:
        if self.kind == SYMLINK:
            return {"path": self.path, "kind": self.kind, "target": self.target}
        record = {"path": self.path, "kind": self.kind, "mode": f"{self.mode:04o}"}
        if self.kind == FILE:
            record["content_hex"] = self.content.hex()
        return record


@dataclass(frozen=True)
class Case:
    name: str
    tree: tuple[Entry, ...]
    operation: str
    path: str
    payload: bytes | None = None


def directory(path: str, mode: int) -> Entry:
    return Entry(path, DIRECTORY, mode)


def file(path: str, mode: int, content: bytes = OLD) -> Entry:
    return Entry(path, FILE, mode, content)


def symlink(path: str, target: str) -> Entry:
    return Entry(path, SYMLINK, target=target)


CASES: tuple[Case, ...] = (
    Case(
        "verify-directory-private",
        (directory("private", 0o700),),
        "verify_directory",
        "private",
    ),
    Case(
        "verify-directory-open-to-group",
        (directory("private", 0o750),),
        "verify_directory",
        "private",
    ),
    Case(
        "verify-directory-open-to-all",
        (directory("private", 0o755),),
        "verify_directory",
        "private",
    ),
    Case(
        "verify-directory-without-owner-search",
        (directory("private", 0o600),),
        "verify_directory",
        "private",
    ),
    Case(
        "verify-directory-closed-to-owner",
        (directory("private", 0o000),),
        "verify_directory",
        "private",
    ),
    Case(
        "verify-directory-sticky",
        (directory("private", 0o1700),),
        "verify_directory",
        "private",
    ),
    Case(
        "verify-directory-is-a-file",
        (file("private", 0o600),),
        "verify_directory",
        "private",
    ),
    Case(
        "verify-directory-is-a-symlink",
        (directory("real", 0o700), symlink("private", "real")),
        "verify_directory",
        "private",
    ),
    Case("verify-directory-missing", (), "verify_directory", "missing"),
    Case(
        "verify-directory-missing-with-an-apostrophe",
        (),
        "verify_directory",
        "it's missing",
    ),
    Case(
        "verify-directory-missing-with-both-quotes",
        (),
        "verify_directory",
        'it\'s "missing"',
    ),
    Case(
        "verify-directory-missing-with-a-backslash-and-accent",
        (),
        "verify_directory",
        "manqu\u00e9\\e",
    ),
    Case(
        "verify-directory-under-a-file",
        (file("record", 0o600),),
        "verify_directory",
        "record/private",
    ),
    Case(
        "verify-directory-through-a-symlinked-parent",
        (
            directory("real", 0o755),
            directory("real/private", 0o700),
            symlink("alias", "real"),
        ),
        "verify_directory",
        "alias/private",
    ),
    Case(
        "verify-file-private",
        (directory("private", 0o700), file("private/record.json", 0o600)),
        "verify_file",
        "private/record.json",
    ),
    Case(
        "verify-file-empty",
        (directory("private", 0o700), file("private/record.json", 0o600, b"")),
        "verify_file",
        "private/record.json",
    ),
    Case(
        "verify-file-open-to-all",
        (directory("private", 0o700), file("private/record.json", 0o644)),
        "verify_file",
        "private/record.json",
    ),
    Case(
        "verify-file-read-only",
        (directory("private", 0o700), file("private/record.json", 0o400)),
        "verify_file",
        "private/record.json",
    ),
    Case(
        "verify-file-write-only",
        (directory("private", 0o700), file("private/record.json", 0o200)),
        "verify_file",
        "private/record.json",
    ),
    Case(
        "verify-file-is-a-directory",
        (directory("private", 0o700), directory("private/record.json", 0o700)),
        "verify_file",
        "private/record.json",
    ),
    Case(
        "verify-file-is-a-symlink",
        (
            directory("private", 0o700),
            file("private/real.json", 0o600),
            symlink("private/record.json", "real.json"),
        ),
        "verify_file",
        "private/record.json",
    ),
    Case(
        "verify-file-is-a-dangling-symlink",
        (directory("private", 0o700), symlink("private/record.json", "absent")),
        "verify_file",
        "private/record.json",
    ),
    Case(
        "verify-file-missing",
        (directory("private", 0o700),),
        "verify_file",
        "private/record.json",
    ),
    Case(
        "verify-file-in-an-open-directory",
        (directory("private", 0o755), file("private/record.json", 0o600)),
        "verify_file",
        "private/record.json",
    ),
    Case(
        "verify-file-in-a-symlinked-directory",
        (
            directory("real", 0o700),
            file("real/record.json", 0o600),
            symlink("private", "real"),
        ),
        "verify_file",
        "private/record.json",
    ),
    Case("ensure-creates-parents", (), "ensure_directory", "outer/inner/private"),
    Case(
        "ensure-keeps-a-private-directory",
        (directory("private", 0o700), file("private/record.json", 0o600)),
        "ensure_directory",
        "private",
    ),
    Case(
        "ensure-closes-an-open-directory",
        (directory("private", 0o755), file("private/record.json", 0o644)),
        "ensure_directory",
        "private",
    ),
    Case(
        "ensure-opens-a-directory-closed-to-owner",
        (directory("private", 0o000),),
        "ensure_directory",
        "private",
    ),
    Case(
        "ensure-clears-the-sticky-bit",
        (directory("private", 0o1700),),
        "ensure_directory",
        "private",
    ),
    Case(
        "ensure-leaves-existing-parents",
        (directory("outer", 0o755),),
        "ensure_directory",
        "outer/private",
    ),
    Case(
        "ensure-is-a-file",
        (file("private", 0o600),),
        "ensure_directory",
        "private",
    ),
    Case(
        "ensure-is-a-symlink-to-a-directory",
        (directory("real", 0o755), symlink("private", "real")),
        "ensure_directory",
        "private",
    ),
    Case(
        "ensure-is-a-symlink-to-a-file",
        (file("real", 0o600), symlink("private", "real")),
        "ensure_directory",
        "private",
    ),
    Case(
        "ensure-is-a-dangling-symlink",
        (symlink("private", "absent"),),
        "ensure_directory",
        "private",
    ),
    Case(
        "ensure-under-a-file",
        (file("record", 0o600),),
        "ensure_directory",
        "record/private",
    ),
    Case(
        "ensure-through-a-symlinked-parent",
        (directory("real", 0o755), symlink("alias", "real")),
        "ensure_directory",
        "alias/inner/private",
    ),
    Case(
        "write-once-installs",
        (directory("private", 0o700),),
        "write_once",
        "private/record.json",
        NEW,
    ),
    Case(
        "write-once-installs-an-empty-file",
        (directory("private", 0o700),),
        "write_once",
        "private/record.json",
        b"",
    ),
    Case(
        "write-once-keeps-the-existing-file",
        (directory("private", 0o700), file("private/record.json", 0o644)),
        "write_once",
        "private/record.json",
        NEW,
    ),
    Case(
        "write-once-closes-an-open-directory",
        (directory("private", 0o755), file("private/other.json", 0o644)),
        "write_once",
        "private/record.json",
        NEW,
    ),
    Case(
        "write-once-creates-parents",
        (),
        "write_once",
        "outer/private/record.json",
        NEW,
    ),
    Case(
        "write-once-keeps-a-dangling-symlink",
        (directory("private", 0o700), symlink("private/record.json", "absent")),
        "write_once",
        "private/record.json",
        NEW,
    ),
    Case(
        "write-once-keeps-a-directory",
        (directory("private", 0o700), directory("private/record.json", 0o755)),
        "write_once",
        "private/record.json",
        NEW,
    ),
    Case(
        "write-once-in-a-symlinked-directory",
        (directory("real", 0o700), symlink("private", "real")),
        "write_once",
        "private/record.json",
        NEW,
    ),
    Case(
        "replace-installs",
        (directory("private", 0o700),),
        "replace",
        "private/record.json",
        NEW,
    ),
    Case(
        "replace-replaces-an-open-file",
        (directory("private", 0o700), file("private/record.json", 0o644)),
        "replace",
        "private/record.json",
        NEW,
    ),
    Case(
        "replace-with-an-empty-file",
        (directory("private", 0o700), file("private/record.json", 0o600)),
        "replace",
        "private/record.json",
        b"",
    ),
    Case(
        "replace-replaces-a-symlink-not-its-target",
        (
            directory("private", 0o700),
            file("private/real.json", 0o600),
            symlink("private/record.json", "real.json"),
        ),
        "replace",
        "private/record.json",
        NEW,
    ),
    Case(
        "replace-closes-an-open-directory",
        (directory("private", 0o755),),
        "replace",
        "private/record.json",
        NEW,
    ),
    Case(
        "replace-creates-parents",
        (),
        "replace",
        "outer/private/record.json",
        NEW,
    ),
    Case(
        "replace-under-a-file",
        (file("private", 0o600),),
        "replace",
        "private/record.json",
        NEW,
    ),
    Case(
        "replace-in-a-symlinked-directory",
        (directory("real", 0o700), symlink("private", "real")),
        "replace",
        "private/record.json",
        NEW,
    ),
)


def _verify_file(path: Path) -> None:
    verify_private_directory(path.parent)
    verify_private_file(path)
    path.read_bytes()


def _installed(installed: bool) -> str:
    return "installed" if installed else "kept"


def run(case: Case, root: Path) -> str:
    path = root / case.path
    payload = b"" if case.payload is None else case.payload
    if case.operation == "verify_directory":
        verify_private_directory(path)
    elif case.operation == "verify_file":
        _verify_file(path)
    elif case.operation == "ensure_directory":
        ensure_private_directory(path)
    elif case.operation == "write_once":
        return _installed(write_once(path, payload))
    else:
        replace_private_file(path, payload)
    return "ok"


def build(tree: tuple[Entry, ...], root: Path) -> None:
    root.mkdir()
    for entry in tree:
        path = root / entry.path
        if entry.kind == DIRECTORY:
            path.mkdir()
        elif entry.kind == FILE:
            path.write_bytes(entry.content)
        else:
            path.symlink_to(entry.target)
    for entry in reversed(tree):
        if entry.kind != SYMLINK:
            (root / entry.path).chmod(entry.mode)


def listed(root: Path, directory_path: Path | None = None) -> Iterator[Entry]:
    for path in sorted((directory_path or root).iterdir()):
        name = path.relative_to(root).as_posix()
        metadata = path.lstat()
        mode = stat.S_IMODE(metadata.st_mode)
        if stat.S_ISLNK(metadata.st_mode):
            yield symlink(name, os.readlink(path))
        elif stat.S_ISDIR(metadata.st_mode):
            yield directory(name, mode)
            if mode & stat.S_IRUSR and mode & stat.S_IXUSR:
                yield from listed(root, path)
        else:
            readable = mode & stat.S_IRUSR
            yield file(name, mode, path.read_bytes() if readable else b"")


@contextmanager
def umask(mask: int) -> Iterator[None]:
    previous = os.umask(mask)
    try:
        yield
    finally:
        os.umask(previous)


def outcome(case: Case) -> dict[str, object]:
    with tempfile.TemporaryDirectory() as scratch, umask(UMASK):
        root = Path(scratch).resolve() / "root"
        build(case.tree, root)
        try:
            result: dict[str, str] = {"result": run(case, root)}
        except (OSError, ProtectedPathError) as error:
            result = {"error": str(error).replace(str(root), ROOT)}
        return {"outcome": result, "after": [e.record() for e in listed(root)]}


def vector(case: Case) -> dict[str, object]:
    operation = {"kind": case.operation, "path": case.path}
    if case.payload is not None:
        operation["payload_hex"] = case.payload.hex()
    return {
        "name": case.name,
        "tree": [entry.record() for entry in case.tree],
        "operation": operation,
        **outcome(case),
    }


def vectors() -> dict[str, object]:
    return {
        "umask": f"{UMASK:04o}",
        "root": ROOT,
        "cases": [vector(case) for case in CASES],
    }


def rendered() -> str:
    return json.dumps(vectors(), indent=2) + "\n"


class PrivateFsVectorTests(unittest.TestCase):
    def test_the_recorded_vectors_are_what_the_python_module_does(self) -> None:
        if os.environ.get(WRITE_VARIABLE) == "1":
            VECTORS_PATH.parent.mkdir(exist_ok=True)
            VECTORS_PATH.write_text(rendered(), encoding="utf-8")
        self.assertEqual(
            rendered(),
            VECTORS_PATH.read_text(encoding="utf-8"),
            f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run python -m "
            "unittest tests.test_private_fs_vectors",
        )

    def test_names_are_unique(self) -> None:
        names = [case.name for case in CASES]
        self.assertEqual(len(names), len(set(names)))

    def test_every_outcome_and_refusal_is_covered(self) -> None:
        outcomes = {
            str(result.get("result", result.get("error", ""))).split(": ")[0]
            for result in (outcome(case)["outcome"] for case in CASES)
            if isinstance(result, dict)
        }
        self.assertEqual(
            {
                "ok",
                "installed",
                "kept",
                "protected directory must have mode 0700",
                "protected file must have mode 0600",
                "protected path is not a directory",
                "[Errno 2] No such file or directory",
                "[Errno 17] File exists",
                "[Errno 20] Not a directory",
            },
            outcomes,
        )


if __name__ == "__main__":
    unittest.main()
