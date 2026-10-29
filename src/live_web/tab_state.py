from __future__ import annotations

import asyncio
from collections.abc import AsyncIterator, Awaitable, Callable
from contextlib import asynccontextmanager
from dataclasses import dataclass
from enum import Enum, auto
from urllib.parse import urlsplit

from .driver import DriverPageOpened, DriverTab, LoadState, SemanticDriver
from .protocol import ProtocolError
from .protocol.errors import (
    BROWSER_STATE_CHANGED,
    INVALID_TARGET,
    NOT_FOUND,
    TAB_LIMIT_REACHED,
)


@dataclass(frozen=True)
class WorkspaceTabKey:
    workspace_id: str
    tab_id: str


@dataclass(frozen=True)
class PopupLimitWarning:
    workspace_id: str
    tab_id: str
    opener_tab_id: str
    limit: int


@dataclass(frozen=True, slots=True)
class TabCloseResult:
    tab_id: str
    workspace_id: str | None
    current_tab_id: str | None
    replacement_created: bool
    current_tab_changed: bool
    replacement_error: BaseException | None = None


@dataclass(frozen=True)
class TabSnapshot:
    owner: str | None
    tab: DriverTab
    current: bool
    private: bool = False


class TabLoad(Enum):
    DEFERRED = auto()
    BLANK = auto()
    RESTORED = auto()


@dataclass(frozen=True, slots=True)
class WorkspaceTab:
    tab: DriverTab
    current: bool
    loaded: bool
    private: bool = False


RestoreNavigation = Callable[[str, DriverTab, str], Awaitable[DriverTab]]


@dataclass
class _TabRecord:
    owner: str | None
    tab: DriverTab
    loaded: bool = True
    restoring: bool = False
    last_url: str = ""
    temporary: bool = False
    private: bool = False

    def __post_init__(self) -> None:
        if not self.last_url:
            self.last_url = self.tab.url


def _restorable(url: str) -> bool:
    return urlsplit(url).scheme.lower() in {"http", "https"}


