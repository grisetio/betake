from __future__ import annotations

from typing import Final

from .driver import (
    DriverBox,
    DriverPoint,
    DriverScroll,
    ScrollDirection,
    VisibleInputMarker,
)
from .protocol import ProtocolError
from .protocol.errors import UNSUPPORTED_OPERATION

UNSUPPORTED_DETAIL: Final = "the Firefox driver does not support this yet"


def unsupported_operation() -> ProtocolError:
    return ProtocolError(UNSUPPORTED_OPERATION, UNSUPPORTED_DETAIL)


class UnsupportedPageOperations:
    async def click_challenge_checkbox(self, tab_id: str) -> bool:
        raise unsupported_operation()

    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
        point: DriverPoint | None = None,
    ) -> None:
        raise unsupported_operation()

    async def click_at(
        self,
        tab_id: str,
        point: DriverPoint,
        *,
        scroll: DriverPoint,
        mark_visible_input: VisibleInputMarker,
        watch: DriverBox | None = None,
    ) -> bytes | None:
        raise unsupported_operation()

    async def drag_at(
        self,
        tab_id: str,
        start: DriverPoint,
        end: DriverPoint,
        *,
        scroll: DriverPoint,
        mark_visible_input: VisibleInputMarker,
        hold: bool = False,
    ) -> None:
        raise unsupported_operation()

    async def drag(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
        source_point: DriverPoint | None = None,
        destination: object | None = None,
        destination_point: DriverPoint | None = None,
        offset: DriverPoint | None = None,
        hold: bool = False,
    ) -> None:
        raise unsupported_operation()

    async def hover(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        raise unsupported_operation()

    async def check(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        raise unsupported_operation()

    async def uncheck(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        raise unsupported_operation()

    async def fill(
        self,
        tab_id: str,
        text: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> object | None:
        raise unsupported_operation()

    async def type_text(
        self,
        tab_id: str,
        text: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> object | None:
        raise unsupported_operation()

    async def press(
        self,
        tab_id: str,
        key: str,
        *,
        target: object | None,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        raise unsupported_operation()

    async def select(
        self,
        tab_id: str,
        value: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        raise unsupported_operation()

    async def scroll(
        self,
        tab_id: str,
        direction: ScrollDirection,
        pixels: int,
        *,
        target: object | None = None,
        mark_visible_input: VisibleInputMarker,
    ) -> DriverScroll | None:
        raise unsupported_operation()
