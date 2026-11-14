from __future__ import annotations

import re
from collections.abc import Mapping
from typing import Final, cast

from .driver import EncodedCodec, EncodedMessage
from .firefox_channel import BinaryFrame

WIRE_FORMAT_VERSION: Final = 1
UNIT_TYPE: Final = "frame"
STILL_TYPE: Final = "still"
JPEG_CODEC: Final = "jpeg"
PROFILE_LEVEL_ID: Final = re.compile(r"[0-9a-f]{6}")
UNIT_FIELDS: Final = frozenset(
    {
        "type",
        "stream",
        "codec",
        "composite",
        "timestamp_us",
        "key",
        "width",
        "height",
        "profile",
        "source",
        "device_pixel_ratio",
    }
)
STILL_FIELDS: Final = frozenset(
    {
        "type",
        "stream",
        "codec",
        "composite",
        "x",
        "y",
        "width",
        "height",
        "device_pixel_ratio",
    }
)
RECTANGLE_FIELDS: Final = ("x", "y", "width", "height")


def is_count(value: object, *, minimum: int = 0) -> bool:
    return isinstance(value, int) and not isinstance(value, bool) and value >= minimum


def is_even_side(value: object) -> bool:
    return is_count(value, minimum=2) and cast("int", value) % 2 == 0


def is_rectangle(value: object) -> bool:
    return (
        isinstance(value, Mapping)
        and set(value) == set(RECTANGLE_FIELDS)
        and is_count(value["x"])
        and is_count(value["y"])
        and is_count(value["width"], minimum=1)
        and is_count(value["height"], minimum=1)
    )


def is_ratio(value: object) -> bool:
    return isinstance(value, int | float) and not isinstance(value, bool) and value > 0


def is_unit(header: Mapping[str, object]) -> bool:
    profile = header.get("profile")
    return (
        set(header) == UNIT_FIELDS
        and header["type"] == UNIT_TYPE
        and header["codec"] == EncodedCodec.H264
        and is_count(header["stream"], minimum=1)
        and is_count(header["composite"])
        and is_count(header["timestamp_us"])
        and isinstance(header["key"], bool)
        and is_even_side(header["width"])
        and is_even_side(header["height"])
        and isinstance(profile, str)
        and PROFILE_LEVEL_ID.fullmatch(profile) is not None
        and is_rectangle(header["source"])
        and is_ratio(header["device_pixel_ratio"])
    )


def is_still(header: Mapping[str, object]) -> bool:
    return (
        set(header) == STILL_FIELDS
        and header["type"] == STILL_TYPE
        and header["codec"] == EncodedCodec.PNG
        and is_count(header["stream"], minimum=1)
        and is_count(header["composite"])
        and is_rectangle({name: header[name] for name in RECTANGLE_FIELDS})
        and is_ratio(header["device_pixel_ratio"])
    )


def is_jpeg_frame(header: Mapping[str, object]) -> bool:
    return header.get("type") == UNIT_TYPE and header.get("codec", JPEG_CODEC) == (
        JPEG_CODEC
    )


def encoded_message(frame: BinaryFrame) -> tuple[int, EncodedMessage] | None:
    header = frame.header
    if not frame.payload or not (is_unit(header) or is_still(header)):
        return None
    stream = header["stream"]
    assert isinstance(stream, int)
    return stream, EncodedMessage(dict(header), frame.payload)
