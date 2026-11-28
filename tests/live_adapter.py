from __future__ import annotations

import asyncio
import contextlib
import itertools
import json
import os
from collections.abc import AsyncIterator, Callable, Mapping, Sequence
from pathlib import Path
from typing import IO, Any, Final, cast

from benchmark.efficiency.usage import ProcessRecord, descendants
from boundary.adapter_client import (
    AdapterCodec,
    AdapterFrameDecoder,
    Event,
    Hello,
    OptionOf,
    ProtocolViolation,
    Refused,
    Request,
    Result,
    Violation,
    Welcome,
)
from tests.process_table import process_snapshot

ADAPTER_BIN_ENV: Final = "BETAKE_FIREFOX_ADAPTER_BIN"
BROKER_BIN_ENV: Final = "BETAKE_BROKER_BIN"
ADAPTER_NAME: Final = "betake-firefox-adapter"
CODEC: Final = AdapterCodec()
SCHEMA: Final = CODEC.schema
READ_BYTES: Final = 1024 * 1024
EXIT_SECONDS: Final = 60.0
HELLO_SECONDS: Final = 30.0
EVENT_SECONDS: Final = 30.0
KEEP_CROP: Final = {"kind": "keep"}
ARGUMENT_DEFAULTS: Final[Mapping[str, Mapping[str, object]]] = {
    "stream_encoded_open": {"stills": True, "profile": "constrained-baseline"},
    "stream_control": {"crop": KEEP_CROP, "keyframe": False},
    "run_page_script": {"argument": None},
}
STREAM_OPENERS: Final[Mapping[str, str]] = {
    "stream_tab": "stream_frames_open",
    "stream_encoded": "stream_encoded_open",
}
STREAM_PASSES: Final[Mapping[str, str]] = {
    "stream_frame": "frame",
    "stream_encoded": "message",
}
HANDLER_EVENTS: Final[Mapping[str, tuple[str, tuple[str, ...]]]] = {
    name: (
        cast("str", member.spec["event"]),
        tuple(cast("list[str]", member.spec.get("passes", []))),
    )
    for name, member in SCHEMA.seam.items()
    if member.shape == "handler"
}


class Record(dict[str, Any]):
    def __getattr__(self, name: str) -> Any:
        try:
            return self[name]
        except KeyError:
            raise AttributeError(name) from None


def records(value: object) -> Any:
    if isinstance(value, Mapping):
        return Record(
            {
                key: records(item)
                for key, item in cast("Mapping[str, object]", value).items()
            }
        )
    if isinstance(value, (list, tuple)):
        return tuple(records(item) for item in cast("Sequence[object]", value))
    return value


class AdapterError(Exception):
    def __init__(self, operation: str, error: Mapping[str, object]) -> None:
        self.operation = operation
        self.error = records(error)
        super().__init__(f"{operation} failed: {json.dumps(error, default=repr)}")

    @property
    def kind(self) -> str:
        return cast("str", self.error["kind"])

    @property
    def code(self) -> str | None:
        return self.error.get("code")

    @property
    def detail(self) -> str | None:
        return self.error.get("detail")

    @property
    def cause(self) -> str | None:
        return self.error.get("cause")


class AdapterGone(RuntimeError):
    pass


def adapter_program(environ: Mapping[str, str] = os.environ) -> Path:
    named = environ.get(ADAPTER_BIN_ENV)
    if named:
        executable = Path(named).absolute()
        if not executable.is_file():
            raise AdapterGone(f"{ADAPTER_BIN_ENV} names no file: {executable}")
        return executable
    broker = environ.get(BROKER_BIN_ENV)
    if broker:
        return Path(broker).absolute().with_name(ADAPTER_NAME)
    raise AdapterGone(
        f"{ADAPTER_BIN_ENV} is unset; run devenv shell -- ci/tier1 unit or "
        f"devenv shell -- ci/live, which build {ADAPTER_NAME} with cargo, "
        f"or set {ADAPTER_BIN_ENV} to a {ADAPTER_NAME} binary"
    )


def request_arguments(
    operation: str, positional: Sequence[object], named: Mapping[str, object]
) -> dict[str, object]:
    request = SCHEMA.requests[operation]
    names = [item.name for item in request.arguments]
    if len(positional) > len(names):
        raise TypeError(f"{operation} takes {len(names)} arguments")
    arguments = {
        **ARGUMENT_DEFAULTS.get(operation, {}),
        **dict(zip(names, positional, strict=False)),
    }
    for name, value in named.items():
        if name not in names:
            raise TypeError(f"{operation} has no argument {name}")
        arguments[name] = value
    for item in request.arguments:
        if item.name not in arguments:
            if not isinstance(item.type, OptionOf):
                raise TypeError(f"{operation} needs {item.name}")
            arguments[item.name] = None
    return arguments


