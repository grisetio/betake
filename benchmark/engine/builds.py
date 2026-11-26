from __future__ import annotations

import configparser
import json
import re
import sys
from collections.abc import Mapping
from dataclasses import dataclass
from enum import StrEnum
from pathlib import Path
from typing import Final, cast

from benchmark.isolation import BROWSER_DIR_ENV
from benchmark.synthetic_identity import synthetic_identity_record

REPOSITORY: Final = Path(__file__).resolve().parents[2]
LAUNCH_IDENTITY_PATH: Final = (
    REPOSITORY / "fixtures" / "engine" / "launch-identity.json"
)
REFRESH_RATE: Final = 120
BENCHMARK_IDENTITY: Final = synthetic_identity_record(refresh_rate=REFRESH_RATE)
MACOS: Final = sys.platform == "darwin"
EXECUTABLE_IN_APP: Final = (
    Path("Contents") / "MacOS" / "firefox" if MACOS else Path("firefox")
)
RESOURCES_IN_APP: Final = Path("Contents") / "Resources" if MACOS else Path()
APP_PATTERN: Final = "*.app" if MACOS else "*"
APPLICATION_INI_IN_APP: Final = RESOURCES_IN_APP / "application.ini"
PATCH_MANIFEST_IN_APP: Final = RESOURCES_IN_APP / "betake-patches.json"
RELEASE_TAG: Final = re.compile(
    r"FIREFOX_(?P<numbers>\d+(?:_\d+)*)(?P<esr>esr)?_RELEASE"
)


class ReleaseLine(StrEnum):
    RAPID = "rapid"
    ESR = "esr"


class Engine(StrEnum):
    FIREFOX_PATCHED = "firefox-patched"
    FIREFOX_SIGNED = "firefox-signed"


BROWSER_DIR_ENVS: Final[Mapping[Engine, str]] = {
    Engine.FIREFOX_PATCHED: BROWSER_DIR_ENV,
    Engine.FIREFOX_SIGNED: "BETAKE_FIREFOX_SIGNED_BROWSER_DIR",
}


class BenchmarkError(RuntimeError):
    pass


@dataclass(frozen=True)
class Release:
    version: str
    build_id: str


def find_app(browser_dir: Path) -> Path:
    if (browser_dir / EXECUTABLE_IN_APP).is_file():
        return browser_dir
    apps = sorted(
        candidate
        for candidate in browser_dir.glob(APP_PATTERN)
        if (candidate / EXECUTABLE_IN_APP).is_file()
    )
    if len(apps) != 1:
        raise BenchmarkError(f"expected one Firefox app in {browser_dir}")
    return apps[0]


def read_release(app: Path) -> Release:
    parser = configparser.ConfigParser(interpolation=None)
    try:
        parser.read_string((app / APPLICATION_INI_IN_APP).read_text(encoding="utf-8"))
        return Release(parser["App"]["Version"], parser["App"]["BuildID"])
    except (OSError, UnicodeError, KeyError, configparser.Error) as error:
        raise BenchmarkError(f"the Firefox release at {app} cannot be read") from error


@dataclass(frozen=True)
class Build:
    role: str
    browser_dir: Path
    engine: Engine
    release_line: ReleaseLine | None = None

    @property
    def app(self) -> Path:
        return find_app(self.browser_dir)

    def record(self) -> dict[str, object]:
        record: dict[str, object] = {
            "dir": str(self.browser_dir),
            "app": str(self.app),
            "engine": self.engine.value,
        }
        release = read_release(self.app)
        record |= {"version": release.version, "build_id": release.build_id}
        manifest = self.app / PATCH_MANIFEST_IN_APP
        record["patches"] = (
            json.loads(manifest.read_text(encoding="utf-8"))
            if manifest.is_file()
            else None
        )
        return record


def declared_line(manifest: Path) -> ReleaseLine | None:
    try:
        tag = json.loads(manifest.read_text(encoding="utf-8")).get("tag")
    except (OSError, UnicodeError, ValueError, AttributeError):
        return None
    match = RELEASE_TAG.fullmatch(tag) if isinstance(tag, str) else None
    if match is None:
        return None
    return ReleaseLine.ESR if match["esr"] else ReleaseLine.RAPID


def identify(role: str, browser_dir: Path) -> Build:
    browser_dir = browser_dir.resolve()
    manifest = find_app(browser_dir) / PATCH_MANIFEST_IN_APP
    if not manifest.is_file():
        return Build(role, browser_dir, Engine.FIREFOX_SIGNED)
    return Build(role, browser_dir, Engine.FIREFOX_PATCHED, declared_line(manifest))


def identity_record() -> dict[str, object]:
    return dict(BENCHMARK_IDENTITY)


def launch_identity() -> tuple[dict[str, str], dict[str, object | None]]:
    recorded = json.loads(LAUNCH_IDENTITY_PATH.read_text(encoding="utf-8"))
    return (
        cast("dict[str, str]", recorded["variables"]),
        cast("dict[str, object | None]", recorded["prefs"]),
    )
