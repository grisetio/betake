from __future__ import annotations

import asyncio
from collections.abc import Awaitable, Callable, Mapping, Sequence
from contextlib import AbstractAsyncContextManager
from typing import Final

from .deadlines import (
    Deadline,
    DeadlineClock,
    DeadlineExpired,
    engine_deadline,
    engine_timeout_ms,
)
from .download_claims import DownloadClaims
from .downloads import DownloadedFile
from .driver import DriverTab, LoadState, SemanticDriver
from .output_bounds import normalize_rendered_text, render_page_text
from .page_classifier import registrable_site
from .page_content import compact_text, content_window, find_passages, parse_article
from .page_scripts import SEARCH_RESULTS_SCRIPT, article_script
from .protocol import ProtocolError
from .protocol.errors import (
    CHALLENGE_NEEDS_HUMAN,
    NAVIGATION_FAILED,
    NOT_FOUND,
    OBSERVATION_FAILED,
    PACING_TIMEOUT,
    SITE_BLOCKED,
    SITE_COOLING_DOWN,
    WAIT_TIMEOUT,
)
from .read_refs import main_text_arrived, shown_page_text
from .recent_pages import LoadedPage, RecentPages
from .reference import fetch_continuation
from .registry import FETCH_LIMITS, SEARCH_LIMITS, SearchEngine
from .search_results import SearchResult, parse_results, search_url
from .shown_documents import ViewerShown
from .site_pacing import SiteCoolingDown, SitePacer
from .tab_state import TabState

PAGE_FAILURE_CODES: Final[frozenset[str]] = frozenset(
    {
        SITE_COOLING_DOWN,
        SITE_BLOCKED,
        CHALLENGE_NEEDS_HUMAN,
        PACING_TIMEOUT,
        NAVIGATION_FAILED,
        WAIT_TIMEOUT,
        OBSERVATION_FAILED,
        NOT_FOUND,
    }
)
NO_RESULTS: Final[str] = "no_results"

type LoadRecorder = Callable[[], Awaitable[None]]
type Navigation = Callable[[str], AbstractAsyncContextManager[None]]
type ChallengeClearer = Callable[
    [DriverTab], Awaitable[tuple[DriverTab, ProtocolError | None]]
]
type DownloadKeeper = Callable[[DownloadedFile], Mapping[str, object]]


