from __future__ import annotations

import base64
import binascii
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from urllib.parse import parse_qs, quote_plus, urlsplit

from .registry import (
    SEARCH_LIMITS,
    RedirectEncoding,
    RedirectWrapper,
    SearchEngine,
)

_BASE64_PREFIX = "a1"
_ELLIPSIS = "..."


@dataclass(frozen=True)
class SearchResult:
    title: str
    url: str
    snippet: str


def search_url(engine: SearchEngine, query: str) -> str:
    return engine.url_template.format(query=quote_plus(query))


def _on_host(hostname: str | None, host: str) -> bool:
    return hostname is not None and (hostname == host or hostname.endswith(f".{host}"))


def _decode_wrapped(wrapper: RedirectWrapper, query: str) -> str | None:
    values = parse_qs(query).get(wrapper.parameter)
    if not values:
        return None
    value = values[0]
    if wrapper.encoding is RedirectEncoding.PLAIN:
        return value
    if not value.startswith(_BASE64_PREFIX):
        return None
    encoded = value[len(_BASE64_PREFIX) :]
    try:
        return base64.urlsafe_b64decode(encoded + "=" * (-len(encoded) % 4)).decode()
    except (binascii.Error, UnicodeDecodeError):
        return None


def _is_web_url(url: str) -> bool:
    try:
        parts = urlsplit(url)
        return parts.scheme in {"http", "https"} and bool(parts.hostname)
    except ValueError:
        return False


def decode_result_url(engine: SearchEngine, href: str) -> str | None:
    try:
        parts = urlsplit(href)
    except ValueError:
        return None
    target = href
    if _on_host(parts.hostname, engine.host):
        wrapper = next(
            (item for item in engine.wrappers if item.path == parts.path), None
        )
        if wrapper is not None:
            decoded = _decode_wrapped(wrapper, parts.query)
            if decoded is None:
                return None
            target = decoded
    if not _is_web_url(target):
        return None
    if _on_host(urlsplit(target).hostname, engine.host):
        return None
    return target


def _compact(text: object, limit: int) -> str:
    collapsed = " ".join(str(text or "").split())
    if len(collapsed) <= limit:
        return collapsed
    return collapsed[: limit - len(_ELLIPSIS)].rstrip() + _ELLIPSIS


def parse_results(
    engine: SearchEngine, raw: object, limit: int
) -> tuple[SearchResult, ...]:
    if not isinstance(raw, Sequence) or isinstance(raw, (str, bytes)):
        return ()
    results: list[SearchResult] = []
    seen: set[str] = set()
    for item in raw:
        if not isinstance(item, Mapping) or not isinstance(item.get("href"), str):
            continue
        url = decode_result_url(engine, item["href"])
        if url is None or url in seen:
            continue
        title = _compact(item.get("title"), SEARCH_LIMITS.title_chars)
        if not title:
            continue
        seen.add(url)
        results.append(
            SearchResult(
                title, url, _compact(item.get("snippet"), SEARCH_LIMITS.snippet_chars)
            )
        )
        if len(results) == limit:
            break
    return tuple(results)
