from __future__ import annotations

import json
import os
import re
import subprocess
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from typing import Final

from benchmark.display_values import (
    DISPLAYS_COMMAND,
    LOCAL_TIME,
    main_display,
    zone_name,
)
from benchmark.synthetic_identity import SYNTHETIC_IDENTITY
from live_web.machine_identity import (
    SDR_COLOUR_DEPTH,
    Area,
    MachineIdentity,
    MachineIdentityError,
    Size,
)

HDR_COLOUR_DEPTH: Final = 30
LANGUAGES_COMMAND: Final = ("/usr/bin/defaults", "read", "-g", "AppleLanguages")
CORES_COMMAND: Final = ("/usr/sbin/sysctl", "-n", "hw.logicalcpu")
SCREEN_SCRIPT: Final = (
    'ObjC.import("AppKit");'
    "var s=$.NSScreen.mainScreen,v=s.visibleFrame;"
    "JSON.stringify({visible:[v.origin.x,v.origin.y,v.size.width,v.size.height],"
    "edr:s.maximumPotentialExtendedDynamicRangeColorComponentValue})"
)
SCREEN_COMMAND: Final = ("/usr/bin/osascript", "-l", "JavaScript", "-e", SCREEN_SCRIPT)
LANGUAGE_ENTRY: Final = re.compile(r'"?([A-Za-z]{2,8}(?:-[A-Za-z0-9]{1,8})*)"?\s*,?')
EXTENDED_RANGE_FLOOR: Final = 1.0

Runner = Callable[..., str]


class SystemIdentityError(ValueError):
    pass


@dataclass(frozen=True)
class SystemValues:
    points: tuple[int, int]
    pixels: tuple[int, int]
    refresh_hz: float
    visible: tuple[float, float, float, float]
    extended_range: float
    logical_cores: int
    time_zone: str
    languages: tuple[str, ...]


def run_output(*command: str) -> str:
    completed = subprocess.run(command, capture_output=True, text=True, check=False)
    return completed.stdout.strip()


def parse_languages(text: str) -> tuple[str, ...]:
    body = text.strip().removeprefix("(").removesuffix(")")
    found: list[str] = []
    for line in body.splitlines():
        match = LANGUAGE_ENTRY.fullmatch(line.strip())
        if match and match[1].lower() not in {tag.lower() for tag in found}:
            found.append(match[1])
    return tuple(found)


def read_system_values(
    run: Runner = run_output, read_link: Callable[[str], str] = os.readlink
) -> SystemValues:
    try:
        display = main_display(json.loads(run(*DISPLAYS_COMMAND) or "{}"))
        screen = json.loads(run(*SCREEN_COMMAND) or "{}")
    except json.JSONDecodeError as error:
        raise SystemIdentityError("the display values cannot be read") from error
    if display is None or display.get("refreshHz") is None:
        raise SystemIdentityError("the main display's size or refresh rate is unknown")
    zone = zone_name(read_link(str(LOCAL_TIME)))
    if zone is None:
        raise SystemIdentityError("the system time zone is unknown")
    visible = screen.get("visible")
    if not isinstance(visible, list) or len(visible) != 4:
        raise SystemIdentityError("the main screen's visible area is unknown")
    points = display["points"]
    pixels = display["pixels"]
    assert isinstance(points, list) and isinstance(pixels, list)
    return SystemValues(
        points=(int(points[0]), int(points[1])),
        pixels=(int(pixels[0]), int(pixels[1])),
        refresh_hz=float(str(display["refreshHz"])),
        visible=(
            float(visible[0]),
            float(visible[1]),
            float(visible[2]),
            float(visible[3]),
        ),
        extended_range=float(screen.get("edr") or 0),
        logical_cores=int(run(*CORES_COMMAND) or 0),
        time_zone=zone,
        languages=parse_languages(run(*LANGUAGES_COMMAND)),
    )


def system_identity(values: SystemValues) -> MachineIdentity:
    width, height = values.points
    left, bottom, visible_width, visible_height = (
        round(value) for value in values.visible
    )
    hdr = values.extended_range > EXTENDED_RANGE_FLOOR
    try:
        return MachineIdentity(
            screen=Size(width, height),
            available=Area(
                left, height - bottom - visible_height, visible_width, visible_height
            ),
            pixel_ratio=round(values.pixels[0] / width),
            colour_depth=HDR_COLOUR_DEPTH if hdr else SDR_COLOUR_DEPTH,
            hdr=hdr,
            refresh_rate=round(values.refresh_hz),
            graphics=None,
            fonts=(),
            logical_cores=values.logical_cores,
            time_zone=values.time_zone,
            languages=values.languages,
        )
    except MachineIdentityError as error:
        raise SystemIdentityError(
            f"this Mac's values do not form an identity: {error}"
        ) from error


def is_synthetic(identity: MachineIdentity | None) -> bool:
    return identity is None or identity == SYNTHETIC_IDENTITY


def synthetic_traits(identity: MachineIdentity) -> list[str]:
    return [
        name
        for name, value, synthetic in (
            ("time zone", identity.time_zone, SYNTHETIC_IDENTITY.time_zone),
            ("languages", identity.languages, SYNTHETIC_IDENTITY.languages),
        )
        if value == synthetic
    ]


def identity_summary(identity: MachineIdentity) -> Mapping[str, object]:
    return {
        "screen": [identity.screen.width, identity.screen.height],
        "pixel_ratio": identity.pixel_ratio,
        "colour_depth": identity.colour_depth,
        "hdr": identity.hdr,
        "refresh_rate": identity.refresh_rate,
        "logical_cores": identity.logical_cores,
        "time_zone": identity.time_zone,
        "languages": list(identity.languages),
    }
