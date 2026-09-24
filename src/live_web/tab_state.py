"""Broker-owned tab ownership and lifecycle state."""

from __future__ import annotations

import asyncio
from collections.abc import Awaitable, Callable
from dataclasses import dataclass

from .driver import DriverPageOpened, DriverTab, SemanticDriver
from .protocol import ProtocolError
from .protocol.errors import BROWSER_STATE_CHANGED, NOT_FOUND, TAB_LIMIT_REACHED


@dataclass(frozen=True)
class WorkspaceTabKey:
    """Identity of one tab within its owning workspace."""

    workspace_id: str
    tab_id: str


@dataclass(frozen=True)
class PopupLimitWarning:
    """An owned popup closed because its workspace was at the tab limit."""

    workspace_id: str
    tab_id: str
    opener_tab_id: str
    limit: int


@dataclass(frozen=True, slots=True)
class TabCloseResult:
    """Facts from a close transition, including replacement policy."""

    tab_id: str
    workspace_id: str | None
    current_tab_id: str | None
    replacement_created: bool
    current_tab_changed: bool


@dataclass(frozen=True)
class TabSnapshot:
    """Named tab ownership state for broker result rendering."""

    owner: str | None
    tab: DriverTab
    current: bool


@dataclass
class _TabRecord:
    owner: str | None
    tab: DriverTab


