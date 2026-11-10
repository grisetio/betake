from __future__ import annotations

import argparse
import json
import os
import re
import sys
import zoneinfo
from collections.abc import Mapping, Sequence
from dataclasses import asdict, dataclass
from enum import StrEnum
from pathlib import Path
from typing import Final, cast

from .device_identity import IDENTITY_VERSION
from .protected_fs import (
    ProtectedPathError,
    ensure_private_directory,
    replace_private_file,
    verify_private_directory,
    verify_private_file,
    write_once,
)

MACHINE_IDENTITY_VERSION: Final = IDENTITY_VERSION + 1
MACHINE_IDENTITY_FILE: Final = "machine-identity.json"
PROFILE_DIRECTORY: Final = "profile"
DATA_DIR_ENV: Final = "LIVE_WEB_DATA_DIR"
CAPTURE_SCHEMA: Final = 1
HUMAN_CAPTURE: Final = "human"
CAPTURE_MAX_BYTES: Final = 32 * 1024 * 1024
PIXEL_RATIOS: Final = frozenset({1, 2})
SDR_COLOUR_DEPTH: Final = 24
COLOUR_DEPTHS: Final = frozenset({SDR_COLOUR_DEPTH, 30})
REFRESH_RATES: Final = range(24, 501)
FRAME_SPREAD_MS: Final = 2.0
LOGICAL_CORES: Final = range(1, 257)
SCREEN_EDGE_LIMIT: Final = 16384
LANGUAGE_TAG: Final = re.compile(r"[A-Za-z]{2,8}(?:-[A-Za-z0-9]{1,8})*")
LANGUAGE_LIMIT: Final = 16
FONT_NAME: Final = re.compile(r"[^\x00-\x1f\x7f\"\\]{1,64}")
FONT_LIMIT: Final = 4096
GRAPHICS_TEXT: Final = re.compile(r"[^\x00-\x1f\x7f]{1,256}")
HDR_QUERY: Final = "(video-dynamic-range: high)"


class MachineIdentityError(ValueError):
    pass


class IdentityField(StrEnum):
    SCREEN = "screen"
    AVAILABLE = "available"
    PIXEL_RATIO = "pixel_ratio"
    COLOUR_DEPTH = "colour_depth"
    HDR = "hdr"
    REFRESH_RATE = "refresh_rate"
    GRAPHICS = "graphics"
    FONTS = "fonts"
    LOGICAL_CORES = "logical_cores"
    TIME_ZONE = "time_zone"
    LANGUAGES = "languages"


def _whole(value: object, name: str, allowed: range) -> int:
    if not isinstance(value, int) or isinstance(value, bool) or value not in allowed:
        raise MachineIdentityError(
            f"the {name} is not a whole number a display presents"
        )
    return value


def _mapping(container: Mapping[str, object], key: str) -> Mapping[str, object]:
    value = container.get(key)
    if not isinstance(value, Mapping):
        raise MachineIdentityError(f"the capture has no {key} values")
    return cast("Mapping[str, object]", value)


def _strings(value: object, name: str) -> tuple[str, ...]:
    if not isinstance(value, list | tuple) or not all(
        isinstance(item, str) for item in value
    ):
        raise MachineIdentityError(f"the {name} are not a list of names")
    return tuple(cast("Sequence[str]", value))


@dataclass(frozen=True)
class Size:
    width: int
    height: int

    def __post_init__(self) -> None:
        _whole(self.width, "screen width", range(1, SCREEN_EDGE_LIMIT))
        _whole(self.height, "screen height", range(1, SCREEN_EDGE_LIMIT))


@dataclass(frozen=True)
class Area:
    left: int
    top: int
    width: int
    height: int

    def __post_init__(self) -> None:
        _whole(self.left, "available screen left", range(SCREEN_EDGE_LIMIT))
        _whole(self.top, "available screen top", range(SCREEN_EDGE_LIMIT))
        _whole(self.width, "available screen width", range(1, SCREEN_EDGE_LIMIT))
        _whole(self.height, "available screen height", range(1, SCREEN_EDGE_LIMIT))

    def inside(self, screen: Size) -> bool:
        return (
            self.left + self.width <= screen.width
            and self.top + self.height <= screen.height
        )


@dataclass(frozen=True)
class Graphics:
    vendor: str
    renderer: str

    def __post_init__(self) -> None:
        for text in (self.vendor, self.renderer):
            if not isinstance(text, str) or not GRAPHICS_TEXT.fullmatch(text):
                raise MachineIdentityError("the graphics renderer is not plain text")


