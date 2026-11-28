from __future__ import annotations

import configparser
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Final

MACOS: Final = sys.platform == "darwin"
EXECUTABLE_IN_APP: Final = (
    Path("Contents") / "MacOS" / "firefox" if MACOS else Path("firefox")
)
RESOURCES_IN_APP: Final = Path("Contents") / "Resources" if MACOS else Path()
APP_PATTERN: Final = "*.app" if MACOS else "*"
APPLICATION_INI_IN_APP: Final = RESOURCES_IN_APP / "application.ini"
PATCH_MANIFEST_IN_APP: Final = RESOURCES_IN_APP / "betake-patches.json"


class AppError(RuntimeError):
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
        raise AppError(f"expected one Firefox app in {browser_dir}")
    return apps[0]


def read_release(app: Path) -> Release:
    parser = configparser.ConfigParser(interpolation=None)
    try:
        parser.read_string((app / APPLICATION_INI_IN_APP).read_text(encoding="utf-8"))
        return Release(parser["App"]["Version"], parser["App"]["BuildID"])
    except (OSError, UnicodeError, KeyError, configparser.Error) as error:
        raise AppError(f"the Firefox release at {app} cannot be read") from error
