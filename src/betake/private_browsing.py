from __future__ import annotations

import asyncio
import contextlib
import dataclasses
import itertools
import math
from collections.abc import Awaitable, Callable, Mapping, Sequence
from contextlib import AbstractAsyncContextManager, AbstractContextManager
from typing import TYPE_CHECKING, Protocol, TypeVar

from .deadlines import Deadline, DeadlineClock, DeadlineExpired, EventLoopClock
from .downloads import DownloadedFile
from .driver import (
    UNSET,
    Crop,
    DocumentChangedHandler,
    DownloadStartedHandler,
    DownloadWait,
    DriverBox,
    DriverDialog,
    DriverElementInspection,
    DriverGeometry,
    DriverInertness,
    DriverMedia,
    DriverMediaBody,
    DriverPageData,
    DriverPageLoad,
    DriverPageOpened,
    DriverPoint,
    DriverRenderedText,
    DriverScroll,
    DriverShownDocument,
    DriverShownFile,
    DriverTab,
    DriverView,
    ElementInspectionKind,
    ElementWaitState,
    EncodedCodec,
    EncodedHandler,
    EncodedProfile,
    FocusedField,
    ForwardedInput,
    FrameHandler,
    HistoryDirection,
    LaunchConfiguration,
    LoadState,
    NavigationHandler,
    ObservationLookupKind,
    PageClosedHandler,
    PageOpenedHandler,
    ScrollDirection,
    SemanticDriver,
    Unset,
    VisibleInputMarker,
    WindowRoom,
    WindowSize,
)
from .firefox_driver import FirefoxDriver, FirefoxDriverConfig, MachineSource
from .firefox_private import PrivateFirefoxDriver
from .protocol import ProtocolError
from .protocol.errors import BROWSER_CRASHED, BROWSER_UNAVAILABLE
from .registry import PRIVATE_BROWSER_IDLE_STOP_SECONDS
from .uploads import UploadFile

if TYPE_CHECKING:
    from .driver import DriverElementMatch, DriverPageSnapshot
    from .page_classifier import PageSignals

_Result = TypeVar("_Result")


@dataclasses.dataclass(frozen=True)
class SupervisionPolicy:
    probe_timeout: float = 5.0
    probe_attempts: int = 2
    probe_retry_pause: float = 0.5
    watchdog_interval: float = 15.0
    drain_timeout: float = 10.0
    initial_delay: float = 0.0
    backoff_base: float = 1.0
    backoff_factor: float = 2.0
    backoff_cap: float = 60.0
    stable_after: float = 60.0
    restart_hint: float = 5.0
    launch_failure_limit: int = 3

    def __post_init__(self) -> None:
        if self.probe_attempts < 1:
            raise ValueError("probe_attempts must be at least 1")
        if self.launch_failure_limit < 1:
            raise ValueError("launch_failure_limit must be at least 1")
        if self.backoff_factor < 1.0:
            raise ValueError("backoff_factor must be at least 1")
        for name in (
            "probe_timeout",
            "probe_retry_pause",
            "watchdog_interval",
            "drain_timeout",
            "initial_delay",
            "backoff_base",
            "backoff_cap",
            "stable_after",
            "restart_hint",
        ):
            value = getattr(self, name)
            if not math.isfinite(value) or value < 0:
                raise ValueError(f"{name} must be a non-negative finite number")

    def restart_delay(self, consecutive_failures: int) -> float:
        if consecutive_failures <= 1:
            return self.initial_delay
        exponent = consecutive_failures - 2
        try:
            delay = self.backoff_base * self.backoff_factor**exponent
        except OverflowError:
            return self.backoff_cap
        return min(self.backoff_cap, delay)

    def retry_hint_seconds(self, wait: float) -> int:
        return max(1, math.ceil(wait + self.restart_hint))

    def needs_user(self, consecutive_launch_failures: int) -> bool:
        return consecutive_launch_failures >= self.launch_failure_limit


class PrivateBrowser(SemanticDriver, Protocol):
    @property
    def running(self) -> bool: ...


