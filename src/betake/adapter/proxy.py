from __future__ import annotations

import asyncio
import contextlib
import dataclasses
import sys
import weakref
from collections import deque
from collections.abc import (
    AsyncIterator,
    Awaitable,
    Callable,
    Iterator,
    Mapping,
    Sequence,
)
from contextlib import AbstractAsyncContextManager, AbstractContextManager
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Final, Protocol, cast

from ..deadlines import current_engine_deadline, engine_deadline_paused
from ..downloads import DownloadedFile
from ..driver import (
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
    Unset,
    VisibleInputMarker,
    WindowRoom,
    WindowSize,
)
from ..firefox_channel import channel_lost
from ..launch_failures import (
    LaunchCheckError,
    LaunchFailureCause,
    classify_launch_failure,
)
from ..machine_identity import MachineIdentity, MachineIdentityError
from ..machine_setup import SetupReport
from ..page_activity import (
    MAX_EXTERNAL_APP_SCHEMES_PER_TAB,
    MAX_PENDING_DIALOGS_PER_TAB,
    RequestsInFlight,
)
from ..page_loads import MAX_PENDING_LOADS_PER_TAB
from ..protocol import ProtocolError, ProtocolViolation
from ..protocol.errors import BROWSER_CRASHED, NOT_FOUND, UNSUPPORTED_OPERATION
from ..uploads import UploadFile
from .bindings import PYTHON_BINDINGS, ElementTarget, TokenBinding
from .codec import (
    INVALID_MESSAGE,
    AdapterCodec,
    AdapterMessage,
    Cancel,
    Event,
    Hello,
    Refused,
    Request,
    Result,
    Violation,
    Welcome,
)
from .framing import AdapterFrameDecoder
from .schema import SERIAL_INPUT, Schema, load_schema

if TYPE_CHECKING:
    from ..driver import DriverElementMatch, DriverPageSnapshot
    from ..page_classifier import PageSignals

HANDSHAKE_TIMEOUT_SECONDS: Final = 30.0
CANCEL_TIMEOUT_SECONDS: Final = 10.0
CORE: Final = "core"
PRIVATE_JARS: Final = "private_jars"
NOT_RUNNING: Final = "the browser is not running"
ADAPTER_BROKE_PROTOCOL: Final = "the browser adapter broke the protocol"
TAB_NOT_FOUND: Final = "tab was not found"
CANCEL_UNANSWERED: Final = "the adapter sent no result for a cancelled request in time"
NO_PRIVATE_TABS: Final = "the browser adapter does not support private tabs"


class AdapterReceiver(Protocol):
    def received(self, data: bytes) -> None: ...

    def lost(self) -> None: ...


class AdapterLink(Protocol):
    def write(self, data: bytes) -> None: ...

    def flush(self) -> None: ...

    async def close(self) -> None: ...


type AdapterLauncher = Callable[[AdapterReceiver], Awaitable[AdapterLink]]
type MachineReportSink = Callable[[SetupReport], None]


@dataclass
class _Pending:
    operation: str
    result: asyncio.Future[object]
    mark_visible_input: VisibleInputMarker | None = None


@dataclass
class _Connection:
    link: AdapterLink | None = None
    decoder: AdapterFrameDecoder = field(default_factory=AdapterFrameDecoder)
    welcome: asyncio.Future[Welcome] | None = None
    pending: dict[int, _Pending] = field(default_factory=dict)
    streams: dict[int, Callable[[object], None]] = field(default_factory=dict)
    capabilities: frozenset[str] | None = None
    alive: bool = True
    next_id: int = 1
    written_since_sync: bool = False


def setup_report(fields: Mapping[str, object]) -> SetupReport:
    previous = fields["previous"]
    try:
        return SetupReport(
            None if previous is None else _identity(previous),
            _identity(fields["identity"]),
            cast("bool", fields["built_in_display"]),
        )
    except MachineIdentityError as error:
        raise ProtocolViolation(
            INVALID_MESSAGE, f"the machine report holds no machine identity: {error}"
        ) from error


def _identity(record: object) -> MachineIdentity:
    if not isinstance(record, Mapping):
        raise MachineIdentityError("the stored identity is malformed")
    return MachineIdentity.from_record(cast("Mapping[str, object]", record))


