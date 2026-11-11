from __future__ import annotations

import os
import plistlib
import pwd
import stat
import subprocess
from collections.abc import Callable, Iterable, Mapping
from pathlib import Path
from typing import Final, NamedTuple, cast

USER_DEFAULTS_OF_USERS_FIREFOX: Final = "org.mozilla.firefox"
DEFAULTS: Final = "/usr/bin/defaults"
APP_SUFFIX: Final = ".app"


class Entry(NamedTuple):
    kind: int
    modified_ns: int
    size: int


Snapshot = dict[str, object]
DefaultsReader = Callable[[str], object]


def user_home() -> Path:
    return Path(pwd.getpwuid(os.getuid()).pw_dir)


def update_directories(caches: Path, *apps: Path) -> frozenset[Path]:
    keys = {key for app in apps for key in (str(app), os.path.realpath(app))}
    return frozenset(
        caches / "Mozilla" / "updates" / key.removesuffix(APP_SUFFIX).lstrip("/")
        for key in keys
    )


def bundle_identifier(app: Path) -> str:
    with (app / "Contents" / "Info.plist").open("rb") as info:
        return str(plistlib.load(info)["CFBundleIdentifier"])


def watched_domains(app: Path) -> frozenset[str]:
    return frozenset({USER_DEFAULTS_OF_USERS_FIREFOX, bundle_identifier(app)})


def exported_defaults(domain: str) -> object:
    exported = subprocess.run(
        [DEFAULTS, "export", domain, "-"], capture_output=True, check=True
    )
    return plistlib.loads(exported.stdout)


def related(path: Path, scoped: Iterable[Path]) -> bool:
    return any(
        path == target or path in target.parents or target in path.parents
        for target in scoped
    )


def entries(root: Path, keep: Callable[[Path], bool]) -> Snapshot:
    try:
        info = root.lstat()
    except FileNotFoundError:
        return {}
    found: Snapshot = {
        str(root): Entry(stat.S_IFMT(info.st_mode), info.st_mtime_ns, info.st_size)
    }
    if stat.S_ISDIR(info.st_mode):
        for child in root.iterdir():
            if keep(child):
                found.update(entries(child, keep))
    return found


def outside_state(
    home: Path,
    app: Path,
    read_defaults: DefaultsReader = exported_defaults,
    installs: Iterable[Path] = (),
) -> Snapshot:
    library = home / "Library"
    caches = library / "Caches"
    updates = caches / "Mozilla" / "updates"
    ours = update_directories(caches, app, *installs)

    def everything(path: Path) -> bool:
        return True

    def ours_in_updates(path: Path) -> bool:
        return not path.is_relative_to(updates) or related(path, ours)

    preferences = library / "Preferences"
    domains = watched_domains(app)
    snapshot: Snapshot = {
        f"defaults {domain}": read_defaults(domain) for domain in domains
    }
    for root in (
        library / "Application Support" / "Firefox",
        library / "Application Support" / "Mozilla",
        caches / "Firefox",
        app,
        *(preferences / f"{domain}.plist" for domain in domains),
    ):
        snapshot.update(entries(root, everything))
    snapshot.update(entries(caches / "Mozilla", ours_in_updates))
    return snapshot


def changed_keys(before: object, after: object) -> list[str] | None:
    if not isinstance(before, Mapping) or not isinstance(after, Mapping):
        return None
    earlier = cast("Mapping[str, object]", before)
    later = cast("Mapping[str, object]", after)
    return sorted(
        key
        for key in earlier.keys() | later.keys()
        if earlier.get(key) != later.get(key)
    )


def described_change(name: str, before: object, after: object) -> str:
    keys = changed_keys(before, after)
    if keys is None:
        return f"{name}: {before} -> {after}"
    return f"{name}: keys changed: {', '.join(keys)}"


def changes(before: Snapshot, after: Snapshot) -> list[str]:
    return sorted(
        described_change(name, before.get(name), after.get(name))
        for name in before.keys() | after.keys()
        if before.get(name) != after.get(name)
    )
