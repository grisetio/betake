from __future__ import annotations

import os
import shutil
from collections.abc import Mapping
from pathlib import Path

BROWSER_DIR_ENV = "LIVE_WEB_CAMOUFOX_BROWSER_DIR"
ADDON_PATH_ENV = "LIVE_WEB_CAMOUFOX_ADDON_PATH"
BROKER_ONLY_VARIABLES = ("LIVE_WEB_CREDENTIAL_PATH",)


class IsolationError(RuntimeError):
    pass


def managed_roots(home: Path | None = None) -> tuple[Path, ...]:
    base = Path.home() if home is None else home
    return (
        base / ".local" / "share" / "live-web",
        base / "Library" / "Caches" / "live-web",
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


def isolated_variables(
    root: Path, browser_dir: Path, addon_path: str | None
) -> dict[str, str]:
    secrets = root / "secrets"
    variables = {
        "LIVE_WEB_DATA_DIR": str(root / "data"),
        "LIVE_WEB_RUNTIME_DIR": str(root / "runtime"),
        "LIVE_WEB_SOCKET_PATH": str(root / "broker.sock"),
        "LIVE_WEB_CREDENTIAL_PATH": str(secrets / "admin.credential"),
        BROWSER_DIR_ENV: str(browser_dir),
    }
    if addon_path:
        variables[ADDON_PATH_ENV] = addon_path
    return variables


def guarded_paths(variables: Mapping[str, str]) -> dict[str, Path]:
    paths: dict[str, Path] = {}
    for name, value in variables.items():
        if name == ADDON_PATH_ENV:
            for index, entry in enumerate(value.split(os.pathsep)):
                paths[f"{name}[{index}]"] = Path(entry)
        else:
            paths[name] = Path(value)
    return paths


def process_environment(
    inherited: Mapping[str, str],
    variables: Mapping[str, str],
    executable_dir: Path,
    *,
    broker: bool,
) -> dict[str, str]:
    environment = {
        name: value
        for name, value in inherited.items()
        if not name.startswith("LIVE_WEB_")
    }
    for name, value in variables.items():
        if broker or name not in BROKER_ONLY_VARIABLES:
            environment[name] = value
    existing = environment.get("PATH", "")
    environment["PATH"] = str(executable_dir) + (
        os.pathsep + existing if existing else ""
    )
    return environment


WRAPPER_MARKERS = (b"LIVE_WEB_", b"--extension", b"--skill")
CLAUDE_WRAPPER_MARKERS = (b"LIVE_WEB_", b"--settings", b"--mcp-config", b"--add-dir")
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
            f"{found} is a wrapper that injects live-web variables, settings, "
            f"extensions, or skills; pass the underlying {agent} binary with {option}"
        )
    return found
