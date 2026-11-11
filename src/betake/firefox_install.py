from __future__ import annotations

import contextlib
import ctypes
import errno
import fcntl
import itertools
import json
import os
import re
import shutil
import sys
from collections.abc import Iterator, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Final, cast

from .protected_fs import ensure_private_directory, replace_private_file

POLICY_PATH_DELIMITER: Final = "__"
INTEGER_VALUE: Final = re.compile(r"<integer>(-?\d+)</integer>")
DISTRIBUTION_DIRECTORY: Final = "distribution"
POLICIES_FILE: Final = "policies.json"
LAUNCH_INSTALL_DIRECTORY: Final = "install"
INSTALL_SOURCE_SUFFIX: Final = ".source"
APP_COPY_DIRECTORY: Final = "app"
CLONE_NOFOLLOW: Final = 1
UNCLONEABLE: Final = frozenset({errno.EXDEV, errno.ENOTSUP})


@dataclass(frozen=True)
class FirefoxPlatform:
    executable: Path
    resources: Path
    pattern: str
    user_defaults_in_arguments: bool
    copies_app: bool
    frame_rate_pref: str | None

    @property
    def distribution(self) -> Path:
        return self.resources / DISTRIBUTION_DIRECTORY


MACOS: Final = FirefoxPlatform(
    executable=Path("Contents") / "MacOS" / "firefox",
    resources=Path("Contents") / "Resources",
    pattern="*.app",
    user_defaults_in_arguments=True,
    copies_app=True,
    frame_rate_pref=None,
)
LINUX: Final = FirefoxPlatform(
    executable=Path("firefox"),
    resources=Path(),
    pattern="*",
    user_defaults_in_arguments=False,
    copies_app=False,
    frame_rate_pref="layout.frame_rate",
)


def firefox_platform(name: str = sys.platform) -> FirefoxPlatform:
    return MACOS if name == "darwin" else LINUX


def _policy_value(value: str) -> object:
    if value in ("true", "false"):
        return value == "true"
    integer = INTEGER_VALUE.fullmatch(value)
    return int(integer[1]) if integer else value


PolicyNode = dict[str, object] | list[object]


def policies_document(arguments: Sequence[str]) -> dict[str, object]:
    if len(arguments) % 2:
        raise ValueError("policy arguments come in name and value pairs")
    policies: dict[str, object] = {}
    for name, value in zip(arguments[::2], arguments[1::2], strict=True):
        if not name.startswith("-"):
            raise ValueError(f"{name!r} is not a policy argument")
        keys = name[1:].split(POLICY_PATH_DELIMITER)
        node: PolicyNode = policies
        for key, following in itertools.pairwise(keys):
            node = cast(
                "PolicyNode", _child(node, key, [] if following.isdigit() else {})
            )
        _place(node, keys[-1], _policy_value(value), replace=True)
    return {"policies": policies}


def _place(node: PolicyNode, key: str, value: object, *, replace: bool) -> object:
    if isinstance(node, dict):
        if replace or key not in node:
            node[key] = value
        return node[key]
    index = int(key)
    node.extend([None] * (index + 1 - len(node)))
    if replace or node[index] is None:
        node[index] = value
    return node[index]


def _child(node: PolicyNode, key: str, empty: PolicyNode) -> object:
    return _place(node, key, empty, replace=False)


def launch_install(browser_home: Path) -> Path:
    return browser_home / LAUNCH_INSTALL_DIRECTORY


def _link(target: Path, link: Path) -> None:
    if link.is_symlink() and os.readlink(link) == str(target):
        return
    if link.is_dir() and not link.is_symlink():
        shutil.rmtree(link)
    else:
        link.unlink(missing_ok=True)
    link.symlink_to(target)


def _copy_executable(source: Path, target: Path) -> None:
    payload = source.read_bytes()
    if target.is_file() and not target.is_symlink() and target.read_bytes() == payload:
        return
    staged = target.with_name(f".{target.name}.staged")
    staged.unlink(missing_ok=True)
    staged.write_bytes(payload)
    staged.chmod(0o700)
    staged.replace(target)


def _write_policies(path: Path, policies: Mapping[str, object]) -> None:
    payload = (json.dumps(policies, indent=2, sort_keys=True) + "\n").encode()
    if path.is_file() and not path.is_symlink() and path.read_bytes() == payload:
        return
    replace_private_file(path, payload)