class LiveAdapter:
    def __init__(
        self,
        config: Mapping[str, object],
        config_path: Path,
        *,
        program: Path | None = None,
        log_path: Path | None = None,
    ) -> None:
        self.config = dict(config)
        self.config_path = config_path
        self.program = adapter_program() if program is None else program
        self.log_path = log_path or config_path.with_suffix(".log")
        self.welcome: Welcome | None = None
        self.events: list[Event] = []
        self._process: asyncio.subprocess.Process | None = None
        self._log: IO[bytes] | None = None
        self._reader: asyncio.Task[None] | None = None
        self._ids = itertools.count(1)
        self._pending: dict[int, tuple[str, asyncio.Future[object]]] = {}
        self._answer: asyncio.Future[Welcome] | None = None
        self._arrived = asyncio.Event()
        self._streams: dict[int, Callable[[Any], object]] = {}
        self._handlers: dict[str, Callable[..., object]] = {}
        self._page_loads: dict[str, list[Any]] = {}
        self._file_choosers: set[str] = set()
        self._dialogs: dict[str, list[Any]] = {}
        self._open_dialogs: dict[str, Any] = {}
        self._held_pointers: dict[str, Any] = {}
        self._launch_configuration: Any = None
        self._lost: BaseException | None = None
        self.tab_ids: list[str] = []

    @property
    def profile_dir(self) -> Path:
        return Path(cast("str", self.config["profile_dir"]))

    @property
    def running(self) -> bool:
        return self._process is not None and self._process.returncode is None

    @property
    def adapter_pid(self) -> int | None:
        return None if self._process is None else self._process.pid

    async def open(self) -> Welcome:
        if self.welcome is not None and self.running:
            return self.welcome
        root = self.config.get("isolated_test_root")
        if isinstance(root, str):
            Path(root).mkdir(mode=0o700, parents=True, exist_ok=True)
            Path(root).chmod(0o700)
        self.config_path.parent.mkdir(parents=True, exist_ok=True)
        self.config_path.write_text(json.dumps(self.config), encoding="utf-8")
        self.config_path.chmod(0o600)
        self._log = self.log_path.open("ab")
        self._lost = None
        self._process = await asyncio.create_subprocess_exec(
            str(self.program),
            "--config",
            str(self.config_path),
            stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE,
            stderr=self._log,
        )
        loop = asyncio.get_running_loop()
        self._answer = loop.create_future()
        self._reader = asyncio.create_task(self._read(self._process))
        self._write(CODEC.encode(Hello(SCHEMA.minors, SCHEMA.major)))
        async with asyncio.timeout(HELLO_SECONDS):
            self.welcome = await self._answer
        return self.welcome

    async def start(self) -> None:
        await self.open()
        await self.call("start")

    async def stop(self) -> None:
        if self.running:
            with contextlib.suppress(AdapterError, AdapterGone):
                await self.call("stop")
        await self.aclose()

    async def aclose(self) -> None:
        process = self._process
        if process is not None:
            if process.stdin is not None and not process.stdin.is_closing():
                process.stdin.close()
            try:
                async with asyncio.timeout(EXIT_SECONDS):
                    await process.wait()
            except TimeoutError:
                with contextlib.suppress(ProcessLookupError):
                    process.kill()
                await process.wait()
        if self._reader is not None:
            with contextlib.suppress(BaseException):
                await self._reader
        if self._log is not None:
            self._log.close()
        self._process = None
        self._reader = None
        self._log = None
        self.welcome = None

    def log_text(self) -> str:
        try:
            return self.log_path.read_text(encoding="utf-8", errors="replace")
        except OSError:
            return ""

    async def call(
        self, operation: str, /, *positional: object, **named: object
    ) -> Any:
        deadline_ms = cast("int | None", named.pop("deadline_ms", None))
        arguments = request_arguments(operation, positional, named)
        _, result = self._send(operation, arguments, deadline_ms)
        value = records(await result)
        if operation == "create_tab":
            self._opened(value["tab_id"])
        elif operation == "close_tab":
            self._closed(cast("str", arguments["tab_id"]))
        return value

    def _opened(self, tab_id: str) -> None:
        if tab_id not in self.tab_ids:
            self.tab_ids.append(tab_id)

    def _closed(self, tab_id: str) -> None:
        if tab_id in self.tab_ids:
            self.tab_ids.remove(tab_id)

    def _send(
        self,
        operation: str,
        arguments: Mapping[str, object],
        deadline_ms: int | None = None,
    ) -> tuple[int, asyncio.Future[object]]:
        if not self.running:
            raise AdapterGone(
                f"the adapter is not running, so {operation} was not sent"
            )
        request_id = next(self._ids)
        result: asyncio.Future[object] = asyncio.get_running_loop().create_future()
        self._pending[request_id] = (operation, result)
        self._write(
            CODEC.encode(Request(request_id, operation, deadline_ms, arguments))
        )
        return request_id, result

    def __getattr__(self, name: str) -> Any:
        if name.startswith("_") or name not in SCHEMA.requests:
            raise AttributeError(name)

        async def call(*positional: object, **named: object) -> Any:
            return await self.call(name, *positional, **named)

        return call

    @contextlib.asynccontextmanager
    async def stream(
        self,
        member: str,
        tab_id: str,
        deliver: Callable[[Any], object],
        **named: object,
    ) -> AsyncIterator[int]:
        operation = STREAM_OPENERS[member]
        arguments = request_arguments(operation, (tab_id,), named)
        stream, result = self._send(operation, arguments)
        self._streams[stream] = deliver
        try:
            await result
        except BaseException:
            self._streams.pop(stream, None)
            raise
        try:
            yield stream
        finally:
            self._streams.pop(stream, None)
            if self.running:
                with contextlib.suppress(AdapterError, AdapterGone):
                    await self.call("stream_close", stream)

    def stream_tab(
        self, tab_id: str, on_frame: Callable[[Any], object]
    ) -> contextlib.AbstractAsyncContextManager[int]:
        return self.stream("stream_tab", tab_id, on_frame)

    def stream_encoded(
        self, tab_id: str, on_message: Callable[[Any], object], **named: object
    ) -> contextlib.AbstractAsyncContextManager[int]:
        return self.stream("stream_encoded", tab_id, on_message, **named)

    def set_handler(self, member: str, handler: Callable[..., object]) -> None:
        self._handlers[HANDLER_EVENTS[member][0]] = handler

    def set_page_opened_handler(self, handler: Callable[..., object]) -> None:
        self.set_handler("set_page_opened_handler", handler)

    def set_navigation_handler(self, handler: Callable[..., object]) -> None:
        self.set_handler("set_navigation_handler", handler)

    def set_page_closed_handler(self, handler: Callable[..., object]) -> None:
        self.set_handler("set_page_closed_handler", handler)

    def set_document_changed_handler(self, handler: Callable[..., object]) -> None:
        self.set_handler("set_document_changed_handler", handler)

    def set_download_started_handler(self, handler: Callable[..., object]) -> None:
        self.set_handler("set_download_started_handler", handler)

    def take_page_loads(self, tab_id: str) -> tuple[Any, ...]:
        return tuple(self._page_loads.pop(tab_id, ()))

    def take_unanswered_file_chooser(self, tab_id: str) -> bool:
        if tab_id in self._file_choosers:
            self._file_choosers.discard(tab_id)
            return True
        return False

    def take_dialogs(self, tab_id: str) -> tuple[Any, ...]:
        return tuple(self._dialogs.pop(tab_id, ()))

    def open_dialog(self, tab_id: str) -> Any:
        return self._open_dialogs.get(tab_id)

    def held_pointer(self, tab_id: str) -> Any:
        return self._held_pointers.get(tab_id)

    @property
    def launch_configuration(self) -> Any:
        return self._launch_configuration

    def events_named(self, name: str) -> list[Any]:
        return [records(event.data) for event in self.events if event.name == name]

    async def event(
        self,
        name: str,
        matches: Callable[[Any], bool] = lambda data: True,
        *,
        after: int = 0,
        timeout: float = EVENT_SECONDS,
    ) -> Any:
        async with asyncio.timeout(timeout):
            while True:
                for event in self.events[after:]:
                    data = records(event.data)
                    if event.name == name and matches(data):
                        return data
                if (
                    self._lost is not None
                    or self._reader is None
                    or self._reader.done()
                ):
                    raise AdapterGone(f"the adapter ended before a {name} event")
                self._arrived.clear()
                await self._arrived.wait()

    def browsers(self) -> tuple[ProcessRecord, ...]:
        pid = self.adapter_pid
        if pid is None:
            return ()
        snapshot = [record for record in process_snapshot() if not record.defunct]
        below = descendants(snapshot, pid)
        browsing = [
            record
            for record in snapshot
            if record.pid in below
            and any(token == "-profile" for token in record.command.split())
        ]
        launched = {record.pid for record in browsing}
        return tuple(record for record in browsing if record.parent_pid not in launched)

    def browser_pid_for(self, profile_dir: Path) -> int | None:
        wanted = {str(profile_dir), os.path.realpath(profile_dir)}
        for record in self.browsers():
            tokens = record.command.split()
            for token, following in itertools.pairwise(tokens):
                if token == "-profile" and following in wanted:
                    return record.pid
        return None

    @property
    def browser_pid(self) -> int | None:
        return self.browser_pid_for(self.profile_dir)

    def _write(self, data: bytes) -> None:
        process = self._process
        if process is None or process.stdin is None or process.stdin.is_closing():
            raise AdapterGone("the adapter's input is closed")
        process.stdin.write(data)

    async def _read(self, process: asyncio.subprocess.Process) -> None:
        decoder = AdapterFrameDecoder()
        stdout = process.stdout
        assert stdout is not None
        try:
            while chunk := await stdout.read(READ_BYTES):
                for raw in decoder.feed(chunk):
                    operations = {
                        request_id: operation
                        for request_id, (operation, _) in self._pending.items()
                    }
                    self._arrive(CODEC.decode(raw, operations))
            await process.wait()
            self._lose(AdapterGone(f"the adapter exited with {process.returncode}"))
        except ProtocolViolation as violation:
            self._lose(AdapterGone(f"the adapter broke the protocol: {violation}"))
        except BaseException as error:
            self._lose(error)
            raise

    def _arrive(self, message: object) -> None:
        if isinstance(message, Welcome):
            if self._answer is not None and not self._answer.done():
                self._answer.set_result(message)
            return
        if isinstance(message, (Refused, Violation)):
            self._lose(AdapterGone(f"the adapter sent {message}"))
            return
        if isinstance(message, Result):
            operation, result = self._pending.pop(message.request_id)
            if result.done():
                return
            if message.error is None:
                result.set_result(message.value)
            else:
                result.set_exception(AdapterError(operation, message.error))
            return
        assert isinstance(message, Event)
        self.events.append(message)
        self._observe(message)
        self._arrived.set()

    def _observe(self, event: Event) -> None:
        data = records(event.data)
        if event.name in STREAM_PASSES:
            deliver = self._streams.get(data["stream"])
            if deliver is not None:
                deliver(data[STREAM_PASSES[event.name]])
            return
        if event.name == "page_loaded":
            self._page_loads.setdefault(data["tab_id"], []).append(data["load"])
        elif event.name == "page_opened":
            self._opened(data["opened"]["tab"]["tab_id"])
        elif event.name == "page_closed":
            self._page_loads.pop(data["tab_id"], None)
            self._closed(data["tab_id"])
        elif event.name == "file_chooser_opened":
            self._file_choosers.add(data["tab_id"])
        elif event.name == "dialog_opened":
            self._dialogs.setdefault(data["tab_id"], []).append(data["dialog"])
            self._open_dialogs[data["tab_id"]] = data["dialog"]
        elif event.name == "dialog_closed":
            self._open_dialogs.pop(data["tab_id"], None)
        elif event.name == "pointer_held":
            self._held_pointers[data["tab_id"]] = data["point"]
        elif event.name == "launch_configuration":
            self._launch_configuration = data["configuration"]
        handler = self._handlers.get(event.name)
        if handler is not None:
            passes = HANDLER_EVENTS_BY_EVENT[event.name]
            handler(*(data[name] for name in passes))

    def _lose(self, error: BaseException) -> None:
        self._lost = error
        if self._answer is not None and not self._answer.done():
            self._answer.set_exception(error)
        for _, result in self._pending.values():
            if not result.done():
                result.set_exception(error)
        self._pending.clear()
        self._arrived.set()


HANDLER_EVENTS_BY_EVENT: Final[Mapping[str, tuple[str, ...]]] = {
    event: passes for event, passes in HANDLER_EVENTS.values()
}
