from __future__ import annotations

import base64
import binascii
import mimetypes
import re
from collections.abc import Sequence
from dataclasses import dataclass
from typing import Final
from urllib.parse import unquote, unquote_to_bytes, urljoin, urlsplit

from .downloads import DOWNLOAD_MAX_BYTES, download_name, download_type
from .driver import DriverMediaBody, MediaKind
from .protocol import ProtocolError
from .protocol.errors import NOT_FOUND

MEDIA_RESPONSES_PER_TAB: Final[int] = 256
MEDIA_TAB_MAX_BYTES: Final[int] = 32 * 1024 * 1024
MEDIA_FETCHED_SCHEMES: Final = frozenset({"http", "https"})
NOT_MODIFIED: Final = 304
_WIDTH: Final = re.compile(r"(\d+)w")
_DENSITY: Final = re.compile(r"(\d*\.?\d+(?:[eE][+-]?\d+)?)x")
_UNTYPED: Final = frozenset(
    {"", "text/plain", "application/octet-stream", "binary/octet-stream"}
)


@dataclass(frozen=True)
class SourceCandidate:
    url: str
    width: int | None = None
    density: float | None = None


def parse_srcset(value: str) -> list[SourceCandidate]:
    candidates: list[SourceCandidate] = []
    position, end = 0, len(value)
    while True:
        while position < end and (value[position].isspace() or value[position] == ","):
            position += 1
        if position >= end:
            return candidates
        start = position
        while position < end and not value[position].isspace():
            position += 1
        url = value[start:position]
        descriptors: list[str] = []
        if url.endswith(","):
            url = url.rstrip(",")
        else:
            start, depth = position, 0
            while position < end and (value[position] != "," or depth > 0):
                if value[position] == "(":
                    depth += 1
                elif value[position] == ")":
                    depth = max(0, depth - 1)
                position += 1
            descriptors = value[start:position].split()
            position += 1
        width = density = None
        for descriptor in descriptors:
            if (match := _WIDTH.fullmatch(descriptor)) is not None:
                width = int(match[1])
            elif (match := _DENSITY.fullmatch(descriptor)) is not None:
                density = float(match[1])
        if url:
            candidates.append(SourceCandidate(url, width, density))


def largest_source(
    *,
    base: str,
    src: str,
    current_src: str,
    srcsets: Sequence[str],
    layout_width: float,
) -> str | None:
    candidates = [candidate for srcset in srcsets for candidate in parse_srcset(srcset)]
    if src.strip():
        candidates.append(SourceCandidate(src.strip()))
    if not candidates:
        return current_src or None

    def size(candidate: SourceCandidate) -> float:
        if candidate.width is not None:
            return float(candidate.width)
        return (candidate.density or 1.0) * max(layout_width, 1.0)

    best = max(enumerate(candidates), key=lambda item: (size(item[1]), -item[0]))[1]
    return urljoin(base, best.url)


def data_url_body(url: str) -> DriverMediaBody | None:
    if url[:5].lower() != "data:" or "," not in url:
        return None
    header, payload = url[5:].split(",", 1)
    parameters = header.split(";")
    declared = parameters[0].strip() or None
    try:
        content = (
            base64.b64decode(unquote(payload), validate=False)
            if any(parameter.strip().lower() == "base64" for parameter in parameters)
            else unquote_to_bytes(payload)
        )
    except (binascii.Error, ValueError):
        return None
    return DriverMediaBody(content, declared)


def media_file(
    kind: MediaKind, url: str | None, body: DriverMediaBody
) -> tuple[str, str]:
    stem = kind.value
    if url is not None and urlsplit(url).scheme.lower() in MEDIA_FETCHED_SCHEMES:
        stem = unquote(urlsplit(url).path.rsplit("/", 1)[-1]) or stem
    name = download_name(stem)
    guessed = download_type(None, name)
    declared = (body.declared_type or "").split(";", 1)[0].strip().lower()
    media_type = guessed if declared in _UNTYPED else declared
    extension = mimetypes.guess_extension(media_type, strict=False)
    if extension is None or guessed == media_type:
        return name, media_type
    return download_name(name.rsplit(".", 1)[0] + extension), media_type


def no_media() -> ProtocolError:
    return ProtocolError(
        NOT_FOUND,
        "the ref shows no image, SVG, background image, video poster, or canvas",
    )


def canvas_gone() -> ProtocolError:
    return ProtocolError(NOT_FOUND, "the ref's canvas has gone")


def no_image_source() -> ProtocolError:
    return ProtocolError(NOT_FOUND, "the ref's image has no source")


def revalidated_media() -> ProtocolError:
    return ProtocolError(
        NOT_FOUND,
        "the browser drew the image from its cache after the site confirmed "
        "it unchanged, and those cached bytes cannot be read without a "
        "request the page would not make",
    )


def memory_cached_media() -> ProtocolError:
    return ProtocolError(
        NOT_FOUND,
        "the browser drew the image from its memory cache, and those bytes "
        "cannot be read without a request the page would not make",
    )


def unloaded_media() -> ProtocolError:
    return ProtocolError(NOT_FOUND, "the browser could not load the media")


def is_storable(body: DriverMediaBody, media_type: str) -> bool:
    return 0 < len(body.content) <= DOWNLOAD_MAX_BYTES and media_type.startswith(
        "image/"
    )
