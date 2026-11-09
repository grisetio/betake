from __future__ import annotations

import re
from collections.abc import Mapping
from pathlib import Path
from typing import Any, Final

DISPLAYS_COMMAND: Final = ("/usr/sbin/system_profiler", "SPDisplaysDataType", "-json")
LOCAL_TIME: Final = Path("/etc/localtime")
ZONE_MARKER: Final = "zoneinfo/"
DISPLAY_SIZE: Final = re.compile(r"(\d+) x (\d+)")
DISPLAY_RATE: Final = re.compile(r"@ ([\d.]+)Hz")
MAIN_DISPLAY: Final = "spdisplays_yes"


def main_display(profile: Mapping[str, Any]) -> dict[str, object] | None:
    for adapter in profile.get("SPDisplaysDataType", ()):
        for display in adapter.get("spdisplays_ndrvs", ()):
            if display.get("spdisplays_main") != MAIN_DISPLAY:
                continue
            pixels = DISPLAY_SIZE.search(str(display.get("_spdisplays_pixels", "")))
            resolution = str(display.get("_spdisplays_resolution", ""))
            points = DISPLAY_SIZE.search(resolution)
            rate = DISPLAY_RATE.search(resolution)
            if pixels is None or points is None:
                return None
            return {
                "pixels": [int(pixels[1]), int(pixels[2])],
                "points": [int(points[1]), int(points[2])],
                "pixelRatio": round(int(pixels[1]) / int(points[1])),
                "refreshHz": None if rate is None else float(rate[1]),
            }
    return None


def zone_name(target: str) -> str | None:
    _, marker, zone = target.partition(ZONE_MARKER)
    return zone if marker and zone else None
