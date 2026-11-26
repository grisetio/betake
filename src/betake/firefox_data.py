from __future__ import annotations

import asyncio
import base64
import binascii
import contextlib
from collections.abc import Awaitable, Callable, Mapping
from typing import Final, cast
from urllib.parse import urljoin

from .deadlines import engine_timeout_ms
from .downloads import DOWNLOAD_MAX_BYTES
from .driver import (
    DriverJsonResponse,
    DriverMedia,
    DriverMediaBody,
    DriverPageData,
    DriverShownDocument,
    DriverShownFile,
    MediaKind,
    ShownDocumentState,
)
from .firefox_page import TOP_FRAME, FirefoxPageReads, FirefoxTarget, _scoped
from .page_activity import RequestsInFlight
from .page_data import (
    DATA_BODY_MAX_BYTES,
    DATA_EMBEDDED_MAX_SCRIPTS,
    DATA_MAX_READING,
    DATA_META_MAX_TAGS,
    DATA_REQUEST_TYPES,
    DATA_TAB_MAX_BYTES,
    JSON_MEDIA_TYPES,
    JSON_TYPE_FAMILY,
)
from .page_media import (
    MEDIA_RESPONSES_PER_TAB,
    MEDIA_TAB_MAX_BYTES,
    NOT_MODIFIED,
    canvas_gone,
    data_url_body,
    largest_source,
    memory_cached_media,
    no_image_source,
    no_media,
    revalidated_media,
    unloaded_media,
)
from .page_scripts import (
    EMBEDDED_DATA_SCRIPT,
    LOAD_MEDIA_SCRIPT,
    MEDIA_RESPONSE_WAIT_SECONDS,
    MEDIA_SCRIPT,
    PAGE_DATA_WAIT_SECONDS,
    VIEWPORT_SCRIPT,
    embedded_scripts,
    intersect,
    meta_tags,
    viewport_box,
)
from .protocol import ProtocolError
from .protocol.errors import NOT_FOUND
from .response_bodies import ResponseBodies
from .shown_documents import DOCUMENT_PAGE_TYPES, is_page_type

DATA_EXPERIMENT_FILES: Final = ("data_schema.json", "data_parent.js")
DATA_REQUEST_EVENT: Final = "data_request"
DATA_RESPONSE_EVENT: Final = "data_response"
DATA_BODY_EVENT: Final = "data_body"
DATA_REQUEST_ENDED_EVENT: Final = "data_request_ended"
DATA_EVENTS: Final = frozenset(
    {DATA_REQUEST_EVENT, DATA_RESPONSE_EVENT, DATA_BODY_EVENT, DATA_REQUEST_ENDED_EVENT}
)
MEDIA_WAIT_MS: Final = round(MEDIA_RESPONSE_WAIT_SECONDS * 1000)
CANVAS_SOURCE: Final = (
    "(element) => element.localName === 'canvas'"
    " ? element : element.querySelector('canvas')"
)


class BodyNotSent(LookupError):
    pass


def data_watch_request() -> dict[str, object]:
    return {
        "json": {
            "kinds": sorted(DATA_REQUEST_TYPES),
            "types": sorted(JSON_MEDIA_TYPES),
            "family": list(JSON_TYPE_FAMILY),
            "maxBodyBytes": DATA_BODY_MAX_BYTES,
            "maxReading": DATA_MAX_READING,
        },
        "media": {
            "maxEntries": MEDIA_RESPONSES_PER_TAB,
            "maxBytes": MEDIA_TAB_MAX_BYTES,
            "maxBodyBytes": DOWNLOAD_MAX_BYTES,
        },
        "document": {
            "pageTypes": sorted(DOCUMENT_PAGE_TYPES),
            "maxBodyBytes": DOWNLOAD_MAX_BYTES,
        },
    }