@dataclass(frozen=True)
class MachineIdentity:
    screen: Size
    available: Area
    pixel_ratio: int
    colour_depth: int
    hdr: bool
    refresh_rate: int
    graphics: Graphics | None
    fonts: tuple[str, ...]
    logical_cores: int
    time_zone: str
    languages: tuple[str, ...]

    def __post_init__(self) -> None:
        if not self.available.inside(self.screen):
            raise MachineIdentityError("the available screen lies outside the screen")
        if self.pixel_ratio not in PIXEL_RATIOS or isinstance(self.pixel_ratio, bool):
            raise MachineIdentityError(
                "the pixel ratio is not one live-web presents; the capture may have"
                " been taken with the page zoomed"
            )
        if self.colour_depth not in COLOUR_DEPTHS or isinstance(
            self.colour_depth, bool
        ):
            raise MachineIdentityError("the colour depth is not one a display presents")
        if not isinstance(self.hdr, bool) or (
            self.hdr and self.colour_depth <= SDR_COLOUR_DEPTH
        ):
            raise MachineIdentityError(
                "HDR needs a colour depth above 24, and both come from one display"
            )
        _whole(self.refresh_rate, "refresh rate", REFRESH_RATES)
        _whole(self.logical_cores, "logical core count", LOGICAL_CORES)
        try:
            zoneinfo.ZoneInfo(self.time_zone)
        except (zoneinfo.ZoneInfoNotFoundError, ValueError, TypeError) as error:
            raise MachineIdentityError("the time zone is not a known zone") from error
        if (
            not 0 < len(self.languages) <= LANGUAGE_LIMIT
            or not all(LANGUAGE_TAG.fullmatch(tag) for tag in self.languages)
            or len({tag.lower() for tag in self.languages}) != len(self.languages)
        ):
            raise MachineIdentityError("the languages are not distinct language tags")
        if (
            len(self.fonts) > FONT_LIMIT
            or not all(FONT_NAME.fullmatch(name) for name in self.fonts)
            or len(set(self.fonts)) != len(self.fonts)
        ):
            raise MachineIdentityError("the fonts are not distinct font names")
        object.__setattr__(self, "fonts", tuple(sorted(self.fonts)))

    @property
    def device_screen(self) -> Size:
        return Size(
            self.screen.width * self.pixel_ratio, self.screen.height * self.pixel_ratio
        )

    @property
    def colour_bits(self) -> int:
        return self.colour_depth // 3

    @classmethod
    def from_capture(cls, record: Mapping[str, object]) -> MachineIdentity:
        if record.get("schema") != CAPTURE_SCHEMA:
            raise MachineIdentityError("the file is not a capture record")
        config = record.get("config")
        if not isinstance(config, Mapping) or config.get("mode") != HUMAN_CAPTURE:
            raise MachineIdentityError(
                "the capture was not taken by a person in their own browser"
            )
        device = _mapping(record, "device")
        screen = _mapping(device, "screen")
        window = _mapping(device, "window")
        frames = _mapping(device, "frames")
        intl = _mapping(device, "intl")
        navigator = _mapping(device, "navigator")
        media = _mapping(device, "media")
        if screen.get("colorDepth") != screen.get("pixelDepth"):
            raise MachineIdentityError("the colour depth and pixel depth disagree")
        hdr = media.get(HDR_QUERY)
        if not isinstance(hdr, bool):
            raise MachineIdentityError("the capture does not say whether HDR is on")
        return cls(
            screen=Size(
                cast("int", screen.get("width")), cast("int", screen.get("height"))
            ),
            available=Area(
                cast("int", screen.get("availLeft")),
                cast("int", screen.get("availTop")),
                cast("int", screen.get("availWidth")),
                cast("int", screen.get("availHeight")),
            ),
            pixel_ratio=cast("int", _ratio(window.get("devicePixelRatio"))),
            colour_depth=cast("int", screen.get("colorDepth")),
            hdr=hdr,
            refresh_rate=_refresh_rate(frames),
            graphics=_graphics(device.get("webgl")),
            fonts=_strings(device.get("fonts"), "fonts"),
            logical_cores=cast("int", navigator.get("hardwareConcurrency")),
            time_zone=cast("str", intl.get("timeZone")),
            languages=_strings(navigator.get("languages"), "languages"),
        )

    def record(self) -> dict[str, object]:
        return {"version": MACHINE_IDENTITY_VERSION, **asdict(self)}

    @classmethod
    def from_record(cls, record: Mapping[str, object]) -> MachineIdentity:
        if record.get("version") != MACHINE_IDENTITY_VERSION:
            raise MachineIdentityError("the stored identity has another version")
        fields = {key: value for key, value in record.items() if key != "version"}
        if set(fields) != set(cls.__dataclass_fields__):
            raise MachineIdentityError("the stored identity has other fields")
        graphics = fields["graphics"]
        try:
            return cls(
                **{
                    **fields,
                    "screen": Size(**cast("dict[str, int]", fields["screen"])),
                    "available": Area(**cast("dict[str, int]", fields["available"])),
                    "graphics": None
                    if graphics is None
                    else Graphics(**cast("dict[str, str]", graphics)),
                    "fonts": _strings(fields["fonts"], "fonts"),
                    "languages": _strings(fields["languages"], "languages"),
                }
            )
        except TypeError as error:
            raise MachineIdentityError("the stored identity is malformed") from error


