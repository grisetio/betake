from __future__ import annotations

from collections.abc import Sequence
from contextlib import AbstractAsyncContextManager
from typing import TYPE_CHECKING, Final

from .driver import (
    DriverElementInspection,
    DriverElementMatch,
    DriverGeometry,
    DriverInertness,
    DriverMedia,
    DriverMediaBody,
    DriverPageData,
    DriverPageLoad,
    DriverPageSnapshot,
    DriverPoint,
    DriverRenderedText,
    DriverScroll,
    DriverView,
    ElementInspectionKind,
    ElementWaitState,
    ForwardedInput,
    FrameHandler,
    ObservationLookupKind,
    ScrollDirection,
    VisibleInputMarker,
)
from .protocol import ProtocolError
from .protocol.errors import UNSUPPORTED_OPERATION
from .uploads import UploadFile

if TYPE_CHECKING:
    from .page_classifier import PageSignals

UNSUPPORTED_DETAIL: Final = "the Firefox driver does not support this yet"


def unsupported_operation() -> ProtocolError:
    return ProtocolError(UNSUPPORTED_OPERATION, UNSUPPORTED_DETAIL)


class UnsupportedPageOperations:
    async def capture(
        self, tab_id: str, *, target: object | None = None
    ) -> DriverPageSnapshot:
        raise unsupported_operation()

    async def find(
        self,
        tab_id: str,
        kind: ObservationLookupKind,
        query: str,
        *,
        name: str | None = None,
        limit: int | None = None,
    ) -> tuple[DriverElementMatch, ...]:
        raise unsupported_operation()

    async def resolve_url(self, tab_id: str, *, target: object) -> str | None:
        raise unsupported_operation()

    async def read_page_signals(self, tab_id: str, load: DriverPageLoad) -> PageSignals:
        raise unsupported_operation()

    async def read_current_page_signals(self, tab_id: str) -> PageSignals:
        raise unsupported_operation()

    async def click_challenge_checkbox(self, tab_id: str) -> bool:
        raise unsupported_operation()

    async def answer_dialog(
        self, tab_id: str, *, accept: bool, text: str | None = None
    ) -> None:
        raise unsupported_operation()

    async def wait_for_element(
        self,
        tab_id: str,
        *,
        target: object,
        state: ElementWaitState,
        timeout_ms: int,
    ) -> None:
        raise unsupported_operation()

    async def wait_for_url(
        self, tab_id: str, url_glob: str, *, timeout_ms: int
    ) -> None:
        raise unsupported_operation()

    async def wait_for_text(self, tab_id: str, text: str, *, timeout_ms: int) -> None:
        raise unsupported_operation()

    async def read_rendered_text(
        self,
        tab_id: str,
        *,
        target: object | None = None,
        controls: Sequence[object] = (),
        media: Sequence[object] = (),
    ) -> DriverRenderedText:
        raise unsupported_operation()

    async def run_page_script(
        self, tab_id: str, script: str, argument: object | None = None
    ) -> object:
        raise unsupported_operation()

    async def page_data(self, tab_id: str) -> DriverPageData:
        raise unsupported_operation()

    async def find_media(self, tab_id: str, *, target: object) -> DriverMedia:
        raise unsupported_operation()

    async def received_media(self, tab_id: str, url: str) -> DriverMediaBody | None:
        raise unsupported_operation()

    async def request_media(self, tab_id: str, url: str) -> DriverMediaBody:
        raise unsupported_operation()

    async def capture_view(
        self,
        tab_id: str,
        *,
        target: object | None = None,
        marks: Sequence[object] = (),
        media: Sequence[object] = (),
    ) -> DriverView:
        raise unsupported_operation()

    async def inspect_element(
        self,
        tab_id: str,
        *,
        target: object,
        kind: ElementInspectionKind,
        attribute_name: str | None = None,
    ) -> DriverElementInspection:
        raise unsupported_operation()

    async def inertness(
        self, tab_id: str, *, dialogs: Sequence[object] = ()
    ) -> DriverInertness:
        raise unsupported_operation()

    async def behind_dialog(
        self, tab_id: str, dialog: object, targets: Sequence[object]
    ) -> tuple[bool, ...]:
        raise unsupported_operation()

    async def same_elements(
        self, tab_id: str, known: Sequence[object], found: Sequence[object]
    ) -> tuple[int | None, ...]:
        raise unsupported_operation()

    async def row_texts(
        self, tab_id: str, targets: Sequence[object]
    ) -> tuple[str | None, ...]:
        raise unsupported_operation()

    async def geometry(
        self, tab_id: str, targets: Sequence[object], *, shown: bool = False
    ) -> DriverGeometry:
        raise unsupported_operation()

    async def finish_animations(
        self, tab_id: str, around: object, *, margin_px: int, timeout_ms: int
    ) -> bool:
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
    ) -> None:
        raise unsupported_operation()

    async def drag_at(
        self,
        tab_id: str,
        start: DriverPoint,
        end: DriverPoint,
        *,
        scroll: DriverPoint,
        mark_visible_input: VisibleInputMarker,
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
    ) -> None:
        raise unsupported_operation()

    async def type_text(
        self,
        tab_id: str,
        text: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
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

    async def upload(
        self,
        tab_id: str,
        file: UploadFile,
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

    def stream_tab(
        self, tab_id: str, on_frame: FrameHandler
    ) -> AbstractAsyncContextManager[None]:
        raise unsupported_operation()

    async def forward_input(self, tab_id: str, event: ForwardedInput) -> None:
        raise unsupported_operation()