def decoded_body(value: object, limit: int) -> bytes | None:
    if not isinstance(value, str):
        return None
    try:
        content = base64.b64decode(value, altchars=b"-_", validate=True)
    except (binascii.Error, ValueError):
        return None
    return content if len(content) <= limit else None


def media_reply_body(reply: object) -> DriverMediaBody | None:
    if not isinstance(reply, dict):
        return None
    fields = cast("dict[str, object]", reply)
    content = decoded_body(fields.get("body"), DOWNLOAD_MAX_BYTES)
    if content is None:
        return None
    declared = fields.get("type")
    return DriverMediaBody(content, declared if isinstance(declared, str) else None)


def shown_document_reply(reply: object) -> DriverShownDocument:
    fields = cast("dict[str, object]", reply) if isinstance(reply, dict) else {}
    url = fields.get("url")
    url = url if isinstance(url, str) else ""
    held = fields.get("held")
    if not isinstance(held, dict):
        shown = fields.get("type")
        return DriverShownDocument(
            url,
            ShownDocumentState.WEB_PAGE
            if is_page_type(shown)
            else ShownDocumentState.UNKEPT,
        )
    kept = cast("dict[str, object]", held)
    for flag, state in (
        ("page", ShownDocumentState.WEB_PAGE),
        ("loading", ShownDocumentState.LOADING),
        ("tooLarge", ShownDocumentState.TOO_LARGE),
    ):
        if kept.get(flag) is True:
            return DriverShownDocument(url, state)
    body = media_reply_body(kept)
    if body is None:
        return DriverShownDocument(url, ShownDocumentState.UNKEPT)
    name = kept.get("name")
    return DriverShownDocument(
        url,
        ShownDocumentState.KEPT,
        body,
        name if isinstance(name, str) else "",
    )


def shown_file_reply(reply: object) -> DriverShownFile | None:
    fields = cast("dict[str, object]", reply) if isinstance(reply, dict) else {}
    url, shown = fields.get("url"), fields.get("type")
    if not isinstance(url, str) or not isinstance(shown, str) or not shown:
        return None
    if is_page_type(shown):
        return None
    name, size = fields.get("name"), fields.get("size")
    return DriverShownFile(
        url,
        shown,
        name if isinstance(name, str) else "",
        size if type(size) is int and size >= 0 else None,
    )


async def _no_body() -> bytes:
    raise BodyNotSent