class AdapterProxy:
    def __init__(
        self,
        launcher: AdapterLauncher,
        *,
        on_machine_report: MachineReportSink | None = None,
        schema: Schema | None = None,
    ) -> None:
        self._schema = load_schema() if schema is None else schema
        targets: weakref.WeakValueDictionary[str, ElementTarget] = (
            weakref.WeakValueDictionary()
        )

        def interned(token: str) -> object:
            target = targets.get(token)
            if target is None:
                target = targets[token] = ElementTarget(token)
            return target

        element = cast("TokenBinding", PYTHON_BINDINGS["ElementTarget"])
        self._codec = AdapterCodec(
            self._schema,
            {
                **PYTHON_BINDINGS,
                "ElementTarget": TokenBinding(element.to_token, interned),
            },
        )
        self._launcher = launcher
        self._on_machine_report = on_machine_report
        self._connection: _Connection | None = None
        self._connecting: asyncio.Lock | None = None
        self._welcome: Welcome | None = None
        self._input_locks: dict[bool, asyncio.Lock] = {}
        self._tabs: set[str] = set()
        self._private_tabs: set[str] = set()
        self._configuration: LaunchConfiguration | None = None
        self._page_loads: dict[str, deque[DriverPageLoad]] = {}
        self._dialogs: dict[str, deque[DriverDialog]] = {}
        self._open_dialogs: dict[str, DriverDialog] = {}
        self._file_choosers: set[str] = set()
        self._external_apps: dict[str, list[str]] = {}
        self._prints: set[str] = set()
        self._held_pointers: dict[str, DriverPoint] = {}
        self._requests = RequestsInFlight()
        self._opened_reports: dict[str, str | None] = {}
        self._report_tasks: set[asyncio.Task[None]] = set()
        self._opening: set[asyncio.Task[None]] = set()
        self._page_opened_handler: PageOpenedHandler | None = None
        self._document_changed_handler: DocumentChangedHandler | None = None
        self._navigation_handler: NavigationHandler | None = None
        self._page_closed_handler: PageClosedHandler | None = None
        self._download_started_handler: DownloadStartedHandler | None = None

    @property
    def welcome(self) -> Welcome | None:
        return self._welcome

    @property
    def synced(self) -> bool:
        connection = self._connection
        return (
            connection is None
            or not connection.alive
            or not connection.written_since_sync
        )

    async def sync(self) -> None:
        connection = self._live()
        if connection is None or not connection.written_since_sync:
            return
        welcome = connection.welcome
        if welcome is not None and not welcome.done():
            with contextlib.suppress(Exception):
                await asyncio.shield(welcome)
            if not connection.alive:
                return
        connection.written_since_sync = False
        with contextlib.suppress(ProtocolError):
            await self._call("sync", {}, deadline=False)

    async def aclose(self) -> None:
        await self._cancel_opened_reports()
        connection = self._connection
        if connection is not None and connection.link is not None:
            await connection.link.close()
        self._connection = None

    def _receive(self, connection: _Connection, data: bytes) -> None:
        try:
            for raw in connection.decoder.feed(data):
                operations = {
                    request_id: pending.operation
                    for request_id, pending in connection.pending.items()
                }
                self._handle(connection, self._codec.decode(raw, operations))
                if not connection.alive:
                    return
        except ProtocolViolation as violation:
            self._break(connection, f"{violation.reason}: {violation.detail}")

    def _handle(self, connection: _Connection, message: AdapterMessage) -> None:
        welcome = connection.welcome
        if welcome is not None and not welcome.done():
            if isinstance(message, Welcome):
                unoffered = self._unoffered(message)
                if unoffered is None:
                    connection.capabilities = frozenset(message.capabilities)
                    welcome.set_result(message)
                else:
                    welcome.set_exception(
                        LaunchCheckError(
                            LaunchFailureCause.DRIVER_PROTOCOL_INCOMPATIBLE, unoffered
                        )
                    )
                    self._break(connection, unoffered)
            elif isinstance(message, Refused):
                welcome.set_exception(
                    LaunchCheckError(
                        LaunchFailureCause.DRIVER_PROTOCOL_INCOMPATIBLE, message.detail
                    )
                )
            else:
                self._break(connection, "the adapter did not answer hello with welcome")
            return
        if isinstance(message, Result):
            pending = connection.pending.pop(message.request_id)
            if pending.result.done():
                return
            if message.error is not None:
                pending.result.set_exception(message.error)
            else:
                pending.result.set_result(message.value)
            return
        if isinstance(message, Event):
            self._on_event(connection, message)
            return
        if isinstance(message, Violation):
            self._break(connection, f"{message.reason}: {message.detail}")
            return
        self._break(connection, "the adapter sent a message only a broker sends")

    def _unoffered(self, welcome: Welcome) -> str | None:
        if (
            welcome.major != self._schema.major
            or welcome.minor not in self._schema.minors
        ):
            return (
                f"the adapter chose version {welcome.major}.{welcome.minor},"
                " which the broker did not offer"
            )
        if CORE not in welcome.capabilities:
            return f"the adapter did not declare {CORE}"
        return None

    def _break(self, connection: _Connection, detail: str) -> None:
        print(f"betake: {ADAPTER_BROKE_PROTOCOL}: {detail}", file=sys.stderr)
        self._lose(connection, ProtocolError(BROWSER_CRASHED, ADAPTER_BROKE_PROTOCOL))
        link = connection.link
        if link is not None:
            task = asyncio.get_running_loop().create_task(link.close())
            self._report_tasks_add(task)

    def _lose(self, connection: _Connection, error: BaseException) -> None:
        if not connection.alive:
            return
        connection.alive = False
        welcome = connection.welcome
        if welcome is not None and not welcome.done():
            welcome.set_exception(
                LaunchCheckError(
                    LaunchFailureCause.CHANNEL_REFUSED,
                    "the browser adapter exited before its welcome",
                )
            )
        for pending in connection.pending.values():
            if not pending.result.done():
                pending.result.set_exception(error)
        connection.pending.clear()
        connection.streams.clear()
        if connection is self._connection:
            for task in self._opening:
                task.cancel()
            self._opened_reports.clear()
            self._reset()

    def _report_tasks_add(self, task: asyncio.Task[None]) -> None:
        self._report_tasks.add(task)
        task.add_done_callback(self._report_tasks.discard)

    def _on_event(self, connection: _Connection, event: Event) -> None:
        data = event.data
        name = event.name
        tab_id = cast("str", data.get("tab_id", ""))
        if name == "launch_configuration":
            self._configuration = cast(
                "LaunchConfiguration | None", data["configuration"]
            )
        elif name == "machine_report":
            report = setup_report(cast("Mapping[str, object]", data["report"]))
            if self._on_machine_report is not None:
                self._on_machine_report(report)
        elif name == "page_opened":
            self._page_opened(cast("DriverPageOpened", data["opened"]))
        elif name == "tab_navigated":
            url = cast("str", data["url"])
            if tab_id in self._opened_reports:
                self._opened_reports[tab_id] = url
            if self._navigation_handler is not None:
                self._navigation_handler(tab_id, url)
        elif name == "document_changed":
            if self._document_changed_handler is not None:
                self._document_changed_handler(tab_id)
        elif name == "page_closed":
            self._forget(tab_id)
            if self._page_closed_handler is not None:
                self._page_closed_handler(tab_id)
        elif name == "page_loaded":
            self._page_loads.setdefault(
                tab_id, deque(maxlen=MAX_PENDING_LOADS_PER_TAB)
            ).append(cast("DriverPageLoad", data["load"]))
        elif name == "network_request_started":
            self._requests.started(tab_id, data["request"])
        elif name == "network_request_ended":
            self._requests.ended(tab_id, data["request"])
        elif name == "input_visible":
            pending = connection.pending.get(cast("int", data["request_id"]))
            if pending is not None and pending.mark_visible_input is not None:
                pending.mark_visible_input()
        elif name == "pointer_held":
            point = cast("DriverPoint | None", data["point"])
            if point is None:
                self._held_pointers.pop(tab_id, None)
            else:
                self._held_pointers[tab_id] = point
        elif name == "dialog_opened":
            dialog = cast("DriverDialog", data["dialog"])
            if data["held"]:
                self._open_dialogs[tab_id] = dialog
            else:
                self._dialogs.setdefault(
                    tab_id, deque(maxlen=MAX_PENDING_DIALOGS_PER_TAB)
                ).append(dialog)
        elif name == "dialog_closed":
            self._open_dialogs.pop(tab_id, None)
        elif name == "download_started":
            if self._download_started_handler is not None:
                self._download_started_handler(tab_id)
        elif name == "file_chooser_opened":
            self._file_choosers.add(tab_id)
        elif name == "external_app_requested":
            scheme = cast("str", data["scheme"])
            schemes = self._external_apps.setdefault(tab_id, [])
            if (
                scheme not in schemes
                and len(schemes) < MAX_EXTERNAL_APP_SCHEMES_PER_TAB
            ):
                schemes.append(scheme)
        elif name == "print_requested":
            self._prints.add(tab_id)
        elif name in ("stream_frame", "stream_encoded"):
            deliver = connection.streams.get(cast("int", data["stream"]))
            if deliver is not None:
                deliver(data["frame" if name == "stream_frame" else "message"])
        elif name == "stream_ended":
            connection.streams.pop(cast("int", data["stream"]), None)

    def _page_opened(self, opened: DriverPageOpened) -> None:
        tab_id = opened.tab.tab_id
        self._tabs.add(tab_id)
        if opened.private:
            self._private_tabs.add(tab_id)
        self._opened_reports[tab_id] = None
        task = asyncio.get_running_loop().create_task(self._report_opened(opened))
        self._report_tasks_add(task)
        self._opening.add(task)
        task.add_done_callback(self._opening.discard)

    async def _report_opened(self, opened: DriverPageOpened) -> None:
        tab_id = opened.tab.tab_id
        try:
            if self._page_opened_handler is not None:
                await self._page_opened_handler(opened)
        except Exception:  # noqa: BLE001
            self._opened_reports.pop(tab_id, None)
            if tab_id in self._tabs:
                with contextlib.suppress(Exception):
                    await self.close_tab(tab_id)
            return
        url = self._opened_reports.pop(tab_id, None)
        if (
            url is not None
            and tab_id in self._tabs
            and self._navigation_handler is not None
        ):
            self._navigation_handler(tab_id, url)

    async def _cancel_opened_reports(self) -> None:
        tasks = tuple(self._report_tasks)
        for task in tasks:
            task.cancel()
        if tasks:
            await asyncio.gather(*tasks, return_exceptions=True)
        self._report_tasks.clear()
        self._opened_reports.clear()

    def _forget(self, tab_id: str) -> None:
        self._tabs.discard(tab_id)
        self._private_tabs.discard(tab_id)
        self._page_loads.pop(tab_id, None)
        self._dialogs.pop(tab_id, None)
        self._open_dialogs.pop(tab_id, None)
        self._file_choosers.discard(tab_id)
        self._external_apps.pop(tab_id, None)
        self._prints.discard(tab_id)
        self._held_pointers.pop(tab_id, None)
        self._requests.forget(tab_id)

    def _reset(self) -> None:
        self._tabs.clear()
        self._private_tabs.clear()
        self._page_loads.clear()
        self._dialogs.clear()
        self._open_dialogs.clear()
        self._file_choosers.clear()
        self._external_apps.clear()
        self._prints.clear()
        self._held_pointers.clear()
        self._requests.reset()

    def _live(self) -> _Connection | None:
        connection = self._connection
        if connection is None or not connection.alive:
            return None
        return connection

    def _flush(self) -> None:
        connection = self._live()
        if connection is not None and connection.link is not None:
            connection.link.flush()

    async def _connect(self) -> _Connection:
        if self._connecting is None:
            self._connecting = asyncio.Lock()
        async with self._connecting:
            live = self._live()
            if live is not None:
                return live
            previous = self._connection
            if previous is not None and previous.link is not None:
                self._lose(previous, channel_lost())
                with contextlib.suppress(Exception):
                    await previous.link.close()
            connection = _Connection(welcome=asyncio.get_running_loop().create_future())
            self._connection = connection
            receiver = _Receiver(self, connection)
            try:
                connection.link = await self._launcher(receiver)
            except BaseException as error:
                connection.alive = False
                if not isinstance(error, OSError):
                    raise
                raise LaunchCheckError(
                    classify_launch_failure(error),
                    f"the browser adapter could not start: {error.strerror or error}",
                ) from error
            welcome_future = connection.welcome
            assert welcome_future is not None
            self._send(connection, Hello(self._schema.minors, self._schema.major))
            try:
                welcome = await asyncio.wait_for(
                    asyncio.shield(welcome_future), HANDSHAKE_TIMEOUT_SECONDS
                )
            except BaseException as error:
                self._lose(connection, channel_lost())
                with contextlib.suppress(Exception):
                    await connection.link.close()
                if isinstance(error, TimeoutError):
                    raise LaunchCheckError(
                        LaunchFailureCause.TIMEOUT,
                        "the browser adapter sent no welcome in time",
                    ) from error
                raise
            self._welcome = welcome
            return connection

    def _send(self, connection: _Connection, message: Hello | Request | Cancel) -> None:
        link = connection.link
        if link is None or not connection.alive:
            return
        if isinstance(message, Cancel) or (
            isinstance(message, Request) and message.operation != "sync"
        ):
            connection.written_since_sync = True
        link.write(self._codec.encode(message))

    def _supported(self, connection: _Connection, operation: str) -> None:
        declared = connection.capabilities
        if declared is None or declared & frozenset(
            self._schema.requests[operation].capabilities
        ):
            return
        raise ProtocolError(
            UNSUPPORTED_OPERATION, f"the browser adapter does not support {operation}"
        )

    def _tab_known(self, arguments: Mapping[str, object]) -> None:
        tab_id = arguments.get("tab_id")
        if isinstance(tab_id, str) and tab_id not in self._tabs:
            raise ProtocolError(NOT_FOUND, TAB_NOT_FOUND)

    def _not_running(self, arguments: Mapping[str, object]) -> ProtocolError:
        if self._connection is None:
            self._tab_known(arguments)
        return ProtocolError(BROWSER_CRASHED, NOT_RUNNING)

    async def _call(
        self,
        operation: str,
        arguments: Mapping[str, object],
        *,
        mark_visible_input: VisibleInputMarker | None = None,
        deadline: bool = True,
        abandon: Callable[[], Awaitable[None]] | None = None,
    ) -> object:
        connection = self._live()
        if connection is None:
            raise self._not_running({} if operation == "create_tab" else arguments)
        self._supported(connection, operation)
        request_id = connection.next_id
        connection.next_id += 1
        result: asyncio.Future[object] = asyncio.get_running_loop().create_future()
        connection.pending[request_id] = _Pending(operation, result, mark_visible_input)
        current = current_engine_deadline() if deadline else None
        self._send(
            connection,
            Request(
                request_id,
                operation,
                None if current is None else current.remaining_ms(),
                arguments,
            ),
        )
        try:
            return await asyncio.shield(result)
        except asyncio.CancelledError:
            if not result.done():
                self._send(connection, Cancel(request_id))
                await self._answered(connection, result)
            if (
                abandon is not None
                and result.done()
                and not result.cancelled()
                and result.exception() is None
            ):
                with contextlib.suppress(BaseException):
                    await asyncio.wait_for(abandon(), CANCEL_TIMEOUT_SECONDS)
            raise

    async def _answered(
        self, connection: _Connection, result: asyncio.Future[object]
    ) -> None:
        try:
            await asyncio.wait_for(asyncio.shield(result), CANCEL_TIMEOUT_SECONDS)
        except TimeoutError:
            if not result.done():
                result.add_done_callback(_consume)
                self._break(connection, CANCEL_UNANSWERED)
        except BaseException:  # noqa: BLE001
            return

    def _input_lock(self, tab_id: str) -> asyncio.Lock:
        private = tab_id in self._private_tabs
        lock = self._input_locks.get(private)
        if lock is None:
            lock = self._input_locks[private] = asyncio.Lock()
        return lock

    @contextlib.asynccontextmanager
    async def _exclusive(self, tab_id: str) -> AsyncIterator[None]:
        welcome = self._welcome
        if welcome is None or SERIAL_INPUT not in welcome.capabilities:
            yield
            return
        lock = self._input_lock(tab_id)
        with engine_deadline_paused():
            await lock.acquire()
        try:
            yield
        finally:
            lock.release()

    async def _input(
        self,
        operation: str,
        arguments: Mapping[str, object],
        mark_visible_input: VisibleInputMarker | None = None,
    ) -> object:
        async with self._exclusive(cast("str", arguments["tab_id"])):
            return await self._call(
                operation, arguments, mark_visible_input=mark_visible_input
            )

    async def _launch(self, operation: str) -> None:
        await self._cancel_opened_reports()
        self._reset()
        await self._connect()
        await self._call(operation, {}, deadline=False)

    def set_page_opened_handler(self, handler: PageOpenedHandler) -> None:
        self._page_opened_handler = handler

    def set_document_changed_handler(self, handler: DocumentChangedHandler) -> None:
        self._document_changed_handler = handler

    def set_navigation_handler(self, handler: NavigationHandler) -> None:
        self._navigation_handler = handler

    def set_page_closed_handler(self, handler: PageClosedHandler) -> None:
        self._page_closed_handler = handler

    def set_download_started_handler(self, handler: DownloadStartedHandler) -> None:
        self._download_started_handler = handler

    def launch_configuration(self) -> LaunchConfiguration | None:
        self._flush()
        return self._configuration

    def page_load_tab_ids(self) -> tuple[str, ...]:
        self._flush()
        return tuple(tab_id for tab_id, loads in self._page_loads.items() if loads)

    def take_page_loads(self, tab_id: str) -> tuple[DriverPageLoad, ...]:
        self._flush()
        return tuple(self._page_loads.pop(tab_id, ()))

    def take_dialogs(self, tab_id: str) -> tuple[DriverDialog, ...]:
        self._flush()
        return tuple(self._dialogs.pop(tab_id, ()))

    def take_unanswered_file_chooser(self, tab_id: str) -> bool:
        self._flush()
        if tab_id not in self._file_choosers:
            return False
        self._file_choosers.discard(tab_id)
        return True

    def take_external_app_requests(self, tab_id: str) -> tuple[str, ...]:
        self._flush()
        return tuple(dict.fromkeys(self._external_apps.pop(tab_id, ())))

    def take_print_request(self, tab_id: str) -> bool:
        self._flush()
        if tab_id not in self._prints:
            return False
        self._prints.discard(tab_id)
        return True

    def open_dialog(self, tab_id: str) -> DriverDialog | None:
        self._flush()
        return self._open_dialogs.get(tab_id)

    def held_pointer(self, tab_id: str) -> DriverPoint | None:
        self._flush()
        return self._held_pointers.get(tab_id)

    def requests_in_flight(self, tab_id: str, *, started_within_ms: int) -> int:
        self._flush()
        if tab_id not in self._tabs:
            raise ProtocolError(NOT_FOUND, TAB_NOT_FOUND)
        return self._requests.started_within(tab_id, started_within_ms / 1000)

    @contextlib.contextmanager
    def _holding(self, tab_id: str) -> Iterator[None]:
        connection = self._live()
        if connection is None:
            if self._connection is None:
                self._tab_known({"tab_id": tab_id})
            yield
            return
        hold = self._ordered(connection, "hold_dialogs", {"tab_id": tab_id})
        try:
            yield
        finally:
            if connection.alive:
                self._ordered(connection, "release_dialogs", {"hold": hold})

    def _ordered(
        self, connection: _Connection, operation: str, arguments: Mapping[str, object]
    ) -> int:
        self._supported(connection, operation)
        request_id = connection.next_id
        connection.next_id += 1
        result: asyncio.Future[object] = asyncio.get_running_loop().create_future()
        result.add_done_callback(_consume)
        connection.pending[request_id] = _Pending(operation, result)
        self._send(connection, Request(request_id, operation, None, arguments))
        if result.done() and result.exception() is not None:
            raise cast("BaseException", result.exception())
        return request_id

    def holding_dialogs(self, tab_id: str) -> AbstractContextManager[None]:
        return self._holding(tab_id)

    async def start(self) -> None:
        await self._launch("start")

    async def recover(self) -> None:
        await self._launch("recover")

    async def stop(self) -> None:
        await self._cancel_opened_reports()
        self._reset()
        if self._live() is None:
            return
        await self._call("stop", {}, deadline=False)

    async def check_health(self) -> None:
        if self._live() is None:
            raise ProtocolError(BROWSER_CRASHED, NOT_RUNNING)
        await self._call("check_health", {})

    async def create_tab(
        self,
        url: str | None = None,
        *,
        tab_id: str | None = None,
        jar: str | None = None,
    ) -> DriverTab:
        connection = self._live()
        if (
            jar is not None
            and connection is not None
            and connection.capabilities is not None
            and PRIVATE_JARS not in connection.capabilities
        ):
            raise ProtocolError(UNSUPPORTED_OPERATION, NO_PRIVATE_TABS)
        tab = cast(
            "DriverTab",
            await self._call("create_tab", {"url": url, "tab_id": tab_id, "jar": jar}),
        )
        if connection is None or self._live() is not connection:
            raise channel_lost()
        self._tabs.add(tab.tab_id)
        if jar is not None:
            self._private_tabs.add(tab.tab_id)
        return tab

    async def close_tab(self, tab_id: str) -> None:
        try:
            if self.held_pointer(tab_id) is not None:
                async with self._exclusive(tab_id):
                    await self._call("close_tab", {"tab_id": tab_id})
            else:
                await self._call("close_tab", {"tab_id": tab_id})
        finally:
            if self._live() is not None:
                self._forget(tab_id)

    async def capture(
        self, tab_id: str, *, target: object | None = None
    ) -> DriverPageSnapshot:
        return cast(
            "DriverPageSnapshot",
            await self._call("capture", {"tab_id": tab_id, "target": target}),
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
        return cast(
            "tuple[DriverElementMatch, ...]",
            await self._call(
                "find",
                {
                    "tab_id": tab_id,
                    "kind": kind,
                    "query": query,
                    "name": name,
                    "limit": limit,
                },
            ),
        )

    async def resolve_url(self, tab_id: str, *, target: object) -> str | None:
        return cast(
            "str | None",
            await self._call("resolve_url", {"tab_id": tab_id, "target": target}),
        )

    async def read_page_signals(self, tab_id: str, load: DriverPageLoad) -> PageSignals:
        return cast(
            "PageSignals",
            await self._call("read_page_signals", {"tab_id": tab_id, "load": load}),
        )

    async def read_current_page_signals(self, tab_id: str) -> PageSignals:
        return cast(
            "PageSignals",
            await self._call("read_current_page_signals", {"tab_id": tab_id}),
        )

    async def click_challenge_checkbox(self, tab_id: str) -> bool:
        return cast(
            "bool", await self._call("click_challenge_checkbox", {"tab_id": tab_id})
        )

    async def answer_dialog(
        self, tab_id: str, *, accept: bool, text: str | None = None
    ) -> None:
        await self._call(
            "answer_dialog", {"tab_id": tab_id, "accept": accept, "text": text}
        )

    async def take_downloads(
        self, tab_id: str, *, timeout_ms: int
    ) -> tuple[DownloadedFile, ...]:
        return cast(
            "tuple[DownloadedFile, ...]",
            await self._call(
                "take_downloads", {"tab_id": tab_id, "timeout_ms": timeout_ms}
            ),
        )

    async def await_download(
        self, tab_id: str, *, since_ms: int, timeout_ms: int
    ) -> DownloadWait:
        return cast(
            "DownloadWait",
            await self._call(
                "await_download",
                {"tab_id": tab_id, "since_ms": since_ms, "timeout_ms": timeout_ms},
            ),
        )

    async def settle(self, tab_id: str, *, quiet_ms: int, timeout_ms: int) -> None:
        await self._call(
            "settle", {"tab_id": tab_id, "quiet_ms": quiet_ms, "timeout_ms": timeout_ms}
        )

    async def navigate(
        self, tab_id: str, url: str, *, wait_until: LoadState
    ) -> DriverTab:
        return cast(
            "DriverTab",
            await self._call(
                "navigate", {"tab_id": tab_id, "url": url, "wait_until": wait_until}
            ),
        )

    async def traverse_history(
        self,
        tab_id: str,
        direction: HistoryDirection,
        *,
        wait_until: LoadState,
    ) -> DriverTab:
        return cast(
            "DriverTab",
            await self._call(
                "traverse_history",
                {"tab_id": tab_id, "direction": direction, "wait_until": wait_until},
            ),
        )

    async def reload(self, tab_id: str, *, wait_until: LoadState) -> DriverTab:
        return cast(
            "DriverTab",
            await self._call("reload", {"tab_id": tab_id, "wait_until": wait_until}),
        )

    async def get_url(self, tab_id: str) -> str:
        return cast("str", await self._call("get_url", {"tab_id": tab_id}))

    async def get_title(self, tab_id: str) -> str:
        return cast("str", await self._call("get_title", {"tab_id": tab_id}))

    async def wait_for_element(
        self,
        tab_id: str,
        *,
        target: object,
        state: ElementWaitState,
        timeout_ms: int,
    ) -> None:
        await self._call(
            "wait_for_element",
            {
                "tab_id": tab_id,
                "target": target,
                "state": state,
                "timeout_ms": timeout_ms,
            },
        )

    async def wait_for_url(
        self, tab_id: str, url_glob: str, *, timeout_ms: int
    ) -> None:
        await self._call(
            "wait_for_url",
            {"tab_id": tab_id, "url_glob": url_glob, "timeout_ms": timeout_ms},
        )

    async def wait_for_text(self, tab_id: str, text: str, *, timeout_ms: int) -> None:
        await self._call(
            "wait_for_text", {"tab_id": tab_id, "text": text, "timeout_ms": timeout_ms}
        )

    async def read_rendered_text(
        self,
        tab_id: str,
        *,
        target: object | None = None,
        controls: Sequence[object] = (),
        media: Sequence[object] = (),
    ) -> DriverRenderedText:
        return cast(
            "DriverRenderedText",
            await self._call(
                "read_rendered_text",
                {
                    "tab_id": tab_id,
                    "target": target,
                    "controls": controls,
                    "media": media,
                },
            ),
        )

    async def run_page_script(
        self, tab_id: str, script: str, argument: object | None = None
    ) -> object:
        return await self._call(
            "run_page_script",
            {"tab_id": tab_id, "script": script, "argument": argument},
        )

    async def page_data(self, tab_id: str) -> DriverPageData:
        return cast("DriverPageData", await self._call("page_data", {"tab_id": tab_id}))

    async def find_media(self, tab_id: str, *, target: object) -> DriverMedia:
        return cast(
            "DriverMedia",
            await self._call("find_media", {"tab_id": tab_id, "target": target}),
        )

    async def received_media(self, tab_id: str, url: str) -> DriverMediaBody | None:
        return cast(
            "DriverMediaBody | None",
            await self._call("received_media", {"tab_id": tab_id, "url": url}),
        )

    async def request_media(self, tab_id: str, url: str) -> DriverMediaBody:
        return cast(
            "DriverMediaBody",
            await self._call("request_media", {"tab_id": tab_id, "url": url}),
        )

    async def shown_document(self, tab_id: str) -> DriverShownDocument:
        return cast(
            "DriverShownDocument",
            await self._call("shown_document", {"tab_id": tab_id}),
        )

    async def shown_file(self, tab_id: str) -> DriverShownFile | None:
        return cast(
            "DriverShownFile | None",
            await self._call("shown_file", {"tab_id": tab_id}),
        )

    async def capture_view(
        self,
        tab_id: str,
        *,
        target: object | None = None,
        marks: Sequence[object] = (),
        media: Sequence[object] = (),
        region: DriverBox | None = None,
    ) -> DriverView:
        return cast(
            "DriverView",
            await self._call(
                "capture_view",
                {
                    "tab_id": tab_id,
                    "target": target,
                    "marks": marks,
                    "media": media,
                    "region": region,
                },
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
        return cast(
            "DriverElementInspection",
            await self._call(
                "inspect_element",
                {
                    "tab_id": tab_id,
                    "target": target,
                    "kind": kind,
                    "attribute_name": attribute_name,
                },
            ),
        )

    async def inertness(
        self, tab_id: str, *, dialogs: Sequence[object] = ()
    ) -> DriverInertness:
        return cast(
            "DriverInertness",
            await self._call("inertness", {"tab_id": tab_id, "dialogs": dialogs}),
        )

    async def consent_handler_busy(self, tab_id: str) -> bool:
        return cast(
            "bool", await self._call("consent_handler_busy", {"tab_id": tab_id})
        )

    async def behind_dialog(
        self, tab_id: str, dialog: object, targets: Sequence[object]
    ) -> tuple[bool, ...]:
        return cast(
            "tuple[bool, ...]",
            await self._call(
                "behind_dialog",
                {"tab_id": tab_id, "dialog": dialog, "targets": targets},
            ),
        )

    async def same_elements(
        self, tab_id: str, known: Sequence[object], found: Sequence[object]
    ) -> tuple[int | None, ...]:
        return cast(
            "tuple[int | None, ...]",
            await self._call(
                "same_elements", {"tab_id": tab_id, "known": known, "found": found}
            ),
        )

    async def row_texts(
        self, tab_id: str, targets: Sequence[object]
    ) -> tuple[str | None, ...]:
        return cast(
            "tuple[str | None, ...]",
            await self._call("row_texts", {"tab_id": tab_id, "targets": targets}),
        )

    async def geometry(
        self, tab_id: str, targets: Sequence[object], *, shown: bool = False
    ) -> DriverGeometry:
        return cast(
            "DriverGeometry",
            await self._call(
                "geometry", {"tab_id": tab_id, "targets": targets, "shown": shown}
            ),
        )

    async def finish_animations(
        self, tab_id: str, around: object, *, margin_px: int, timeout_ms: int
    ) -> bool:
        return cast(
            "bool",
            await self._call(
                "finish_animations",
                {
                    "tab_id": tab_id,
                    "around": around,
                    "margin_px": margin_px,
                    "timeout_ms": timeout_ms,
                },
            ),
        )

    async def capture_pixels(self, tab_id: str, box: DriverBox) -> bytes | None:
        return cast(
            "bytes | None",
            await self._call("capture_pixels", {"tab_id": tab_id, "box": box}),
        )

    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
        point: DriverPoint | None = None,
    ) -> None:
        await self._input(
            "click",
            {"tab_id": tab_id, "target": target, "point": point},
            mark_visible_input,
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
        return cast(
            "bytes | None",
            await self._input(
                "click_at",
                {"tab_id": tab_id, "point": point, "scroll": scroll, "watch": watch},
                mark_visible_input,
            ),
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
        await self._input(
            "drag_at",
            {
                "tab_id": tab_id,
                "start": start,
                "end": end,
                "scroll": scroll,
                "hold": hold,
            },
            mark_visible_input,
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
        await self._input(
            "drag",
            {
                "tab_id": tab_id,
                "target": target,
                "source_point": source_point,
                "destination": destination,
                "destination_point": destination_point,
                "offset": offset,
                "hold": hold,
            },
            mark_visible_input,
        )

    async def drag_held(
        self,
        tab_id: str,
        end: DriverPoint,
        *,
        scroll: DriverPoint | None,
        mark_visible_input: VisibleInputMarker,
        hold: bool = False,
    ) -> None:
        await self._input(
            "drag_held",
            {"tab_id": tab_id, "end": end, "scroll": scroll, "hold": hold},
            mark_visible_input,
        )

    async def release_drag(
        self,
        tab_id: str,
        *,
        mark_visible_input: VisibleInputMarker,
        watch: DriverBox | None = None,
    ) -> bytes | None:
        return cast(
            "bytes | None",
            await self._input(
                "release_drag", {"tab_id": tab_id, "watch": watch}, mark_visible_input
            ),
        )

    async def hover(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        await self._input(
            "hover", {"tab_id": tab_id, "target": target}, mark_visible_input
        )

    async def check(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        await self._input(
            "check", {"tab_id": tab_id, "target": target}, mark_visible_input
        )

    async def uncheck(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        await self._input(
            "uncheck", {"tab_id": tab_id, "target": target}, mark_visible_input
        )

    async def fill(
        self,
        tab_id: str,
        text: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> object | None:
        return await self._input(
            "fill",
            {"tab_id": tab_id, "text": text, "target": target},
            mark_visible_input,
        )

    async def type_text(
        self,
        tab_id: str,
        text: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> object | None:
        return await self._input(
            "type_text",
            {"tab_id": tab_id, "text": text, "target": target},
            mark_visible_input,
        )

    async def press(
        self,
        tab_id: str,
        key: str,
        *,
        target: object | None,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        await self._input(
            "press",
            {"tab_id": tab_id, "key": key, "target": target},
            mark_visible_input,
        )

    async def select(
        self,
        tab_id: str,
        value: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        await self._input(
            "select",
            {"tab_id": tab_id, "value": value, "target": target},
            mark_visible_input,
        )

    async def upload(
        self,
        tab_id: str,
        file: UploadFile,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        await self._input(
            "upload",
            {"tab_id": tab_id, "file": file, "target": target},
            mark_visible_input,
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
        return cast(
            "DriverScroll | None",
            await self._input(
                "scroll",
                {
                    "tab_id": tab_id,
                    "direction": direction,
                    "pixels": pixels,
                    "target": target,
                },
                mark_visible_input,
            ),
        )

    @contextlib.asynccontextmanager
    async def _stream(
        self,
        operation: str,
        arguments: Mapping[str, object],
        deliver: Callable[[object], None],
    ) -> AsyncIterator[None]:
        tab_id = cast("str", arguments["tab_id"])
        connection = self._live()
        if connection is None:
            raise self._not_running(arguments)
        stream = connection.next_id
        connection.streams[stream] = deliver

        async def close() -> None:
            connection.streams.pop(stream, None)
            if connection.alive:
                with contextlib.suppress(ProtocolError):
                    async with self._exclusive(tab_id):
                        await self._call(
                            "stream_close", {"stream": stream}, deadline=False
                        )

        try:
            await self._call(operation, arguments, deadline=False, abandon=close)
        except BaseException:
            connection.streams.pop(stream, None)
            raise
        try:
            yield
        finally:
            await close()

    def stream_tab(
        self, tab_id: str, on_frame: FrameHandler
    ) -> AbstractAsyncContextManager[None]:
        return self._stream(
            "stream_frames_open",
            {"tab_id": tab_id},
            cast("Callable[[object], None]", on_frame),
        )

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
        return self._stream(
            "stream_encoded_open",
            {
                "tab_id": tab_id,
                "codec": codec,
                "stills": stills,
                "profile": profile,
                "bitrate": bitrate,
                "max_fps": max_fps,
                "width": width,
                "height": height,
            },
            cast("Callable[[object], None]", on_message),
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
        applied = dict(
            cast(
                "Mapping[str, object]",
                await self._call(
                    "stream_control",
                    {
                        "tab_id": tab_id,
                        "bitrate": bitrate,
                        "max_fps": max_fps,
                        "width": width,
                        "height": height,
                        "crop": crop,
                        "keyframe": keyframe,
                    },
                ),
            )
        )
        applied_crop = applied.get("crop")
        if isinstance(applied_crop, Crop):
            applied["crop"] = dataclasses.asdict(applied_crop)
        return applied

    async def forward_input(self, tab_id: str, event: ForwardedInput) -> None:
        await self._input("forward_input", {"tab_id": tab_id, "event": event})

    async def focused_field(self, tab_id: str) -> FocusedField:
        return cast(
            "FocusedField", await self._call("focused_field", {"tab_id": tab_id})
        )

    async def window_room(self, tab_id: str) -> WindowRoom | None:
        return cast(
            "WindowRoom | None", await self._call("window_room", {"tab_id": tab_id})
        )

    async def size_window(self, tab_id: str, size: WindowSize | None) -> None:
        await self._input("size_window", {"tab_id": tab_id, "size": size})


class _Receiver:
    def __init__(self, proxy: AdapterProxy, connection: _Connection) -> None:
        self._proxy = proxy
        self._connection = connection

    def received(self, data: bytes) -> None:
        if self._connection.alive:
            self._proxy._receive(self._connection, data)

    def lost(self) -> None:
        self._proxy._lose(self._connection, channel_lost())


def _consume(result: asyncio.Future[object]) -> None:
    if not result.cancelled():
        result.exception()
