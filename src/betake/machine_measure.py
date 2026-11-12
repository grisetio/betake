from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Final

from .machine_identity import (
    FONT_NAME,
    LANGUAGE_TAG,
    SDR_COLOUR_DEPTH,
    Area,
    Graphics,
    MachineIdentity,
    MachineIdentityError,
    Size,
)

HDR_COLOUR_DEPTH: Final = 30
EXTENDED_RANGE_FLOOR: Final = 1.0
COMMAND_TIMEOUT_SECONDS: Final = 20.0
MACHINE_IDENTITY_COMMAND: Final = "betake machine identity"

DISPLAYS_COMMAND: Final = ("/usr/sbin/system_profiler", "SPDisplaysDataType", "-json")
LANGUAGES_COMMAND: Final = ("/usr/bin/defaults", "read", "-g", "AppleLanguages")
SCREEN_SCRIPT: Final = (
    'ObjC.import("AppKit");'
    "var s=$.NSScreen.mainScreen,v=s.visibleFrame;"
    "JSON.stringify({visible:[v.origin.x,v.origin.y,v.size.width,v.size.height],"
    "edr:s.maximumPotentialExtendedDynamicRangeColorComponentValue})"
)
SCREEN_COMMAND: Final = ("/usr/bin/osascript", "-l", "JavaScript", "-e", SCREEN_SCRIPT)
FONTS_SCRIPT: Final = (
    'ObjC.import("AppKit");'
    "JSON.stringify(ObjC.deepUnwrap($.NSFontManager.sharedFontManager"
    ".availableFontFamilies))"
)
MAC_FONTS_COMMAND: Final = (
    "/usr/bin/osascript",
    "-l",
    "JavaScript",
    "-e",
    FONTS_SCRIPT,
)
FONTCONFIG_COMMAND: Final = ("fc-list", "--format", "%{family[0]}\\n")
XRANDR_COMMAND: Final = ("xrandr", "--current")
WORKAREA_COMMAND: Final = ("xprop", "-root", "-notype", "_NET_WORKAREA")

LOCAL_TIME: Final = Path("/etc/localtime")
ZONE_MARKER: Final = "zoneinfo/"
UNIVERSAL_ZONE: Final = "UTC"
DRM_CONNECTORS: Final = Path("/sys/class/drm")
UNSEEN_CONNECTORS: Final = frozenset({"Virtual", "Writeback"})
DISPLAY_SIZE: Final = re.compile(r"(\d+) x (\d+)")
DISPLAY_RATE: Final = re.compile(r"@ ([\d.]+)Hz")
MAIN_DISPLAY: Final = "spdisplays_yes"
LANGUAGE_ENTRY: Final = re.compile(r'"?([A-Za-z]{2,8}(?:-[A-Za-z0-9]{1,8})*)"?\s*,?')
XRANDR_OUTPUT: Final = re.compile(
    r"^(?P<name>\S+) connected (?P<primary>primary )?(?P<width>\d+)x(?P<height>\d+)"
    r"\+(?P<left>\d+)\+(?P<top>\d+)"
)
XRANDR_CURRENT_RATE: Final = re.compile(r"([\d.]+)\*")
LOCALE_ENVIRONMENT: Final = ("LC_ALL", "LC_MESSAGES", "LANG")
UNNAMED_LOCALES: Final = frozenset({"C", "POSIX"})

Runner = Callable[[tuple[str, ...]], str]


class MachineMeasureError(MachineIdentityError):
    pass


@dataclass(frozen=True)
class MeasuredDisplay:
    screen: Size
    available: Area
    pixel_ratio: int
    colour_depth: int
    hdr: bool
    refresh_rate: int


BUILT_IN_DISPLAY: Final = MeasuredDisplay(
    screen=Size(1920, 1080),
    available=Area(0, 0, 1920, 1080),
    pixel_ratio=1,
    colour_depth=SDR_COLOUR_DEPTH,
    hdr=False,
    refresh_rate=60,
)


@dataclass(frozen=True)
class MeasuredMachine:
    display: MeasuredDisplay | None
    fonts: tuple[str, ...]
    logical_cores: int
    time_zone: str
    languages: tuple[str, ...]

    @property
    def presented_display(self) -> MeasuredDisplay:
        return BUILT_IN_DISPLAY if self.display is None else self.display

    def identity(self, graphics: Graphics | None) -> MachineIdentity:
        display = self.presented_display
        return MachineIdentity(
            screen=display.screen,
            available=display.available,
            pixel_ratio=display.pixel_ratio,
            colour_depth=display.colour_depth,
            hdr=display.hdr,
            refresh_rate=display.refresh_rate,
            graphics=graphics,
            fonts=self.fonts,
            logical_cores=self.logical_cores,
            time_zone=self.time_zone,
            languages=self.languages,
        )


