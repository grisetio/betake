from __future__ import annotations

import re
from collections.abc import Mapping
from dataclasses import dataclass

from .output_bounds import bound_text

_BLANK_RUNS = re.compile(r"\n{3,}")
_CONTINUATION_BYTE_MASK = 0xC0
_CONTINUATION_BYTE = 0x80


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
