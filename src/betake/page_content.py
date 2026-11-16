from __future__ import annotations

import re
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from enum import StrEnum

from .output_bounds import bound_text

_BLANK_RUNS = re.compile(r"\n{3,}")
_CONTINUATION_BYTE_MASK = 0xC0
_CONTINUATION_BYTE = 0x80


class PageText(StrEnum):
    EMPTY = "empty"
    CHROME_ONLY = "chrome_only"


@dataclass(frozen=True)
class Article:
    title: str
    text: str
    coverage: float


@dataclass(frozen=True)
class ContentWindow:
    content: str
    start: int
    end: int
    total_bytes: int

    @property
    def truncated(self) -> bool:
        return self.end < self.total_bytes


def parse_article(raw: object) -> Article | None:
    if not isinstance(raw, Mapping):
        return None
    title, text, coverage = raw.get("title"), raw.get("text"), raw.get("coverage")
    if not isinstance(title, str) or not isinstance(text, str):
        return None
    if isinstance(coverage, bool) or not isinstance(coverage, int | float):
        return None
    return Article(title.strip(), text, float(coverage))


def page_text(text: str, measured: object) -> PageText | None:
    if not text.strip():
        return PageText.EMPTY
    if not isinstance(measured, Mapping):
        return None
    shown, main = measured.get("text"), measured.get("main")
    if type(shown) is not int or type(main) is not int:
        return None
    if measured.get("complete") is not True:
        return None
    return PageText.CHROME_ONLY if shown > 0 and main == 0 else None


def shows_main_text(measured: object) -> bool:
    if not isinstance(measured, Mapping):
        return False
    main = measured.get("main")
    return type(main) is int and main > 0


def quiet_ms(measured: object) -> int | None:
    if not isinstance(measured, Mapping):
        return None
    if measured.get("changed") is True or measured.get("loading") is True:
        return 0
    loaded = measured.get("loadedMs")
    return loaded if type(loaded) is int and loaded >= 0 else None


@dataclass(frozen=True)
class Passages:
    text: str
    matches: int


PASSAGE_GAP = "…"


def text_matcher(pattern: str) -> Callable[[str], bool]:
    literal = pattern.casefold()
    try:
        expression = re.compile(pattern, re.IGNORECASE)
    except re.error:
        return lambda line: literal in line.casefold()
    return lambda line: literal in line.casefold() or bool(expression.search(line))


def find_passages(text: str, pattern: str, context_lines: int) -> Passages:
    lines = [line for line in text.splitlines() if line.strip()]
    matches = text_matcher(pattern)
    hits = [index for index, line in enumerate(lines) if matches(line)]
    spans: list[tuple[int, int]] = []
    for hit in hits:
        start = max(0, hit - context_lines)
        heading = next(
            (index for index in range(hit, -1, -1) if lines[index].startswith("#")),
            None,
        )
        if heading is not None and heading < start:
            spans.append((heading, heading + 1))
        spans.append((start, min(len(lines), hit + context_lines + 1)))
    merged: list[tuple[int, int]] = []
    for start, end in sorted(spans):
        if merged and start <= merged[-1][1]:
            merged[-1] = (merged[-1][0], max(merged[-1][1], end))
        else:
            merged.append((start, end))
    return Passages(
        f"\n{PASSAGE_GAP}\n".join("\n".join(lines[start:end]) for start, end in merged),
        len(hits),
    )


def compact_text(text: str) -> str:
    stripped = "\n".join(line.rstrip() for line in text.splitlines())
    return _BLANK_RUNS.sub("\n\n", stripped).strip()


def content_window(text: str, start: int, limit: int) -> ContentWindow:
    encoded = text.encode("utf-8")
    total = len(encoded)
    begin = min(start, total)
    while (
        begin < total and encoded[begin] & _CONTINUATION_BYTE_MASK == _CONTINUATION_BYTE
    ):
        begin += 1
    bounded = bound_text(encoded[begin:].decode("utf-8"), limit)
    return ContentWindow(bounded.content, begin, begin + bounded.returned_bytes, total)
