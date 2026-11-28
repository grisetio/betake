from __future__ import annotations

from dataclasses import dataclass
from typing import Final


@dataclass(frozen=True)
class SearchEngine:
    name: str
    host: str
    url_template: str


SEARCH_ENGINES: Final = (
    SearchEngine("duckduckgo", "duckduckgo.com", "https://duckduckgo.com/?q={query}"),
    SearchEngine("bing", "bing.com", "https://www.bing.com/search?q={query}"),
)
