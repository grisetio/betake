from __future__ import annotations

import os
import shutil
from collections.abc import Mapping
from pathlib import Path
from typing import Final

from betake.installation import (
    ADDON_PATHS_ENV,
    BROKER_ENGINE_ENV,
    BROWSER_DIR_ENVS,
    PHISHING_LIST_ENV,
    SERVE_VIEW_ON_LOOPBACK_ENV,
    BrokerEngine,
)

BROWSER_DIR_ENV = BROWSER_DIR_ENVS[BrokerEngine.FIREFOX_PATCHED]


class IsolationError(RuntimeError):
    pass


def managed_roots(home: Path | None = None) -> tuple[Path, ...]:
    base = Path.home() if home is None else home
    return (
        base / ".local" / "share" / "betake",
        base / "Library" / "Caches" / "betake",
    )


def refuse_managed_paths(
    paths: Mapping[str, Path], roots: tuple[Path, ...] | None = None
) -> None:
    forbidden = tuple(
        root.resolve() for root in (managed_roots() if roots is None else roots)
    )
    for name, path in paths.items():
        resolved = path.resolve()
        for root in forbidden:
            if resolved == root or resolved.is_relative_to(root):
                raise IsolationError(
                    f"{name} resolves under the managed install: {root}"
                )


REPOSITORY: Final = Path(__file__).resolve().parents[1]


def results_outside_tree(path: Path, repository: Path = REPOSITORY) -> Path:
    resolved = path.expanduser().resolve()
    if resolved.is_relative_to(repository.resolve()):
        raise IsolationError(
            f"{path} lies inside the repository; write results outside it"
        )
    return resolved


def isolated_variables(
    root: Path,
    browser_dir: Path,
    addon_path: str | None,
    phishing_list: Path | None = None,
) -> dict[str, str]:
    variables = {
        "BETAKE_DATA_DIR": str(root / "data"),
        "BETAKE_RUNTIME_DIR": str(root / "runtime"),
        "BETAKE_SOCKET_PATH": str(root / "broker.sock"),
        BROWSER_DIR_ENV: str(browser_dir),
        BROKER_ENGINE_ENV: BrokerEngine.FIREFOX_PATCHED.value,
        SERVE_VIEW_ON_LOOPBACK_ENV: "1",
    }
    if addon_path:
        variables[ADDON_PATHS_ENV] = addon_path
    if phishing_list is not None:
        variables[PHISHING_LIST_ENV] = str(phishing_list)
    return variables


def guarded_paths(variables: Mapping[str, str]) -> dict[str, Path]:
    paths: dict[str, Path] = {}
    for name, value in variables.items():
        if name in (BROKER_ENGINE_ENV, SERVE_VIEW_ON_LOOPBACK_ENV):
            continue
        if name == ADDON_PATHS_ENV:
            for index, entry in enumerate(value.split(os.pathsep)):
                paths[f"{name}[{index}]"] = Path(entry)
        else:
            paths[name] = Path(value)
    return paths


def process_environment(
    inherited: Mapping[str, str],
    variables: Mapping[str, str],
    executable_dir: Path,
) -> dict[str, str]:
    environment = {
        name: value
        for name, value in inherited.items()
        if not name.startswith("BETAKE_")
    }
    environment.update(variables)
    existing = environment.get("PATH", "")
    environment["PATH"] = str(executable_dir) + (
        os.pathsep + existing if existing else ""
    )
    return environment


WRAPPER_MARKERS = (b"BETAKE_", b"--extension", b"--skill")
CLAUDE_WRAPPER_MARKERS = (b"BETAKE_", b"--settings", b"--mcp-config", b"--add-dir")
WRAPPER_SCAN_BYTES = 1 << 20


def resolve_pi_executable(executable: str) -> str:
    return _resolve_unwrapped(executable, "Pi", "--pi", WRAPPER_MARKERS)


def resolve_claude_executable(executable: str) -> str:
    return _resolve_unwrapped(
        executable, "Claude Code", "--claude", CLAUDE_WRAPPER_MARKERS
    )


def _resolve_unwrapped(
    executable: str, agent: str, option: str, markers: tuple[bytes, ...]
) -> str:
    found = shutil.which(executable)
    if found is None:
        raise IsolationError(f"{agent} executable not found: {executable}")
    with open(found, "rb") as handle:
        head = handle.read(WRAPPER_SCAN_BYTES)
    if head.startswith(b"#!") and any(marker in head for marker in markers):
        raise IsolationError(
            f"{found} is a wrapper that injects betake variables, settings, "
            f"extensions, or skills; pass the underlying {agent} binary with {option}"
        )
    return found