class WebReader:
    def __init__(
        self,
        driver: SemanticDriver,
        tabs: TabState,
        clock: DeadlineClock,
        pacing: SitePacer,
        engines: Sequence[SearchEngine],
        navigation: Navigation,
        clear_challenge: ChallengeClearer,
        keep_download: DownloadKeeper,
        claims: DownloadClaims,
    ) -> None:
        self._driver = driver
        self._tabs = tabs
        self._clock = clock
        self._pacing = pacing
        self._engines = tuple(engines)
        self._navigation = navigation
        self._clear_challenge = clear_challenge
        self._keep_download = keep_download
        self._claims = claims
        self._recent = RecentPages(
            clock.time,
            keep_seconds=FETCH_LIMITS.reuse_seconds,
            capacity=FETCH_LIMITS.reused_pages,
        )
        self._private_recent = RecentPages(
            clock.time,
            keep_seconds=FETCH_LIMITS.reuse_seconds,
            capacity=FETCH_LIMITS.reused_pages,
        )

    def forget(self, workspace_id: str) -> None:
        self._recent.forget(workspace_id)
        self._private_recent.forget(workspace_id)

    async def search(
        self,
        workspace_id: str,
        query: str,
        limit: int,
        record_loads: LoadRecorder,
        *,
        private: bool = False,
    ) -> Mapping[str, object]:
        skipped: list[tuple[str, str, str]] = []
        rendered_empty: str | None = None
        for engine in self._engines:
            try:
                results = await self._query_within_budget(
                    workspace_id, engine, query, limit, record_loads, private=private
                )
            except ProtocolError as error:
                if error.code not in PAGE_FAILURE_CODES:
                    raise
                skipped.append((engine.name, error.code, error.detail))
                continue
            if results:
                return {
                    "engine": engine.name,
                    "skipped": _skipped_projection(skipped),
                    "results": [
                        {"title": item.title, "url": item.url, "snippet": item.snippet}
                        for item in results
                    ],
                }
            rendered_empty = engine.name
            skipped.append((engine.name, NO_RESULTS, "the engine listed no results"))
        if rendered_empty is None:
            first_code = skipped[0][1]
            raise ProtocolError(
                first_code,
                "no search engine answered: "
                + "; ".join(f"{name}: {detail}" for name, _, detail in skipped),
            )
        return {
            "engine": rendered_empty,
            "skipped": _skipped_projection(
                [entry for entry in skipped if entry[0] != rendered_empty]
            ),
            "results": [],
        }

    async def fetch(
        self,
        workspace_id: str,
        urls: Sequence[str],
        *,
        start: int,
        full: bool,
        record_loads: LoadRecorder,
        find: str | None = None,
        private: bool = False,
    ) -> Mapping[str, object]:
        permits = asyncio.Semaphore(FETCH_LIMITS.concurrency)

        async def fetch_one(url: str) -> Mapping[str, object]:
            async with permits:
                return await self._fetch_within_budget(
                    workspace_id, url, start, full, find, record_loads, private=private
                )

        tasks = [asyncio.ensure_future(fetch_one(url)) for url in urls]
        try:
            await asyncio.wait(tasks, return_when=asyncio.FIRST_EXCEPTION)
        finally:
            for task in tasks:
                task.cancel()
            await asyncio.gather(*tasks, return_exceptions=True)
        for task in tasks:
            if task.cancelled():
                continue
            error = task.exception()
            if error is not None:
                raise error
        return {"pages": [task.result() for task in tasks]}

    async def _query_within_budget(
        self,
        workspace_id: str,
        engine: SearchEngine,
        query: str,
        limit: int,
        record_loads: LoadRecorder,
        *,
        private: bool,
    ) -> tuple[SearchResult, ...]:
        deadline = Deadline(
            self._clock, engine_timeout_ms(SEARCH_LIMITS.engine_timeout_ms)
        )
        try:
            with engine_deadline(deadline):
                return await deadline.run(
                    self._query(
                        workspace_id,
                        engine,
                        query,
                        limit,
                        record_loads,
                        private=private,
                    )
                )
        except DeadlineExpired:
            raise ProtocolError(
                WAIT_TIMEOUT, f"{engine.name} did not answer within the search limit"
            ) from None

    async def _query(
        self,
        workspace_id: str,
        engine: SearchEngine,
        query: str,
        limit: int,
        record_loads: LoadRecorder,
        *,
        private: bool,
    ) -> tuple[SearchResult, ...]:
        url = search_url(engine, query)
        self._ensure_open(url)
        async with self._tabs.temporary(workspace_id, private=private) as tab:
            try:
                await self._load(tab, url, record_loads)
                raw = await self._extract_results(tab, engine)
            finally:
                await record_loads()
        return parse_results(engine, raw, limit)

    async def _extract_results(self, tab: DriverTab, engine: SearchEngine) -> object:
        attempts = 0
        while True:
            attempts += 1
            try:
                raw = await self._driver.run_page_script(
                    tab.tab_id,
                    SEARCH_RESULTS_SCRIPT,
                    {
                        "resultSelector": engine.result_selector,
                        "linkSelector": engine.link_selector,
                        "titleSelector": engine.title_selector,
                        "snippetSelector": engine.snippet_selector,
                        "waitMs": min(
                            SEARCH_LIMITS.render_wait_ms,
                            max(1, engine_timeout_ms() - 500),
                        ),
                        "stableMs": SEARCH_LIMITS.stable_ms,
                    },
                )
            except ProtocolError as error:
                if (
                    error.code != OBSERVATION_FAILED
                    or attempts >= SEARCH_LIMITS.script_attempts
                ):
                    raise
                await self._settle(tab)
                tab = await self._settled(tab)
                continue
            if raw or attempts >= SEARCH_LIMITS.script_attempts:
                return raw
            settled = await self._settled(tab)
            if settled == tab:
                return raw
            tab = settled

    async def _settled(self, tab: DriverTab) -> DriverTab:
        cleared, unresolved = await self._clear_challenge(tab)
        if unresolved is not None:
            raise unresolved
        return cleared

    async def _fetch_within_budget(
        self,
        workspace_id: str,
        url: str,
        start: int,
        full: bool,
        find: str | None,
        record_loads: LoadRecorder,
        *,
        private: bool,
    ) -> Mapping[str, object]:
        deadline = Deadline(self._clock, engine_timeout_ms(FETCH_LIMITS.url_timeout_ms))
        try:
            with engine_deadline(deadline):
                return await deadline.run(
                    self._read(
                        workspace_id,
                        url,
                        start,
                        full,
                        find,
                        record_loads,
                        private=private,
                    )
                )
        except DeadlineExpired:
            return _failed_page(
                url, WAIT_TIMEOUT, "the page did not finish within the fetch limit"
            )
        except ProtocolError as error:
            if error.code not in PAGE_FAILURE_CODES:
                raise
            return _failed_page(url, error.code, error.detail)

    async def _read(
        self,
        workspace_id: str,
        url: str,
        start: int,
        full: bool,
        find: str | None,
        record_loads: LoadRecorder,
        *,
        private: bool,
    ) -> Mapping[str, object]:
        recent = self._private_recent if private else self._recent
        loaded = recent.get(workspace_id, url)
        reused = loaded is not None
        downloads: tuple[DownloadedFile, ...] = ()
        if loaded is None:
            loaded, downloads = await self._load_page(
                workspace_id, url, record_loads, private=private
            )
            if loaded is None:
                return {"url": url, "downloads": self._kept(downloads)}
            recent.put(workspace_id, (url, loaded.final_url), loaded)
        text = loaded.text
        matches: int | None = None
        if find:
            passages = await asyncio.to_thread(
                find_passages, text, find, FETCH_LIMITS.find_context_lines
            )
            matches = passages.matches
            if matches:
                text = passages.text
            else:
                find = None
        window = content_window(
            text,
            start,
            FETCH_LIMITS.full_content_bytes if full else FETCH_LIMITS.content_bytes,
        )
        page: dict[str, object] = {
            "url": url,
            "final_url": loaded.final_url,
            "title": loaded.title,
            "extraction": loaded.extraction,
            "content": window.content,
            "from": window.start,
            "returned_bytes": window.end - window.start,
            "total_bytes": window.total_bytes,
        }
        if loaded.page_text is not None:
            page["page_text"] = loaded.page_text.value
        if matches is not None:
            page["matches"] = matches
        if reused:
            page["loaded_seconds_ago"] = round(self._clock.time() - loaded.loaded_at)
        if window.truncated:
            page["truncated"] = True
            page["continue"] = fetch_continuation(url, window.end, full=full, find=find)
        if downloads:
            page["downloads"] = self._kept(downloads)
        return page

    def _kept(
        self, downloads: tuple[DownloadedFile, ...]
    ) -> list[Mapping[str, object]]:
        return [self._keep_download(download) for download in downloads]

    async def _take_downloads(self, tab: DriverTab) -> tuple[DownloadedFile, ...]:
        return await self._claims.take(tab.tab_id, timeout_ms=engine_timeout_ms() // 2)

    async def _load_page(
        self,
        workspace_id: str,
        url: str,
        record_loads: LoadRecorder,
        *,
        private: bool,
    ) -> tuple[LoadedPage | None, tuple[DownloadedFile, ...]]:
        self._ensure_open(url)
        async with self._tabs.temporary(workspace_id, private=private) as tab:
            try:
                with self._claims.collecting(tab.tab_id):
                    loaded = await self._read_loaded(tab, url, record_loads)
            finally:
                await record_loads()
        return loaded

    async def _read_loaded(
        self, tab: DriverTab, url: str, record_loads: LoadRecorder
    ) -> tuple[LoadedPage | None, tuple[DownloadedFile, ...]]:
        await self._load(tab, url, record_loads)
        downloads = await self._take_downloads(tab)
        if downloads:
            return None, downloads
        await self._settle(tab)
        loaded = await self._extracted(tab)
        if loaded.page_text is not None and await main_text_arrived(
            self._driver, tab.tab_id, self._clock
        ):
            await self._settle(tab)
            loaded = await self._extracted(tab)
        return loaded, await self._take_downloads(tab)

    async def _settle(self, tab: DriverTab) -> None:
        await self._driver.settle(
            tab.tab_id,
            quiet_ms=FETCH_LIMITS.quiet_ms,
            timeout_ms=engine_timeout_ms(FETCH_LIMITS.settle_ms),
        )

    async def _extracted(self, tab: DriverTab) -> LoadedPage:
        try:
            article = parse_article(
                await self._driver.run_page_script(tab.tab_id, article_script())
            )
        except ViewerShown:
            article = None
        title = await self._driver.get_title(tab.tab_id)
        final_url = await self._driver.get_url(tab.tab_id)
        if (
            article is not None
            and len(article.text) >= FETCH_LIMITS.min_article_chars
            and article.coverage >= FETCH_LIMITS.min_article_coverage
        ):
            text, extraction = article.text, "article"
            title = title or article.title
            shown = None
        else:
            rendered = await self._driver.read_rendered_text(tab.tab_id)
            text = compact_text(normalize_rendered_text(render_page_text(rendered)))
            extraction = "page"
            shown = await shown_page_text(self._driver, tab.tab_id, text)
        return LoadedPage(final_url, title, text, extraction, self._clock.time(), shown)

    async def _load(
        self, tab: DriverTab, url: str, record_loads: LoadRecorder
    ) -> DriverTab:
        cooling_before = {site for site, _ in self._pacing.open_cooldowns()}
        async with self._navigation(url):
            navigated = await self._driver.navigate(
                tab.tab_id, url, wait_until=LoadState.DOM_CONTENT_LOADED
            )
        cleared, unresolved = await self._clear_challenge(navigated)
        await record_loads()
        if unresolved is not None:
            raise unresolved
        try:
            self._ensure_open(cleared.url)
        except SiteCoolingDown as cooling:
            if cooling.site in cooling_before:
                raise
            raise SiteCoolingDown(
                cooling.site, cooling.reopens_at, caused_by_this_load=True
            ) from None
        return cleared

    def _ensure_open(self, url: str) -> None:
        site = registrable_site(url)
        if site is not None:
            self._pacing.ensure_open(site)


def _skipped_projection(
    skipped: Sequence[tuple[str, str, str]],
) -> list[dict[str, str]]:
    return [{"engine": name, "reason": code} for name, code, _ in skipped]


def _failed_page(url: str, code: str, detail: str) -> Mapping[str, object]:
    return {"url": url, "error": {"code": code, "detail": detail}}
