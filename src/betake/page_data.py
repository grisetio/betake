from __future__ import annotations

import json
import re
from collections.abc import Iterator, Sequence
from dataclasses import dataclass, field
from enum import StrEnum
from typing import Final
from urllib.parse import parse_qsl, quote, urlsplit, urlunsplit

from .data_paths import format_path, parse_path
from .driver import (
    DriverEmbeddedScript,
    DriverJsonResponse,
    DriverMetaTag,
    EmbeddedDataKind,
)
from .page_content import text_matcher

DATA_BODY_MAX_BYTES: Final[int] = 2 * 1024 * 1024
DATA_TAB_MAX_BYTES: Final[int] = 8 * 1024 * 1024
DATA_TAB_MAX_ENTRIES: Final[int] = 64
DATA_MAX_READING: Final[int] = 8
DATA_REQUEST_TYPES: Final[frozenset[str]] = frozenset({"fetch", "xhr"})
DATA_LOADING_POLL_SECONDS: Final[float] = 0.05
DATA_FRESH_DOCUMENT_SECONDS: Final[float] = 1.0
DATA_EMBEDDED_MAX_SCRIPTS: Final[int] = 64
DATA_META_MAX_TAGS: Final[int] = 256
DATA_META_SOURCE: Final[str] = "m1"
DATA_MATCH_LIMIT: Final[int] = 40
DATA_VALUE_CHARS: Final[int] = 120
DATA_NEIGHBOUR_CHARS: Final[int] = 40
DATA_NEIGHBOURS: Final[int] = 4
DATA_TOP_KEYS: Final[int] = 10
REDACTED: Final[str] = "[redacted]"
JSON_MEDIA_TYPES: Final = frozenset(
    {"application/json", "text/json", "application/x-json"}
)
JSON_TYPE_FAMILY: Final = ("application/", "+json")
_SECRET_PARTS: Final = (
    "token",
    "password",
    "passwd",
    "secret",
    "apikey",
    "accesskey",
    "privatekey",
    "csrf",
    "xsrf",
    "cookie",
    "authorization",
    "credential",
    "sessionid",
    "signature",
    "jwt",
    "bearer",
)
_SECRET_NAMES: Final = frozenset({"auth", "session", "sid", "otp", "pin"})
_SECRET_QUERY_NAMES: Final = frozenset({"key", "sig", "code"})
_JWT: Final = re.compile(r"eyJ[\w-]{8,}\.[\w-]{8,}\.[\w-]*")
_STATE: Final = re.compile(
    r"\s*(?:(?:window|self|globalThis)\s*\.\s*)?(__[A-Za-z0-9_]+__)\s*=\s*"
)
_IDENTIFYING_KEYS: Final = ("id", "name", "title", "label", "sku", "type")
_DECODER: Final = json.JSONDecoder()
_CUT: Final = "…"


class DataKind(StrEnum):
    RESPONSE = "response"
    JSON_LD = "json-ld"
    SCRIPT = "script"
    STATE = "state"
    META = "meta"


@dataclass(frozen=True)
class DataSource:
    id: str
    kind: DataKind
    label: str
    size: int
    value: object = field(repr=False)


class DataLookupError(LookupError):
    pass


def is_json_type(declared: object) -> bool:
    if not isinstance(declared, str):
        return False
    media_type = declared.split(";", 1)[0].strip().lower()
    prefix, suffix = JSON_TYPE_FAMILY
    return media_type in JSON_MEDIA_TYPES or (
        media_type.startswith(prefix) and media_type.endswith(suffix)
    )


def _normalized(name: str) -> str:
    return re.sub(r"[^a-z0-9]", "", name.lower())


def is_secret_name(name: str) -> bool:
    normalized = _normalized(name)
    return normalized in _SECRET_NAMES or any(
        part in normalized for part in _SECRET_PARTS
    )


def redact(value: object) -> object:
    if isinstance(value, dict):
        return {
            key: (
                REDACTED
                if item is not None and is_secret_name(str(key))
                else redact(item)
            )
            for key, item in value.items()
        }
    if isinstance(value, list):
        return [redact(item) for item in value]
    if isinstance(value, str) and _JWT.fullmatch(value) is not None:
        return REDACTED
    return value


def redacted_json(body: bytes) -> bytes:
    return json.dumps(
        redact(json.loads(body)),
        ensure_ascii=False,
        allow_nan=False,
        separators=(",", ":"),
    ).encode("utf-8")


