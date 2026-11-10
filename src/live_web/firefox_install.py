from __future__ import annotations

import itertools
import json
import os
import re
import shutil
import sys
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Final, cast

from .protected_fs import ensure_private_directory, replace_private_file

POLICY_SWITCH: Final = "-EnterprisePoliciesEnabled"
POLICY_PATH_DELIMITER: Final = "__"
INTEGER_VALUE: Final = re.compile(r"<integer>(-?\d+)</integer>")
DISTRIBUTION_DIRECTORY: Final = "distribution"
POLICIES_FILE: Final = "policies.json"
LAUNCH_INSTALL_DIRECTORY: Final = "install"


@dataclass(frozen=True)
class FirefoxPlatform:
    executable: Path
    resources: Path
    pattern: str
    policies_in_arguments: bool
    frame_rate_pref: str | None


MACOS: Final = FirefoxPlatform(
    executable=Path("Contents") / "MacOS" / "firefox",
    resources=Path("Contents") / "Resources",
    pattern="*.app",
    policies_in_arguments=True,
    frame_rate_pref=None,
)
LINUX: Final = FirefoxPlatform(
    executable=Path("firefox"),
    resources=Path(),
    pattern="*",
    policies_in_arguments=False,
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
        if name == POLICY_SWITCH:
            continue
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


def prepare_launch_install(
    app: Path,
    install: Path,
    policies: Mapping[str, object],
    platform: FirefoxPlatform = LINUX,
) -> Path:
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
    _write_policies(distribution / POLICIES_FILE, policies)
    return install / platform.executable
