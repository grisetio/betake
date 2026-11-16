from __future__ import annotations

import os
import stat
import tempfile
from pathlib import Path


class ProtectedPathError(Exception):
    pass


def verify_private_directory(path: Path) -> os.stat_result:

    metadata = path.lstat()
    if not stat.S_ISDIR(metadata.st_mode) or stat.S_IMODE(metadata.st_mode) != 0o700:
        raise ProtectedPathError(f"protected directory must have mode 0700: {path}")
    return metadata


def verify_private_file(path: Path) -> os.stat_result:

    metadata = path.lstat()
    if not stat.S_ISREG(metadata.st_mode) or stat.S_IMODE(metadata.st_mode) != 0o600:
        raise ProtectedPathError(f"protected file must have mode 0600: {path}")
    return metadata


def ensure_private_directory(path: Path) -> None:

    path.mkdir(mode=0o700, parents=True, exist_ok=True)
    metadata = path.lstat()
    if not stat.S_ISDIR(metadata.st_mode):
        raise ProtectedPathError(f"protected path is not a directory: {path}")
    path.chmod(0o700)
    verify_private_directory(path)


def _stage_private_file(path: Path, payload: bytes) -> Path:
    descriptor, temporary_name = tempfile.mkstemp(
        prefix=f".{path.name}.", suffix=".tmp", dir=path.parent
    )
    temporary_path = Path(temporary_name)
    try:
        os.fchmod(descriptor, 0o600)
        with os.fdopen(descriptor, "wb") as temporary:
            descriptor = -1
            temporary.write(payload)
            temporary.flush()
            os.fsync(temporary.fileno())
    except BaseException:
        if descriptor >= 0:
            os.close(descriptor)
        temporary_path.unlink(missing_ok=True)
        raise
    return temporary_path


def _sync_directory(directory: Path) -> None:
    directory_descriptor = os.open(directory, os.O_RDONLY)
    try:
        os.fsync(directory_descriptor)
    finally:
        os.close(directory_descriptor)


def write_once(path: Path, payload: bytes) -> bool:

    ensure_private_directory(path.parent)
    temporary_path = _stage_private_file(path, payload)
    try:
        try:
            os.link(temporary_path, path)
        except FileExistsError:
            return False
        _sync_directory(path.parent)
        return True
    finally:
        temporary_path.unlink(missing_ok=True)


def replace_private_file(path: Path, payload: bytes) -> None:
    ensure_private_directory(path.parent)
    temporary_path = _stage_private_file(path, payload)
    try:
        os.replace(temporary_path, path)
        _sync_directory(path.parent)
    finally:
        temporary_path.unlink(missing_ok=True)