def safe_url(url: str) -> str:
    try:
        parts = urlsplit(url)
        host = parts.hostname or ""
        port = parts.port
    except ValueError:
        return ""
    netloc = host if port is None else f"{host}:{port}"
    query = "&".join(
        f"{quote(name, safe='')}="
        + (
            REDACTED
            if is_secret_name(name) or _normalized(name) in _SECRET_QUERY_NAMES
            else quote(value, safe="")
        )
        for name, value in parse_qsl(parts.query, keep_blank_values=True)
    )
    return urlunsplit((parts.scheme, netloc, parts.path, query, ""))


def response_sources(captured: Sequence[DriverJsonResponse]) -> list[DataSource]:
    sources: list[DataSource] = []
    for item in sorted(captured, key=lambda entry: entry.sequence):
        try:
            value = json.loads(item.content)
        except ValueError:
            continue
        sources.append(
            DataSource(
                f"r{item.sequence}", DataKind.RESPONSE, item.url, item.size, value
            )
        )
    return sources


def embedded_sources(scripts: Sequence[DriverEmbeddedScript]) -> list[DataSource]:
    sources: list[DataSource] = []
    for index, script in enumerate(scripts, 1):
        try:
            if script.kind is EmbeddedDataKind.STATE:
                match = _STATE.match(script.text)
                if match is None:
                    continue
                value, _ = _DECODER.raw_decode(script.text, match.end())
                kind, label = DataKind.STATE, match.group(1)
            else:
                value = json.loads(script.text)
                kind = (
                    DataKind.JSON_LD
                    if script.kind is EmbeddedDataKind.JSON_LD
                    else DataKind.SCRIPT
                )
                label = (
                    _json_ld_label(value)
                    if kind is DataKind.JSON_LD
                    else f"#{script.name}"
                    if script.name
                    else "application/json"
                )
            redacted = redact(value)
        except (ValueError, RecursionError):
            continue
        sources.append(
            DataSource(
                f"p{index}", kind, label, len(script.text.encode("utf-8")), redacted
            )
        )
    return sources


def meta_sources(tags: Sequence[DriverMetaTag]) -> list[DataSource]:
    if not tags:
        return []
    named: dict[str, str | list[str]] = {}
    for tag in tags:
        held = named.get(tag.name)
        if held is None:
            named[tag.name] = tag.content
        elif isinstance(held, list):
            held.append(tag.content)
        else:
            named[tag.name] = [held, tag.content]
    size = sum(len(f"{tag.name}{tag.content}".encode()) for tag in tags)
    return [DataSource(DATA_META_SOURCE, DataKind.META, "names", size, redact(named))]


def _json_ld_label(value: object) -> str:
    if isinstance(value, dict):
        kind = value.get("@type")
        if isinstance(kind, list):
            kind = ",".join(str(item) for item in kind)
        if isinstance(kind, str) and kind:
            return kind[:DATA_NEIGHBOUR_CHARS]
        if "@graph" in value:
            return "@graph"
    return "json-ld"


def find_source(sources: Sequence[DataSource], source_id: str) -> DataSource:
    for source in sources:
        if source.id == source_id:
            return source
    raise DataLookupError(f"the page holds no data source {source_id}; run data")


def value_at(source: DataSource, steps: Sequence[str | int]) -> object:
    value = source.value
    for step in steps:
        if isinstance(step, int) and isinstance(value, list) and step < len(value):
            value = value[step]
            continue
        if isinstance(step, str) and isinstance(value, dict) and step in value:
            value = value[step]
            continue
        raise DataLookupError(
            f"{source.id} has no value at {format_path(steps)}; "
            f"search it with data {source.id} --find PATTERN"
        )
    return value


def render_listing(sources: Sequence[DataSource], loading: int = 0) -> str:
    if not sources:
        if loading:
            return (
                "no data yet: the page has received no JSON responses and embeds "
                f"no JSON data or meta tags, but {_still_loading(loading)}; "
                "run data again\n"
            )
        return (
            "no data: the page has received no JSON responses and embeds no "
            "JSON data or meta tags\n"
        )
    return "".join(
        f"{source.id} {source.kind.value} {source.label} "
        f"{_size(source.size)}: {_shape(source.value)}\n"
        for source in sources
    ) + _loading_notice(loading, "run data again to list")


def _still_loading(loading: int) -> str:
    if loading == 1:
        return "1 request that may return JSON is still loading"
    return f"{loading} requests that may return JSON are still loading"


def _loading_notice(loading: int, recovery: str) -> str:
    if not loading:
        return ""
    them = "it" if loading == 1 else "them"
    return f"{_still_loading(loading)}; {recovery} {them}\n"