def _prune(directory: Path, keep: set[str]) -> None:
    for entry in directory.iterdir():
        if entry.name in keep:
            continue
        if entry.is_dir() and not entry.is_symlink():
            shutil.rmtree(entry)
        else:
            entry.unlink()


def _link_app(app: Path, install: Path, platform: FirefoxPlatform) -> None:
    ensure_private_directory(install)
    executable = platform.executable.name
    entries = {entry.name: entry for entry in app.iterdir()}
    _prune(install, {*entries, DISTRIBUTION_DIRECTORY})
    for name, entry in entries.items():
        if name == executable:
            _copy_executable(entry, install / name)
        elif name != DISTRIBUTION_DIRECTORY:
            _link(entry, install / name)
    distribution = install / DISTRIBUTION_DIRECTORY
    if distribution.is_symlink():
        distribution.unlink()
    ensure_private_directory(distribution)
    shipped = app / DISTRIBUTION_DIRECTORY
    shipped_entries = (
        {
            entry.name: entry
            for entry in shipped.iterdir()
            if entry.name != POLICIES_FILE
        }
        if shipped.is_dir()
        else {}
    )
    _prune(distribution, {*shipped_entries, POLICIES_FILE})
    for name, entry in shipped_entries.items():
        _link(entry, distribution / name)


def _app_identity(app: Path, platform: FirefoxPlatform) -> bytes:
    executable = (app / platform.executable).stat()
    return json.dumps(
        [
            str(app.resolve()),
            executable.st_ino,
            executable.st_size,
            executable.st_mtime_ns,
        ]
    ).encode()


def _remove(path: Path) -> None:
    if path.is_dir() and not path.is_symlink():
        shutil.rmtree(path)
    else:
        path.unlink(missing_ok=True)


def _clonefile(source: Path, target: Path) -> None:
    clonefile = ctypes.CDLL(None, use_errno=True).clonefile
    if clonefile(os.fsencode(source), os.fsencode(target), CLONE_NOFOLLOW) != 0:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error), str(source))


def _clone_or_copy(source: Path, target: Path) -> None:
    try:
        _clonefile(source, target)
    except OSError as error:
        if error.errno not in UNCLONEABLE:
            raise
        shutil.copytree(source, target, symlinks=True)


def _copy_app(source: Path, target: Path, identity: bytes) -> None:
    record = target.with_name(f"{target.name}{INSTALL_SOURCE_SUFFIX}")
    if (
        target.is_dir()
        and not target.is_symlink()
        and record.is_file()
        and record.read_bytes() == identity
    ):
        ensure_private_directory(target)
        return
    ensure_private_directory(target.parent)
    _remove(target)
    staged = target.with_name(f".{target.name}.staged")
    _remove(staged)
    _clone_or_copy(source, staged)
    for directory, _, _ in os.walk(staged):
        Path(directory).chmod(0o700)
    staged.rename(target)
    ensure_private_directory(target)
    replace_private_file(record, identity)


@contextlib.contextmanager
def _locked(path: Path) -> Iterator[None]:
    ensure_private_directory(path.parent)
    descriptor = os.open(
        path.with_name(f".{path.name}.lock"), os.O_RDWR | os.O_CREAT, 0o600
    )
    try:
        fcntl.flock(descriptor, fcntl.LOCK_EX)
        yield
    finally:
        os.close(descriptor)


def app_copy(browser_home: Path) -> Path:
    return browser_home / APP_COPY_DIRECTORY


def prepare_launch_install(
    app: Path,
    install: Path,
    policies: Mapping[str, object],
    platform: FirefoxPlatform = LINUX,
    copy: Path | None = None,
) -> Path:
    if not platform.copies_app:
        _link_app(app, install, platform)
    elif copy is None:
        _copy_app(app, install, _app_identity(app, platform))
    else:
        identity = _app_identity(app, platform)
        with _locked(copy):
            _copy_app(app, copy, identity)
            _copy_app(copy, install, identity)
    distribution = install / platform.distribution
    ensure_private_directory(distribution)
    _write_policies(distribution / POLICIES_FILE, policies)
    return install / platform.executable
