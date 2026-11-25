from __future__ import annotations

import asyncio
import os
import socket
import struct
import subprocess
import sys
import threading
from collections import Counter
from collections.abc import (
    AsyncIterator,
    Awaitable,
    Callable,
    Iterable,
    Iterator,
    Mapping,
    Sequence,
)
from contextlib import asynccontextmanager, contextmanager, suppress
from fnmatch import fnmatchcase
from pathlib import Path
from typing import ClassVar, Self, cast

from betake.broker import Broker
from betake.browser_processes import ShutdownPolicy
from betake.downloads import DownloadedFile
from betake.driver import (
    NO_FOCUSED_FIELD,
    PAGE_ORIGIN,
    UNSET,
    Crop,
    DownloadWait,
    DriverBox,
    DriverClickable,
    DriverDialog,
    DriverElementAttributeInspection,
    DriverElementAttributeMissing,
    DriverElementInspection,
    DriverElementMatch,
    DriverElementTextInspection,
    DriverElementValueInspection,
    DriverFrame,
    DriverGeometry,
    DriverInertness,
    DriverMedia,
    DriverMediaBody,
    DriverModalCover,
    DriverPageData,
    DriverPageLoad,
    DriverPageOpened,
    DriverPageSnapshot,
    DriverPoint,
    DriverRenderedText,
    DriverScroll,
    DriverShownDocument,
    DriverShownFile,
    DriverSnapshotDocument,
    DriverTab,
    DriverView,
    ElementInspectionKind,
    ElementWaitState,
    EncodedCodec,
    EncodedHandler,
    EncodedMessage,
    EncodedProfile,
    FocusedField,
    ForwardedInput,
    FrameHandler,
    HistoryDirection,
    LaunchConfiguration,
    LoadState,
    ObservationLookupKind,
    PageOpenedHandler,
    ScrollDirection,
    ShownDocumentState,
    Unset,
    UnsupportedCodecError,
    VisibleInputMarker,
    WindowRoom,
    WindowSize,
    parse_observation_lookup_kind,
)
from betake.observation import ObservationAdapterError, ObservationAdapterFailure
from betake.output_bounds import normalize_rendered_text, render_page_text
from betake.page_classifier import PageSignals
from betake.page_scripts import MAIN_TEXT_SCRIPT
from betake.protocol import ProtocolError, decode_payload, encode_frame
from betake.protocol.clock import ClockCommand, ClockReading, clock_request
from betake.protocol.errors import BROWSER_STATE_CHANGED, NOT_FOUND, WAIT_TIMEOUT
from betake.session import session_identity
from betake.supervision import SupervisionPolicy
from betake.uploads import UploadFile
from tests.hang_guard import HANG_GUARD_SECONDS

_LENGTH_PREFIX = struct.Struct(">I")
DEFAULT_WORKSPACE_ID = session_identity(None).workspace_id


def _broker_close_timeout(policy: ShutdownPolicy) -> float:
    return (
        policy.graceful_timeout
        + 3 * policy.terminate_timeout
        + policy.kill_timeout
        + HANG_GUARD_SECONDS
    )


def workspace_id_for(session: str) -> str:
    return session_identity(session).workspace_id


FIRST_RESTART_ONLY = SupervisionPolicy(
    backoff_base=3600.0,
    backoff_cap=3600.0,
    watchdog_interval=3600.0,
)


class _DriverGate:
    def __init__(self) -> None:
        self.entered = threading.Event()
        self._loop: asyncio.AbstractEventLoop | None = None
        self._release: asyncio.Event | None = None

    async def wait(self) -> None:
        self._loop = asyncio.get_running_loop()
        self._release = asyncio.Event()
        self.entered.set()
        await self._release.wait()

    def release(self) -> None:
        if self._loop is None or self._release is None:
            raise RuntimeError("driver gate was not entered")
        self._loop.call_soon_threadsafe(self._release.set)