class TabState:
    def __init__(
        self,
        driver: SemanticDriver,
        *,
        workspace_limit: int,
        on_tab_invalidated: Callable[[str, str], None],
        on_tab_opened: Callable[[str], None] | None = None,
        before_ownership_assignment: (
            Callable[[str, str], Awaitable[None]] | None
        ) = None,
        restore_navigation: RestoreNavigation | None = None,
        confirm_page_close: Callable[[], Awaitable[bool]] | None = None,
    ) -> None:
        self._driver = driver
        self._confirm_page_close = confirm_page_close
        self._restore_navigation = (
            self._navigate_restored
            if restore_navigation is None
            else restore_navigation
        )
        self._workspace_limit = workspace_limit
        self._on_tab_invalidated = on_tab_invalidated
        self._on_tab_opened = on_tab_opened
        self._before_ownership_assignment = before_ownership_assignment
        self._records: dict[str, _TabRecord] = {}
        self._workspace_tab_ids: dict[str, list[str]] = {}
        self._current_tabs: dict[str, str] = {}
        self._reserved_creations: dict[str, int] = {}
        self._accepting_pages = False
        self._lock = asyncio.Lock()
        self._creation_lock = asyncio.Lock()
        self._expected_page_closes: set[str] = set()
        self._closed_before_recording: set[str] = set()
        self._external_page_close_tasks: dict[
            str, asyncio.Task[TabCloseResult | None]
        ] = {}
        self._external_replacement_failures: dict[str, BaseException] = {}
        self._external_page_close_failures: dict[str, tuple[str, BaseException]] = {}

    async def open(self) -> None:
        async with self._creation_lock, self._lock:
            self._accepting_pages = True

    async def page_opened(self, event: DriverPageOpened) -> PopupLimitWarning | None:
        owner: str | None = None
        close_page = False
        warn_at_limit = False
        opener_is_temporary = False
        opener_is_private = False
        async with self._lock:
            if not self._accepting_pages:
                return None
            if event.tab.tab_id in self._closed_before_recording:
                self._closed_before_recording.remove(event.tab.tab_id)
                return None
            if event.opener_tab_id is not None:
                opener = self._records.get(event.opener_tab_id)
                if opener is not None:
                    owner = opener.owner
                    opener_is_temporary = opener.temporary
                    opener_is_private = opener.private

            if (
                opener_is_temporary
                or event.private != opener_is_private
                or (event.private and owner is None)
            ):
                close_page = True
                self._expected_page_closes.add(event.tab.tab_id)
            elif owner is None:
                self._records[event.tab.tab_id] = _TabRecord(None, event.tab)
            elif self._owned_count(owner) >= self._workspace_limit:
                close_page = True
                warn_at_limit = True
                self._expected_page_closes.add(event.tab.tab_id)
            else:
                self._records[event.tab.tab_id] = _TabRecord(
                    owner, event.tab, private=event.private
                )
                self._workspace_tab_ids.setdefault(owner, []).append(event.tab.tab_id)

        if not close_page:
            return None
        try:
            await self._driver.close_tab(event.tab.tab_id)
        except ProtocolError as error:
            if error.code != NOT_FOUND:
                raise
        finally:
            self._expected_page_closes.discard(event.tab.tab_id)
        if not warn_at_limit:
            return None
        assert owner is not None
        assert event.opener_tab_id is not None
        return PopupLimitWarning(
            workspace_id=owner,
            tab_id=event.tab.tab_id,
            opener_tab_id=event.opener_tab_id,
            limit=self._workspace_limit,
        )

    async def resolve(
        self,
        workspace_id: str,
        requested_tab_id: object | None,
        *,
        load: TabLoad = TabLoad.RESTORED,
    ) -> DriverTab:
        tab = await self._locate(workspace_id, requested_tab_id)
        if load is TabLoad.DEFERRED:
            return tab
        return await self._load(workspace_id, tab.tab_id, load)

    async def _load(self, workspace_id: str, tab_id: str, load: TabLoad) -> DriverTab:
        async with self._lock:
            record = self._records.get(tab_id)
            if record is None or record.owner != workspace_id:
                raise ProtocolError(NOT_FOUND, "tab was not found")
            if record.loaded:
                return record.tab
        async with self._creation_lock:
            async with self._lock:
                if record.loaded:
                    return record.tab
                if not self._accepting_pages:
                    raise ProtocolError(
                        BROWSER_STATE_CHANGED,
                        "browser context changed before page creation",
                    )
                url = record.last_url
            opened = await self._driver.create_tab(
                tab_id=tab_id, jar=workspace_id if record.private else None
            )
            try:
                async with self._lock:
                    record.tab = opened
                    record.loaded = True
                    record.restoring = True
            except BaseException:
                await self._close_unassigned_tab(tab_id)
                raise
        try:
            if load is TabLoad.BLANK or not _restorable(url):
                record.restoring = False
                return opened
            return await self._restore_navigation(workspace_id, opened, url)
        except BaseException:
            await self._abandon_reopen(record)
            raise
        finally:
            if record.loaded and self._on_tab_opened is not None:
                self._on_tab_opened(workspace_id)

    async def _abandon_reopen(self, record: _TabRecord) -> None:
        async with self._lock:
            if not record.restoring:
                return
            record.restoring = False
            record.loaded = False
            tab_id = record.tab.tab_id
            record.tab = DriverTab(tab_id, record.last_url, record.tab.title)
        try:
            await self._close_unassigned_tab(tab_id)
        except Exception:  # noqa: BLE001
            return

    async def _navigate_restored(
        self, workspace_id: str, tab: DriverTab, url: str
    ) -> DriverTab:
        navigated = await self._driver.navigate(
            tab.tab_id, url, wait_until=LoadState.DOM_CONTENT_LOADED
        )
        await self.record_navigation(workspace_id, navigated)
        return navigated

    async def _locate(
        self, workspace_id: str, requested_tab_id: object | None
    ) -> DriverTab:
        requested_id = None if requested_tab_id is None else str(requested_tab_id)
        while True:
            current_id: str | None = None
            pending: asyncio.Task[TabCloseResult | None] | None = None
            async with self._lock:
                if requested_id is not None:
                    record = self._records.get(requested_id)
                    pending = self._external_page_close_tasks.get(requested_id)
                    if record is None:
                        failure = self._external_page_close_failures.get(requested_id)
                        if pending is None and failure is not None:
                            if failure[0] == workspace_id:
                                raise failure[1]
                            raise ProtocolError(NOT_FOUND, "tab was not found")
                        if pending is None:
                            raise ProtocolError(NOT_FOUND, "tab was not found")
                    elif record.owner != workspace_id or record.temporary:
                        raise ProtocolError(NOT_FOUND, "tab was not found")
                    elif pending is None:
                        return record.tab
                else:
                    current_id = self._current_tabs.get(workspace_id)
                    if current_id is not None:
                        record = self._records.get(current_id)
                        pending = self._external_page_close_tasks.get(current_id)
                        if record is not None and record.owner == workspace_id:
                            if pending is None:
                                return record.tab
                        elif pending is None:
                            current_id = None
                    if pending is None:
                        tab_ids = self._workspace_tab_ids.get(workspace_id, [])
                        if tab_ids:
                            current_id = tab_ids[-1]
                            pending = self._external_page_close_tasks.get(current_id)
                            if pending is None:
                                self._current_tabs[workspace_id] = current_id
                                return self._records[current_id].tab
                        else:
                            failure = self._external_replacement_failures.get(
                                workspace_id
                            )
                            if failure is not None:
                                raise failure
            if pending is not None:
                if requested_id is not None:
                    pending_tab_id = requested_id
                else:
                    assert current_id is not None
                    pending_tab_id = current_id
                await self._await_external_page_close(pending_tab_id, pending)
                continue

            pending = None
            async with self._creation_lock:
                async with self._lock:
                    current_id = self._current_tabs.get(workspace_id)
                    record = (
                        None if current_id is None else self._records.get(current_id)
                    )
                    if record is not None and record.owner == workspace_id:
                        assert current_id is not None
                        pending = self._external_page_close_tasks.get(current_id)
                        if pending is None:
                            return record.tab
                    else:
                        tab_ids = self._workspace_tab_ids.get(workspace_id, [])
                        if tab_ids:
                            current_id = tab_ids[-1]
                            pending = self._external_page_close_tasks.get(current_id)
                            if pending is None:
                                self._current_tabs[workspace_id] = current_id
                                return self._records[current_id].tab
                    if pending is None:
                        failure = self._external_replacement_failures.get(workspace_id)
                        if failure is not None:
                            raise failure
                if pending is None:
                    created = await self._create_locked(workspace_id)
                    if self._on_tab_opened is not None:
                        self._on_tab_opened(workspace_id)
                    return created
            assert current_id is not None
            await self._await_external_page_close(current_id, pending)

    async def record_navigation(self, workspace_id: str, tab: DriverTab) -> None:
        async with self._lock:
            record = self._records.get(tab.tab_id)
            if record is None or record.owner != workspace_id:
                raise ProtocolError(NOT_FOUND, "tab was not found")
            record.tab = tab
            record.last_url = tab.url
            record.restoring = False
        self._on_tab_invalidated(workspace_id, tab.tab_id)

    def navigated(self, tab_id: str, url: str) -> None:
        record = self._records.get(tab_id)
        if record is not None and record.loaded and not record.restoring:
            record.last_url = url

    def current_tab_id(self, workspace_id: str) -> str | None:
        return self._current_tabs.get(workspace_id)

    async def list_workspace(
        self, workspace_id: str
    ) -> tuple[tuple[DriverTab, bool], ...]:
        return tuple(
            (entry.tab, entry.current)
            for entry in await self.list_workspace_tabs(workspace_id)
        )

    async def list_workspace_tabs(self, workspace_id: str) -> tuple[WorkspaceTab, ...]:
        await self.resolve(workspace_id, None, load=TabLoad.DEFERRED)
        async with self._lock:
            current_id = self._current_tabs[workspace_id]
            listed = [
                (self._records[tab_id], tab_id == current_id)
                for tab_id in self._workspace_tab_ids[workspace_id]
            ]
        return tuple(
            [
                WorkspaceTab(
                    await self._current_tab(record),
                    current,
                    record.loaded,
                    record.private,
                )
                for record, current in listed
            ]
        )

    async def _current_tab(self, record: _TabRecord) -> DriverTab:
        if not record.loaded or record.restoring or record.last_url == record.tab.url:
            return record.tab
        tab_id = record.tab.tab_id
        try:
            tab = DriverTab(
                tab_id,
                await self._driver.get_url(tab_id),
                await self._driver.get_title(tab_id),
            )
        except ProtocolError:
            return record.tab
        if self._records.get(tab_id) is record and record.loaded:
            record.tab = tab
            record.last_url = tab.url
        return tab

    async def create(self, workspace_id: str, *, private: bool = False) -> DriverTab:
        async with self._creation_lock:
            return await self._create_locked(workspace_id, private=private)

    async def _create_locked(
        self, workspace_id: str, *, private: bool = False
    ) -> DriverTab:
        while True:
            async with self._lock:
                if not self._accepting_pages:
                    raise ProtocolError(
                        BROWSER_STATE_CHANGED,
                        "browser context changed before page creation",
                    )
                self._require_capacity(workspace_id)
                self._reserved_creations[workspace_id] = (
                    self._reserved_creations.get(workspace_id, 0) + 1
                )
            try:
                tab = await self._driver.create_tab(
                    jar=workspace_id if private else None
                )
            except BaseException:
                async with self._lock:
                    self._release_reservation(workspace_id)
                raise
            assigned = False
            closed = False
            reservation_released = False
            try:
                if self._before_ownership_assignment is not None:
                    await self._before_ownership_assignment(workspace_id, tab.tab_id)
                async with self._lock:
                    closed = tab.tab_id in self._closed_before_recording
                    self._closed_before_recording.discard(tab.tab_id)
                    self._release_reservation(workspace_id)
                    reservation_released = True
                    if not closed:
                        self._records[tab.tab_id] = _TabRecord(
                            workspace_id, tab, private=private
                        )
                        self._workspace_tab_ids.setdefault(workspace_id, []).append(
                            tab.tab_id
                        )
                        self._current_tabs[workspace_id] = tab.tab_id
                        assigned = True
            except BaseException:
                async with self._lock:
                    if not reservation_released:
                        closed = tab.tab_id in self._closed_before_recording
                        self._closed_before_recording.discard(tab.tab_id)
                        self._release_reservation(workspace_id)
                if not assigned and not closed:
                    await self._close_unassigned_tab(tab.tab_id)
                raise
            if assigned:
                return tab

    async def _close_unassigned_tab(self, tab_id: str) -> None:
        self._expected_page_closes.add(tab_id)
        close_task = asyncio.create_task(self._driver.close_tab(tab_id))
        try:
            await asyncio.shield(close_task)
        except ProtocolError as error:
            if error.code != NOT_FOUND:
                raise
        except asyncio.CancelledError:
            try:
                await asyncio.shield(close_task)
            except ProtocolError as error:
                if error.code != NOT_FOUND:
                    raise
            raise
        finally:
            self._expected_page_closes.discard(tab_id)

    async def create_unowned(self, url: str) -> DriverTab:
        async with self._creation_lock:
            while True:
                async with self._lock:
                    if not self._accepting_pages:
                        raise ProtocolError(
                            BROWSER_STATE_CHANGED,
                            "browser context changed before page creation",
                        )
                tab = await self._driver.create_tab(url)
                recorded = False
                closed = False
                try:
                    async with self._lock:
                        closed = tab.tab_id in self._closed_before_recording
                        self._closed_before_recording.discard(tab.tab_id)
                        if not closed:
                            self._records[tab.tab_id] = _TabRecord(None, tab)
                            recorded = True
                except BaseException:
                    async with self._lock:
                        if not recorded:
                            closed = (
                                closed or tab.tab_id in self._closed_before_recording
                            )
                            self._closed_before_recording.discard(tab.tab_id)
                    if not recorded and not closed:
                        await self._close_unassigned_tab(tab.tab_id)
                    raise
                if recorded:
                    return tab

    @asynccontextmanager
    async def temporary(
        self, workspace_id: str, *, private: bool = False
    ) -> AsyncIterator[DriverTab]:
        tab = await self._open_temporary(workspace_id, private=private)
        try:
            yield tab
        finally:
            await self._close_temporary(tab.tab_id)

    async def _open_temporary(
        self, workspace_id: str, *, private: bool = False
    ) -> DriverTab:
        async with self._creation_lock:
            while True:
                async with self._lock:
                    if not self._accepting_pages:
                        raise ProtocolError(
                            BROWSER_STATE_CHANGED,
                            "browser context changed before page creation",
                        )
                tab = await self._driver.create_tab(
                    jar=workspace_id if private else None
                )
                recorded = False
                closed = False
                try:
                    async with self._lock:
                        closed = tab.tab_id in self._closed_before_recording
                        self._closed_before_recording.discard(tab.tab_id)
                        if not closed:
                            self._records[tab.tab_id] = _TabRecord(
                                workspace_id, tab, temporary=True, private=private
                            )
                            recorded = True
                except BaseException:
                    if not recorded and not closed:
                        await self._close_unassigned_tab(tab.tab_id)
                    raise
                if recorded:
                    return tab

    async def _close_temporary(self, tab_id: str) -> None:
        async with self._lock:
            record = self._records.get(tab_id)
            if record is None or not record.temporary:
                return
            self._expected_page_closes.add(tab_id)

        async def close() -> None:
            try:
                await self._driver.close_tab(tab_id)
            except ProtocolError as error:
                if error.code != NOT_FOUND:
                    raise
            finally:
                async with self._lock:
                    self._records.pop(tab_id, None)
                self._expected_page_closes.discard(tab_id)

        closing = asyncio.create_task(close())
        try:
            await asyncio.shield(closing)
        except asyncio.CancelledError:
            await asyncio.shield(closing)
            raise

    async def select(self, workspace_id: str, tab_id: object) -> DriverTab:
        tab = await self.resolve(workspace_id, tab_id, load=TabLoad.DEFERRED)
        async with self._lock:
            self._current_tabs[workspace_id] = tab.tab_id
        return tab

    async def close_workspace_tab(
        self,
        workspace_id: str,
        tab_id: object,
        *,
        on_closed: Callable[[TabCloseResult], None] | None = None,
    ) -> TabCloseResult:
        tab = await self.resolve(workspace_id, tab_id, load=TabLoad.DEFERRED)
        result = await self._close(
            tab.tab_id,
            expected_owner=workspace_id,
            on_closed=on_closed,
        )
        assert result.workspace_id == workspace_id
        assert result.current_tab_id is not None
        return result

    async def snapshots(self) -> tuple[TabSnapshot, ...]:
        while True:
            async with self._creation_lock, self._lock:
                pending = tuple(
                    task
                    for task in self._external_page_close_tasks.values()
                    if not task.done()
                )
                if not pending:
                    if self._external_replacement_failures:
                        raise next(iter(self._external_replacement_failures.values()))
                    return tuple(
                        TabSnapshot(
                            owner=record.owner,
                            tab=record.tab,
                            current=(
                                record.owner is not None
                                and self._current_tabs.get(record.owner)
                                == record.tab.tab_id
                            ),
                            private=record.private,
                        )
                        for record in self._records.values()
                        if record.loaded and not record.temporary
                    )
            await asyncio.gather(*(asyncio.shield(task) for task in pending))

    async def owner(self, tab_id: str) -> str | None:
        async with self._lock:
            record = self._records.get(tab_id)
            return record.owner if record is not None else None

    async def clear(self) -> dict[str, tuple[str, ...]]:
        async with self._creation_lock, self._lock:
            discarded = {
                workspace_id: tuple(tab_ids)
                for workspace_id, tab_ids in self._workspace_tab_ids.items()
            }
            self._accepting_pages = False
            self._records.clear()
            self._workspace_tab_ids.clear()
            self._current_tabs.clear()
            self._reserved_creations.clear()
            self._expected_page_closes.clear()
            self._closed_before_recording.clear()
            self._external_page_close_tasks.clear()
            self._external_replacement_failures.clear()
            self._external_page_close_failures.clear()
            return discarded

    async def suspend(self) -> None:
        async with self._creation_lock, self._lock:
            self._accepting_pages = False
            for tab_id, record in tuple(self._records.items()):
                if record.owner is None or record.temporary:
                    del self._records[tab_id]
                    continue
                record.loaded = False
                record.restoring = False
                record.tab = DriverTab(tab_id, record.last_url, record.tab.title)
            self._reserved_creations.clear()
            self._expected_page_closes.clear()
            self._closed_before_recording.clear()
            self._external_page_close_tasks.clear()
            self._external_replacement_failures.clear()
            self._external_page_close_failures.clear()

    async def remembered(self) -> dict[str, tuple[str, ...]]:
        async with self._lock:
            return {
                workspace_id: tuple(tab_ids)
                for workspace_id, tab_ids in self._workspace_tab_ids.items()
                if tab_ids
            }

    async def loaded_workspaces(self) -> frozenset[str]:
        async with self._lock:
            return frozenset(
                record.owner
                for record in self._records.values()
                if record.owner is not None and record.loaded and not record.temporary
            )

    async def workspace_tab_ids(self, workspace_id: str) -> tuple[str, ...]:
        async with self._lock:
            return tuple(self._workspace_tab_ids.get(workspace_id, ()))

    async def reclaim(self, workspace_id: str) -> tuple[str, ...]:
        async with self._creation_lock:
            async with self._lock:
                loaded = tuple(
                    tab_id
                    for tab_id in self._workspace_tab_ids.get(workspace_id, ())
                    if self._records[tab_id].loaded
                    and tab_id not in self._external_page_close_tasks
                )
            for tab_id in loaded:
                await self._unload(workspace_id, tab_id)
            return loaded

    async def forget(self, workspace_id: str) -> None:
        await self.reclaim(workspace_id)
        async with self._creation_lock, self._lock:
            for tab_id in tuple(self._workspace_tab_ids.pop(workspace_id, ())):
                self._records.pop(tab_id, None)
            for tab_id, record in tuple(self._records.items()):
                if record.owner == workspace_id:
                    del self._records[tab_id]
            self._current_tabs.pop(workspace_id, None)
            self._reserved_creations.pop(workspace_id, None)
            self._external_replacement_failures.pop(workspace_id, None)
            for tab_id, (owner, _) in tuple(self._external_page_close_failures.items()):
                if owner == workspace_id:
                    del self._external_page_close_failures[tab_id]

    async def _unload(self, workspace_id: str, tab_id: str) -> None:
        async with self._lock:
            record = self._records[tab_id]
            self._expected_page_closes.add(tab_id)
        try:
            try:
                await self._driver.close_tab(tab_id)
            except ProtocolError as error:
                if error.code != NOT_FOUND:
                    raise
            async with self._lock:
                record.loaded = False
                record.restoring = False
                record.tab = DriverTab(tab_id, record.last_url, record.tab.title)
        finally:
            self._expected_page_closes.discard(tab_id)
        self._on_tab_invalidated(workspace_id, tab_id)

    async def claim(self, tab_id: str, workspace_id: str) -> None:
        while True:
            pending: asyncio.Task[TabCloseResult | None] | None = None
            async with self._creation_lock, self._lock:
                pending = self._external_page_close_tasks.get(tab_id)
                if pending is None:
                    record = self._records.get(tab_id)
                    if record is None or record.owner is not None:
                        raise ProtocolError(NOT_FOUND, "unowned tab was not found")
                    self._require_capacity(workspace_id)
                    record.owner = workspace_id
                    self._workspace_tab_ids.setdefault(workspace_id, []).append(tab_id)
                    self._current_tabs.setdefault(workspace_id, tab_id)
                    return
            assert pending is not None
            await self._await_external_page_close(tab_id, pending)

    def _external_page_close_done(
        self, tab_id: str, task: asyncio.Task[TabCloseResult | None]
    ) -> None:
        if self._external_page_close_tasks.get(tab_id) is task:
            self._external_page_close_tasks.pop(tab_id, None)

    def begin_external_page_closed(
        self, tab_id: str
    ) -> asyncio.Task[TabCloseResult | None] | None:
        if not self._accepting_pages or tab_id in self._expected_page_closes:
            return None
        existing = self._external_page_close_tasks.get(tab_id)
        if existing is not None:
            return None
        record = self._records.get(tab_id)
        if record is None:
            self._closed_before_recording.add(tab_id)
            return None
        if not record.loaded:
            return None
        task = asyncio.create_task(self.external_page_closed(tab_id))
        self._external_page_close_tasks[tab_id] = task
        task.add_done_callback(
            lambda completed: self._external_page_close_done(tab_id, completed)
        )
        return task

    def page_close_is_expected(self, tab_id: str) -> bool:
        return tab_id in self._expected_page_closes

    async def _await_external_page_close(
        self, tab_id: str, task: asyncio.Task[TabCloseResult | None]
    ) -> None:
        await asyncio.shield(task)
        async with self._lock:
            if self._external_page_close_tasks.get(tab_id) is task:
                self._external_page_close_tasks.pop(tab_id, None)

    async def external_page_closed(self, tab_id: str) -> TabCloseResult | None:
        async with self._creation_lock:
            if (
                self._confirm_page_close is not None
                and not await self._confirm_page_close()
            ):
                return None
            result = await self._reconcile_closed(tab_id)
            if result is None:
                return None
            if result.replacement_error is not None:
                assert result.workspace_id is not None
                async with self._lock:
                    self._external_replacement_failures[result.workspace_id] = (
                        result.replacement_error
                    )
                    self._external_page_close_failures[tab_id] = (
                        result.workspace_id,
                        result.replacement_error,
                    )
            return result

    async def release(self, tab_id: str) -> str:
        while True:
            pending: asyncio.Task[TabCloseResult | None] | None = None
            async with self._creation_lock, self._lock:
                pending = self._external_page_close_tasks.get(tab_id)
                if pending is None:
                    record = self._records.get(tab_id)
                    if record is None or record.owner is None or record.temporary:
                        raise ProtocolError(NOT_FOUND, "owned tab was not found")
                    if record.private:
                        raise ProtocolError(
                            INVALID_TARGET, "a private tab stays with its session"
                        )
                    owner = record.owner
                    if record.loaded:
                        record.owner = None
                    else:
                        del self._records[tab_id]
                    self._remove_owned_id(owner, tab_id)
                    break
            assert pending is not None
            await self._await_external_page_close(tab_id, pending)
        self._on_tab_invalidated(owner, tab_id)
        return owner

    async def close_admin_tab(
        self,
        tab_id: str,
        *,
        on_closed: Callable[[TabCloseResult], None] | None = None,
    ) -> TabCloseResult:
        return await self._close(tab_id, on_closed=on_closed)

    async def _close(
        self,
        tab_id: str,
        *,
        expected_owner: str | None = None,
        on_closed: Callable[[TabCloseResult], None] | None = None,
    ) -> TabCloseResult:
        while True:
            async with self._creation_lock:
                async with self._lock:
                    pending = self._external_page_close_tasks.get(tab_id)
                if pending is None:
                    return await self._close_locked(
                        tab_id,
                        expected_owner=expected_owner,
                        on_closed=on_closed,
                    )
            await self._await_external_page_close(tab_id, pending)

    async def _reconcile_closed(
        self,
        tab_id: str,
        *,
        expected_owner: str | None = None,
        require_record: bool = False,
        on_owned_closed: Callable[[str, str], None] | None = None,
    ) -> TabCloseResult | None:
        async with self._lock:
            record = self._records.get(tab_id)
            if record is None or (
                expected_owner is not None and record.owner != expected_owner
            ):
                if require_record:
                    raise ProtocolError(NOT_FOUND, "tab was not found")
                return None
            self._records.pop(tab_id)
            owner = record.owner
            if owner is None or record.temporary:
                return TabCloseResult(tab_id, None, None, False, False)
            previous_current_id = self._current_tabs.get(owner)
            self._remove_owned_id(owner, tab_id)
            needs_replacement = not self._workspace_tab_ids.get(owner)
            current_id = self._current_tabs.get(owner)

        if on_owned_closed is not None:
            on_owned_closed(owner, tab_id)
        if not needs_replacement:
            assert current_id is not None
            return TabCloseResult(
                tab_id,
                owner,
                current_id,
                False,
                current_id != previous_current_id,
            )
        try:
            replacement = await self._create_locked(owner)
        except Exception as error:  # noqa: BLE001
            return TabCloseResult(
                tab_id,
                owner,
                None,
                False,
                False,
                replacement_error=error,
            )
        return TabCloseResult(tab_id, owner, replacement.tab_id, True, False)

    async def _close_locked(
        self,
        tab_id: str,
        *,
        expected_owner: str | None = None,
        on_closed: Callable[[TabCloseResult], None] | None = None,
    ) -> TabCloseResult:
        async with self._lock:
            record = self._records.get(tab_id)
            if (
                record is None
                or record.temporary
                or (expected_owner is not None and record.owner != expected_owner)
            ):
                raise ProtocolError(NOT_FOUND, "tab was not found")
            owner = record.owner
            loaded = record.loaded
            self._expected_page_closes.add(tab_id)

        async def close_and_reconcile() -> TabCloseResult:
            if loaded:
                await self._driver.close_tab(tab_id)
            result = await self._reconcile_closed(
                tab_id,
                expected_owner=owner,
                require_record=True,
                on_owned_closed=self._on_tab_invalidated,
            )
            assert result is not None
            return result

        close_cancelled = False
        try:
            close_task = asyncio.create_task(close_and_reconcile())
            try:
                result = await asyncio.shield(close_task)
            except asyncio.CancelledError:
                close_cancelled = True
                result = await asyncio.shield(close_task)
            if on_closed is not None:
                on_closed(result)
            if close_cancelled:
                raise asyncio.CancelledError
            if result.replacement_error is not None:
                raise result.replacement_error
            return result
        finally:
            self._expected_page_closes.discard(tab_id)

    def _owned_count(self, workspace_id: str) -> int:
        return len(
            self._workspace_tab_ids.get(workspace_id, ())
        ) + self._reserved_creations.get(workspace_id, 0)

    def _require_capacity(self, workspace_id: str) -> None:
        if self._owned_count(workspace_id) >= self._workspace_limit:
            raise ProtocolError(
                TAB_LIMIT_REACHED,
                f"session already owns the maximum of {self._workspace_limit} tabs",
            )

    def _release_reservation(self, workspace_id: str) -> None:
        remaining = self._reserved_creations[workspace_id] - 1
        if remaining:
            self._reserved_creations[workspace_id] = remaining
        else:
            self._reserved_creations.pop(workspace_id)

    def _remove_owned_id(self, workspace_id: str, tab_id: str) -> None:
        tab_ids = self._workspace_tab_ids[workspace_id]
        tab_ids.remove(tab_id)
        if (
            self._current_tabs.get(workspace_id) == tab_id
            or self._current_tabs.get(workspace_id) not in tab_ids
        ):
            if tab_ids:
                self._current_tabs[workspace_id] = tab_ids[-1]
            else:
                self._current_tabs.pop(workspace_id, None)
