from __future__ import annotations

import errno
from collections.abc import Iterator
from dataclasses import dataclass
from datetime import datetime
from enum import StrEnum
from typing import Final

from .deadlines import DeadlineExpired
from .protocol.errors import (
    BROWSER_CRASHED,
    IDENTITY_INCOMPATIBLE,
    PROFILE_IN_USE,
    SECURITY_UPDATE_PENDING,
    ProtocolError,
)


class LaunchFailureCause(StrEnum):
    READ_ONLY_FILESYSTEM = "read_only_filesystem"
    PERMISSION_DENIED = "permission_denied"
    FILE_MISSING = "file_missing"
    NO_SPACE = "no_space"
    RESOURCES_EXHAUSTED = "resources_exhausted"
    ADDRESS_IN_USE = "address_in_use"
    PROFILE_IN_USE = "profile_in_use"
    IDENTITY_INCOMPATIBLE = "identity_incompatible"
    SECURITY_UPDATE_PENDING = "security_update_pending"
    TIMEOUT = "timeout"
    EXPERIMENT_UNAVAILABLE = "experiment_unavailable"
    EXPERIMENTS_DISABLED = "experiments_disabled"
    UPDATER_ENABLED = "updater_enabled"
    REMOTE_PROTOCOL_ACTIVE = "remote_protocol_active"
    AUTOMATION_FLAGGED = "automation_flagged"
    NOT_HEADLESS = "not_headless"
    PATCH_MANIFEST_MISMATCH = "patch_manifest_mismatch"
    BROWSER_VERSION_MISMATCH = "browser_version_mismatch"
    CHANNEL_REFUSED = "channel_refused"
    DRIVER_PROTOCOL_INCOMPATIBLE = "driver_protocol_incompatible"
    OS_ERROR = "os_error"
    UNCLASSIFIED = "unclassified"


_ERRNO_CAUSES: Final[dict[int, LaunchFailureCause]] = {
    errno.EROFS: LaunchFailureCause.READ_ONLY_FILESYSTEM,
    errno.EACCES: LaunchFailureCause.PERMISSION_DENIED,
    errno.EPERM: LaunchFailureCause.PERMISSION_DENIED,
    errno.ENOENT: LaunchFailureCause.FILE_MISSING,
    errno.ENOTDIR: LaunchFailureCause.FILE_MISSING,
    errno.ENOSPC: LaunchFailureCause.NO_SPACE,
    errno.EDQUOT: LaunchFailureCause.NO_SPACE,
    errno.EMFILE: LaunchFailureCause.RESOURCES_EXHAUSTED,
    errno.ENFILE: LaunchFailureCause.RESOURCES_EXHAUSTED,
    errno.ENOMEM: LaunchFailureCause.RESOURCES_EXHAUSTED,
    errno.EAGAIN: LaunchFailureCause.RESOURCES_EXHAUSTED,
    errno.EADDRINUSE: LaunchFailureCause.ADDRESS_IN_USE,
    errno.ETIMEDOUT: LaunchFailureCause.TIMEOUT,
}

_OS_ERROR_TYPE_CAUSES: Final[tuple[tuple[type[OSError], LaunchFailureCause], ...]] = (
    (PermissionError, LaunchFailureCause.PERMISSION_DENIED),
    (FileNotFoundError, LaunchFailureCause.FILE_MISSING),
    (NotADirectoryError, LaunchFailureCause.FILE_MISSING),
)

_PROTOCOL_CAUSES: Final[dict[str, LaunchFailureCause]] = {
    PROFILE_IN_USE: LaunchFailureCause.PROFILE_IN_USE,
    IDENTITY_INCOMPATIBLE: LaunchFailureCause.IDENTITY_INCOMPATIBLE,
    SECURITY_UPDATE_PENDING: LaunchFailureCause.SECURITY_UPDATE_PENDING,
}

_CHAIN_LIMIT: Final = 16


class LaunchCheckError(ProtocolError):
    cause: LaunchFailureCause

    def __init__(self, cause: LaunchFailureCause, detail: str) -> None:
        super().__init__(BROWSER_CRASHED, detail)
        self.cause = cause


@dataclass(frozen=True, slots=True)
class LaunchFailure:
    cause: LaunchFailureCause
    failed_at: datetime
    consecutive_failures: int

    def __post_init__(self) -> None:
        if self.consecutive_failures < 1:
            raise ValueError("a launch failure counts at least one failed launch")


def classify_launch_failure(error: BaseException) -> LaunchFailureCause:
    fallback = LaunchFailureCause.UNCLASSIFIED
    for link in _exception_chain(error):
        cause = _specific_cause(link)
        if cause is not None:
            return cause
        if isinstance(link, OSError):
            fallback = LaunchFailureCause.OS_ERROR
    return fallback


def _exception_chain(error: BaseException) -> Iterator[BaseException]:
    seen: set[int] = set()
    current: BaseException | None = error
    while current is not None and id(current) not in seen and len(seen) < _CHAIN_LIMIT:
        seen.add(id(current))
        yield current
        if current.__cause__ is not None or current.__suppress_context__:
            current = current.__cause__
        else:
            current = current.__context__


def _specific_cause(error: BaseException) -> LaunchFailureCause | None:
    if isinstance(error, LaunchCheckError):
        return error.cause
    if isinstance(error, ProtocolError):
        return _PROTOCOL_CAUSES.get(error.code)
    if isinstance(error, DeadlineExpired) or any(
        kind.__name__ == "TimeoutError" for kind in type(error).__mro__
    ):
        return LaunchFailureCause.TIMEOUT
    if not isinstance(error, OSError):
        return None
    if error.errno in _ERRNO_CAUSES:
        return _ERRNO_CAUSES[error.errno]
    for kind, cause in _OS_ERROR_TYPE_CAUSES:
        if isinstance(error, kind):
            return cause
    return None