def _ratio(value: object) -> object:
    if isinstance(value, float) and value.is_integer():
        return int(value)
    return value


def _interval(frames: Mapping[str, object], key: str) -> float:
    value = frames.get(key)
    if not isinstance(value, int | float) or isinstance(value, bool) or not value > 0:
        raise MachineIdentityError("the capture has no frame intervals")
    return float(value)


def _refresh_rate(frames: Mapping[str, object]) -> int:
    median = _interval(frames, "medianMs")
    if _interval(frames, "p90Ms") - _interval(frames, "p10Ms") > FRAME_SPREAD_MS:
        raise MachineIdentityError(
            "the frames were too uneven to name a refresh rate; capture again"
            " with the display awake and the computer idle"
        )
    return _whole(round(1000 / median), "refresh rate", REFRESH_RATES)


def _graphics(webgl: object) -> Graphics | None:
    if not isinstance(webgl, Mapping):
        return None
    vendor = webgl.get("unmaskedVendor")
    renderer = webgl.get("unmaskedRenderer")
    if not isinstance(vendor, str) or not isinstance(renderer, str):
        return None
    return Graphics(vendor, renderer)


def identity_path(data_dir: Path) -> Path:
    return data_dir / PROFILE_DIRECTORY / MACHINE_IDENTITY_FILE


def source_repository(module: Path = Path(__file__)) -> Path | None:
    return next(
        (parent for parent in module.resolve().parents if (parent / ".git").exists()),
        None,
    )


def inside_repository(path: Path, repository: Path | None) -> bool:
    return repository is not None and path.resolve().is_relative_to(
        repository.resolve()
    )


def read_capture(capture: Path) -> Mapping[str, object]:
    try:
        with capture.open("rb") as handle:
            payload = handle.read(CAPTURE_MAX_BYTES + 1)
        record = json.loads(payload)
    except (OSError, UnicodeError, json.JSONDecodeError) as error:
        raise MachineIdentityError("the capture cannot be read") from error
    if len(payload) > CAPTURE_MAX_BYTES or not isinstance(record, dict):
        raise MachineIdentityError("the file is not a capture record")
    return cast("dict[str, object]", record)


def encoded_identity(identity: MachineIdentity) -> bytes:
    return (json.dumps(identity.record(), indent=2, sort_keys=True) + "\n").encode()


def load_machine_identity(path: Path) -> MachineIdentity:
    try:
        verify_private_directory(path.parent)
        verify_private_file(path)
        record = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, UnicodeError, json.JSONDecodeError, ProtectedPathError) as error:
        raise MachineIdentityError(
            "the imported identity cannot be read safely"
        ) from error
    if not isinstance(record, dict):
        raise MachineIdentityError("the imported identity is malformed")
    return MachineIdentity.from_record(cast("dict[str, object]", record))


def import_capture(
    capture: Path,
    data_dir: Path,
    *,
    replace: bool = False,
    repository: Path | None = None,
) -> MachineIdentity:
    if inside_repository(data_dir, repository or source_repository()):
        raise MachineIdentityError(
            "the data directory lies inside the live-web repository, so the"
            " identity could enter version control"
        )
    identity = MachineIdentity.from_capture(read_capture(capture))
    target = identity_path(data_dir)
    payload = encoded_identity(identity)
    try:
        ensure_private_directory(data_dir)
        ensure_private_directory(target.parent)
        if write_once(target, payload):
            return identity
    except (OSError, ProtectedPathError) as error:
        raise MachineIdentityError("the identity cannot be stored safely") from error
    if load_machine_identity(target) == identity:
        return identity
    if not replace:
        raise MachineIdentityError(
            "another machine identity is already imported; replacing it changes"
            " the device every signed-in site sees"
        )
    try:
        replace_private_file(target, payload)
    except (OSError, ProtectedPathError) as error:
        raise MachineIdentityError("the identity cannot be stored safely") from error
    return identity


def summary(identity: MachineIdentity) -> str:
    return (
        f"screen {identity.screen.width}x{identity.screen.height} at pixel ratio"
        f" {identity.pixel_ratio}, colour depth {identity.colour_depth}"
        f"{' with HDR' if identity.hdr else ''}, {identity.refresh_rate} Hz"
    )


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="live-web-import-machine",
        description="Import this machine's display, locale and fonts from a capture.",
    )
    parser.add_argument("capture", type=Path)
    parser.add_argument("--data-dir", type=Path, default=os.environ.get(DATA_DIR_ENV))
    parser.add_argument("--replace", action="store_true")
    arguments = parser.parse_args(argv)
    if arguments.data_dir is None:
        parser.error(f"set {DATA_DIR_ENV} or pass --data-dir")
    try:
        identity = import_capture(
            arguments.capture, arguments.data_dir, replace=arguments.replace
        )
    except MachineIdentityError as error:
        print(f"live-web-import-machine: {error}", file=sys.stderr)
        return 1
    print(f"imported {summary(identity)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
