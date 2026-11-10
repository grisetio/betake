from __future__ import annotations

import asyncio
import contextlib
from collections.abc import Mapping
from contextlib import AbstractContextManager
from typing import TYPE_CHECKING, Final

from .driver import DriverDialog, invalid_target
from .held_dialogs import HeldDialogs
from .page_activity import PageActivityTracker
from .protocol import ProtocolError
from .protocol.errors import NOT_FOUND

DIALOG_EXPERIMENT_FILES: Final = ("dialogs_schema.json", "dialogs_parent.js")
DIALOG_OPENED_EVENT: Final = "dialog_opened"
DIALOG_CLOSED_EVENT: Final = "dialog_closed"
DIALOG_KINDS: Final = frozenset({"alert", "confirm", "prompt"})


class FirefoxDialogs:
    if TYPE_CHECKING:
        _activity: PageActivityTracker

        async def _call(
            self, method: str, params: Mapping[str, object] | None = None
        ) -> object: ...

        def _handle(self, tab_id: str) -> str: ...

    _dialogs: HeldDialogs
    _dismissals: set[asyncio.Task[None]]

    def take_dialogs(self, tab_id: str) -> tuple[DriverDialog, ...]:
        return self._activity.take_dialogs(tab_id)

    def holding_dialogs(self, tab_id: str) -> AbstractContextManager[None]:
        return self._dialogs.holding(tab_id)

    def open_dialog(self, tab_id: str) -> DriverDialog | None:
        return self._dialogs.open(tab_id)

    async def answer_dialog(
        self, tab_id: str, *, accept: bool, text: str | None = None
    ) -> None:
        self._handle(tab_id)
        dialog = self._dialogs.open(tab_id)
        if dialog is None:
            raise ProtocolError(NOT_FOUND, "no dialog is open")
        if text is not None and dialog.kind != "prompt":
            raise invalid_target("only a prompt dialog takes text")
        held = self._dialogs.release(tab_id)
        assert held is not None
        answer: dict[str, object] = {"dialog": held.handle, "accept": accept}
        if accept and dialog.kind == "prompt":
            answer["text"] = dialog.default_value if text is None else text
        await self._call("dialog_answer", answer)

    def _on_dialog_opened(self, tab_id: str, message: Mapping[str, object]) -> None:
        handle, kind = message.get("dialog"), message.get("kind")
        text, default = message.get("message"), message.get("default")
        if not (
            isinstance(handle, str)
            and kind in DIALOG_KINDS
            and isinstance(text, str)
            and isinstance(default, str)
        ):
            return
        described = DriverDialog(str(kind), text, default)
        if self._dialogs.hold(tab_id, handle, described):
            return
        self._activity.dialog_opened(tab_id, described.kind, described.message)
        task = asyncio.get_running_loop().create_task(self._dismiss(handle))
        self._dismissals.add(task)
        task.add_done_callback(self._dismissals.discard)

    def _on_dialog_closed(self, tab_id: str, message: Mapping[str, object]) -> None:
        self._dialogs.closed(tab_id, message.get("dialog"))

    async def _dismiss(self, handle: str) -> None:
        with contextlib.suppress(Exception):
            await self._call("dialog_answer", {"dialog": handle, "accept": False})

    async def _cancel_dismissals(self) -> None:
        tasks = tuple(self._dismissals)
        for task in tasks:
            task.cancel()
        if tasks:
            await asyncio.gather(*tasks, return_exceptions=True)
        self._dismissals.clear()
