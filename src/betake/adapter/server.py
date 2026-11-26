from __future__ import annotations

import asyncio
import contextlib
import dataclasses
import functools
import json
import sys
import traceback
from collections.abc import Awaitable, Callable, Coroutine, Mapping
from contextlib import (
    AbstractAsyncContextManager,
    AbstractContextManager,
    AsyncExitStack,
)
from typing import Final, Protocol, cast

from ..deadlines import Deadline, EventLoopClock, engine_deadline
from ..driver import (
    Crop,
    DriverDialog,
    DriverPageOpened,
    DriverPoint,
    DriverTab,
    LaunchConfiguration,
    SemanticDriver,
)
from ..launch_failures import (
    LaunchCheckError,
    LaunchFailureCause,
    classify_launch_failure,
)
from ..machine_setup import SetupReport
from ..protocol import ProtocolError
from ..protocol.errors import (
    BROWSER_CRASHED,
    NOT_FOUND,
    OUTPUT_TOO_LARGE,
    UNEXPECTED_FAILURE_DETAIL,
    ProtocolViolation,
)
from ..protocol.framing import FRAME_OUTPUT_TOO_LARGE_DETAIL, FrameTooLargeError
from .bindings import (
    PYTHON_BINDINGS,
    AdapterUnexpectedError,
    TokenBinding,
    UnionBinding,
)
from .codec import (
    AdapterCodec,
    Cancel,
    EncodeError,
    Event,
    Hello,
    Refused,
    Request,
    Result,
    Violation,
    Welcome,
    choose_minor,
)
from .framing import AdapterFrameDecoder
from .schema import SERIAL_INPUT, Schema, load_schema

INVALID_HANDSHAKE: Final = "invalid_handshake"
ALL_REQUESTS_MS: Final = 2**62
STREAM_SETTINGS: Final = ("bitrate", "max_fps", "width", "height")
STREAM_ENDED_ERRORS: Final = {
    "tab_closed": (NOT_FOUND, "tab was not found"),
    "engine_stopped": (BROWSER_CRASHED, "the browser is not running"),
}


class LaunchPreparation(Protocol):
    def prepare(self) -> None: ...

    def take_reports(self) -> tuple[SetupReport, ...]: ...


@dataclasses.dataclass(frozen=True)
class EngineDescription:
    name: str
    version: str


def table_targets() -> TokenBinding:
    tokens: dict[object, str] = {}
    targets: dict[str, object] = {}

    def to_token(target: object) -> str:
        token = tokens.get(target)
        if token is None:
            token = f"t{len(tokens) + 1}"
            tokens[target] = token
            targets[token] = target
        return token

    def from_token(token: str) -> object:
        try:
            return targets[token]
        except KeyError as error:
            raise ValueError("the target was never issued") from error

    return TokenBinding(to_token, from_token)


def machine_report_fields(report: SetupReport) -> dict[str, object]:
    return {
        "previous": None
        if report.previous is None
        else _record(report.previous.record()),
        "identity": _record(report.identity.record()),
        "built_in_display": report.built_in_display,
    }


def _classified_launch_failure(error: Exception) -> Exception:
    if isinstance(error, LaunchCheckError):
        return error
    if isinstance(error, ProtocolError) and error.code != BROWSER_CRASHED:
        return error
    cause = classify_launch_failure(error)
    if cause is LaunchFailureCause.UNCLASSIFIED:
        return error
    detail = (
        error.detail if isinstance(error, ProtocolError) else UNEXPECTED_FAILURE_DETAIL
    )
    return LaunchCheckError(cause, detail)


def _record(record: Mapping[str, object]) -> object:
    return json.loads(json.dumps(record))


def _stream_applied(applied: Mapping[str, object]) -> dict[str, object]:
    crop = applied.get("crop")
    return {
        **{
            name: value if isinstance(value := applied.get(name), int) else None
            for name in STREAM_SETTINGS
        },
        "crop": Crop(**cast("dict[str, int]", crop))
        if isinstance(crop, Mapping)
        else crop
        if isinstance(crop, Crop)
        else None,
    }


@dataclasses.dataclass(frozen=True)
class _Stream:
    tab_id: str
    stack: AsyncExitStack


@dataclasses.dataclass
class _Opening:
    tab_id: str
    events: list[Event] = dataclasses.field(default_factory=list)
    ended: str | None = None