class TabState:
    """Own tab membership, current pointers, limits, and replacement policy."""

    def __init__(
        self,
        driver: SemanticDriver,
        *,
        workspace_limit: int,
        on_tab_invalidated: Callable[[str, str], None],
        before_ownership_assignment: (
            Callable[[str, str], Awaitable[None]] | None
        ) = None,
    ) -> None:
        self._driver = driver
        self._workspace_limit = workspace_limit
        self._on_tab_invalidated = on_tab_invalidated
        self._before_ownership_assignment = before_ownership_assignment
        self._records: dict[str, _TabRecord] = {}
        self._workspace_tab_ids: dict[str, list[str]] = {}
        self._current_tabs: dict[str, str] = {}
        self._reserved_creations: dict[str, int] = {}
        self._workspace_dispositions: dict[str, str] = {}
        self._accepting_pages = False
        self._lock = asyncio.Lock()
        self._creation_lock = asyncio.Lock()

    async def open(self) -> None:
        """Accept pages created by the current browser context."""
        async with self._creation_lock, self._lock:
            self._accepting_pages = True

    async def page_opened(self, event: DriverPageOpened) -> PopupLimitWarning | None:
        owner: str | None = None
        close_page = False
        warn_at_limit = False
        async with self._lock:
            if not self._accepting_pages:
                return None
            if event.opener_tab_id is not None:
                opener = self._records.get(event.opener_tab_id)
                if opener is not None:
                    owner = opener.owner

            disposition = (
                self._workspace_dispositions.get(owner) if owner is not None else None
            )
            if disposition == "close":
                close_page = True
            elif disposition == "release" or owner is None:
                self._records[event.tab.tab_id] = _TabRecord(None, event.tab)
            elif self._owned_count(owner) >= self._workspace_limit:
                # An overflow popup is never registered, so it cannot own refs.
                close_page = True
                warn_at_limit = True
            else:
                self._records[event.tab.tab_id] = _TabRecord(owner, event.tab)
                self._workspace_tab_ids.setdefault(owner, []).append(event.tab.tab_id)

        if not close_page:
            return None
        await self._driver.close_tab(event.tab.tab_id)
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
        self, workspace_id: str, requested_tab_id: object | None
    ) -> DriverTab:
        async with self._lock:
            if requested_tab_id is not None:
                tab_id = str(requested_tab_id)
                record = self._records.get(tab_id)
                if record is None or record.owner != workspace_id:
                    raise ProtocolError(NOT_FOUND, "tab was not found")
                return record.tab

            current_id = self._current_tabs.get(workspace_id)
            if current_id is not None:
                record = self._records.get(current_id)
                if record is not None and record.owner == workspace_id:
                    return record.tab

            tab_ids = self._workspace_tab_ids.get(workspace_id, [])
            if tab_ids:
                current_id = tab_ids[-1]
                self._current_tabs[workspace_id] = current_id
                return self._records[current_id].tab

        return await self.create(workspace_id)

    async def record_navigation(self, workspace_id: str, tab: DriverTab) -> None:
        async with self._lock:
            record = self._records.get(tab.tab_id)
            if record is None or record.owner != workspace_id:
                raise ProtocolError(NOT_FOUND, "tab was not found")
            record.tab = tab
        self._on_tab_invalidated(workspace_id, tab.tab_id)

    async def list_workspace(
        self, workspace_id: str
    ) -> tuple[tuple[DriverTab, bool], ...]:
        await self.resolve(workspace_id, None)
        async with self._lock:
            current_id = self._current_tabs[workspace_id]
            return tuple(
                (self._records[tab_id].tab, tab_id == current_id)
                for tab_id in self._workspace_tab_ids[workspace_id]
            )

    async def create(self, workspace_id: str) -> DriverTab:
        async with self._creation_lock:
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
                tab = await self._driver.create_tab()
            except BaseException:
                async with self._lock:
                    self._release_reservation(workspace_id)
                raise
            if self._before_ownership_assignment is not None:
                await self._before_ownership_assignment(workspace_id, tab.tab_id)
            async with self._lock:
                self._release_reservation(workspace_id)
                self._records[tab.tab_id] = _TabRecord(workspace_id, tab)
                self._workspace_tab_ids.setdefault(workspace_id, []).append(tab.tab_id)
                self._current_tabs[workspace_id] = tab.tab_id
            return tab

    async def create_unowned(self, url: str) -> DriverTab:
        async with self._creation_lock:
            async with self._lock:
                if not self._accepting_pages:
                    raise ProtocolError(
                        BROWSER_STATE_CHANGED,
                        "browser context changed before page creation",
                    )
            tab = await self._driver.create_tab(url)
            async with self._lock:
                self._records[tab.tab_id] = _TabRecord(None, tab)
            return tab

    async def select(self, workspace_id: str, tab_id: object) -> DriverTab:
        tab = await self.resolve(workspace_id, tab_id)
        async with self._lock:
            self._current_tabs[workspace_id] = tab.tab_id
        return tab

    async def close_workspace_tab(
        self, workspace_id: str, tab_id: object
    ) -> TabCloseResult:
        tab = await self.resolve(workspace_id, tab_id)
        result = await self._close(tab.tab_id, expected_owner=workspace_id)
        assert result.workspace_id == workspace_id
        assert result.current_tab_id is not None
        return result

    async def snapshots(self) -> tuple[TabSnapshot, ...]:
        async with self._lock:
            return tuple(
                TabSnapshot(
                    owner=record.owner,
                    tab=record.tab,
                    current=(
                        record.owner is not None
                        and self._current_tabs.get(record.owner) == record.tab.tab_id
                    ),
                )
                for record in self._records.values()
            )

    async def owner(self, tab_id: str) -> str | None:
        async with self._lock:
            record = self._records.get(tab_id)
            return record.owner if record is not None else None

    async def clear(self) -> None:
        """Forget all pages after their browser context has ended."""
        async with self._creation_lock, self._lock:
            self._accepting_pages = False
            self._records.clear()
            self._workspace_tab_ids.clear()
            self._current_tabs.clear()
            self._reserved_creations.clear()
            self._workspace_dispositions.clear()

    async def claim(self, tab_id: str, workspace_id: str) -> None:
        async with self._lock:
            record = self._records.get(tab_id)
            if record is None or record.owner is not None:
                raise ProtocolError(NOT_FOUND, "unowned tab was not found")
            self._require_capacity(workspace_id)
            record.owner = workspace_id
            self._workspace_tab_ids.setdefault(workspace_id, []).append(tab_id)
            self._current_tabs.setdefault(workspace_id, tab_id)

    async def release(self, tab_id: str) -> str:
        async with self._lock:
            record = self._records.get(tab_id)
            if record is None or record.owner is None:
                raise ProtocolError(NOT_FOUND, "owned tab was not found")
            owner = record.owner
            record.owner = None
            self._remove_owned_id(owner, tab_id)
        self._on_tab_invalidated(owner, tab_id)
        return owner

    async def close_admin_tab(self, tab_id: str) -> TabCloseResult:
        return await self._close(tab_id)

    async def dispose_workspace(self, workspace_id: str, disposition: str) -> None:
        async with self._lock:
            tab_ids = tuple(self._workspace_tab_ids.get(workspace_id, ()))
            self._workspace_dispositions[workspace_id] = disposition
        try:
            await self._driver.dispose_workspace_tabs(
                workspace_id, tab_ids, disposition
            )
        except BaseException:
            async with self._lock:
                self._workspace_dispositions.pop(workspace_id, None)
            raise

        invalidated_tab_ids: list[str] = []
        async with self._lock:
            for tab_id in tuple(self._workspace_tab_ids.get(workspace_id, ())):
                record = self._records.get(tab_id)
                if record is None or record.owner != workspace_id:
                    continue
                if disposition == "release":
                    record.owner = None
                else:
                    self._records.pop(tab_id)
                invalidated_tab_ids.append(tab_id)
            self._workspace_tab_ids.pop(workspace_id, None)
            self._current_tabs.pop(workspace_id, None)
            self._workspace_dispositions.pop(workspace_id, None)
        for tab_id in invalidated_tab_ids:
            self._on_tab_invalidated(workspace_id, tab_id)

    async def _close(
        self, tab_id: str, *, expected_owner: str | None = None
    ) -> TabCloseResult:
        async with self._lock:
            record = self._records.get(tab_id)
            if record is None or (
                expected_owner is not None and record.owner != expected_owner
            ):
                raise ProtocolError(NOT_FOUND, "tab was not found")
            owner = record.owner

        await self._driver.close_tab(tab_id)

        async with self._lock:
            current = self._records.get(tab_id)
            if current is None or current.owner != owner:
                raise ProtocolError(NOT_FOUND, "tab was not found")
            self._records.pop(tab_id)
            if owner is None:
                return TabCloseResult(tab_id, None, None, False, False)
            previous_current_id = self._current_tabs.get(owner)
            self._remove_owned_id(owner, tab_id)
            needs_replacement = not self._workspace_tab_ids.get(owner)
            current_id = self._current_tabs.get(owner)

        self._on_tab_invalidated(owner, tab_id)
        if not needs_replacement:
            assert current_id is not None
            return TabCloseResult(
                tab_id,
                owner,
                current_id,
                False,
                current_id != previous_current_id,
            )
        replacement = await self.create(owner)
        return TabCloseResult(tab_id, owner, replacement.tab_id, True, False)

    def _owned_count(self, workspace_id: str) -> int:
        return len(
            self._workspace_tab_ids.get(workspace_id, ())
        ) + self._reserved_creations.get(workspace_id, 0)

    def _require_capacity(self, workspace_id: str) -> None:
        if self._owned_count(workspace_id) >= self._workspace_limit:
            raise ProtocolError(
                TAB_LIMIT_REACHED,
                f"workspace already owns the maximum of {self._workspace_limit} tabs",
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
