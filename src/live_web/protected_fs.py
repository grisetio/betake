"""Filesystem rules for private directories and protected records."""

from __future__ import annotations

import os
import stat
import tempfile
from pathlib import Path


class ProtectedPathError(Exception):
    """A protected path has an unsafe type or mode."""


def verify_private_directory(path: Path) -> os.stat_result:
    """Require an existing mode-0700 directory without following symlinks."""

    metadata = path.lstat()
    if not stat.S_ISDIR(metadata.st_mode) or stat.S_IMODE(metadata.st_mode) != 0o700:
        raise ProtectedPathError(f"protected directory must have mode 0700: {path}")
    return metadata


def verify_private_file(path: Path) -> os.stat_result:
    """Require an existing mode-0600 regular file without following symlinks."""

    metadata = path.lstat()
    if not stat.S_ISREG(metadata.st_mode) or stat.S_IMODE(metadata.st_mode) != 0o600:
        raise ProtectedPathError(f"protected file must have mode 0600: {path}")
    return metadata


def ensure_private_directory(path: Path) -> None:
    """Create or converge a mode-0700 directory without following symlinks."""

    path.mkdir(mode=0o700, parents=True, exist_ok=True)
    metadata = path.lstat()
    if not stat.S_ISDIR(metadata.st_mode):
        raise ProtectedPathError(f"protected path is not a directory: {path}")
    path.chmod(0o700)
    verify_private_directory(path)


def write_once(path: Path, payload: bytes) -> bool:
    """Atomically install one mode-0600 record without replacing a target."""

    ensure_private_directory(path.parent)
    descriptor = -1
    temporary_path: Path | None = None
    try:
        descriptor, temporary_name = tempfile.mkstemp(
            prefix=f".{path.name}.", suffix=".tmp", dir=path.parent
        )
        temporary_path = Path(temporary_name)
        os.fchmod(descriptor, 0o600)
        with os.fdopen(descriptor, "wb") as temporary:
            descriptor = -1
            temporary.write(payload)
            temporary.flush()
            os.fsync(temporary.fileno())
        try:
            os.link(temporary_path, path)
        except FileExistsError:
            return False
        directory_descriptor = os.open(path.parent, os.O_RDONLY)
        try:
            os.fsync(directory_descriptor)
        finally:
            os.close(directory_descriptor)
        return True
    finally:
        if descriptor >= 0:
            os.close(descriptor)
        if temporary_path is not None:
            temporary_path.unlink(missing_ok=True)
