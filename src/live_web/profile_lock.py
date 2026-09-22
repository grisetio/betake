"""Fail-closed ownership and native-lock checks for one browser profile."""

from __future__ import annotations

import errno
import fcntl
import ipaddress
import json
import os
import socket
import stat
import subprocess
import sys
from pathlib import Path

from .protocol import ProtocolError
from .protocol.errors import PROFILE_IN_USE

_AUTHORITY_VERSION = 1
_LOCK_DETAIL = "browser profile is already in use or has an unsafe lock"


def _profile_in_use() -> ProtocolError:
    return ProtocolError(PROFILE_IN_USE, _LOCK_DETAIL)


def _ensure_private_directory(path: Path) -> None:
    path.mkdir(mode=0o700, parents=True, exist_ok=True)
    metadata = path.lstat()
    if not stat.S_ISDIR(metadata.st_mode):
        raise _profile_in_use()
    path.chmod(0o700)
    if stat.S_IMODE(path.stat().st_mode) != 0o700:
        raise _profile_in_use()


def _process_start(pid: int) -> str | None:
    if sys.platform.startswith("linux"):
        try:
            fields = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8").split()
        except (OSError, UnicodeError):
            return None
        return f"linux:{fields[21]}" if len(fields) > 21 else None
    if sys.platform == "darwin":
        try:
            completed = subprocess.run(
                ["ps", "-p", str(pid), "-o", "lstart="],
                check=True,
                capture_output=True,
                text=True,
                timeout=2,
            )
        except (OSError, subprocess.SubprocessError):
            return None
        value = completed.stdout.strip()
        return f"darwin:{value}" if value else None
    return None