class FakeDriver:
    def __init__(
        self,
        url: str | None = None,
    ) -> None:
        self.url = url
        self.title = ""
        self.start_calls: list[None] = []
        self.stop_calls: list[None] = []
        self.recover_calls: list[None] = []
        self.start_failures = 0
        self.stop_failures = 0
        self.recover_failures = 0
        self.healthy = True
        self.health_calls = 0
        self.health_gate: _DriverGate | None = None
        self.create_tab_calls = 0
        self.create_tab_jars: list[str | None] = []
        self.create_tab_failure_on_call: int | None = None
        self.create_tab_failure_kills_browser = True
        self.create_tab_gate: _DriverGate | None = None
        self.start_gate: _DriverGate | None = None
        self.stop_gate: _DriverGate | None = None
        self.recover_gate: _DriverGate | None = None
        self.capture_gate: _DriverGate | None = None
        self.tabs: dict[str, DriverTab] = {}
        self.next_tab = 1
        self.navigation_calls: list[tuple[str, str, LoadState]] = []
        self.history_calls: list[tuple[str, HistoryDirection, LoadState]] = []
        self.reload_calls: list[tuple[str, LoadState]] = []
        self.get_url_calls: list[str] = []
        self.get_title_calls: list[str] = []
        self.wait_element_calls: list[tuple[str, object, ElementWaitState, int]] = []
        self.element_visibility: dict[object, bool] = {}
        self.wait_url_calls: list[tuple[str, str, int]] = []
        self.wait_text_calls: list[tuple[str, str, int]] = []
        self.rendered_text = DriverRenderedText(())
        self.element_text: dict[object, DriverRenderedText] = {}
        self.element_values: dict[object, str] = {}
        self.typing_replacement: object | None = None
        self.element_attributes: dict[tuple[object, str], str] = {}
        self.element_urls: dict[object, str | None] = {}
        self.element_input_types: dict[object, str] = {}
        self.inspection_calls: list[
            tuple[str, object, ElementInspectionKind, str | None]
        ] = []
        self.view_png: bytes | None = None
        self.view_size: tuple[int, int] = (0, 0)
        self.mark_boxes: dict[object, DriverBox] = {}
        self.view_clickables: tuple[DriverClickable, ...] = ()
        self.view_origin = DriverPoint(0.0, 0.0)
        self.view_scroll = DriverPoint(0.0, 0.0)
        self.view_calls: list[tuple[str, object | None, tuple[object, ...]]] = []
        self.view_regions: list[DriverBox | None] = []
        self.held_pointers: dict[str, DriverPoint] = {}
        self.watched: list[DriverBox | None] = []
        self.pixels_before: bytes | None = None
        self.pixels_after: bytes | None = None
        self.pixel_captures: list[bytes] = []
        self.captured_boxes: list[DriverBox] = []
        self.view_media: list[tuple[object, ...]] = []
        self.read_text_calls: list[str] = []
        self.read_targets: list[object | None] = []
        self.read_controls: list[tuple[object, ...]] = []
        self.read_media: list[tuple[object, ...]] = []
        self.page_snapshot = DriverPageSnapshot(
            url=url or "about:blank", document=DriverSnapshotDocument(())
        )
        self.capture_calls: list[tuple[str, object | None]] = []
        self.capture_failure: ObservationAdapterFailure | None = None
        self.find_failure: ObservationAdapterFailure | None = None
        self.role_matches: tuple[DriverElementMatch, ...] = ()
        self.label_matches: tuple[DriverElementMatch, ...] = ()
        self.text_matches: tuple[DriverElementMatch, ...] = ()
        self.find_calls: list[tuple[object, ...]] = []
        self.resolve_url_calls: list[tuple[str, object]] = []
        self.resolve_url_failure: ObservationAdapterFailure | None = None
        self.action_calls: list[tuple[object, ...]] = []
        self.scroll_result: DriverScroll | None = None
        self.tab_ids = self.get_url_calls
        self.closed_tabs: list[str] = []
        self.activated_tabs: list[str] = []
        self.page_opened_handler: PageOpenedHandler | None = None
        self.document_changed_handler: Callable[[str], None] | None = None
        self.navigation_handler: Callable[[str, str], None] | None = None
        self.page_closed_handler: Callable[[str], None] | None = None
        self.popup_on_next_create_from: str | None = None
        self.block_navigation = False
        self.navigation_started = threading.Event()
        self.navigation_release = threading.Event()
        self.close_called = threading.Event()
        self.launch: LaunchConfiguration | None = None
        self.pending_page_loads: dict[str, list[DriverPageLoad]] = {}
        self.pending_dialogs: dict[str, list[DriverDialog]] = {}
        self.unanswered_file_choosers: set[str] = set()
        self.external_apps: dict[str, tuple[str, ...]] = {}
        self.prints: set[str] = set()
        self.open_dialogs: dict[str, DriverDialog] = {}
        self.dialog_holds: Counter[str] = Counter()
        self.dialog_answers: list[tuple[str, bool, str | None]] = []
        self.pending_downloads: dict[str, list[DownloadedFile]] = {}
        self.page_data_by_tab: dict[str, DriverPageData] = {}
        self.media: DriverMedia | None = None
        self.received_media_by_url: dict[str, DriverMediaBody] = {}
        self.requested_media_by_url: dict[str, DriverMediaBody] = {}
        self.media_calls: list[tuple[str, str, object]] = []
        self.shown_documents: dict[str, DriverShownDocument] = {}
        self.shown_files: dict[str, DriverShownFile] = {}
        self.download_waits: list[tuple[str, int]] = []
        self.download_start_waits: list[tuple[str, int, int]] = []
        self.downloads_starting: dict[str, list[DownloadedFile]] = {}
        self.loading_after_action: dict[str, str] = {}
        self.download_started_handler: Callable[[str], None] | None = None
        self.settle_calls: list[tuple[str, int, int]] = []
        self.settle_error: Exception | None = None
        self.script_calls: list[tuple[str, str, object | None]] = []
        self.main_text: object = None
        self.arriving_text: tuple[DriverRenderedText, object] | None = None
        self.main_text_sleeps = False
        self.requests_pending = 0
        self.script_results: (
            Callable[[str, str, object | None], Awaitable[object]] | None
        ) = None
        self.page_signals: Callable[[DriverPageLoad], Awaitable[PageSignals]] | None = (
            None
        )
        self.current_signals: Callable[[str], Awaitable[PageSignals]] | None = None
        self.checkbox_clicks: list[str] = []
        self.checkbox_click: Callable[[str], Awaitable[bool]] | None = None
        self.modal: object | None = None
        self.modal_inert = 0
        self.behind_modal: set[object] = set()
        self.scoped_snapshots: dict[object, DriverPageSnapshot] = {}
        self.dismissals: dict[object, DriverPageSnapshot] = {}
        self.stream_events: list[tuple[str, str]] = []
        self.streamed_frame = DriverFrame(b"\xff\xd8frame\xff\xd9", 1440, 814)
        self.encoded_messages: list[EncodedMessage] = []
        self.encodes = True
        self.encoded_requests: list[
            tuple[str, EncodedCodec, EncodedProfile, int | None]
        ] = []
        self.stream_controls: list[tuple[str, int | None, int | None, bool]] = []
        self.forwarded_inputs: list[tuple[str, ForwardedInput]] = []
        self.field_queries: list[str] = []
        self.focused = NO_FOCUSED_FIELD
        self.room: WindowRoom | None = None
        self.window_sizes: list[tuple[str, WindowSize | None]] = []
        self.forwarding = threading.Event()
        self.forwarding.set()
        self.forward_error: Exception | None = None

    def launch_configuration(self) -> LaunchConfiguration | None:
        return self.launch

    def queue_page_load(self, tab_id: str, url: str, status: int | None = 200) -> None:
        self.pending_page_loads.setdefault(tab_id, []).append(
            DriverPageLoad(url, status)
        )

    def page_load_tab_ids(self) -> tuple[str, ...]:
        return tuple(self.pending_page_loads)

    def take_page_loads(self, tab_id: str) -> tuple[DriverPageLoad, ...]:
        return tuple(self.pending_page_loads.pop(tab_id, ()))

    def take_dialogs(self, tab_id: str) -> tuple[DriverDialog, ...]:
        return tuple(self.pending_dialogs.pop(tab_id, ()))

    def take_unanswered_file_chooser(self, tab_id: str) -> bool:
        opened = tab_id in self.unanswered_file_choosers
        self.unanswered_file_choosers.discard(tab_id)
        return opened

    def take_external_app_requests(self, tab_id: str) -> tuple[str, ...]:
        return self.external_apps.pop(tab_id, ())

    def take_print_request(self, tab_id: str) -> bool:
        requested = tab_id in self.prints
        self.prints.discard(tab_id)
        return requested

    @contextmanager
    def holding_dialogs(self, tab_id: str) -> Iterator[None]:
        self.dialog_holds[tab_id] += 1
        try:
            yield
        finally:
            self.dialog_holds[tab_id] -= 1

    def open_dialog(self, tab_id: str) -> DriverDialog | None:
        return self.open_dialogs.get(tab_id)

    async def answer_dialog(
        self, tab_id: str, *, accept: bool, text: str | None = None
    ) -> None:
        if self.open_dialogs.pop(tab_id, None) is None:
            raise ProtocolError(NOT_FOUND, "no dialog is open")
        self.dialog_answers.append((tab_id, accept, text))

    async def take_downloads(
        self, tab_id: str, *, timeout_ms: int
    ) -> tuple[DownloadedFile, ...]:
        self.download_waits.append((tab_id, timeout_ms))
        return tuple(self.pending_downloads.pop(tab_id, ()))

    async def await_download(
        self, tab_id: str, *, since_ms: int, timeout_ms: int
    ) -> DownloadWait:
        self.download_start_waits.append((tab_id, since_ms, timeout_ms))
        starting = self.downloads_starting.pop(tab_id, ())
        if starting:
            self.start_download(tab_id, *starting)
        if self.pending_downloads.get(tab_id):
            return DownloadWait(started=True)
        return DownloadWait(
            started=False, loading=self.loading_after_action.get(tab_id)
        )

    def set_download_started_handler(self, handler: Callable[[str], None]) -> None:
        self.download_started_handler = handler

    def start_download(self, tab_id: str, *downloads: DownloadedFile) -> None:
        self.pending_downloads.setdefault(tab_id, []).extend(downloads)
        if self.download_started_handler is not None:
            for _ in downloads:
                self.download_started_handler(tab_id)

    async def page_data(self, tab_id: str) -> DriverPageData:
        return self.page_data_by_tab.get(tab_id, DriverPageData((), ()))

    async def find_media(self, tab_id: str, *, target: object) -> DriverMedia:
        self.media_calls.append(("find", tab_id, target))
        if self.media is None:
            raise ProtocolError(NOT_FOUND, "the ref shows no media")
        return self.media

    async def received_media(self, tab_id: str, url: str) -> DriverMediaBody | None:
        self.media_calls.append(("received", tab_id, url))
        return self.received_media_by_url.get(url)

    async def shown_document(self, tab_id: str) -> DriverShownDocument:
        self.media_calls.append(("shown", tab_id, None))
        return self.shown_documents.get(
            tab_id,
            DriverShownDocument(
                f"https://example.test/{tab_id}", ShownDocumentState.WEB_PAGE
            ),
        )

    async def shown_file(self, tab_id: str) -> DriverShownFile | None:
        return self.shown_files.get(tab_id)

    async def request_media(self, tab_id: str, url: str) -> DriverMediaBody:
        self.media_calls.append(("requested", tab_id, url))
        if url not in self.requested_media_by_url:
            raise ProtocolError(NOT_FOUND, "the browser could not load the media")
        return self.requested_media_by_url[url]

    async def settle(self, tab_id: str, *, quiet_ms: int, timeout_ms: int) -> None:
        self.settle_calls.append((tab_id, quiet_ms, timeout_ms))
        if self.settle_error is not None:
            raise self.settle_error

    def requests_in_flight(self, tab_id: str, *, started_within_ms: int) -> int:
        return self.requests_pending

    async def read_page_signals(self, tab_id: str, load: DriverPageLoad) -> PageSignals:
        if self.page_signals is None:
            raise RuntimeError("no page signals were scripted")
        return await self.page_signals(load)

    async def read_current_page_signals(self, tab_id: str) -> PageSignals:
        if self.current_signals is None:
            raise RuntimeError("no current page signals were scripted")
        return await self.current_signals(tab_id)

    async def click_challenge_checkbox(self, tab_id: str) -> bool:
        self.checkbox_clicks.append(tab_id)
        if self.checkbox_click is None:
            return False
        return await self.checkbox_click(tab_id)

    def set_page_opened_handler(self, handler: PageOpenedHandler) -> None:
        self.page_opened_handler = handler

    def set_document_changed_handler(self, handler: Callable[[str], None]) -> None:
        self.document_changed_handler = handler

    def set_navigation_handler(self, handler: Callable[[str, str], None]) -> None:
        self.navigation_handler = handler

    def set_page_closed_handler(self, handler: Callable[[str], None]) -> None:
        self.page_closed_handler = handler

    def emit_document_changed(self, tab_id: str) -> None:
        if self.document_changed_handler is None:
            raise RuntimeError("document-changed handler was not registered")
        self.document_changed_handler(tab_id)

    def emit_navigation(self, tab_id: str, url: str) -> None:
        if self.navigation_handler is None:
            raise RuntimeError("navigation handler was not registered")
        self.navigation_handler(tab_id, url)

    async def emit_page_closed(self, tab_id: str) -> None:
        self.tabs.pop(tab_id, None)
        if self.page_closed_handler is None:
            raise RuntimeError("page-closed handler was not registered")
        self.page_closed_handler(tab_id)
        await asyncio.sleep(0)

    def block_create_tab(self) -> _DriverGate:
        self.create_tab_gate = _DriverGate()
        return self.create_tab_gate

    def block_start(self) -> _DriverGate:
        self.start_gate = _DriverGate()
        return self.start_gate

    def block_stop(self) -> _DriverGate:
        self.stop_gate = _DriverGate()
        return self.stop_gate

    def block_recovery(self) -> _DriverGate:
        self.recover_gate = _DriverGate()
        return self.recover_gate

    def block_capture(self) -> _DriverGate:
        self.capture_gate = _DriverGate()
        return self.capture_gate

    def block_snapshot(self) -> _DriverGate:
        return self.block_capture()

    async def start(self) -> None:
        self.start_calls.append(None)
        if self.start_gate is not None:
            await self.start_gate.wait()
        if self.start_failures:
            self.start_failures -= 1
            raise RuntimeError("fake browser start failed")
        self.healthy = True
        self.tabs.clear()

    async def check_health(self) -> None:
        self.health_calls += 1
        if self.health_gate is not None:
            await self.health_gate.wait()
        if not self.healthy:
            raise ProtocolError(
                "browser_crashed", "the browser failed its liveness probe"
            )

    def crash(self) -> None:
        self.healthy = False

    async def stop(self) -> None:
        self.stop_calls.append(None)
        if self.stop_gate is not None:
            await self.stop_gate.wait()
        if self.stop_failures:
            self.stop_failures -= 1
            raise RuntimeError("fake browser stop failed")
        self.tabs.clear()

    async def recover(self) -> None:
        self.recover_calls.append(None)
        if self.recover_gate is not None:
            await self.recover_gate.wait()
        if self.recover_failures:
            self.recover_failures -= 1
            raise RuntimeError("fake browser recovery failed")
        self.healthy = True
        self.tabs.clear()

    async def emit_page(self, opener_tab_id: str | None) -> DriverTab:
        tab = self._new_tab("https://popup.test/", "Popup")
        if self.page_opened_handler is None:
            raise RuntimeError("page-opened handler was not registered")
        await self.page_opened_handler(DriverPageOpened(tab, opener_tab_id))
        return tab

    async def create_tab(
        self,
        url: str | None = None,
        *,
        tab_id: str | None = None,
        jar: str | None = None,
    ) -> DriverTab:
        self.create_tab_calls += 1
        self.create_tab_jars.append(jar)
        if self.create_tab_calls == self.create_tab_failure_on_call:
            if self.create_tab_failure_kills_browser:
                self.crash()
            raise RuntimeError("fake tab creation failed")
        if self.create_tab_gate is not None:
            await self.create_tab_gate.wait()
        tab = self._new_tab(url or "about:blank", "", tab_id)
        opener_tab_id = self.popup_on_next_create_from
        self.popup_on_next_create_from = None
        if opener_tab_id is not None:
            popup = self._new_tab("https://popup.test/", "Popup")
            if self.page_opened_handler is None:
                raise RuntimeError("page-opened handler was not registered")
            asyncio.ensure_future(
                self.page_opened_handler(DriverPageOpened(popup, opener_tab_id))
            )
            await asyncio.sleep(0)
        return tab

    async def navigate(
        self, tab_id: str, url: str, *, wait_until: LoadState
    ) -> DriverTab:
        self.navigation_calls.append((tab_id, url, wait_until))
        if self.block_navigation:
            self.navigation_started.set()
            while not self.navigation_release.is_set():
                await asyncio.sleep(0.01)
        tab = DriverTab(tab_id, url + "/final", "Final title")
        self.tabs[tab_id] = tab
        return tab

    async def traverse_history(
        self,
        tab_id: str,
        direction: HistoryDirection,
        *,
        wait_until: LoadState,
    ) -> DriverTab:
        self.history_calls.append((tab_id, direction, wait_until))
        return self.tabs.get(tab_id, DriverTab(tab_id, self.url or "about:blank", ""))

    async def reload(self, tab_id: str, *, wait_until: LoadState) -> DriverTab:
        self.reload_calls.append((tab_id, wait_until))
        return self.tabs.get(tab_id, DriverTab(tab_id, self.url or "about:blank", ""))

    async def get_url(self, tab_id: str) -> str:
        self.get_url_calls.append(tab_id)
        if tab_id == "missing-tab":
            raise ProtocolError("not_found", "tab was not found")
        if self.url is not None:
            return self.url
        return self.tabs[tab_id].url

    async def get_title(self, tab_id: str) -> str:
        self.get_title_calls.append(tab_id)
        return self.title

    async def wait_for_element(
        self,
        tab_id: str,
        *,
        target: object,
        state: ElementWaitState,
        timeout_ms: int,
    ) -> None:
        self.wait_element_calls.append((tab_id, target, state, timeout_ms))
        visible = self.element_visibility.get(target, False)
        if visible != (state is ElementWaitState.VISIBLE):
            raise ProtocolError(WAIT_TIMEOUT, "element wait timed out")

    async def wait_for_url(
        self, tab_id: str, url_glob: str, *, timeout_ms: int
    ) -> None:
        self.wait_url_calls.append((tab_id, url_glob, timeout_ms))
        if not fnmatchcase(await self.get_url(tab_id), url_glob):
            raise ProtocolError(WAIT_TIMEOUT, "URL wait timed out")

    async def wait_for_text(self, tab_id: str, text: str, *, timeout_ms: int) -> None:
        self.wait_text_calls.append((tab_id, text, timeout_ms))
        rendered = normalize_rendered_text(render_page_text(self.rendered_text))
        if text not in rendered:
            raise ProtocolError(WAIT_TIMEOUT, "text wait timed out")

    async def read_rendered_text(
        self,
        tab_id: str,
        *,
        target: object | None = None,
        controls: Sequence[object] = (),
        media: Sequence[object] = (),
    ) -> DriverRenderedText:
        self.read_text_calls.append(tab_id)
        self.read_targets.append(target)
        self.read_controls.append(tuple(controls))
        self.read_media.append(tuple(media))
        return self.rendered_text

    async def capture_view(
        self,
        tab_id: str,
        *,
        target: object | None = None,
        marks: Sequence[object] = (),
        media: Sequence[object] = (),
        region: DriverBox | None = None,
    ) -> DriverView:
        self.view_calls.append((tab_id, target, tuple(marks)))
        self.view_media.append(tuple(media))
        self.view_regions.append(region)
        if self.view_png is None:
            raise RuntimeError("no page view was scripted")
        return DriverView(
            self.view_png,
            self.view_size[0],
            self.view_size[1],
            tuple(self.mark_boxes.get(mark) for mark in marks),
            self.view_clickables,
            self.view_origin
            if region is None
            else DriverPoint(
                self.view_origin.x + region.x, self.view_origin.y + region.y
            ),
            self.view_scroll,
            tuple(self.mark_boxes.get(item) for item in media),
        )

    async def run_page_script(
        self, tab_id: str, script: str, argument: object | None = None
    ) -> object:
        self.script_calls.append((tab_id, script, argument))
        if script == MAIN_TEXT_SCRIPT:
            assert isinstance(argument, dict)
            if argument["waitMs"] > 0 and self.arriving_text is not None:
                self.rendered_text, self.main_text = self.arriving_text
                self.arriving_text = None
            elif self.main_text_sleeps:
                await asyncio.sleep(argument["waitMs"] / 1000)
            return self.main_text
        if self.script_results is None:
            raise RuntimeError("no page script results were scripted")
        return await self.script_results(tab_id, script, argument)

    async def inspect_element(
        self,
        tab_id: str,
        *,
        target: object,
        kind: ElementInspectionKind,
        attribute_name: str | None = None,
    ) -> DriverElementInspection:
        self.inspection_calls.append((tab_id, target, kind, attribute_name))
        input_type = self.element_input_types.get(target)
        if kind is ElementInspectionKind.TEXT:
            return DriverElementTextInspection(
                input_type=input_type,
                rendered_text=self.element_text[target],
            )
        if kind is ElementInspectionKind.VALUE:
            if target not in self.element_values:
                raise ProtocolError(
                    NOT_FOUND, "the observed element has no current value"
                )
            return DriverElementValueInspection(
                input_type=input_type,
                value=self.element_values[target],
            )
        if attribute_name is None:
            raise RuntimeError("attribute inspection requires a name")
        value = self.element_attributes.get((target, attribute_name))
        if value is None:
            return DriverElementAttributeMissing(input_type=input_type)
        return DriverElementAttributeInspection(input_type=input_type, value=value)

    async def capture(
        self, tab_id: str, *, target: object | None = None
    ) -> DriverPageSnapshot:
        self.capture_calls.append((tab_id, target))
        if self.capture_failure is not None:
            if self.capture_failure is ObservationAdapterFailure.TRANSPORT:
                self.crash()
            raise ObservationAdapterError(self.capture_failure)
        if self.capture_gate is not None:
            gate = self.capture_gate
            self.capture_gate = None
            await gate.wait()
        if target is not None and target in self.scoped_snapshots:
            return self.scoped_snapshots[target]
        return self.page_snapshot

    async def inertness(
        self, tab_id: str, *, dialogs: Sequence[object] = ()
    ) -> DriverInertness:
        inert = 0 if self.modal is None else self.modal_inert
        cover = DriverModalCover(inert, escapable=False)
        if not dialogs:
            return DriverInertness(() if self.modal is None else (cover,), inert)
        return DriverInertness(
            tuple(cover if item is self.modal else None for item in dialogs), inert
        )

    async def consent_handler_busy(self, tab_id: str) -> bool:
        return False

    async def behind_dialog(
        self, tab_id: str, dialog: object, targets: Sequence[object]
    ) -> tuple[bool, ...]:
        return tuple(
            dialog is self.modal and target in self.behind_modal for target in targets
        )

    async def find(
        self,
        tab_id: str,
        kind: ObservationLookupKind,
        query: str,
        *,
        name: str | None = None,
        limit: int | None = None,
    ) -> tuple[DriverElementMatch, ...]:
        selected_kind = parse_observation_lookup_kind(kind)
        self.find_calls.append((selected_kind, tab_id, query, name, limit))
        if self.find_failure is not None:
            if self.find_failure is ObservationAdapterFailure.TRANSPORT:
                self.crash()
            raise ObservationAdapterError(self.find_failure)
        if selected_kind is ObservationLookupKind.ROLE:
            matches = self.role_matches
        elif selected_kind is ObservationLookupKind.LABEL:
            matches = self.label_matches
        elif selected_kind is ObservationLookupKind.TEXT:
            matches = self.text_matches
        else:
            raise ObservationAdapterError(ObservationAdapterFailure.MALFORMED_CAPTURE)
        if limit is None:
            return matches
        collected: list[DriverElementMatch] = []
        addressable = 0
        for match in matches:
            collected.append(match)
            if match.target is not None:
                addressable += 1
                if addressable == limit:
                    break
        return tuple(collected)

    async def resolve_url(self, tab_id: str, *, target: object) -> str | None:
        self.resolve_url_calls.append((tab_id, target))
        if self.resolve_url_failure is not None:
            if self.resolve_url_failure is ObservationAdapterFailure.TRANSPORT:
                self.crash()
            raise ObservationAdapterError(self.resolve_url_failure)
        return self.element_urls.get(target)

    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
        point: DriverPoint | None = None,
    ) -> None:
        mark_visible_input()
        if point is None:
            self.action_calls.append(("click", tab_id, target))
        else:
            self.action_calls.append(("click", tab_id, target, point))
        if target in self.dismissals:
            self.page_snapshot = self.dismissals.pop(target)
            self.modal = None

    async def click_at(
        self,
        tab_id: str,
        point: DriverPoint,
        *,
        scroll: DriverPoint,
        mark_visible_input: VisibleInputMarker,
        watch: DriverBox | None = None,
    ) -> bytes | None:
        mark_visible_input()
        self.action_calls.append(("click_at", tab_id, point, scroll))
        self.watched.append(watch)
        return None if watch is None else self.pixels_before

    async def capture_pixels(self, tab_id: str, box: DriverBox) -> bytes | None:
        self.captured_boxes.append(box)
        if self.pixel_captures:
            return self.pixel_captures.pop(0)
        return self.pixels_after

    async def same_elements(
        self, tab_id: str, known: Sequence[object], found: Sequence[object]
    ) -> tuple[int | None, ...]:
        return tuple(
            next((index for index, item in enumerate(known) if item is target), None)
            for target in found
        )

    async def row_texts(
        self, tab_id: str, targets: Sequence[object]
    ) -> tuple[str | None, ...]:
        raise NotImplementedError

    async def geometry(
        self, tab_id: str, targets: Sequence[object], *, shown: bool = False
    ) -> DriverGeometry:
        raise NotImplementedError

    async def finish_animations(
        self, tab_id: str, around: object, *, margin_px: int, timeout_ms: int
    ) -> bool:
        raise NotImplementedError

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
        mark_visible_input()
        self.action_calls.append(("drag_at", tab_id, start, end, scroll))
        if hold:
            self.held_pointers[tab_id] = end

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
        mark_visible_input()
        self.action_calls.append(
            (
                "drag",
                tab_id,
                target,
                source_point,
                destination,
                destination_point,
                offset,
            )
        )
        if hold:
            self.held_pointers[tab_id] = (
                destination_point or source_point or PAGE_ORIGIN
            )

    def held_pointer(self, tab_id: str) -> DriverPoint | None:
        return self.held_pointers.get(tab_id)

    async def drag_held(
        self,
        tab_id: str,
        end: DriverPoint,
        *,
        scroll: DriverPoint | None,
        mark_visible_input: VisibleInputMarker,
        hold: bool = False,
    ) -> None:
        mark_visible_input()
        self.action_calls.append(("drag_held", tab_id, end, scroll, hold))
        if hold:
            self.held_pointers[tab_id] = end
        else:
            self.held_pointers.pop(tab_id, None)

    async def release_drag(
        self,
        tab_id: str,
        *,
        mark_visible_input: VisibleInputMarker,
        watch: DriverBox | None = None,
    ) -> bytes | None:
        mark_visible_input()
        self.action_calls.append(("release_drag", tab_id))
        self.held_pointers.pop(tab_id, None)
        self.watched.append(watch)
        return None if watch is None else self.pixels_before

    async def hover(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        mark_visible_input()
        self.action_calls.append(("hover", tab_id, target))

    async def check(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        mark_visible_input()
        self.action_calls.append(("check", tab_id, target))

    async def uncheck(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        mark_visible_input()
        self.action_calls.append(("uncheck", tab_id, target))

    async def fill(
        self,
        tab_id: str,
        text: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> object | None:
        mark_visible_input()
        self.action_calls.append(("fill", tab_id, target, text))
        return self.typing_replacement

    async def type_text(
        self,
        tab_id: str,
        text: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> object | None:
        mark_visible_input()
        self.action_calls.append(("type", tab_id, target, text))
        return self.typing_replacement

    async def press(
        self,
        tab_id: str,
        key: str,
        *,
        target: object | None,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        mark_visible_input()
        self.action_calls.append(("press", tab_id, target, key))

    async def select(
        self,
        tab_id: str,
        value: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        mark_visible_input()
        self.action_calls.append(("select", tab_id, target, value))

    async def upload(
        self,
        tab_id: str,
        file: UploadFile,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        mark_visible_input()
        self.action_calls.append(("upload", tab_id, target, file))

    async def scroll(
        self,
        tab_id: str,
        direction: ScrollDirection,
        pixels: int,
        *,
        target: object | None = None,
        mark_visible_input: VisibleInputMarker,
    ) -> DriverScroll | None:
        mark_visible_input()
        self.action_calls.append(("scroll", tab_id, target, direction, pixels))
        return self.scroll_result

    async def close_tab(self, tab_id: str) -> None:
        self.close_called.set()
        self.closed_tabs.append(tab_id)
        self.tabs.pop(tab_id, None)

    @asynccontextmanager
    async def stream_tab(
        self, tab_id: str, on_frame: FrameHandler
    ) -> AsyncIterator[None]:
        self.stream_events.append(("start", tab_id))
        on_frame(self.streamed_frame)
        try:
            yield
        finally:
            self.stream_events.append(("stop", tab_id))

    @asynccontextmanager
    async def stream_encoded(
        self,
        tab_id: str,
        on_message: EncodedHandler,
        *,
        codec: EncodedCodec,
        stills: bool = True,
        profile: EncodedProfile = EncodedProfile.CONSTRAINED_BASELINE,
        bitrate: int | None = None,
        max_fps: int | None = None,
        width: int | None = None,
        height: int | None = None,
    ) -> AsyncIterator[None]:
        if not self.encodes:
            raise UnsupportedCodecError
        self.stream_events.append(("encoded-start", tab_id))
        self.encoded_requests.append((tab_id, codec, profile, bitrate))
        for message in self.encoded_messages:
            on_message(message)
        try:
            yield
        finally:
            self.stream_events.append(("encoded-stop", tab_id))

    async def stream_control(
        self,
        tab_id: str,
        *,
        bitrate: int | None = None,
        max_fps: int | None = None,
        width: int | None = None,
        height: int | None = None,
        crop: Crop | Unset | None = UNSET,
        keyframe: bool = False,
    ) -> Mapping[str, object]:
        self.stream_controls.append((tab_id, bitrate, max_fps, keyframe))
        return {"bitrate": bitrate, "max_fps": max_fps}

    async def forward_input(self, tab_id: str, event: ForwardedInput) -> None:
        self.forwarded_inputs.append((tab_id, event))
        if not self.forwarding.is_set():
            await asyncio.to_thread(self.forwarding.wait)
        if self.forward_error is not None:
            raise self.forward_error

    async def focused_field(self, tab_id: str) -> FocusedField:
        self.field_queries.append(tab_id)
        return self.focused

    async def window_room(self, tab_id: str) -> WindowRoom | None:
        return self.room

    async def size_window(self, tab_id: str, size: WindowSize | None) -> None:
        self.window_sizes.append((tab_id, size))
        if tab_id not in self.tabs:
            raise ProtocolError("not_found", "tab was not found")

    def _new_tab(self, url: str, title: str, tab_id: str | None = None) -> DriverTab:
        if tab_id is None:
            tab_id = f"tab-{self.next_tab}"
            self.next_tab += 1
        elif tab_id in self.tabs:
            raise ProtocolError(BROWSER_STATE_CHANGED, "the tab ID is already in use")
        tab = DriverTab(tab_id, url, title)
        self.tabs[tab.tab_id] = tab
        return tab


class RunningBroker:
    _entered: ClassVar[dict[int, RunningBroker]] = {}

    @classmethod
    def of(cls, broker: Broker) -> RunningBroker:
        return cls._entered[id(broker)]

    def __init__(self, broker: Broker, *, start_browser: bool = True) -> None:
        self.broker = broker
        self.start_browser = start_browser
        self.loop = asyncio.new_event_loop()
        self.thread = threading.Thread(target=self._run, daemon=True)

    def _run(self) -> None:
        asyncio.set_event_loop(self.loop)
        self.loop.run_forever()

    def _shutdown_loop(self, timeout: float = HANG_GUARD_SECONDS) -> None:
        async def _cancel_remaining() -> None:
            current = asyncio.current_task()
            pending = [
                task
                for task in asyncio.all_tasks()
                if task is not current and not task.done()
            ]
            for task in pending:
                task.cancel()
            if pending:
                await asyncio.wait(pending, timeout=min(timeout, 1.0))

        with suppress(Exception):
            asyncio.run_coroutine_threadsafe(_cancel_remaining(), self.loop).result(
                min(timeout, 2.0)
            )
        self.loop.call_soon_threadsafe(self.loop.stop)
        self.thread.join(timeout)
        if not self.thread.is_alive():
            self.loop.close()

    def __enter__(self) -> Self:
        self.thread.start()
        start_future = asyncio.run_coroutine_threadsafe(self.broker.start(), self.loop)
        try:
            start_future.result(HANG_GUARD_SECONDS)
            RunningBroker._entered[id(self.broker)] = self
            if self.start_browser:
                self.launch_browser()
        except BaseException:
            start_future.cancel()
            RunningBroker._entered.pop(id(self.broker), None)
            with suppress(Exception):
                asyncio.run_coroutine_threadsafe(self.broker.close(), self.loop).result(
                    _broker_close_timeout(ShutdownPolicy())
                )
            self._shutdown_loop()
            raise
        return self

    def launch_browser(self, timeout: float = HANG_GUARD_SECONDS) -> None:
        asyncio.run_coroutine_threadsafe(
            self.broker._start_browser(None), self.loop
        ).result(timeout)

    def stop_browser(self, timeout: float = HANG_GUARD_SECONDS) -> None:
        asyncio.run_coroutine_threadsafe(
            self.broker._stop_browser(None), self.loop
        ).result(timeout)

    def forget_session(self, workspace_id: str, timeout: float = 10.0) -> None:
        async def _forget() -> None:
            async with self.broker._tab_reclamation_turn(workspace_id):
                await self.broker._tabs.forget(workspace_id)
                self.broker._reader.forget(workspace_id)
                self.broker._drop_session_state(workspace_id)

        asyncio.run_coroutine_threadsafe(_forget(), self.loop).result(timeout)

    def check_health(self, timeout: float = 10.0) -> None:
        asyncio.run_coroutine_threadsafe(
            self.broker._driver.check_health(), self.loop
        ).result(timeout)

    def has_open_cooldowns(self, timeout: float = 10.0) -> bool:
        async def _check() -> bool:
            return bool(self.broker._pacing.open_cooldowns())

        return asyncio.run_coroutine_threadsafe(_check(), self.loop).result(timeout)

    def __exit__(self, *args: object) -> None:
        RunningBroker._entered.pop(id(self.broker), None)
        try:
            asyncio.run_coroutine_threadsafe(self.broker.close(), self.loop).result(
                _broker_close_timeout(ShutdownPolicy())
            )
        finally:
            self._shutdown_loop()


def receive_message(connection: socket.socket) -> dict[str, object]:
    prefix = connection.recv(_LENGTH_PREFIX.size)
    if len(prefix) != _LENGTH_PREFIX.size:
        raise RuntimeError("connection closed before the frame prefix")
    (length,) = _LENGTH_PREFIX.unpack(prefix)
    payload = bytearray()
    while len(payload) < length:
        chunk = connection.recv(length - len(payload))
        if not chunk:
            raise RuntimeError("connection closed before the frame payload")
        payload.extend(chunk)
    return decode_payload(bytes(payload))


def result_of(message: Mapping[str, object]) -> dict[str, object]:
    return cast("dict[str, object]", message["result"])


def error_of(message: Mapping[str, object]) -> dict[str, object]:
    return cast("dict[str, object]", message["error"])


def connect_command(
    socket_path: Path,
    *,
    session: str | None = None,
    timeout: float = HANG_GUARD_SECONDS,
) -> socket.socket:
    connection = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    try:
        connection.settimeout(timeout)
        connection.connect(str(socket_path))
        hello: dict[str, object] = {
            "type": "hello",
            "protocol": {"major": 1, "minors": [0]},
            "role": "command",
        }
        if session is not None:
            hello["session"] = session
        connection.sendall(encode_frame(hello))
        welcome = receive_message(connection)
        if welcome.get("type") != "welcome":
            raise RuntimeError(f"broker rejected command connection: {welcome!r}")
        return connection
    except BaseException:
        connection.close()
        raise


class ClockRefused(RuntimeError):
    def __init__(self, message: Mapping[str, object]) -> None:
        super().__init__(f"broker refused the clock role: {message!r}")
        self.message = message


def tell_clock(
    socket_path: Path, command: ClockCommand, *, timeout: float = HANG_GUARD_SECONDS
) -> ClockReading:
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.settimeout(timeout)
        connection.connect(str(socket_path))
        connection.sendall(
            encode_frame(
                {
                    "type": "hello",
                    "protocol": {"major": 1, "minors": [0]},
                    "role": "clock",
                }
            )
        )
        welcome = receive_message(connection)
        if welcome.get("type") != "welcome":
            raise ClockRefused(welcome)
        connection.sendall(encode_frame(clock_request("clock", command).to_message()))
        return ClockReading.parse(result_of(receive_message(connection)))


def send_command_request(
    connection: socket.socket,
    *,
    request_id: str,
    operation: str,
    arguments: Mapping[str, object],
    debug: bool = False,
) -> None:
    message: dict[str, object] = {
        "type": "request",
        "request_id": request_id,
        "operation": operation,
        "arguments": arguments,
    }
    if debug:
        message["debug"] = True
    connection.sendall(encode_frame(message))


def open_command_request(
    socket_path: Path,
    *,
    session: str | None = None,
    request_id: str,
    operation: str,
    arguments: Mapping[str, object],
    timeout: float = HANG_GUARD_SECONDS,
    debug: bool = False,
) -> socket.socket:
    connection = connect_command(socket_path, session=session, timeout=timeout)
    try:
        send_command_request(
            connection,
            request_id=request_id,
            operation=operation,
            arguments=arguments,
            debug=debug,
        )
        return connection
    except BaseException:
        connection.close()
        raise


def run_cli(
    root: Path,
    arguments: Sequence[str],
    *,
    session: str | None = None,
    start_new_session: bool = False,
    timeout: float = HANG_GUARD_SECONDS,
) -> subprocess.CompletedProcess[str]:
    environment = os.environ.copy()
    environment["BETAKE_SOCKET_PATH"] = str(root / "broker.sock")
    environment.pop("BETAKE_SESSION", None)
    if session is not None:
        environment["BETAKE_SESSION"] = session
    return subprocess.run(
        [project_cli(), *arguments],
        text=True,
        capture_output=True,
        env=environment,
        check=False,
        start_new_session=start_new_session,
        timeout=timeout,
    )


def bytes_under(root: Path, *, excluding: Iterable[Path] = ()) -> bytes:
    skipped = tuple(excluding)
    return b"".join(
        path.read_bytes()
        for path in sorted(root.rglob("*"))
        if path.is_file() and not any(path.is_relative_to(each) for each in skipped)
    )


def exported_logs(root: Path) -> bytes:
    exported = run_cli(root, ("logs", "export"))
    if exported.returncode != 0:
        raise RuntimeError(f"logs export failed: {exported.stderr}")
    return exported.stdout.encode()


def project_cli() -> Path:
    executable = Path(sys.executable).parent / "betake"
    if not executable.is_file():
        raise RuntimeError(f"the project's betake CLI is not at {executable}")
    return executable


def open_initial_tab(socket_path: Path, *, session: str | None = None) -> str:
    with open_command_request(
        socket_path,
        session=session,
        request_id=f"initial-tab-{session or 'default'}",
        operation="tab.list",
        arguments={},
    ) as connection:
        receive_message(connection)
        terminal = receive_message(connection)
    if terminal.get("status") != "succeeded":
        raise RuntimeError(f"initial tab was not opened: {terminal!r}")
    result = terminal["result"]
    assert isinstance(result, dict)
    tabs = result["tabs"]
    assert isinstance(tabs, list)
    return str(tabs[0]["tab_id"])


def main_text_waits(driver: FakeDriver) -> list[int]:
    return [
        cast("dict[str, int]", argument)["waitMs"]
        for _, script, argument in driver.script_calls
        if script == MAIN_TEXT_SCRIPT and cast("dict[str, int]", argument)["waitMs"] > 0
    ]