def render_value(source: DataSource, steps: Sequence[str | int]) -> str:
    value = value_at(source, steps)
    body = json.dumps(value, ensure_ascii=False, indent=1)
    return f"{source.id} {format_path(steps)}\n{body}\n"


def render_matches(
    sources: Sequence[DataSource], pattern: str, limit: int | None
) -> str:
    matches = text_matcher(pattern)
    lines: list[str] = []
    total = 0
    for source in sources:
        for steps, value, parent in _walk(source.value, (), None):
            key = steps[-1] if steps else None
            hit = (isinstance(key, str) and matches(key)) or (
                _is_scalar(value) and value is not None and matches(_scalar(value))
            )
            if not hit:
                continue
            total += 1
            if limit is not None and total > limit:
                continue
            line = f"{source.id} {format_path(steps)} = {_preview(value)}"
            neighbours = _neighbours(parent, key)
            lines.append(f"{line} ({neighbours})" if neighbours else line)
    if not lines:
        searched = len(sources)
        return (
            f"no key or value matches {pattern!r} in {searched} data "
            f"source{'s' if searched != 1 else ''}; run data to list them\n"
        )
    if limit is not None and total > limit:
        lines.append(
            f"{_CUT} {total - limit} more matches; name a SOURCE, narrow "
            "PATTERN, or add --full"
        )
    return "\n".join(lines) + "\n"


def render_data(
    sources: Sequence[DataSource],
    *,
    source_id: str | None,
    find: str | None,
    path: str | None,
    full: bool,
    loading: int = 0,
) -> str:
    if path is not None and source_id is None:
        raise DataLookupError("--path needs a SOURCE; run data to list them")
    if path is not None and find is not None:
        raise DataLookupError("use --path or --find, not both")
    chosen = list(sources) if source_id is None else [find_source(sources, source_id)]
    if find is not None:
        matches = render_matches(chosen, find, None if full else DATA_MATCH_LIMIT)
        if source_id is None:
            return matches + _loading_notice(loading, "repeat the search to include")
        return matches
    if source_id is None:
        return render_listing(sources, loading)
    return render_value(chosen[0], parse_path(path or "$"))


Entry = tuple[tuple[str | int, ...], object, object]


def _walk(
    value: object, steps: tuple[str | int, ...], parent: object
) -> Iterator[Entry]:
    if steps:
        yield steps, value, parent
    if isinstance(value, dict):
        for key, item in value.items():
            yield from _walk(item, (*steps, str(key)), value)
    elif isinstance(value, list):
        for index, item in enumerate(value):
            yield from _walk(item, (*steps, index), value)


def _is_scalar(value: object) -> bool:
    return not isinstance(value, (dict, list))


def _scalar(value: object) -> str:
    return value if isinstance(value, str) else json.dumps(value)


def _cut(text: str, limit: int) -> str:
    return text if len(text) <= limit else text[: limit - 1] + _CUT


def _preview(value: object, limit: int = DATA_VALUE_CHARS) -> str:
    return _cut(json.dumps(value, ensure_ascii=False, separators=(",", ":")), limit)


def _neighbours(parent: object, key: object) -> str:
    if not isinstance(parent, dict):
        return ""
    names = [name for name in parent if name != key and _is_scalar(parent[name])]
    ordered = sorted(
        names,
        key=lambda name: (
            _IDENTIFYING_KEYS.index(name)
            if name in _IDENTIFYING_KEYS
            else len(_IDENTIFYING_KEYS)
        ),
    )[:DATA_NEIGHBOURS]
    return ", ".join(
        f"{name}: {_preview(parent[name], DATA_NEIGHBOUR_CHARS)}" for name in ordered
    )


def _shape(value: object) -> str:
    if isinstance(value, dict):
        names = list(value)
        shown = ", ".join(
            _member(str(name), value[name]) for name in names[:DATA_TOP_KEYS]
        )
        more = len(names) - DATA_TOP_KEYS
        return "{" + shown + (f", +{more} more" if more > 0 else "") + "}"
    if isinstance(value, list):
        first = next((item for item in value if isinstance(item, dict)), None)
        inner = "" if first is None else " of " + _shape(first)
        return f"[{len(value)}]{inner}"
    return _preview(value, DATA_NEIGHBOUR_CHARS)


def _member(name: str, value: object) -> str:
    if isinstance(value, list):
        return f"{name}[{len(value)}]"
    if isinstance(value, dict):
        return f"{name}{{{len(value)}}}"
    return name


def _size(size: int) -> str:
    if size < 1000:
        return f"{size} B"
    if size < 1_000_000:
        return f"{size / 1000:.1f} KB"
    return f"{size / 1_000_000:.1f} MB"
