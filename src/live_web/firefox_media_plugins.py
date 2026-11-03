from __future__ import annotations

import json
import re
import shutil
import stat
from dataclasses import dataclass
from pathlib import Path
from typing import Final

PREFS_FILE: Final = "prefs.js"
PREF_LINE: Final = re.compile(r'user_pref\("([^"\\]+)", (.*)\);')
PLUGIN_VERSION: Final = re.compile(r"[0-9A-Za-z][0-9A-Za-z._-]{0,63}")
PLUGIN_PREF_SUFFIXES: Final = (
    "version",
    "abi",
    "hashValue",
    "lastUpdate",
    "lastDownload",
    "lastInstallStart",
)
MANAGER_PREFS: Final = ("media.gmp-manager.lastCheck", "media.gmp-manager.buildID")
DIRECTORY_MODE: Final = 0o700
FILE_MODE: Final = 0o600


@dataclass(frozen=True)
class MediaPlugin:
    plugin_id: str
    files: tuple[str, ...]

    def pref(self, suffix: str) -> str:
        return f"media.{self.plugin_id}.{suffix}"


WIDEVINE: Final = MediaPlugin(
    "gmp-widevinecdm",
    ("libwidevinecdm.dylib", "libwidevinecdm.dylib.sig", "manifest.json"),
)
OPENH264: Final = MediaPlugin(
    "gmp-gmpopenh264", ("libgmpopenh264.dylib", "gmpopenh264.info")
)
MEDIA_PLUGINS: Final = (WIDEVINE, OPENH264)


def read_pref_lines(profile: Path) -> dict[str, str]:
    try:
        text = (profile / PREFS_FILE).read_text(encoding="utf-8")
    except (OSError, UnicodeError):
        return {}
    return {
        match.group(1): line
        for line in text.splitlines()
        if (match := PREF_LINE.fullmatch(line.strip()))
    }


def recorded_version(plugin: MediaPlugin, lines: dict[str, str]) -> str | None:
    line = lines.get(plugin.pref("version"))
    match = None if line is None else PREF_LINE.fullmatch(line.strip())
    if match is None:
        return None
    try:
        version = json.loads(match.group(2))
    except ValueError:
        return None
    if not isinstance(version, str) or not PLUGIN_VERSION.fullmatch(version):
        return None
    return version


def _regular_file(path: Path) -> bool:
    try:
        return stat.S_ISREG(path.lstat().st_mode)
    except OSError:
        return False


def _copy_plugin(plugin: MediaPlugin, version: str, source: Path, target: Path) -> bool:
    installed = source / plugin.plugin_id / version
    if not all(_regular_file(installed / name) for name in plugin.files):
        return False
    plugin_dir = target / plugin.plugin_id
    copied = plugin_dir / version
    try:
        plugin_dir.mkdir(mode=DIRECTORY_MODE)
        copied.mkdir(mode=DIRECTORY_MODE)
        for name in plugin.files:
            shutil.copyfile(installed / name, copied / name, follow_symlinks=False)
            (copied / name).chmod(FILE_MODE)
    except OSError:
        shutil.rmtree(plugin_dir, ignore_errors=True)
        return False
    return True


def carry_media_plugins(source: Path, target: Path) -> tuple[str, ...]:
    lines = read_pref_lines(source)
    carried: list[str] = []
    prefs: list[str] = []
    for plugin in MEDIA_PLUGINS:
        version = recorded_version(plugin, lines)
        if version is None or not _copy_plugin(plugin, version, source, target):
            continue
        carried.append(plugin.plugin_id)
        prefs.extend(
            lines[name]
            for suffix in PLUGIN_PREF_SUFFIXES
            if (name := plugin.pref(suffix)) in lines
        )
    if not carried:
        return ()
    prefs.extend(lines[name] for name in MANAGER_PREFS if name in lines)
    prefs_file = target / PREFS_FILE
    try:
        prefs_file.write_text("".join(f"{line}\n" for line in prefs), encoding="utf-8")
        prefs_file.chmod(FILE_MODE)
    except OSError:
        prefs_file.unlink(missing_ok=True)
        for plugin_id in carried:
            shutil.rmtree(target / plugin_id, ignore_errors=True)
        return ()
    return tuple(carried)