def _pid_exists(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def _record_process_is_live(pid: int, expected_start: str) -> bool:
    if not _pid_exists(pid):
        return False
    actual_start = _process_start(pid)
    return actual_start is None or actual_start == expected_start


def _local_addresses() -> frozenset[ipaddress.IPv4Address | ipaddress.IPv6Address]:
    addresses: set[ipaddress.IPv4Address | ipaddress.IPv6Address] = {
        ipaddress.ip_address("127.0.0.1"),
        ipaddress.ip_address("::1"),
    }
    try:
        resolved = socket.getaddrinfo(socket.gethostname(), None)
    except OSError:
        return frozenset(addresses)
    for item in resolved:
        try:
            addresses.add(ipaddress.ip_address(item[4][0]))
        except ValueError:
            continue
    return frozenset(addresses)


def _symlink_is_safe_stale(path: Path, *, obsolete_is_stale: bool) -> bool:
    try:
        target = os.readlink(path)
        host, raw_pid = target.rsplit(":", 1)
        obsolete = raw_pid.startswith("+")
        pid = int(raw_pid.removeprefix("+"))
        address = ipaddress.ip_address(host)
    except (OSError, ValueError):
        return False
    if pid <= 0 or address not in _local_addresses():
        return False
    if obsolete and obsolete_is_stale:
        return True
    return not _pid_exists(pid)


def _native_lock_is_safe(profile_dir: Path) -> bool:
    parent_lock = profile_dir / ".parentlock"
    try:
        metadata = parent_lock.lstat()
    except FileNotFoundError:
        metadata = None
    except OSError:
        return False

    if metadata is not None and stat.S_ISLNK(metadata.st_mode):
        return _symlink_is_safe_stale(parent_lock, obsolete_is_stale=False)
    if metadata is not None and not stat.S_ISREG(metadata.st_mode):
        return False

    flags = os.O_RDWR | os.O_CREAT
    if hasattr(os, "O_NOFOLLOW"):
        flags |= os.O_NOFOLLOW
    try:
        descriptor = os.open(parent_lock, flags, 0o600)
    except OSError:
        return False
    lock_supported = True
    acquired = False
    try:
        try:
            fcntl.lockf(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
            acquired = True
        except OSError as error:
            if error.errno in {errno.EACCES, errno.EAGAIN}:
                return False
            unsupported = {
                errno.EINVAL,
                errno.ENOLCK,
                errno.ENOSYS,
                getattr(errno, "ENOTSUP", errno.EINVAL),
                getattr(errno, "EOPNOTSUPP", errno.EINVAL),
            }
            if error.errno not in unsupported:
                return False
            lock_supported = False

        legacy_lock = profile_dir / "lock"
        try:
            legacy_metadata = legacy_lock.lstat()
        except FileNotFoundError:
            return True
        except OSError:
            return False
        if not stat.S_ISLNK(legacy_metadata.st_mode):
            return False
        return _symlink_is_safe_stale(
            legacy_lock,
            obsolete_is_stale=lock_supported and acquired,
        )
    finally:
        if acquired:
            try:
                fcntl.lockf(descriptor, fcntl.LOCK_UN)
            except OSError:
                pass
        os.close(descriptor)


class ProfileLock:
    """Own one broker authority record and refuse unsafe native profile locks."""

    def __init__(self, profile_dir: Path, authority_path: Path) -> None:
        self._profile_dir = Path(profile_dir)
        self._authority_path = Path(authority_path)
        self._identity: tuple[int, int] | None = None

    def acquire(self) -> None:
        if self._identity is not None:
            raise RuntimeError("profile lock is already acquired")
        _ensure_private_directory(self._profile_dir)
        _ensure_private_directory(self._authority_path.parent)
        start = _process_start(os.getpid())
        if start is None:
            raise _profile_in_use()
        record = {
            "version": _AUTHORITY_VERSION,
            "kind": "live-web-profile-authority",
            "profile": str(self._profile_dir.resolve()),
            "hostname": socket.gethostname(),
            "pid": os.getpid(),
            "process_start": start,
        }
        payload = json.dumps(record, separators=(",", ":"), sort_keys=True).encode()

        for _attempt in range(4):
            try:
                descriptor = os.open(
                    self._authority_path,
                    os.O_WRONLY | os.O_CREAT | os.O_EXCL,
                    0o600,
                )
            except FileExistsError:
                if not self._remove_stale_authority():
                    raise _profile_in_use() from None
                continue
            except OSError as error:
                raise _profile_in_use() from error
            metadata = os.fstat(descriptor)
            self._identity = (metadata.st_dev, metadata.st_ino)
            try:
                with os.fdopen(descriptor, "wb") as authority_file:
                    authority_file.write(payload)
                    authority_file.flush()
                    os.fsync(authority_file.fileno())
            except OSError as error:
                self.release()
                raise _profile_in_use() from error
            try:
                self.assert_native_lock_safe()
            except ProtocolError:
                self.release()
                raise
            return
        raise _profile_in_use()

    def assert_native_lock_safe(self) -> None:
        """Fail closed if Firefox's profile lock cannot be acquired safely."""

        if not _native_lock_is_safe(self._profile_dir):
            raise _profile_in_use()

    def _remove_stale_authority(self) -> bool:
        try:
            metadata = self._authority_path.lstat()
            if (
                not stat.S_ISREG(metadata.st_mode)
                or stat.S_IMODE(metadata.st_mode) != 0o600
            ):
                return False
            document = json.loads(self._authority_path.read_text(encoding="utf-8"))
        except (OSError, UnicodeError, json.JSONDecodeError):
            return False
        if not isinstance(document, dict):
            return False
        pid = document.get("pid")
        process_start = document.get("process_start")
        valid = (
            document.get("version") == _AUTHORITY_VERSION
            and document.get("kind") == "live-web-profile-authority"
            and document.get("profile") == str(self._profile_dir.resolve())
            and document.get("hostname") == socket.gethostname()
            and isinstance(pid, int)
            and not isinstance(pid, bool)
            and pid > 0
            and isinstance(process_start, str)
            and process_start
        )
        if not valid:
            return False
        assert isinstance(pid, int) and not isinstance(pid, bool)
        assert isinstance(process_start, str)
        if _record_process_is_live(pid, process_start):
            return False
        try:
            current = self._authority_path.lstat()
            if (current.st_dev, current.st_ino) != (metadata.st_dev, metadata.st_ino):
                return True
            self._authority_path.unlink()
        except FileNotFoundError:
            return True
        except OSError:
            return False
        return True

    def release(self) -> None:
        identity, self._identity = self._identity, None
        if identity is None:
            return
        try:
            metadata = self._authority_path.lstat()
        except FileNotFoundError:
            return
        if (metadata.st_dev, metadata.st_ino) != identity:
            return
        try:
            self._authority_path.unlink()
        except FileNotFoundError:
            pass