class FirefoxResponseTap:
    def __init__(
        self,
        bodies: ResponseBodies | None = None,
        in_flight: RequestsInFlight | None = None,
    ) -> None:
        self._bodies = ResponseBodies() if bodies is None else bodies
        self._in_flight = RequestsInFlight() if in_flight is None else in_flight
        self._arriving: dict[str, dict[str, asyncio.Future[bytes]]] = {}

    def event(self, tab_id: str, message: Mapping[str, object]) -> None:
        request = message.get("request")
        if not isinstance(request, str):
            return
        name = message.get("name")
        if name == DATA_REQUEST_EVENT:
            self._bodies.started(tab_id, request)
            self._in_flight.started(tab_id, request)
        elif name == DATA_REQUEST_ENDED_EVENT:
            self._bodies.request_ended(tab_id, request)
            self._in_flight.ended(tab_id, request)
        elif name == DATA_RESPONSE_EVENT:
            self._responded(tab_id, request, message)
        elif name == DATA_BODY_EVENT:
            self._arrived(tab_id, request, message.get("body"))

    def navigated(self, tab_id: str) -> None:
        self._bodies.navigated(tab_id)

    def loading(self, tab_id: str) -> int:
        return self._bodies.loading(tab_id)

    def holding(self, tab_id: str) -> int:
        return self._in_flight.holding(tab_id)

    def in_flight(self, tab_id: str, within_s: float) -> int:
        return self._in_flight.started_within(tab_id, within_s)

    def requests(self, tab_id: str) -> frozenset[str]:
        return frozenset(str(request) for request in self._in_flight.requests(tab_id))

    async def captured(
        self, tab_id: str, timeout_s: float
    ) -> tuple[DriverJsonResponse, ...]:
        return await self._bodies.captured(tab_id, timeout_s)

    def forget(self, tab_id: str) -> None:
        self._bodies.forget(tab_id)
        self._in_flight.forget(tab_id)
        for future in self._arriving.pop(tab_id, {}).values():
            future.cancel()

    def reset(self) -> None:
        self._bodies.reset()
        self._in_flight.reset()
        for arriving in self._arriving.values():
            for future in arriving.values():
                future.cancel()
        self._arriving.clear()

    def _responded(
        self, tab_id: str, request: str, message: Mapping[str, object]
    ) -> None:
        _unsent(self._taken(tab_id, request))
        url = message.get("url")
        declared = message.get("declared")
        length = message.get("length")
        body = (
            self._awaiting(tab_id, request) if message.get("body") is True else _no_body
        )
        self._bodies.responded(
            tab_id,
            request,
            url=url if isinstance(url, str) else "",
            declared=declared if isinstance(declared, str) else None,
            length=cast("int", length) if type(length) is int else None,
            body=body,
            navigation=message.get("navigation") is True,
        )

    def _awaiting(self, tab_id: str, request: str) -> Callable[[], Awaitable[bytes]]:
        future: asyncio.Future[bytes] = asyncio.get_running_loop().create_future()
        self._arriving.setdefault(tab_id, {})[request] = future

        async def body() -> bytes:
            return await future

        return body

    def _taken(self, tab_id: str, request: str) -> asyncio.Future[bytes] | None:
        arriving = self._arriving.get(tab_id, {})
        future = arriving.pop(request, None)
        if not arriving:
            self._arriving.pop(tab_id, None)
        return None if future is None or future.done() else future

    def _arrived(self, tab_id: str, request: str, value: object) -> None:
        future = self._taken(tab_id, request)
        if future is None:
            return
        content = decoded_body(value, DATA_BODY_MAX_BYTES)
        if content is None:
            _unsent(future)
        else:
            future.set_result(content)


def _unsent(future: asyncio.Future[bytes] | None) -> None:
    if future is not None:
        future.set_exception(BodyNotSent())
        future.exception()