def firefox_browsing(
    config: FirefoxDriverConfig,
    *,
    idle_stop_seconds: float = PRIVATE_BROWSER_IDLE_STOP_SECONDS,
    machine: MachineSource | None = None,
    clock: DeadlineClock | None = None,
) -> PrivateBrowsing:
    tab_numbers = itertools.count(1)
    return PrivateBrowsing(
        FirefoxDriver(config, tab_numbers=tab_numbers, machine=machine),
        PrivateFirefoxDriver(config, tab_numbers=tab_numbers, machine=machine),
        idle_stop_seconds=idle_stop_seconds,
        clock=clock,
    )


class PrivateBrowsing:
    def __init__(
        self,
        main: SemanticDriver,
        private: PrivateBrowser,
        *,
        idle_stop_seconds: float = PRIVATE_BROWSER_IDLE_STOP_SECONDS,
        supervision: SupervisionPolicy | None = None,
        clock: DeadlineClock | None = None,
    ) -> None:
        self._main = main
        self._private = private
        self._idle_stop_seconds = idle_stop_seconds
        self._supervision = (
            supervision if supervision is not None else SupervisionPolicy()
        )
        self._clock = clock if clock is not None else EventLoopClock()
        self._private_ids: set[str] = set()
        self._opening = 0
        self._lock = asyncio.Lock()
        self._idle_since = 0.0
        self._failures = 0
        self._next_start_at = 0.0
        self._idle_task: asyncio.Task[None] | None = None
        self._watchdog_task: asyncio.Task[None] | None = None
        self._probe_task: asyncio.Task[None] | None = None
        self._retire_task: asyncio.Task[None] | None = None
        self._page_opened: PageOpenedHandler | None = None
        self._page_closed: PageClosedHandler | None = None
        main.set_page_opened_handler(self._main_page_opened)
        private.set_page_opened_handler(self._private_page_opened)
        main.set_page_closed_handler(self._main_page_closed)
        private.set_page_closed_handler(self._private_page_closed)

    def is_private(self, tab_id: str) -> bool:
        return tab_id in self._private_ids

    def private_tab_ids(self) -> frozenset[str]:
        return frozenset(self._private_ids)

    def set_page_opened_handler(self, handler: PageOpenedHandler) -> None:
        self._page_opened = handler

    def set_document_changed_handler(self, handler: DocumentChangedHandler) -> None:
        self._main.set_document_changed_handler(handler)
        self._private.set_document_changed_handler(handler)

    def set_navigation_handler(self, handler: NavigationHandler) -> None:
        self._main.set_navigation_handler(handler)
        self._private.set_navigation_handler(handler)

    def set_page_closed_handler(self, handler: PageClosedHandler) -> None:
        self._page_closed = handler

    async def _main_page_opened(self, event: DriverPageOpened) -> None:
        if self._page_opened is not None:
            await self._page_opened(event)

    async def _private_page_opened(self, event: DriverPageOpened) -> None:
        self._private_ids.add(event.tab.tab_id)
        if self._page_opened is not None:
            await self._page_opened(dataclasses.replace(event, private=True))

    def _main_page_closed(self, tab_id: str) -> None:
        if self._page_closed is not None:
            self._page_closed(tab_id)

    def _private_page_closed(self, tab_id: str) -> None:
        self._private_ids.discard(tab_id)
        if self._page_closed is not None:
            self._page_closed(tab_id)
        if not self._private.running:
            self._retire_soon()
        else:
            self._note_private_closed()

    def launch_configuration(self) -> LaunchConfiguration | None:
        return self._main.launch_configuration()

    def page_load_tab_ids(self) -> tuple[str, ...]:
        return tuple(
            dict.fromkeys(
                (*self._main.page_load_tab_ids(), *self._private.page_load_tab_ids())
            )
        )

    def take_page_loads(self, tab_id: str) -> tuple[DriverPageLoad, ...]:
        return (
            *self._main.take_page_loads(tab_id),
            *self._private.take_page_loads(tab_id),
        )

    def take_dialogs(self, tab_id: str) -> tuple[DriverDialog, ...]:
        return (*self._main.take_dialogs(tab_id), *self._private.take_dialogs(tab_id))

    def take_unanswered_file_chooser(self, tab_id: str) -> bool:
        main = self._main.take_unanswered_file_chooser(tab_id)
        return self._private.take_unanswered_file_chooser(tab_id) or main

    def take_external_app_requests(self, tab_id: str) -> tuple[str, ...]:
        main = self._main.take_external_app_requests(tab_id)
        private = self._private.take_external_app_requests(tab_id)
        return tuple(dict.fromkeys((*main, *private)))

    def take_print_request(self, tab_id: str) -> bool:
        main = self._main.take_print_request(tab_id)
        return self._private.take_print_request(tab_id) or main

    def holding_dialogs(self, tab_id: str) -> AbstractContextManager[None]:
        return self._driver(tab_id).holding_dialogs(tab_id)

    def requests_in_flight(self, tab_id: str, *, started_within_ms: int) -> int:
        return self._driver(tab_id).requests_in_flight(
            tab_id, started_within_ms=started_within_ms
        )

    def open_dialog(self, tab_id: str) -> DriverDialog | None:
        return self._driver(tab_id).open_dialog(tab_id)

    async def start(self) -> None:
        await self._main.start()

    async def stop(self) -> None:
        main, _ = await asyncio.gather(
            self._main.stop(), self._stop_private(), return_exceptions=True
        )
        if isinstance(main, BaseException):
            raise main

    async def recover(self) -> None:
        main, _ = await asyncio.gather(
            self._main.recover(), self._stop_private(), return_exceptions=True
        )
        if isinstance(main, BaseException):
            raise main

    async def check_health(self) -> None:
        await self._main.check_health()

    async def create_tab(
        self,
        url: str | None = None,
        *,
        tab_id: str | None = None,
        jar: str | None = None,
    ) -> DriverTab:
        if jar is None:
            return await self._main.create_tab(url, tab_id=tab_id)
        async with self._lock:
            await self._ensure_private_started()
            self._opening += 1
        try:
            tab = await self._run_private(
                lambda driver: driver.create_tab(url, tab_id=tab_id, jar=jar)
            )
            self._private_ids.add(tab.tab_id)
            return tab
        finally:
            self._opening -= 1
            self._note_private_closed()

    async def close_tab(self, tab_id: str) -> None:
        if tab_id not in self._private_ids:
            await self._main.close_tab(tab_id)
            return
        try:
            await self._run_private(lambda driver: driver.close_tab(tab_id))
        finally:
            self._private_ids.discard(tab_id)
            self._note_private_closed()

    def stream_tab(
        self, tab_id: str, on_frame: FrameHandler
    ) -> AbstractAsyncContextManager[None]:
        return self._driver(tab_id).stream_tab(tab_id, on_frame)

    def stream_encoded(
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
    ) -> AbstractAsyncContextManager[None]:
        return self._driver(tab_id).stream_encoded(
            tab_id,
            on_message,
            codec=codec,
            stills=stills,
            profile=profile,
            bitrate=bitrate,
            max_fps=max_fps,
            width=width,
            height=height,
        )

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
        return await self._run(
            tab_id,
            lambda driver: driver.stream_control(
                tab_id,
                bitrate=bitrate,
                max_fps=max_fps,
                width=width,
                height=height,
                crop=crop,
                keyframe=keyframe,
            ),
        )

    async def forward_input(self, tab_id: str, event: ForwardedInput) -> None:
        return await self._run(
            tab_id, lambda driver: driver.forward_input(tab_id, event)
        )

    async def focused_field(self, tab_id: str) -> FocusedField:
        return await self._run(tab_id, lambda driver: driver.focused_field(tab_id))

    async def window_room(self, tab_id: str) -> WindowRoom | None:
        return await self._run(tab_id, lambda driver: driver.window_room(tab_id))

    async def size_window(self, tab_id: str, size: WindowSize | None) -> None:
        return await self._run(tab_id, lambda driver: driver.size_window(tab_id, size))

    def _driver(self, tab_id: str) -> SemanticDriver:
        return self._private if tab_id in self._private_ids else self._main

    async def _run(
        self, tab_id: str, call: Callable[[SemanticDriver], Awaitable[_Result]]
    ) -> _Result:
        if tab_id not in self._private_ids:
            return await call(self._main)
        return await self._run_private(call)

    async def _run_private(
        self, call: Callable[[SemanticDriver], Awaitable[_Result]]
    ) -> _Result:
        try:
            return await call(self._private)
        except ProtocolError as error:
            if error.code == BROWSER_CRASHED:
                self._probe_soon()
            raise

    async def _ensure_private_started(self) -> None:
        if self._private.running:
            return
        now = self._clock.time()
        if now < self._next_start_at:
            seconds = self._supervision.retry_hint_seconds(self._next_start_at - now)
            raise ProtocolError(
                BROWSER_UNAVAILABLE,
                f"the private browser failed to start; retry in about {seconds} seconds",
            )
        try:
            await self._private.start()
        except BaseException:
            self._note_private_failure()
            with contextlib.suppress(Exception):
                await self._private.stop()
            raise
        self._watchdog_task = asyncio.create_task(
            self._watch_private(), name="private-browser-watchdog"
        )

    def _note_private_failure(self) -> None:
        self._failures += 1
        self._next_start_at = self._clock.time() + self._supervision.restart_delay(
            self._failures
        )

    def _note_private_closed(self) -> None:
        if self._private_ids or self._opening or not self._private.running:
            return
        self._idle_since = self._clock.time()
        if self._idle_task is None or self._idle_task.done():
            self._idle_task = asyncio.create_task(
                self._stop_when_idle(), name="private-browser-idle-stop"
            )

    def _private_is_idle(self) -> bool:
        return not self._private_ids and not self._opening

    async def _stop_when_idle(self) -> None:
        while True:
            await self._clock.sleep_until(self._idle_since + self._idle_stop_seconds)
            async with self._lock:
                if not self._private_is_idle() or not self._private.running:
                    return
                if self._clock.time() >= self._idle_since + self._idle_stop_seconds:
                    self._failures = 0
                    await self._stop_private_locked()
                    return

    async def _watch_private(self) -> None:
        policy = self._supervision
        while True:
            await self._clock.sleep_until(self._clock.time() + policy.watchdog_interval)
            if not await self._private_is_healthy():
                await self._retire_private()
                return

    async def _private_is_healthy(self) -> bool:
        policy = self._supervision
        timeout_ms = max(1, round(policy.probe_timeout * 1000))
        for attempt in range(policy.probe_attempts):
            if attempt:
                await self._clock.sleep_until(
                    self._clock.time() + policy.probe_retry_pause
                )
            try:
                await Deadline(self._clock, timeout_ms).run(
                    self._private.check_health()
                )
            except DeadlineExpired:
                continue
            except asyncio.CancelledError:
                raise
            except Exception:  # noqa: BLE001
                return False
            return True
        return False

    def _probe_soon(self) -> None:
        if self._probe_task is not None and not self._probe_task.done():
            return
        self._probe_task = asyncio.create_task(
            self._probe_private(), name="private-browser-probe"
        )

    async def _probe_private(self) -> None:
        if not await self._private_is_healthy():
            await self._retire_private()

    def _retire_soon(self) -> None:
        if self._retire_task is not None and not self._retire_task.done():
            return
        self._retire_task = asyncio.create_task(
            self._retire_private(), name="private-browser-retire"
        )

    async def _retire_private(self) -> None:
        async with self._lock:
            lost = tuple(self._private_ids)
            self._private_ids.clear()
            for tab_id in lost:
                if self._page_closed is not None:
                    self._page_closed(tab_id)
            self._note_private_failure()
            with contextlib.suppress(Exception):
                await self._stop_private_locked()

    async def _stop_private(self) -> None:
        async with self._lock:
            self._private_ids.clear()
            await self._stop_private_locked()

    async def _stop_private_locked(self) -> None:
        current = asyncio.current_task()
        tasks = tuple(
            task
            for task in (
                self._idle_task,
                self._watchdog_task,
                self._probe_task,
                self._retire_task,
            )
            if task is not None and task is not current and not task.done()
        )
        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)
        await self._private.stop()

    async def capture(
        self, tab_id: str, *, target: object | None = None
    ) -> DriverPageSnapshot:
        return await self._run(
            tab_id, lambda driver: driver.capture(tab_id, target=target)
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
        return await self._run(
            tab_id,
            lambda driver: driver.find(tab_id, kind, query, name=name, limit=limit),
        )

    async def resolve_url(self, tab_id: str, *, target: object) -> str | None:
        return await self._run(
            tab_id, lambda driver: driver.resolve_url(tab_id, target=target)
        )

    async def read_page_signals(self, tab_id: str, load: DriverPageLoad) -> PageSignals:
        return await self._run(
            tab_id, lambda driver: driver.read_page_signals(tab_id, load)
        )

    async def read_current_page_signals(self, tab_id: str) -> PageSignals:
        return await self._run(
            tab_id, lambda driver: driver.read_current_page_signals(tab_id)
        )

    async def click_challenge_checkbox(self, tab_id: str) -> bool:
        return await self._run(
            tab_id, lambda driver: driver.click_challenge_checkbox(tab_id)
        )

    async def answer_dialog(
        self, tab_id: str, *, accept: bool, text: str | None = None
    ) -> None:
        return await self._run(
            tab_id,
            lambda driver: driver.answer_dialog(tab_id, accept=accept, text=text),
        )

    async def take_downloads(
        self, tab_id: str, *, timeout_ms: int
    ) -> tuple[DownloadedFile, ...]:
        return await self._run(
            tab_id, lambda driver: driver.take_downloads(tab_id, timeout_ms=timeout_ms)
        )

    async def await_download(
        self, tab_id: str, *, since_ms: int, timeout_ms: int
    ) -> DownloadWait:
        return await self._run(
            tab_id,
            lambda driver: driver.await_download(
                tab_id, since_ms=since_ms, timeout_ms=timeout_ms
            ),
        )

    def set_download_started_handler(self, handler: DownloadStartedHandler) -> None:
        self._main.set_download_started_handler(handler)
        self._private.set_download_started_handler(handler)

    async def settle(self, tab_id: str, *, quiet_ms: int, timeout_ms: int) -> None:
        return await self._run(
            tab_id,
            lambda driver: driver.settle(
                tab_id, quiet_ms=quiet_ms, timeout_ms=timeout_ms
            ),
        )

    async def navigate(
        self, tab_id: str, url: str, *, wait_until: LoadState
    ) -> DriverTab:
        return await self._run(
            tab_id, lambda driver: driver.navigate(tab_id, url, wait_until=wait_until)
        )

    async def traverse_history(
        self,
        tab_id: str,
        direction: HistoryDirection,
        *,
        wait_until: LoadState,
    ) -> DriverTab:
        return await self._run(
            tab_id,
            lambda driver: driver.traverse_history(
                tab_id, direction, wait_until=wait_until
            ),
        )

    async def reload(self, tab_id: str, *, wait_until: LoadState) -> DriverTab:
        return await self._run(
            tab_id, lambda driver: driver.reload(tab_id, wait_until=wait_until)
        )

    async def get_url(self, tab_id: str) -> str:
        return await self._run(tab_id, lambda driver: driver.get_url(tab_id))

    async def get_title(self, tab_id: str) -> str:
        return await self._run(tab_id, lambda driver: driver.get_title(tab_id))

    async def wait_for_element(
        self,
        tab_id: str,
        *,
        target: object,
        state: ElementWaitState,
        timeout_ms: int,
    ) -> None:
        return await self._run(
            tab_id,
            lambda driver: driver.wait_for_element(
                tab_id, target=target, state=state, timeout_ms=timeout_ms
            ),
        )

    async def wait_for_url(
        self, tab_id: str, url_glob: str, *, timeout_ms: int
    ) -> None:
        return await self._run(
            tab_id,
            lambda driver: driver.wait_for_url(tab_id, url_glob, timeout_ms=timeout_ms),
        )

    async def wait_for_text(self, tab_id: str, text: str, *, timeout_ms: int) -> None:
        return await self._run(
            tab_id,
            lambda driver: driver.wait_for_text(tab_id, text, timeout_ms=timeout_ms),
        )

    async def read_rendered_text(
        self,
        tab_id: str,
        *,
        target: object | None = None,
        controls: Sequence[object] = (),
        media: Sequence[object] = (),
    ) -> DriverRenderedText:
        return await self._run(
            tab_id,
            lambda driver: driver.read_rendered_text(
                tab_id, target=target, controls=controls, media=media
            ),
        )

    async def run_page_script(
        self, tab_id: str, script: str, argument: object | None = None
    ) -> object:
        return await self._run(
            tab_id, lambda driver: driver.run_page_script(tab_id, script, argument)
        )

    async def page_data(self, tab_id: str) -> DriverPageData:
        return await self._run(tab_id, lambda driver: driver.page_data(tab_id))

    async def find_media(self, tab_id: str, *, target: object) -> DriverMedia:
        return await self._run(
            tab_id, lambda driver: driver.find_media(tab_id, target=target)
        )

    async def received_media(self, tab_id: str, url: str) -> DriverMediaBody | None:
        return await self._run(
            tab_id, lambda driver: driver.received_media(tab_id, url)
        )

    async def request_media(self, tab_id: str, url: str) -> DriverMediaBody:
        return await self._run(tab_id, lambda driver: driver.request_media(tab_id, url))

    async def shown_document(self, tab_id: str) -> DriverShownDocument:
        return await self._run(tab_id, lambda driver: driver.shown_document(tab_id))

    async def shown_file(self, tab_id: str) -> DriverShownFile | None:
        return await self._run(tab_id, lambda driver: driver.shown_file(tab_id))

    async def capture_view(
        self,
        tab_id: str,
        *,
        target: object | None = None,
        marks: Sequence[object] = (),
        media: Sequence[object] = (),
        region: DriverBox | None = None,
    ) -> DriverView:
        return await self._run(
            tab_id,
            lambda driver: driver.capture_view(
                tab_id, target=target, marks=marks, media=media, region=region
            ),
        )

    async def inspect_element(
        self,
        tab_id: str,
        *,
        target: object,
        kind: ElementInspectionKind,
        attribute_name: str | None = None,
    ) -> DriverElementInspection:
        return await self._run(
            tab_id,
            lambda driver: driver.inspect_element(
                tab_id, target=target, kind=kind, attribute_name=attribute_name
            ),
        )

    async def inertness(
        self, tab_id: str, *, dialogs: Sequence[object] = ()
    ) -> DriverInertness:
        return await self._run(
            tab_id, lambda driver: driver.inertness(tab_id, dialogs=dialogs)
        )

    async def consent_handler_busy(self, tab_id: str) -> bool:
        return await self._run(
            tab_id, lambda driver: driver.consent_handler_busy(tab_id)
        )

    async def behind_dialog(
        self, tab_id: str, dialog: object, targets: Sequence[object]
    ) -> tuple[bool, ...]:
        return await self._run(
            tab_id, lambda driver: driver.behind_dialog(tab_id, dialog, targets)
        )

    async def same_elements(
        self, tab_id: str, known: Sequence[object], found: Sequence[object]
    ) -> tuple[int | None, ...]:
        return await self._run(
            tab_id, lambda driver: driver.same_elements(tab_id, known, found)
        )

    async def row_texts(
        self, tab_id: str, targets: Sequence[object]
    ) -> tuple[str | None, ...]:
        return await self._run(tab_id, lambda driver: driver.row_texts(tab_id, targets))

    async def geometry(
        self, tab_id: str, targets: Sequence[object], *, shown: bool = False
    ) -> DriverGeometry:
        return await self._run(
            tab_id, lambda driver: driver.geometry(tab_id, targets, shown=shown)
        )

    async def finish_animations(
        self, tab_id: str, around: object, *, margin_px: int, timeout_ms: int
    ) -> bool:
        return await self._run(
            tab_id,
            lambda driver: driver.finish_animations(
                tab_id, around, margin_px=margin_px, timeout_ms=timeout_ms
            ),
        )

    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
        point: DriverPoint | None = None,
    ) -> None:
        return await self._run(
            tab_id,
            lambda driver: driver.click(
                tab_id,
                target=target,
                mark_visible_input=mark_visible_input,
                point=point,
            ),
        )

    async def click_at(
        self,
        tab_id: str,
        point: DriverPoint,
        *,
        scroll: DriverPoint,
        mark_visible_input: VisibleInputMarker,
        watch: DriverBox | None = None,
    ) -> bytes | None:
        return await self._run(
            tab_id,
            lambda driver: driver.click_at(
                tab_id,
                point,
                scroll=scroll,
                mark_visible_input=mark_visible_input,
                watch=watch,
            ),
        )

    async def capture_pixels(self, tab_id: str, box: DriverBox) -> bytes | None:
        return await self._run(
            tab_id, lambda driver: driver.capture_pixels(tab_id, box)
        )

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
        return await self._run(
            tab_id,
            lambda driver: driver.drag_at(
                tab_id,
                start,
                end,
                scroll=scroll,
                mark_visible_input=mark_visible_input,
                hold=hold,
            ),
        )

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
        return await self._run(
            tab_id,
            lambda driver: driver.drag(
                tab_id,
                target=target,
                mark_visible_input=mark_visible_input,
                source_point=source_point,
                destination=destination,
                destination_point=destination_point,
                offset=offset,
                hold=hold,
            ),
        )

    def held_pointer(self, tab_id: str) -> DriverPoint | None:
        return self._driver(tab_id).held_pointer(tab_id)

    async def drag_held(
        self,
        tab_id: str,
        end: DriverPoint,
        *,
        scroll: DriverPoint | None,
        mark_visible_input: VisibleInputMarker,
        hold: bool = False,
    ) -> None:
        return await self._run(
            tab_id,
            lambda driver: driver.drag_held(
                tab_id,
                end,
                scroll=scroll,
                mark_visible_input=mark_visible_input,
                hold=hold,
            ),
        )

    async def release_drag(
        self,
        tab_id: str,
        *,
        mark_visible_input: VisibleInputMarker,
        watch: DriverBox | None = None,
    ) -> bytes | None:
        return await self._run(
            tab_id,
            lambda driver: driver.release_drag(
                tab_id, mark_visible_input=mark_visible_input, watch=watch
            ),
        )

    async def hover(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        return await self._run(
            tab_id,
            lambda driver: driver.hover(
                tab_id, target=target, mark_visible_input=mark_visible_input
            ),
        )

    async def check(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        return await self._run(
            tab_id,
            lambda driver: driver.check(
                tab_id, target=target, mark_visible_input=mark_visible_input
            ),
        )

    async def uncheck(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        return await self._run(
            tab_id,
            lambda driver: driver.uncheck(
                tab_id, target=target, mark_visible_input=mark_visible_input
            ),
        )

    async def fill(
        self,
        tab_id: str,
        text: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> object | None:
        return await self._run(
            tab_id,
            lambda driver: driver.fill(
                tab_id, text, target=target, mark_visible_input=mark_visible_input
            ),
        )

    async def type_text(
        self,
        tab_id: str,
        text: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> object | None:
        return await self._run(
            tab_id,
            lambda driver: driver.type_text(
                tab_id, text, target=target, mark_visible_input=mark_visible_input
            ),
        )

    async def press(
        self,
        tab_id: str,
        key: str,
        *,
        target: object | None,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        return await self._run(
            tab_id,
            lambda driver: driver.press(
                tab_id, key, target=target, mark_visible_input=mark_visible_input
            ),
        )

    async def select(
        self,
        tab_id: str,
        value: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        return await self._run(
            tab_id,
            lambda driver: driver.select(
                tab_id, value, target=target, mark_visible_input=mark_visible_input
            ),
        )

    async def upload(
        self,
        tab_id: str,
        file: UploadFile,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        return await self._run(
            tab_id,
            lambda driver: driver.upload(
                tab_id, file, target=target, mark_visible_input=mark_visible_input
            ),
        )

    async def scroll(
        self,
        tab_id: str,
        direction: ScrollDirection,
        pixels: int,
        *,
        target: object | None = None,
        mark_visible_input: VisibleInputMarker,
    ) -> DriverScroll | None:
        return await self._run(
            tab_id,
            lambda driver: driver.scroll(
                tab_id,
                direction,
                pixels,
                target=target,
                mark_visible_input=mark_visible_input,
            ),
        )
