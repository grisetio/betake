from __future__ import annotations

import json
import os
from collections.abc import Iterable, Sequence
from pathlib import Path
from typing import Final

from .protected_fs import ensure_private_directory
from .protocol import ProtocolError
from .protocol.errors import BROWSER_CRASHED

ADDONS_EXPERIMENT_FILES: Final = ("addons_schema.json", "addons_parent.js")
EXTENSIONS_DIRECTORY: Final = "extensions"
ARCHIVE_SUFFIX: Final = ".xpi"


def addon_id(addon_path: Path) -> str:
    try:
        manifest = json.loads((addon_path / "manifest.json").read_text("utf-8"))
        settings = manifest.get("browser_specific_settings") or manifest.get(
            "applications"
        )
        identifier = settings["gecko"]["id"]
    except (OSError, UnicodeError, ValueError, TypeError, KeyError) as error:
        raise ProtocolError(
            BROWSER_CRASHED, f"the add-on at {addon_path} names no Gecko ID"
        ) from error
    if not isinstance(identifier, str) or not identifier:
        raise ProtocolError(
            BROWSER_CRASHED, f"the add-on at {addon_path} names no Gecko ID"
        )
    return identifier


def enabled_addons(addon_paths: Sequence[Path], *, disabled: bool) -> dict[str, Path]:
    if disabled:
        return {}
    addons: dict[str, Path] = {}
    for addon_path in addon_paths:
        identifier = addon_id(addon_path)
        if identifier in addons:
            raise ProtocolError(
                BROWSER_CRASHED, f"two add-ons share the Gecko ID {identifier}"
            )
        addons[identifier] = addon_path
    return addons


def addon_policy_arguments(identifiers: Iterable[str]) -> tuple[str, ...]:
    return tuple(
        argument
        for identifier in identifiers
        for argument in (f"-ExtensionSettings__{identifier}__updates_disabled", "true")
    )


def _pointer_target(path: Path) -> str | None:
    try:
        return path.read_text("utf-8")
    except (OSError, UnicodeError):
        return None


def install_addons(profile_dir: Path, addons: dict[str, Path]) -> None:
    directory = profile_dir / EXTENSIONS_DIRECTORY
    ensure_private_directory(directory)
    for entry in directory.iterdir():
        if (
            entry.suffix != ARCHIVE_SUFFIX
            and entry.is_file()
            and not entry.is_symlink()
            and entry.name not in addons
        ):
            entry.unlink()
    for identifier, addon_path in addons.items():
        pointer = directory / identifier
        target = os.path.abspath(addon_path)
        if _pointer_target(pointer) == target:
            continue
        staged = pointer.with_name(f".{identifier}.staged")
        staged.write_text(target, encoding="utf-8")
        staged.chmod(0o600)
        staged.replace(pointer)