class FirefoxPageData(FirefoxPageReads):
    _tap: FirefoxResponseTap

    def _requests_holding(self, tab_id: str) -> int:
        return self._tap.holding(tab_id)

    def requests_in_flight(self, tab_id: str, *, started_within_ms: int) -> int:
        self._handle(tab_id)
        return self._tap.in_flight(tab_id, started_within_ms / 1000)

    def network_requests(self, tab_id: str) -> frozenset[str]:
        return self._tap.requests(tab_id)

    async def page_data(self, tab_id: str) -> DriverPageData:
        self._handle(tab_id)
        responses = await self._tap.captured(tab_id, PAGE_DATA_WAIT_SECONDS)
        loading = self._tap.loading(tab_id)
        try:
            found = await self._run(
                tab_id,
                TOP_FRAME,
                EMBEDDED_DATA_SCRIPT,
                {
                    "maxChars": DATA_BODY_MAX_BYTES,
                    "maxTotal": DATA_TAB_MAX_BYTES,
                    "maxScripts": DATA_EMBEDDED_MAX_SCRIPTS,
                    "maxMeta": DATA_META_MAX_TAGS,
                },
            )
        except Exception as error:  # noqa: BLE001
            await self._element_failure(
                tab_id, error, None, "the page's embedded data could not be read"
            )
        return DriverPageData(
            responses, embedded_scripts(found), loading, meta_tags(found)
        )

    async def find_media(self, tab_id: str, *, target: object) -> DriverMedia:
        element = _scoped(target)
        try:
            found = await self._run(
                tab_id, element.frame, MEDIA_SCRIPT, receiver=element
            )
            if not isinstance(found, dict):
                raise no_media()
            described = cast("dict[str, object]", found)
            kind = MediaKind(described["kind"])
            if kind is MediaKind.CANVAS:
                png = await self._canvas_png(
                    tab_id, element, itself=described["self"] is True
                )
                return DriverMedia(kind, None, DriverMediaBody(png, "image/png"))
            if kind is MediaKind.SVG:
                markup = str(described["markup"]).encode("utf-8")
                return DriverMedia(kind, None, DriverMediaBody(markup, "image/svg+xml"))
            base = str(described["base"])
            url = (
                largest_source(
                    base=base,
                    src=str(described["src"]),
                    current_src=str(described["currentSrc"]),
                    srcsets=[
                        str(srcset)
                        for srcset in cast("list[object]", described["srcsets"])
                    ],
                    layout_width=float(cast("float", described["layoutWidth"])),
                )
                if kind is MediaKind.IMAGE
                else urljoin(base, str(described["src"]))
            )
        except ProtocolError:
            raise
        except Exception as error:  # noqa: BLE001
            await self._element_failure(
                tab_id, error, element, "the ref's media could not be read"
            )
        if url is None:
            raise no_image_source()
        return DriverMedia(kind, url, data_url_body(url))

    async def _canvas_png(
        self, tab_id: str, element: FirefoxTarget, *, itself: bool
    ) -> bytes:
        canvas = (
            element
            if itself
            else await self._run(tab_id, element.frame, CANVAS_SOURCE, receiver=element)
        )
        if not isinstance(canvas, FirefoxTarget):
            raise canvas_gone()
        await self._reveal(tab_id, canvas)
        viewport = viewport_box(await self._run(tab_id, TOP_FRAME, VIEWPORT_SCRIPT))
        area = intersect(await self._bounding_box(tab_id, canvas), viewport)
        if area is None:
            raise ProtocolError(NOT_FOUND, "the ref has no visible area")
        return await self._image(tab_id, area)

    async def shown_document(self, tab_id: str) -> DriverShownDocument:
        reply = await self._call(
            "document_shown",
            {"tab": self._handle(tab_id), "waitMs": engine_timeout_ms() // 2},
        )
        return shown_document_reply(reply)

    async def shown_file(self, tab_id: str) -> DriverShownFile | None:
        return shown_file_reply(
            await self._call("document_described", {"tab": self._handle(tab_id)})
        )

    async def received_media(self, tab_id: str, url: str) -> DriverMediaBody | None:
        reply = await self._call(
            "media_received",
            {"tab": self._handle(tab_id), "url": url, "waitMs": MEDIA_WAIT_MS},
        )
        return media_reply_body(reply)

    async def request_media(self, tab_id: str, url: str) -> DriverMediaBody:
        expected = {"tab": self._handle(tab_id), "url": url}
        await self._call("media_expect", expected)
        arrival: object = None
        drawn = False
        try:
            drawn = (
                await asyncio.wait_for(
                    self._run(tab_id, TOP_FRAME, LOAD_MEDIA_SCRIPT, url),
                    engine_timeout_ms() / 1000,
                )
                is True
            )
            arrival = await self._call(
                "media_arrived", {**expected, "waitMs": MEDIA_WAIT_MS}
            )
        except TimeoutError:
            pass
        except Exception as error:  # noqa: BLE001
            await self._element_failure(
                tab_id, error, None, "the media could not be loaded"
            )
        finally:
            if arrival is None:
                with contextlib.suppress(Exception):
                    await self._call("media_unexpect", expected)
        reply = cast("dict[str, object]", arrival) if isinstance(arrival, dict) else {}
        status = reply.get("status")
        if status == NOT_MODIFIED or (
            status is None and drawn and reply.get("revalidated") is True
        ):
            raise revalidated_media()
        if status is None and drawn:
            cached = media_reply_body(await self._call("media_cached", expected))
            if cached is None:
                raise memory_cached_media()
            return cached
        body = media_reply_body(reply)
        if body is None:
            raise unloaded_media()
        return body
