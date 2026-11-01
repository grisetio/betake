from __future__ import annotations

import asyncio
from collections import deque
from collections.abc import Mapping
from typing import Final, cast

from .driver import DriverPageLoad
from .firefox_page import TOP_FRAME, FirefoxPageReads, _Malformed
from .page_classifier import (
    ABCK_COOKIE,
    ABCK_MARKERS,
    BODY_PREFIX_LIMIT,
    PROTECTION_COOKIE_PATTERNS,
    AbckState,
    PageSignals,
    protection_cookie_names,
)
from .page_loads import (
    _BODY_PROBE,
    MAX_PENDING_LOADS_PER_TAB,
    _document_key,
    status_only_signals,
)

SIGNAL_EXPERIMENT_FILES: Final = ("signals_schema.json", "signals_parent.js")
PAGE_LOAD_EVENT: Final = "page_load"
PAGE_SIGNALS_SOURCE: Final = "(limit) => [document.title, (" + _BODY_PROBE + ")(limit)]"
COOKIE_REPLY_FIELDS: Final = frozenset({"names", "abck"})


def cookie_request(handle: str) -> dict[str, object]:
    return {
        "tab": handle,
        "patterns": list(PROTECTION_COOKIE_PATTERNS),
        "abck": {
            "name": ABCK_COOKIE,
            "markers": [[marker, state.value] for marker, state in ABCK_MARKERS],
        },
    }


def protection_cookies(reply: object) -> tuple[tuple[str, ...], AbckState]:
    if not isinstance(reply, dict) or set(reply) != COOKIE_REPLY_FIELDS:
        raise _Malformed
    fields = cast("dict[str, object]", reply)
    names = fields["names"]
    if not isinstance(names, list) or not all(
        isinstance(name, str) for name in cast("list[object]", names)
    ):
        raise _Malformed
    try:
        abck = AbckState(fields["abck"])
    except ValueError as error:
        raise _Malformed from error
    return protection_cookie_names(tuple(cast("list[str]", names))), abck


def page_fields(value: object) -> tuple[str, str, int, int, int, str]:
    if not isinstance(value, list) or len(cast("list[object]", value)) != 2:
        raise _Malformed
    title, body = cast("list[object]", value)
    if not isinstance(body, list) or len(cast("list[object]", body)) != 5:
        raise _Malformed
    prefix, length, links, controls, content_type = cast("list[object]", body)
    if not (
        isinstance(title, str)
        and isinstance(prefix, str)
        and isinstance(content_type, str)
        and all(type(count) is int for count in (length, links, controls))
    ):
        raise _Malformed
    return (
        title,
        prefix,
        cast("int", length),
        cast("int", links),
        cast("int", controls),
        content_type,
    )


class FirefoxPageLoads:
    def __init__(self) -> None:
        self._pending: dict[str, deque[DriverPageLoad]] = {}

    def loaded(self, tab_id: str, message: Mapping[str, object]) -> None:
        url = message.get("url")
        status = message.get("status")
        if not isinstance(url, str) or type(status) is not int:
            return
        self._pending.setdefault(
            tab_id, deque(maxlen=MAX_PENDING_LOADS_PER_TAB)
        ).append(DriverPageLoad(url, cast("int", status)))

    def forget(self, tab_id: str) -> None:
        self._pending.pop(tab_id, None)

    def reset(self) -> None:
        self._pending.clear()

    def tab_ids(self) -> tuple[str, ...]:
        return tuple(tab_id for tab_id, loads in self._pending.items() if loads)

    def take(self, tab_id: str) -> tuple[DriverPageLoad, ...]:
        return tuple(self._pending.pop(tab_id, ()))


class FirefoxPageSignals(FirefoxPageReads):
    _page_loads: FirefoxPageLoads

    def page_load_tab_ids(self) -> tuple[str, ...]:
        return self._page_loads.tab_ids()

    def take_page_loads(self, tab_id: str) -> tuple[DriverPageLoad, ...]:
        return self._page_loads.take(tab_id)

    async def read_page_signals(self, tab_id: str, load: DriverPageLoad) -> PageSignals:
        if _document_key(await self._tab_url(tab_id)) != _document_key(load.url):
            return status_only_signals(load)
        return await self._read_signals(tab_id, load.status)

    async def read_current_page_signals(self, tab_id: str) -> PageSignals:
        return await self._read_signals(tab_id, None)

    async def _read_signals(self, tab_id: str, status: int | None) -> PageSignals:
        url, page, frames, cookies = await asyncio.gather(
            self._tab_url(tab_id),
            self._run(tab_id, TOP_FRAME, PAGE_SIGNALS_SOURCE, BODY_PREFIX_LIMIT),
            self._frame_urls(tab_id),
            self._call("page_cookies", cookie_request(self._handle(tab_id))),
        )
        title, prefix, length, links, controls, content_type = page_fields(page)
        cookie_names, abck = protection_cookies(cookies)
        return PageSignals(
            url=url,
            title=title,
            status=status,
            frame_urls=tuple(frames.values()),
            cookie_names=cookie_names,
            abck_state=abck,
            body_prefix=prefix,
            body_length=length,
            link_count=links,
            control_count=controls,
            content_type=content_type,
        )
