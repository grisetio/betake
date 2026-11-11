from __future__ import annotations

import asyncio
import base64
import binascii
import mimetypes
import re
from collections import OrderedDict
from collections.abc import Sequence
from dataclasses import dataclass
from typing import Any, Final
from urllib.parse import unquote, unquote_to_bytes, urldefrag, urljoin, urlsplit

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
_MEDIA_RESOURCES: Final = frozenset({"image", "media"})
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


class MediaResponses:
    def __init__(self, *, max_entries: int = MEDIA_RESPONSES_PER_TAB) -> None:
        self._max_entries = max_entries
        self._held: dict[object, OrderedDict[str, Any]] = {}
        self._revalidated: dict[object, OrderedDict[str, None]] = {}
        self._waiters: dict[object, dict[str, asyncio.Future[Any]]] = {}
        self._loading: dict[object, dict[object, str]] = {}
        self._settled: dict[object, dict[str, asyncio.Future[None]]] = {}

    def requested(self, page: object, request: Any) -> None:
        try:
            url = urldefrag(str(request.url)).url
            resource = request.resource_type
        except Exception:  # noqa: BLE001
            return
        if resource in _MEDIA_RESOURCES:
            self._loading.setdefault(page, {})[request] = url

    def request_ended(self, page: object, request: object) -> None:
        loading = self._loading.get(page, {})
        url = loading.pop(request, None)
        if not loading:
            self._loading.pop(page, None)
        if url is None or url in loading.values():
            return
        settled = self._settled.get(page, {}).pop(url, None)
        if settled is not None and not settled.done():
            settled.set_result(None)

    def response(self, page: object, response: Any) -> None:
        try:
            url = urldefrag(str(response.url)).url
            status = int(response.status)
            resource = response.request.resource_type
            declared = response.headers.get("content-type")
        except Exception:  # noqa: BLE001
            return
        waiter = self._waiters.get(page, {}).get(url)
        if waiter is not None and not waiter.done():
            waiter.set_result(response)
        if resource not in _MEDIA_RESOURCES and not (
            isinstance(declared, str) and declared.lower().startswith("image/")
        ):
            return
        revalidated = self._revalidated.setdefault(page, OrderedDict())
        revalidated.pop(url, None)
        if status == NOT_MODIFIED:
            revalidated[url] = None
            while len(revalidated) > self._max_entries:
                revalidated.popitem(last=False)
        if not 200 <= status < 300:
            return
        held = self._held.setdefault(page, OrderedDict())
        held.pop(url, None)
        held[url] = response
        while len(held) > self._max_entries:
            held.popitem(last=False)

    def expect(self, page: object, url: str) -> asyncio.Future[Any]:
        waiter: asyncio.Future[Any] = asyncio.get_running_loop().create_future()
        self._waiters.setdefault(page, {})[urldefrag(url).url] = waiter
        return waiter

    def unexpect(self, page: object, url: str) -> None:
        waiters = self._waiters.get(page, {})
        waiter = waiters.pop(urldefrag(url).url, None)
        if waiter is not None and not waiter.done():
            waiter.cancel()
        if not waiters:
            self._waiters.pop(page, None)

    def revalidated(self, page: object, url: str) -> bool:
        return urldefrag(url).url in self._revalidated.get(page, {})

    async def received(
        self, page: object, url: str, *, timeout_s: float = 0.0
    ) -> DriverMediaBody | None:
        key = urldefrag(url).url
        if timeout_s > 0 and key in self._loading.get(page, {}).values():
            settled = self._settled.setdefault(page, {}).get(key)
            if settled is None:
                settled = asyncio.get_running_loop().create_future()
                self._settled[page][key] = settled
            await asyncio.wait((settled,), timeout=timeout_s)
        response = self._held.get(page, {}).get(key)
        return None if response is None else await media_body(response)

    def forget(self, page: object) -> None:
        self._held.pop(page, None)
        self._revalidated.pop(page, None)
        self._loading.pop(page, None)
        for waiter in self._waiters.pop(page, {}).values():
            waiter.cancel()
        for settled in self._settled.pop(page, {}).values():
            settled.cancel()

    def reset(self) -> None:
        for waiters in self._waiters.values():
            for waiter in waiters.values():
                waiter.cancel()
        for settling in self._settled.values():
            for settled in settling.values():
                settled.cancel()
        self._waiters.clear()
        self._settled.clear()
        self._loading.clear()
        self._held.clear()
        self._revalidated.clear()


async def media_body(response: Any) -> DriverMediaBody | None:
    try:
        status = int(response.status)
        declared = response.headers.get("content-type")
        if not 200 <= status < 300:
            return None
        content = await response.body()
    except Exception:  # noqa: BLE001
        return None
    if not isinstance(content, bytes) or len(content) > DOWNLOAD_MAX_BYTES:
        return None
    return DriverMediaBody(content, declared if isinstance(declared, str) else None)