@dataclasses.dataclass
class _TabState:
    dialog: DriverDialog | None = None
    pointer: DriverPoint | None = None
    requests: frozenset[str] = frozenset()


class AdapterServer:
    def __init__(
        self,
        driver: SemanticDriver,
        write: Callable[[bytes], None],
        engine: EngineDescription,
        *,
        targets: TokenBinding | None = None,
        launch: LaunchPreparation | None = None,
        network_requests: Callable[[str], frozenset[str]] | None = None,
        serial_input: bool = False,
        barrier: Callable[[], Awaitable[None]] | None = None,
        schema: Schema | None = None,
    ) -> None:
        self._schema = load_schema() if schema is None else schema
        self._capabilities = tuple(
            capability
            for capability in self._schema.capabilities
            if serial_input or capability != SERIAL_INPUT
        )
        self._codec = AdapterCodec(
            self._schema,
            {**PYTHON_BINDINGS, "ElementTarget": targets or table_targets()},
        )
        self._driver = driver
        self._write = write
        self._engine = engine
        self._launch = launch
        self._network_requests = network_requests
        self._barrier = barrier
        self._decoder = AdapterFrameDecoder()
        self._greeted = False
        self._closed = False
        self._tasks: dict[int, asyncio.Task[None]] = {}
        self._holds: dict[int, AbstractContextManager[None]] = {}
        self._streams: dict[int, _Stream] = {}
        self._ending: set[asyncio.Task[None]] = set()
        self._starting: dict[int, _Opening] = {}
        self._tabs: dict[str, _TabState] = {}
        self._configuration: LaunchConfiguration | None = None
        self._started = False
        self._stopped = False
        self._lifecycle = asyncio.Lock()
        self._members = {
            cast("str", spec.spec[key]): (name, key)
            for name, spec in self._schema.seam.items()
            for key in ("request", "begin", "end", "open", "close")
            if key in spec.spec
        }
        driver.set_page_opened_handler(self._page_opened)
        driver.set_navigation_handler(self._navigated)
        driver.set_document_changed_handler(self._document_changed)
        driver.set_page_closed_handler(self._page_closed)
        driver.set_download_started_handler(self._download_started)

    @property
    def closed(self) -> bool:
        return self._closed

    def feed(self, data: bytes) -> None:
        try:
            for raw in self._decoder.feed(data):
                self._receive(self._codec.decode(raw))
        except ProtocolViolation as violation:
            self._violate(violation.reason, violation.detail)

    async def ended(self) -> None:
        self._closed = True
        for task in tuple(self._tasks.values()):
            task.cancel()
        await asyncio.gather(*self._tasks.values(), return_exceptions=True)
        streams = tuple(self._streams.values())
        self._streams.clear()
        await self._close_streams(streams)
        while self._ending:
            await asyncio.gather(*self._ending, return_exceptions=True)
        for hold in tuple(self._holds.values()):
            with contextlib.suppress(Exception):
                hold.__exit__(None, None, None)
        self._holds.clear()
        if self._started:
            self._started = False
            with contextlib.suppress(Exception):
                await self._driver.stop()

    def drain(self) -> None:
        if self._closed or not self._greeted:
            return
        driver = self._driver
        configuration = driver.launch_configuration()
        if configuration != self._configuration:
            self._configuration = configuration
            self._event("launch_configuration", configuration=configuration)
        for tab_id in driver.page_load_tab_ids():
            for load in driver.take_page_loads(tab_id):
                self._event("page_loaded", tab_id=tab_id, load=load)
        for tab_id, state in tuple(self._tabs.items()):
            for dialog in driver.take_dialogs(tab_id):
                self._event("dialog_opened", tab_id=tab_id, dialog=dialog, held=False)
            if driver.take_unanswered_file_chooser(tab_id):
                self._event("file_chooser_opened", tab_id=tab_id)
            for scheme in driver.take_external_app_requests(tab_id):
                self._event("external_app_requested", tab_id=tab_id, scheme=scheme)
            if driver.take_print_request(tab_id):
                self._event("print_requested", tab_id=tab_id)
            dialog = driver.open_dialog(tab_id)
            if dialog != state.dialog:
                if dialog is None:
                    self._event("dialog_closed", tab_id=tab_id)
                else:
                    self._event(
                        "dialog_opened", tab_id=tab_id, dialog=dialog, held=True
                    )
                state.dialog = dialog
            pointer = driver.held_pointer(tab_id)
            if pointer != state.pointer:
                self._event("pointer_held", tab_id=tab_id, point=pointer)
                state.pointer = pointer
            requests = self._requests(tab_id, state.requests)
            for request in sorted(requests - state.requests):
                self._event("network_request_started", tab_id=tab_id, request=request)
            for request in sorted(state.requests - requests):
                self._event("network_request_ended", tab_id=tab_id, request=request)
            state.requests = requests

    def _requests(self, tab_id: str, known: frozenset[str]) -> frozenset[str]:
        if self._network_requests is not None:
            try:
                return self._network_requests(tab_id)
            except Exception:  # noqa: BLE001
                return frozenset()
        try:
            count = self._driver.requests_in_flight(
                tab_id, started_within_ms=ALL_REQUESTS_MS
            )
        except Exception:  # noqa: BLE001
            return frozenset()
        kept = sorted(known, key=int)[:count]
        start = max((int(request) for request in known), default=0)
        return frozenset(
            (*kept, *(str(start + 1 + index) for index in range(count - len(kept))))
        )

    def _send(
        self, message: Hello | Welcome | Refused | Result | Event | Violation
    ) -> None:
        if not self._closed:
            self._write(self._codec.encode(message))

    def _event(self, name: str, **data: object) -> None:
        self._send(Event(name, data))

    def _violate(self, reason: str, detail: str) -> None:
        self._send(Violation(reason, detail))
        self._closed = True

    def _receive(self, message: object) -> None:
        if not self._greeted:
            self._greet(message)
            return
        if isinstance(message, Cancel):
            task = self._tasks.get(message.request_id)
            if task is not None:
                task.cancel()
            return
        if not isinstance(message, Request):
            self._violate("invalid_message", "the adapter reads requests and cancels")
            return
        if message.request_id in self._tasks:
            self._violate("invalid_message", "the request_id is already in flight")
            return
        if message.operation == "hold_dialogs":
            self._hold(message)
            return
        if message.operation == "release_dialogs":
            self._release(message)
            return
        task = asyncio.get_running_loop().create_task(self._serve(message))
        self._tasks[message.request_id] = task
        task.add_done_callback(functools.partial(self._retire, message))

    def _retire(self, request: Request, task: asyncio.Task[None]) -> None:
        if self._tasks.get(request.request_id) is task:
            del self._tasks[request.request_id]
            self._finish(request, error=asyncio.CancelledError())

    def _greet(self, message: object) -> None:
        if not isinstance(message, Hello):
            self._violate(INVALID_HANDSHAKE, "expected a hello")
            return
        minor = choose_minor(message.minors, self._schema.minors)
        if message.major != self._schema.major or minor is None:
            self._send(
                Refused(
                    f"the adapter speaks major {self._schema.major},"
                    f" the broker offered major {message.major}"
                )
            )
            self._closed = True
            return
        self._send(
            Welcome(
                minor,
                self._engine.name,
                self._engine.version,
                self._capabilities,
                self._schema.major,
            )
        )
        self._greeted = True
        self._configuration = self._driver.launch_configuration()
        self._event("launch_configuration", configuration=self._configuration)

    def _finish(
        self, request: Request, value: object = None, error: BaseException | None = None
    ) -> None:
        opening = self._starting.pop(request.request_id, None)
        starting = () if opening is None else opening.events
        self.drain()
        if self._closed:
            return
        try:
            frame = self._codec.encode(
                Result(request.request_id, request.operation, value, error)
            )
        except FrameTooLargeError:
            frame = self._codec.encode(
                Result(
                    request.request_id,
                    request.operation,
                    error=ProtocolError(
                        OUTPUT_TOO_LARGE, FRAME_OUTPUT_TOO_LARGE_DETAIL
                    ),
                )
            )
        except EncodeError as failure:
            traceback.print_exception(failure, file=sys.stderr)
            frame = self._codec.encode(
                Result(
                    request.request_id,
                    request.operation,
                    error=AdapterUnexpectedError(type(failure).__name__),
                )
            )
        self._write(frame)
        for event in starting:
            self._send(event)

    def _hold(self, request: Request) -> None:
        try:
            hold = self._driver.holding_dialogs(
                cast("str", request.arguments["tab_id"])
            )
            hold.__enter__()
        except Exception as error:  # noqa: BLE001
            self._finish(request, error=error)
            return
        self._holds[request.request_id] = hold
        self._finish(request)

    def _release(self, request: Request) -> None:
        hold = self._holds.pop(cast("int", request.arguments["hold"]), None)
        try:
            if hold is not None:
                hold.__exit__(None, None, None)
        except Exception as error:  # noqa: BLE001
            self._finish(request, error=error)
            return
        self._finish(request)

    async def _serve(self, request: Request) -> None:
        try:
            deadline = (
                None
                if request.deadline_ms is None
                else Deadline(EventLoopClock(), request.deadline_ms)
            )
            with engine_deadline(deadline):
                value = await self._run(request)
        except asyncio.CancelledError as error:
            self._finish(request, error=error)
        except BaseException as error:  # noqa: BLE001
            if not isinstance(error, Exception) or self._unexpected(error):
                traceback.print_exception(error, file=sys.stderr)
            self._finish(request, error=error)
        else:
            self._finish(request, value)
        finally:
            self._tasks.pop(request.request_id, None)

    @staticmethod
    def _unexpected(error: Exception) -> bool:
        errors = cast("UnionBinding", PYTHON_BINDINGS["AdapterError"])
        return errors.split(error)[0] == "unexpected"

    async def _run(self, request: Request) -> object:
        operation = request.operation
        arguments = dict(request.arguments)
        if operation == "sync":
            if self._barrier is None:
                await asyncio.sleep(0)
            else:
                await self._barrier()
            return None
        if operation in ("start", "recover"):
            return await self._launch_engine(operation)
        if operation == "stop":
            await self._stop_engine()
            return None
        member, key = self._members[operation]
        if key == "open":
            return await self._open_stream(request, member, arguments)
        if key == "close":
            stream = self._streams.pop(cast("int", arguments["stream"]), None)
            if stream is not None:
                await asyncio.shield(self._track(stream.stack.aclose()))
            return None
        if operation == "close_tab":
            await self._close_streams(
                self._end_streams("tab_closed", cast("str", arguments["tab_id"]))
            )
        call = cast("Callable[..., Awaitable[object]]", getattr(self._driver, member))
        callbacks = cast(
            "Mapping[str, object]",
            self._schema.seam[member].spec.get("callbacks", {}),
        )
        if "mark_visible_input" in callbacks:
            arguments["mark_visible_input"] = lambda: self._event(
                "input_visible", request_id=request.request_id
            )
        value = await call(**arguments)
        if operation == "stream_control":
            return _stream_applied(cast("Mapping[str, object]", value))
        if operation == "create_tab":
            self._tabs.setdefault(cast("DriverTab", value).tab_id, _TabState())
        if operation == "close_tab":
            self.drain()
            self._tabs.pop(cast("str", arguments["tab_id"]), None)
        return value

    async def _stop_engine(self) -> None:
        await self._lifecycle.acquire()
        stopped = self._stopped
        self._stopped = True
        step: asyncio.Task[None] | None = None
        try:
            step = self._close_later(self._end_streams("engine_stopped"))
            if step is not None:
                await asyncio.shield(step)
        except BaseException:
            self._release_lifecycle_after(step, stopped)
            raise
        step = None
        try:
            self._tabs.clear()
            step = self._track(self._stop_driver())
            await asyncio.shield(step)
        finally:
            self._release_lifecycle_after(step)

    def _release_lifecycle_after(
        self, step: asyncio.Task[None] | None, stopped: bool | None = None
    ) -> None:
        def release(_: object = None) -> None:
            if step is not None and not step.cancelled():
                step.exception()
            if stopped is not None:
                self._stopped = stopped
            self._lifecycle.release()

        if step is None or step.done():
            release()
        else:
            step.add_done_callback(release)

    async def _stop_driver(self) -> None:
        await self._driver.stop()
        self._started = False

    async def _launch_engine(self, operation: str) -> None:
        await self._lifecycle.acquire()
        step: asyncio.Task[None] | None = None
        try:
            self._tabs.clear()
            step = self._close_later(self._end_streams("engine_stopped"))
            if step is not None:
                await asyncio.shield(step)
            try:
                if self._launch is not None:
                    step = self._track(asyncio.to_thread(self._launch.prepare))
                    await asyncio.shield(step)
                if operation == "start":
                    await self._driver.start()
                else:
                    await self._driver.recover()
            except Exception as error:
                failure = _classified_launch_failure(error)
                if failure is error:
                    raise
                raise failure from error
            self._started = True
            self._stopped = False
            if self._launch is not None:
                for report in self._launch.take_reports():
                    self._event("machine_report", report=machine_report_fields(report))
        finally:
            self._release_lifecycle_after(step)

    async def _open_stream(
        self, request: Request, member: str, arguments: dict[str, object]
    ) -> None:
        stream = request.request_id
        if self._stopped:
            raise ProtocolError(*STREAM_ENDED_ERRORS["engine_stopped"])

        def deliver(name: str, field: str, value: object) -> None:
            event = Event(name, {"stream": stream, field: value})
            starting = self._starting.get(stream)
            if starting is not None:
                if starting.ended is None:
                    starting.events.append(event)
            elif stream in self._streams:
                self._send(event)

        tab_id = cast("str", arguments.pop("tab_id"))
        if member == "stream_tab":
            context = self._driver.stream_tab(
                tab_id, lambda frame: deliver("stream_frame", "frame", frame)
            )
        else:
            open_encoded = cast(
                "Callable[..., AbstractAsyncContextManager[None]]",
                self._driver.stream_encoded,
            )
            context = open_encoded(
                tab_id,
                lambda message: deliver("stream_encoded", "message", message),
                **arguments,
            )
        stack = AsyncExitStack()
        opening = _Opening(tab_id)
        self._starting[stream] = opening
        try:
            await stack.enter_async_context(context)
        except BaseException:
            del self._starting[stream]
            raise
        ended = opening.ended or ("engine_stopped" if self._stopped else None)
        if ended is not None:
            del self._starting[stream]
            await self._close_streams((_Stream(tab_id, stack),))
            raise ProtocolError(*STREAM_ENDED_ERRORS[ended])
        self._streams[stream] = _Stream(tab_id, stack)

    def _end_streams(
        self, reason: str, tab_id: str | None = None
    ) -> tuple[_Stream, ...]:
        ended = tuple(
            stream
            for stream, state in self._streams.items()
            if tab_id is None or state.tab_id == tab_id
        )
        for stream in ended:
            self._event("stream_ended", stream=stream, reason=reason)
        for opening in self._starting.values():
            if opening.ended is None and (tab_id is None or opening.tab_id == tab_id):
                opening.ended = reason
                opening.events.clear()
        return tuple(self._streams.pop(stream) for stream in ended)

    async def _close_streams(self, streams: tuple[_Stream, ...]) -> None:
        closing = self._close_later(streams)
        if closing is not None:
            await asyncio.shield(closing)

    def _close_later(self, streams: tuple[_Stream, ...]) -> asyncio.Task[None] | None:
        if not streams:
            return None
        return self._track(self._close_now(streams))

    def _track(self, closing: Coroutine[object, object, None]) -> asyncio.Task[None]:
        task = asyncio.get_running_loop().create_task(closing)
        self._ending.add(task)
        task.add_done_callback(self._ending.discard)
        return task

    @staticmethod
    async def _close_now(streams: tuple[_Stream, ...]) -> None:
        for stream in streams:
            with contextlib.suppress(Exception):
                await stream.stack.aclose()

    async def _page_opened(self, opened: DriverPageOpened) -> None:
        self.drain()
        self._tabs.setdefault(opened.tab.tab_id, _TabState())
        self._event("page_opened", opened=opened)

    def _navigated(self, tab_id: str, url: str) -> None:
        self.drain()
        self._event("tab_navigated", tab_id=tab_id, url=url)

    def _document_changed(self, tab_id: str) -> None:
        self._event("document_changed", tab_id=tab_id)

    def _page_closed(self, tab_id: str) -> None:
        self.drain()
        self._tabs.pop(tab_id, None)
        streams = self._end_streams("tab_closed", tab_id)
        self._event("page_closed", tab_id=tab_id)
        self._close_later(streams)

    def _download_started(self, tab_id: str) -> None:
        self.drain()
        self._event("download_started", tab_id=tab_id)
