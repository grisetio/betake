from __future__ import annotations

from collections import OrderedDict
from collections.abc import Callable, Iterable
from dataclasses import dataclass

from .page_content import PageText


@dataclass(frozen=True, slots=True)
class LoadedPage:
    final_url: str
    title: str
    text: str
    extraction: str
    loaded_at: float
    page_text: PageText | None = None


class RecentPages:
    def __init__(
        self, now: Callable[[], float], *, keep_seconds: float, capacity: int
    ) -> None:
        self._now = now
        self._keep_seconds = keep_seconds
        self._capacity = capacity
        self._pages: OrderedDict[tuple[str, str], LoadedPage] = OrderedDict()

    def get(self, workspace_id: str, url: str) -> LoadedPage | None:
        key = (workspace_id, url)
        page = self._pages.get(key)
        if page is None:
            return None
        if self._now() - page.loaded_at >= self._keep_seconds:
            del self._pages[key]
            return None
        return page

    def put(self, workspace_id: str, urls: Iterable[str], page: LoadedPage) -> None:
        for url in urls:
            key = (workspace_id, url)
            self._pages[key] = page
            self._pages.move_to_end(key)
        while len(self._pages) > self._capacity:
            self._pages.popitem(last=False)

    def forget(self, workspace_id: str) -> None:
        for key in [key for key in self._pages if key[0] == workspace_id]:
            del self._pages[key]