def run_output(command: tuple[str, ...]) -> str:
    executable = command[0] if "/" in command[0] else shutil.which(command[0])
    if executable is None:
        raise MachineMeasureError(
            f"{command[0]} is not installed, so betake cannot measure this machine;"
            f" install it, then run {MACHINE_IDENTITY_COMMAND}"
        )
    try:
        completed = subprocess.run(
            (executable, *command[1:]),
            capture_output=True,
            text=True,
            check=False,
            timeout=COMMAND_TIMEOUT_SECONDS,
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        raise MachineMeasureError(
            f"{command[0]} did not answer, so betake cannot measure this machine;"
            f" run {MACHINE_IDENTITY_COMMAND} again"
        ) from error
    return completed.stdout.strip()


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


def parse_languages(text: str) -> tuple[str, ...]:
    body = text.strip().removeprefix("(").removesuffix(")")
    return _distinct(
        match[1]
        for line in body.splitlines()
        if (match := LANGUAGE_ENTRY.fullmatch(line.strip()))
    )


def _distinct(tags: Any) -> tuple[str, ...]:
    found: list[str] = []
    for tag in tags:
        if LANGUAGE_TAG.fullmatch(tag) and tag.lower() not in {
            seen.lower() for seen in found
        }:
            found.append(tag)
    return tuple(found)


def locale_languages(environ: Mapping[str, str]) -> tuple[str, ...]:
    listed = environ.get("LANGUAGE", "").split(":")
    named = next(
        (environ[name] for name in LOCALE_ENVIRONMENT if environ.get(name)), ""
    )
    return _distinct(
        locale.split(".")[0].split("@")[0].replace("_", "-")
        for locale in (*listed, named)
        if locale and locale.split(".")[0] not in UNNAMED_LOCALES
    )


def font_families(text: str) -> tuple[str, ...]:
    return tuple(
        sorted({name for name in text.splitlines() if FONT_NAME.fullmatch(name)})
    )


def system_time_zone(
    read_link: Callable[[Path], str] = os.readlink,
    local_time: Path = LOCAL_TIME,
) -> str:
    try:
        target = read_link(local_time)
    except FileNotFoundError:
        return UNIVERSAL_ZONE
    except OSError as error:
        raise MachineMeasureError(
            f"the system time zone at {local_time} cannot be read; fix it, then run"
            f" {MACHINE_IDENTITY_COMMAND}"
        ) from error
    zone = zone_name(target)
    if zone is None:
        raise MachineMeasureError(
            f"{local_time} names no time zone; set the system time zone, then run"
            f" {MACHINE_IDENTITY_COMMAND}"
        )
    return zone


def _mac_display(run: Runner) -> MeasuredDisplay | None:
    try:
        display = main_display(json.loads(run(DISPLAYS_COMMAND) or "{}"))
        if display is None:
            return None
        screen = json.loads(run(SCREEN_COMMAND) or "{}")
    except json.JSONDecodeError as error:
        raise MachineMeasureError(
            f"macOS did not describe the main display; run {MACHINE_IDENTITY_COMMAND} again"
        ) from error
    visible = screen.get("visible")
    if display.get("refreshHz") is None or not (
        isinstance(visible, list) and len(visible) == 4
    ):
        raise MachineMeasureError(
            "the main display's refresh rate or usable area is unknown; wake the"
            f" display, then run {MACHINE_IDENTITY_COMMAND}"
        )
    points = display["points"]
    pixels = display["pixels"]
    assert isinstance(points, list) and isinstance(pixels, list)
    width, height = int(points[0]), int(points[1])
    left, bottom, visible_width, visible_height = (round(float(v)) for v in visible)
    hdr = float(screen.get("edr") or 0) > EXTENDED_RANGE_FLOOR
    return MeasuredDisplay(
        screen=Size(width, height),
        available=Area(
            left, height - bottom - visible_height, visible_width, visible_height
        ),
        pixel_ratio=round(int(pixels[0]) / width),
        colour_depth=HDR_COLOUR_DEPTH if hdr else SDR_COLOUR_DEPTH,
        hdr=hdr,
        refresh_rate=round(float(str(display["refreshHz"]))),
    )


@dataclass
class _XOutput:
    primary: bool
    screen: Size
    refresh_rate: int | None = None


def xrandr_display(text: str, workarea: str) -> MeasuredDisplay | None:
    outputs: list[_XOutput] = []
    current: _XOutput | None = None
    for line in text.splitlines():
        output = XRANDR_OUTPUT.match(line)
        if not line.startswith(" "):
            current = None
            if output is not None:
                current = _XOutput(
                    output["primary"] is not None,
                    Size(int(output["width"]), int(output["height"])),
                )
                outputs.append(current)
            continue
        rate = XRANDR_CURRENT_RATE.search(line)
        if current is not None and rate is not None and current.refresh_rate is None:
            current.refresh_rate = round(float(rate[1]))
    if not outputs:
        return None
    main = next((output for output in outputs if output.primary), outputs[0])
    if main.refresh_rate is None:
        raise MachineMeasureError(
            f"the X display reports no refresh rate; run {MACHINE_IDENTITY_COMMAND} again"
        )
    screen = main.screen
    values = [int(value) for value in re.findall(r"\d+", workarea.partition("=")[2])]
    area = Area(*values[:4]) if len(values) >= 4 else None
    return MeasuredDisplay(
        screen=screen,
        available=area
        if area is not None and area.inside(screen)
        else Area(0, 0, screen.width, screen.height),
        pixel_ratio=1,
        colour_depth=SDR_COLOUR_DEPTH,
        hdr=False,
        refresh_rate=main.refresh_rate,
    )


def connected_displays(connectors: Path = DRM_CONNECTORS) -> tuple[str, ...]:
    found: list[str] = []
    for status in sorted(connectors.glob("card*-*/status")):
        name = status.parent.name.partition("-")[2]
        kind = name.rpartition("-")[0]
        try:
            connected = status.read_text().strip() == "connected"
        except OSError:
            continue
        if connected and kind not in UNSEEN_CONNECTORS:
            found.append(name)
    return tuple(found)


def _linux_display(
    run: Runner, environ: Mapping[str, str], connectors: Path
) -> MeasuredDisplay | None:
    if environ.get("DISPLAY"):
        workarea = ""
        if shutil.which(WORKAREA_COMMAND[0]) is not None:
            workarea = run(WORKAREA_COMMAND)
        display = xrandr_display(run(XRANDR_COMMAND), workarea)
        if display is not None:
            return display
    connected = connected_displays(connectors)
    if environ.get("WAYLAND_DISPLAY") or connected:
        raise MachineMeasureError(
            "this machine has a display betake can only measure through an X"
            " display; start betake where DISPLAY reaches it, then run"
            f" {MACHINE_IDENTITY_COMMAND}"
        )
    return None


def measure_machine(
    platform: str = sys.platform,
    *,
    run: Runner = run_output,
    environ: Mapping[str, str] = os.environ,
    read_link: Callable[[Path], str] = os.readlink,
    connectors: Path = DRM_CONNECTORS,
    cores: int | None = None,
) -> MeasuredMachine:
    if platform == "darwin":
        display = _mac_display(run)
        fonts = _mac_fonts(run)
        languages = parse_languages(run(LANGUAGES_COMMAND))
    else:
        display = _linux_display(run, environ, connectors)
        fonts = font_families(run(FONTCONFIG_COMMAND))
        languages = locale_languages(environ)
    if not languages:
        raise MachineMeasureError(
            "the system names no language; set LANG to a locale such as"
            f" en_US.UTF-8, then run {MACHINE_IDENTITY_COMMAND}"
        )
    return MeasuredMachine(
        display=display,
        fonts=fonts,
        logical_cores=cores if cores is not None else os.cpu_count() or 1,
        time_zone=system_time_zone(read_link),
        languages=languages,
    )


def _mac_fonts(run: Runner) -> tuple[str, ...]:
    try:
        families = json.loads(run(MAC_FONTS_COMMAND) or "[]")
    except json.JSONDecodeError as error:
        raise MachineMeasureError(
            f"macOS did not list its fonts; run {MACHINE_IDENTITY_COMMAND} again"
        ) from error
    if not isinstance(families, list):
        raise MachineMeasureError(
            f"macOS did not list its fonts; run {MACHINE_IDENTITY_COMMAND} again"
        )
    return font_families("\n".join(str(name) for name in families))
