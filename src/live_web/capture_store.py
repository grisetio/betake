from __future__ import annotations

import os
import re
import secrets
import stat
from collections.abc import Callable
from datetime import UTC, datetime
from pathlib import Path
from typing import Final

MAX_CAPTURE_BYTES: Final[int] = 25 * 1024 * 1024
ARTIFACT_NAME: Final[re.Pattern[str]] = re.compile(
    r"[A-Za-z0-9](?:[A-Za-z0-9._-]{0,98}[A-Za-z0-9])?"
)
_RETENTION_NS = 24 * 60 * 60 * 1_000_000_000
_DIRECTORY_MODE = 0o700
_FILE_MODE = 0o600
_TEMP_NAME = re.compile(r"\.[0-9a-f]{32}\.tmp\Z")
_EPOCH = datetime(1970, 1, 1, tzinfo=UTC)


class CaptureStoreError(Exception):
    pass


class CaptureStore:
    def __init__(
        self,
        path: Path,
        wall_clock: Callable[[], datetime],
        *,
        suffix: str = "",
        named: bool = False,
    ) -> None:
        self._path = path
        self._wall_clock = wall_clock
        self._suffix = suffix
        self._named = named
        name_part = f"-(?:{ARTIFACT_NAME.pattern})" if named else ""
        self._artifact_name = re.compile(
            rf"[0-9a-f]{{32}}{name_part}{re.escape(suffix)}\Z"
        )

    @classmethod
    def open(
        cls,
        path: Path,
        wall_clock: Callable[[], datetime],
        *,
        suffix: str = "",
        named: bool = False,
    ) -> CaptureStore:

        store = cls(Path(path), wall_clock, suffix=suffix, named=named)
        now_ns = _datetime_to_ns(wall_clock())
        try:
            directory_fd = store._open_directory(create=True)
            try:
                store._expire(directory_fd, now_ns)
            finally:
                os.close(directory_fd)
        except CaptureStoreError:
            raise
        except OSError as error:
            raise CaptureStoreError("capture storage is unavailable") from error
        return store

    def write(self, candidate: bytes, *, name: str | None = None) -> str:

        if not isinstance(candidate, bytes):
            raise TypeError("capture candidate must be bytes")
        if len(candidate) > MAX_CAPTURE_BYTES:
            raise ValueError("capture candidate exceeds 25 MiB")
        self._require_name(name)
        created_ns = _datetime_to_ns(self._wall_clock())
        try:
            directory_fd = self._open_directory(create=False)
            try:
                for _attempt in range(8):
                    artifact_id = secrets.token_hex(16)
                    artifact_name = self._file_name(artifact_id, name)
                    temporary_name = f".{artifact_id}.tmp"
                    descriptor = -1
                    linked = False
                    temporary_exists = False
                    try:
                        descriptor = os.open(
                            temporary_name,
                            os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW,
                            _FILE_MODE,
                            dir_fd=directory_fd,
                        )
                        temporary_exists = True
                        os.fchmod(descriptor, _FILE_MODE)
                        remaining = memoryview(candidate)
                        while remaining:
                            written = os.write(descriptor, remaining)
                            if written <= 0:
                                raise OSError("capture write made no progress")
                            remaining = remaining[written:]
                        os.utime(descriptor, ns=(created_ns, created_ns))
                        os.fsync(descriptor)
                        os.close(descriptor)
                        descriptor = -1
                        try:
                            os.link(
                                temporary_name,
                                artifact_name,
                                src_dir_fd=directory_fd,
                                dst_dir_fd=directory_fd,
                                follow_symlinks=False,
                            )
                        except FileExistsError:
                            continue
                        linked = True
                        os.unlink(temporary_name, dir_fd=directory_fd)
                        temporary_exists = False
                        os.fsync(directory_fd)
                        return artifact_id
                    except FileExistsError:
                        continue
                    except OSError:
                        if linked:
                            try:
                                os.unlink(artifact_name, dir_fd=directory_fd)
                            except OSError:
                                pass
                        raise
                    finally:
                        if descriptor >= 0:
                            try:
                                os.close(descriptor)
                            except OSError:
                                pass
                        if temporary_exists:
                            try:
                                os.unlink(temporary_name, dir_fd=directory_fd)
                            except FileNotFoundError:
                                pass
                raise CaptureStoreError("could not allocate an artifact identifier")
            finally:
                os.close(directory_fd)
        except CaptureStoreError:
            raise
        except OSError as error:
            raise CaptureStoreError("capture storage is unavailable") from error

    def path_of(self, artifact_id: str, name: str | None = None) -> Path:
        self._require_name(name)
        file_name = self._file_name(artifact_id, name)
        if self._artifact_name.fullmatch(file_name) is None:
            raise ValueError("not an artifact identifier")
        return self._path / file_name

    def _require_name(self, name: str | None) -> None:
        if self._named != (name is not None):
            raise ValueError(
                "a named store needs an artifact name"
                if self._named
                else "only a named store takes an artifact name"
            )
        if name is not None and ARTIFACT_NAME.fullmatch(name) is None:
            raise ValueError("not a safe artifact name")

    def _file_name(self, artifact_id: str, name: str | None) -> str:
        return artifact_id + ("" if name is None else "-" + name) + self._suffix

    def seconds_until_next_expiry(self) -> float | None:

        now_ns = _datetime_to_ns(self._wall_clock())
        try:
            directory_fd = self._open_directory(create=False)
            try:
                expiry_ns = self._next_expiry_ns(directory_fd, now_ns)
            finally:
                os.close(directory_fd)
        except CaptureStoreError:
            raise
        except OSError as error:
            raise CaptureStoreError("capture storage is unavailable") from error
        if expiry_ns is None:
            return None
        return max(0, expiry_ns - now_ns) / 1_000_000_000

    def expire(self) -> int:

        try:
            directory_fd = self._open_directory(create=False)
            try:
                return self._expire(directory_fd, _datetime_to_ns(self._wall_clock()))
            finally:
                os.close(directory_fd)
        except CaptureStoreError:
            raise
        except OSError as error:
            raise CaptureStoreError("capture storage is unavailable") from error

    def purge(self) -> int:

        try:
            directory_fd = self._open_directory(create=False)
            try:
                names = [
                    name
                    for name in os.listdir(directory_fd)
                    if self._is_capture_name(name)
                ]
                for name in names:
                    metadata = os.stat(name, dir_fd=directory_fd, follow_symlinks=False)
                    if not stat.S_ISREG(metadata.st_mode):
                        raise CaptureStoreError(
                            "capture store contains an unsafe artifact"
                        )
                removed = 0
                for name in names:
                    try:
                        os.unlink(name, dir_fd=directory_fd)
                    except FileNotFoundError:
                        continue
                    removed += int(self._artifact_name.fullmatch(name) is not None)
                if removed:
                    os.fsync(directory_fd)
                return removed
            finally:
                os.close(directory_fd)
        except CaptureStoreError:
            raise
        except OSError as error:
            raise CaptureStoreError("capture storage is unavailable") from error

    def _is_capture_name(self, name: str) -> bool:
        return (
            self._artifact_name.fullmatch(name) is not None
            or _TEMP_NAME.fullmatch(name) is not None
        )

    def _open_directory(self, *, create: bool) -> int:
        if create:
            self._path.mkdir(mode=_DIRECTORY_MODE, parents=True, exist_ok=True)
        descriptor = os.open(
            self._path,
            os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW,
        )
        try:
            metadata = os.fstat(descriptor)
            if not stat.S_ISDIR(metadata.st_mode) or metadata.st_uid != os.geteuid():
                raise CaptureStoreError("capture directory is unsafe")
            os.fchmod(descriptor, _DIRECTORY_MODE)
            return descriptor
        except BaseException:
            try:
                os.close(descriptor)
            except OSError:
                pass
            raise

    def _next_expiry_ns(self, directory_fd: int, now_ns: int) -> int | None:
        cutoff_ns = now_ns - _RETENTION_NS
        next_expiry_ns: int | None = None
        for name in os.listdir(directory_fd):
            if not self._is_capture_name(name):
                continue
            metadata = os.stat(name, dir_fd=directory_fd, follow_symlinks=False)
            if not stat.S_ISREG(metadata.st_mode):
                raise CaptureStoreError("capture store contains an unsafe artifact")
            if metadata.st_mtime_ns > cutoff_ns and (
                stat.S_IMODE(metadata.st_mode) != _FILE_MODE
                or metadata.st_uid != os.geteuid()
                or metadata.st_size > MAX_CAPTURE_BYTES
            ):
                raise CaptureStoreError("capture store contains an unsafe artifact")
            expiry_ns = metadata.st_mtime_ns + _RETENTION_NS
            if next_expiry_ns is None or expiry_ns < next_expiry_ns:
                next_expiry_ns = expiry_ns
        return next_expiry_ns

    def _expire(self, directory_fd: int, now_ns: int) -> int:
        cutoff_ns = now_ns - _RETENTION_NS
        expired: list[str] = []
        for name in os.listdir(directory_fd):
            if not self._is_capture_name(name):
                continue
            metadata = os.stat(name, dir_fd=directory_fd, follow_symlinks=False)
            if not stat.S_ISREG(metadata.st_mode):
                raise CaptureStoreError("capture store contains an unsafe artifact")
            if metadata.st_mtime_ns <= cutoff_ns:
                expired.append(name)
            elif (
                stat.S_IMODE(metadata.st_mode) != _FILE_MODE
                or metadata.st_uid != os.geteuid()
                or metadata.st_size > MAX_CAPTURE_BYTES
            ):
                raise CaptureStoreError("capture store contains an unsafe artifact")
        for name in expired:
            os.unlink(name, dir_fd=directory_fd)
        if expired:
            os.fsync(directory_fd)
        return len(expired)


def _datetime_to_ns(value: datetime) -> int:
    if (
        not isinstance(value, datetime)
        or value.tzinfo is None
        or value.utcoffset() is None
    ):
        raise ValueError("capture wall clock must return a timezone-aware datetime")
    delta = value.astimezone(UTC) - _EPOCH
    return (
        delta.days * 86_400 + delta.seconds
    ) * 1_000_000_000 + delta.microseconds * 1_000
