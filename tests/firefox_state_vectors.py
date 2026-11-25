from __future__ import annotations

import asyncio
import base64
import dataclasses
import json
import tempfile
from collections.abc import Awaitable, Callable, Iterator, Mapping, Sequence
from contextlib import AbstractContextManager, ExitStack, contextmanager, suppress
from pathlib import Path
from typing import Any, Final
from unittest import mock

from betake import response_bodies
from betake.downloads import MAX_PENDING_DOWNLOADS_PER_TAB, DownloadedFile
from betake.driver import DriverDialog, DriverPoint, VisibleInputMarker
from betake.firefox_data import (
    DATA_BODY_EVENT,
    DATA_RESPONSE_EVENT,
    FirefoxResponseTap,
    decoded_body,
)
from betake.firefox_downloads import (
    DOWNLOAD_AWAIT_COMMAND,
    DOWNLOAD_FOLDER,
    FirefoxDownloads,
)
from betake.firefox_driver import (
    TAB_CLOSED_EVENT,
    FirefoxBuild,
    FirefoxDriver,
    FirefoxDriverConfig,
    FirefoxRelease,
)
from betake.firefox_install import MACOS
from betake.firefox_page import FirefoxPageReads, FirefoxTarget
from betake.firefox_signals import FirefoxPageLoads
from betake.held_dialogs import HeldDialogs
from betake.page_activity import (
    MAX_EXTERNAL_APP_SCHEMES_PER_TAB,
    MAX_PENDING_DIALOGS_PER_TAB,
    SETTLE_REQUEST_HOLD_SECONDS,
    PageActivityTracker,
    RequestsInFlight,
)
from betake.page_data import (
    DATA_BODY_MAX_BYTES,
    DATA_FRESH_DOCUMENT_SECONDS,
    DATA_LOADING_POLL_SECONDS,
    DATA_MAX_READING,
    DATA_TAB_MAX_BYTES,
    DATA_TAB_MAX_ENTRIES,
    is_json_type,
    redacted_json,
    safe_url,
)
from betake.page_loads import MAX_PENDING_LOADS_PER_TAB
from betake.protocol import ProtocolError
from betake.response_bodies import ResponseBodies
from betake.uploads import UploadFile

FIXTURE_ROOT: Final = (
    Path(__file__).resolve().parents[1] / "fixtures" / "firefox" / "state"
)
REGENERATE: Final = "devenv shell -- uv run python -m tests.firefox_state_vectors"
TURNS: Final = 12
IN_FLIGHT_WINDOW_SECONDS: Final = 60.0
DOWNLOADS_PLACEHOLDER: Final = "{downloads}"
PROFILE_PLACEHOLDER: Final = "{profile}"
OWN_COMMANDS: Final = frozenset(
    {"dialog_answer", "download_discard", DOWNLOAD_AWAIT_COMMAND}
)
READING: Final = (
    "Each step is one extension event or one call, with what the Python adapter did: "
    "events are the adapter events the broker must receive to keep what the driver "
    "would have answered, commands are the requests sent to the extension, read is "
    "the body handed to redaction with what redaction returned, and tabs holds each "
    "tab's state where it is not empty. A download that was taken carries the path "
    "the adapter went on to read, or the failure it reported without reading. Absent "
    "keys mean none."
)
MIRRORS: Final = (
    "The bounded queues the Python driver keeps for the broker to take. The adapter "
    "protocol sends each entry as an event, so these bounds belong to the broker's "
    "mirrors of those events."
)

Step = dict[str, Any]


class Clock:
    def __init__(self) -> None:
        self.ms = 0

    def monotonic(self) -> float:
        return self.ms / 1000


class ScriptedLoop:
    def __init__(self, clock: Clock) -> None:
        self._clock = clock
        self.pauses: list[int] = []
        self.arrived: Callable[[], Any] | None = None

    def __getattr__(self, name: str) -> object:
        return getattr(asyncio, name)

    async def sleep(self, pause: float) -> None:
        await self._pass(pause)

    async def wait(
        self, tasks: object, *, timeout: float, return_when: object
    ) -> tuple[set[object], set[object]]:
        del tasks, return_when
        await self._pass(timeout)
        return set(), set()

    async def to_thread(self, function: Callable[..., Any], *arguments: object) -> Any:
        return function(*arguments)

    async def _pass(self, pause: float) -> None:
        whole = round(pause * 1000)
        if whole <= 0 or abs(pause * 1000 - whole) > 1e-6:
            raise AssertionError(f"a pause of {pause!r} s is not whole milliseconds")
        self.pauses.append(whole)
        self._clock.ms += whole
        if self.arrived is not None:
            await self.arrived()


class RecordedRequests(RequestsInFlight):
    def __init__(self, run: Run, clock: Callable[[], float]) -> None:
        super().__init__(clock)
        self._run = run

    def started(self, owner: object, request: object) -> None:
        known = request in self._started.get(owner, {})
        super().started(owner, request)
        if not known:
            self._run.emit("network_request_started", owner, request=request)

    def ended(self, owner: object, request: object) -> None:
        known = request in self._started.get(owner, {})
        super().ended(owner, request)
        if known:
            self._run.emit("network_request_ended", owner, request=request)


class RecordedActivity(PageActivityTracker):
    def __init__(self, run: Run) -> None:
        super().__init__()
        self._run = run

    def dialog_opened(self, tab_id: str, kind: str, message: str) -> None:
        super().dialog_opened(tab_id, kind, message)
        self._run.emit(
            "dialog_opened",
            tab_id,
            dialog=dataclasses.asdict(self._dialogs[tab_id][-1]),
            held=False,
        )

    def external_app_requested(self, tab_id: str, scheme: str) -> None:
        super().external_app_requested(tab_id, scheme)
        self._run.emit("external_app_requested", tab_id, scheme=scheme)

    def print_requested(self, tab_id: str) -> None:
        super().print_requested(tab_id)
        self._run.emit("print_requested", tab_id)


class RecordedDialogs(HeldDialogs):
    def __init__(self, run: Run) -> None:
        super().__init__()
        self._run = run

    def hold(self, tab_id: str, handle: object, dialog: DriverDialog) -> bool:
        held = super().hold(tab_id, handle, dialog)
        if held:
            self._run.emit(
                "dialog_opened", tab_id, dialog=dataclasses.asdict(dialog), held=True
            )
        return held


class ScriptedDriver(FirefoxDriver):
    def __init__(self, root: Path, run: Run, bodies: ResponseBodies) -> None:
        super().__init__(
            FirefoxDriverConfig(
                profile_dir=root / "profile",
                browser_dir=root / "browser",
                build=FirefoxBuild.SIGNED,
                release=FirefoxRelease("1.0", "1"),
                profile_authority_path=root / "authority.json",
                platform=MACOS,
            )
        )
        self._script = run
        self._tap = FirefoxResponseTap(
            bodies, RecordedRequests(run, run.clock.monotonic)
        )
        self._activity = RecordedActivity(run)
        self._dialogs = RecordedDialogs(run)
        self.set_download_started_handler(
            lambda tab_id: run.emit("download_started", tab_id)
        )

    async def _call(
        self, method: str, params: Mapping[str, object] | None = None
    ) -> object:
        return await self._script.called(method, dict(params or {}))

    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
        point: DriverPoint | None = None,
    ) -> None:
        del tab_id, target, mark_visible_input, point
        await self._script.run_nested()

    async def _collect(self, pending: Any) -> DownloadedFile:
        collected: Step = {
            "download": pending.handle,
            "filename": pending.filename,
            "declared": pending.declared,
        }
        self._script.collected.append(collected)
        self._script.collecting.add(pending.handle)
        try:
            file = await FirefoxDownloads._collect(self, pending)
        finally:
            self._script.collecting.discard(pending.handle)
        if "read" not in collected:
            collected["failure"] = None if file.failure is None else file.failure.value
        return file

    async def _read_download(self, reported: object) -> bytes | None:
        if isinstance(reported, str):
            self._script.collected[-1]["read"] = self._script.placeholder(reported)
        return await FirefoxDownloads._read_download(self, reported)


class Run:
    def __init__(self, root: Path, sequence: Mapping[str, Any]) -> None:
        self.clock = Clock()
        self.loop = ScriptedLoop(self.clock)
        self.limits = {**DEFAULT_LIMITS, **sequence.get("limits", {})}
        self.bodies = ResponseBodies(
            max_body_bytes=self.limits["max_body_bytes"],
            max_bytes=self.limits["max_bytes"],
            max_entries=self.limits["max_entries"],
            max_reading=self.limits["max_reading"],
            fresh_document_s=self.limits["fresh_document_ms"] / 1000,
        )
        self.driver = ScriptedDriver(root, self, self.bodies)
        self.profile = root / "profile"
        self.downloads = self.profile / DOWNLOAD_FOLDER
        self.downloads.mkdir(parents=True)
        self.tabs: list[str] = []
        self.events: list[Step] = []
        self.commands: list[list[object]] = []
        self.reads: list[Step] = []
        self.collected: list[Step] = []
        self.collecting: set[str] = set()
        self.discards: list[list[object]] = []
        self.urls: dict[tuple[str, str], str] = {}
        self.holds: dict[int, AbstractContextManager[None]] = {}
        self.settles: dict[str, asyncio.Future[str | None]] = {}
        self.page_settle: Callable[[], Awaitable[None]] | None = None
        self.blocked: list[asyncio.Future[None]] = []
        self.uploading: set[str] = set()
        self.nested: list[Step] = []
        self.ran: list[Step] = []
        self.reply: object = None
        self.answered = True

    def emit(self, event: str, tab: object, **fields: object) -> None:
        self.events.append({"event": event, "tab": tab, **fields})

    def placeholder(self, path: str) -> str:
        return path.replace(str(self.downloads), DOWNLOADS_PLACEHOLDER).replace(
            str(self.profile), PROFILE_PLACEHOLDER
        )

    def _actual(self, path: object) -> object:
        if not isinstance(path, str):
            return path
        return path.replace(DOWNLOADS_PLACEHOLDER, str(self.downloads)).replace(
            PROFILE_PLACEHOLDER, str(self.profile)
        )

    async def called(self, method: str, params: dict[str, object]) -> object:
        if method == "download_discard" and params["download"] in self.collecting:
            self.discards.append([method, params])
        elif method in OWN_COMMANDS:
            self.commands.append([method, params])
        if method == DOWNLOAD_AWAIT_COMMAND:
            await self.run_nested()
            return self.reply
        if method == "upload_arm":
            return {"window": 1}
        if method == "upload_answered":
            return "answered" if self.answered else "absent"
        return None

    async def run_nested(self) -> None:
        nested, self.nested = self.nested, []
        for step in nested:
            self.ran.append(await self.step(step))

    def redacted(self, body: bytes) -> bytes:
        read: Step = {"body_hex": body.hex(), "content": None}
        self.reads.append(read)
        content = redacted_json(body)
        read["content"] = content.decode("utf-8")
        return content

    async def step(self, step: Step) -> Step:
        outer = self.events, self.commands, self.reads, self.ran
        self.events, self.commands, self.reads, self.ran = [], [], [], []
        try:
            expect = await self._run(step)
            await drain()
            if self.events:
                expect["events"] = self.events
            if self.commands:
                expect["commands"] = self.commands
            if self.reads:
                (expect["read"],) = self.reads
            during = self.ran
        finally:
            self.events, self.commands, self.reads, self.ran = outer
        interrupted = [name for name, settle in self.settles.items() if settle.done()]
        for name in interrupted:
            if self.settles.pop(name).result() is not None:
                raise AssertionError(f"settle {name} was not interrupted")
        if interrupted:
            expect["interrupted"] = interrupted
        tabs = await self._probe()
        if tabs:
            expect["tabs"] = tabs
        annotated = {**step, "expect": expect}
        if during:
            annotated["during"] = during
        return annotated

    async def _run(self, step: Step) -> Step:
        operation = step["op"]
        if operation == "open":
            self.driver._tabs[step["tab"]] = step["handle"]
            self.driver._handles[step["handle"]] = step["tab"]
            if step["tab"] not in self.tabs:
                self.tabs.append(step["tab"])
            return {}
        if operation == "advance":
            self.clock.ms += step["ms"]
            return {}
        if operation == "event":
            return await self._event(step["message"])
        if operation == "hold":
            hold = self.driver.holding_dialogs(step["tab"])
            hold.__enter__()
            self.holds[step["hold"]] = hold
            return {}
        if operation == "release":
            self.holds.pop(step["hold"]).__exit__(None, None, None)
            return {}
        if operation == "answer":
            return await self._answer(step)
        if operation == "settle":
            return await self._settle(step)
        if operation == "await_download":
            return await self._await_download(step)
        if operation == "take_downloads":
            return await self._take_downloads(step)
        if operation == "upload":
            return await self._upload(step)
        if operation == "captured":
            return await self._captured(step)
        if operation == "reset":
            await self.driver._teardown(
                shutdown_failure_detail=None, require_exit=False
            )
            return {}
        raise AssertionError(f"unknown operation {operation}")

    async def _event(self, message: Mapping[str, Any]) -> Step:
        handle, name = message.get("tab"), message.get("name")
        request = message.get("request")
        before = self._open_dialogs()
        actual = dict(message)
        if "path" in actual:
            actual["path"] = self._actual(actual["path"])
        self.driver._on_event(actual)
        await drain()
        if isinstance(handle, str) and isinstance(request, str):
            url = message.get("url")
            if name == DATA_RESPONSE_EVENT and isinstance(url, str):
                self.urls[handle, request] = url
            if name == DATA_BODY_EVENT and self.reads:
                (read,) = self.reads
                read["url"] = safe_url(self.urls.get((handle, request), ""))
        if name != TAB_CLOSED_EVENT:
            self._report_closed(before)
        self._report_queues()
        return {}

    def _open_dialogs(self) -> dict[str, DriverDialog | None]:
        return {tab: self.driver.open_dialog(tab) for tab in self.tabs}

    def _report_closed(self, before: Mapping[str, DriverDialog | None]) -> None:
        for tab, dialog in self._open_dialogs().items():
            if before[tab] is not None and dialog is None:
                self.emit("dialog_closed", tab)

    def _report_queues(self) -> None:
        for tab in self.tabs:
            for load in self.driver.take_page_loads(tab):
                self.emit("page_loaded", tab, load=dataclasses.asdict(load))
            if tab in self.uploading:
                continue
            if self.driver.take_unanswered_file_chooser(tab):
                self.emit("file_chooser_opened", tab)

    async def _answer(self, step: Step) -> Step:
        before = self._open_dialogs()
        try:
            await self.driver.answer_dialog(
                step["tab"], accept=step["accept"], text=step.get("text")
            )
        except ProtocolError as error:
            return {"result": {"refused": error.detail}}
        finally:
            self._report_closed(before)
        return {"result": {"answered": True}}

    async def _settle(self, step: Step) -> Step:
        work = step["work"]
        outcome: list[str] = []

        async def working() -> None:
            if work == "raises":
                raise RuntimeError("detached")
            if work == "blocked":
                blocked: asyncio.Future[None] = (
                    asyncio.get_running_loop().create_future()
                )
                self.blocked.append(blocked)
                await blocked
            outcome.append("settled")

        async def settling() -> str | None:
            await self.driver.settle(step["tab"], quiet_ms=0, timeout_ms=0)
            return outcome[0] if outcome else None

        self.page_settle = working
        settle = asyncio.ensure_future(settling())
        await drain()
        self.page_settle = None
        if not settle.done():
            self.settles[step["id"]] = settle
            return {"result": "pending"}
        if settle.exception() is not None:
            return {"result": "raised"}
        return {"result": "interrupted" if settle.result() is None else "returned"}

    async def _await_download(self, step: Step) -> Step:
        self.reply = step["reply"]
        self.nested = list(step.get("during", []))
        wait = await self.driver.await_download(
            step["tab"], since_ms=step["since_ms"], timeout_ms=step["timeout_ms"]
        )
        return {"result": {"started": wait.started, "loading": wait.loading}}

    async def _take_downloads(self, step: Step) -> Step:
        self.collected, self.discards = [], []
        taking = asyncio.ensure_future(
            self.driver.take_downloads(step["tab"], timeout_ms=step["timeout_ms"])
        )
        await drain()
        self.nested = list(step.get("during", []))
        await self.run_nested()
        await taking
        self.commands.extend(self.discards)
        return {"result": self.collected}

    async def _upload(self, step: Step) -> Step:
        tab = step["tab"]
        self.answered = step["answered"]
        self.nested = list(step.get("during", []))
        self.uploading.add(tab)
        try:
            with suppress(ProtocolError):
                await self.driver.upload(
                    tab,
                    UploadFile("a.txt", b"a"),
                    target=FirefoxTarget(0, "document", "element"),
                    mark_visible_input=lambda: None,
                )
        finally:
            self.uploading.discard(tab)
            self._report_queues()
        return {}

    async def _captured(self, step: Step) -> Step:
        began = self.clock.ms
        waiting = sorted(step.get("during", []), key=lambda entry: entry["after_ms"])
        ran: list[Step] = []

        async def arrived() -> None:
            while waiting and waiting[0]["after_ms"] <= self.clock.ms - began:
                if waiting[0]["after_ms"] != self.clock.ms - began:
                    raise AssertionError("a step during a wait must fall on a pause")
                ran.append(await self.step(waiting.pop(0)))

        self.loop.pauses, self.loop.arrived = [], arrived
        try:
            responses = await self.driver._tap.captured(
                step["tab"], step["timeout_ms"] / 1000
            )
        finally:
            self.loop.arrived = None
        if waiting:
            raise AssertionError("a step during a wait never ran")
        self.ran = ran
        return {
            "result": {
                "pauses_ms": self.loop.pauses,
                "responses": [
                    {
                        "sequence": response.sequence,
                        "url": response.url,
                        "size": response.size,
                        "content": response.content.decode("utf-8"),
                    }
                    for response in responses
                ],
            }
        }

    async def _probe(self) -> dict[str, Step]:
        tap = self.driver._tap
        probed: dict[str, Step] = {}
        for tab in self.tabs:
            dialog = self.driver.open_dialog(tab)
            state = {
                "open_dialog": None if dialog is None else dataclasses.asdict(dialog),
                "loading": tap.loading(tab),
                "holding": tap.holding(tab),
                "in_flight": tap.in_flight(tab, IN_FLIGHT_WINDOW_SECONDS),
                "kept": [item.sequence for item in await tap.captured(tab, 0.0)],
                "kept_bytes": self.bodies.kept_bytes(tab),
            }
            state = {name: value for name, value in state.items() if value}
            if state:
                probed[tab] = state
        return probed

    async def close(self) -> None:
        for settle in self.settles.values():
            settle.cancel()
        for blocked in self.blocked:
            blocked.cancel()
        with suppress(Exception):
            await self.driver._teardown(
                shutdown_failure_detail=None, require_exit=False
            )
        await drain()


async def drain() -> None:
    for _ in range(TURNS):
        await asyncio.sleep(0)


@contextmanager
def scripted(run: Run) -> Iterator[None]:
    def page_settle(driver: object, tab_id: str, **timing: int) -> Awaitable[None]:
        del driver, tab_id, timing
        if run.page_settle is None:
            raise AssertionError("a page settled outside a settle step")
        return run.page_settle()

    with ExitStack() as stack:
        stack.enter_context(mock.patch.object(FirefoxPageReads, "settle", page_settle))
        stack.enter_context(mock.patch.object(response_bodies, "time", run.clock))
        stack.enter_context(mock.patch.object(response_bodies, "asyncio", run.loop))
        stack.enter_context(
            mock.patch.object(response_bodies, "redacted_json", run.redacted)
        )
        yield


async def replay(sequence: Mapping[str, Any]) -> Step:
    with tempfile.TemporaryDirectory() as directory:
        run = Run(Path(directory).resolve(), sequence)
        with scripted(run):
            try:
                steps = [await run.step(step) for step in sequence["steps"]]
            finally:
                await run.close()
        return {**sequence, "limits": run.limits, "steps": steps}


DEFAULT_LIMITS: Final[Mapping[str, int]] = {
    "max_body_bytes": DATA_BODY_MAX_BYTES,
    "max_bytes": DATA_TAB_MAX_BYTES,
    "max_entries": DATA_TAB_MAX_ENTRIES,
    "max_reading": DATA_MAX_READING,
    "fresh_document_ms": round(DATA_FRESH_DOCUMENT_SECONDS * 1000),
}
AT_ONCE: Final[Mapping[str, int]] = {"fresh_document_ms": 0}
ONE: Final = ("h1", "tab-1")
TWO: Final = ("h2", "tab-2")


def wire(content: bytes) -> str:
    return base64.urlsafe_b64encode(content).decode()


def opened(*tabs: tuple[str, str]) -> list[Step]:
    return [{"op": "open", "handle": handle, "tab": tab} for handle, tab in tabs]


def event(handle: str, name: str, **fields: object) -> Step:
    return {"op": "event", "message": {"name": name, "tab": handle, **fields}}


def dialog(
    handle: str,
    name: str,
    kind: object,
    message: object = "Sure?",
    default: object = "",
) -> Step:
    return event(
        handle,
        "dialog_opened",
        dialog=name,
        kind=kind,
        message=message,
        default=default,
    )


def started(handle: str, name: str, filename: object = "report.csv") -> Step:
    return event(
        handle,
        "download_started",
        download=name,
        filename=filename,
        declared="text/csv",
    )


def finished(handle: str, name: str, **outcome: object) -> Step:
    return event(handle, "download_finished", download=name, **outcome)


def stored(handle: str, name: str) -> Step:
    return finished(handle, name, path=f"{DOWNLOADS_PLACEHOLDER}/download-{name}")


def requested(handle: str, request: str) -> Step:
    return event(handle, "data_request", request=request)


def ended(handle: str, request: str) -> Step:
    return event(handle, "data_request_ended", request=request)


def responded(
    handle: str,
    request: str,
    url: str,
    *,
    body: object = True,
    declared: object = "application/json",
    length: object = None,
    **extra: object,
) -> Step:
    return event(
        handle,
        "data_response",
        request=request,
        url=url,
        declared=declared,
        length=length,
        body=body,
        **extra,
    )


def arrived(handle: str, request: str, content: bytes | str | None) -> Step:
    return event(
        handle,
        "data_body",
        request=request,
        body=wire(content) if isinstance(content, bytes) else content,
    )


def received(handle: str, request: str, url: str, content: bytes) -> list[Step]:
    return [responded(handle, request, url), arrived(handle, request, content)]


def document(handle: str, request: str, url: str) -> list[Step]:
    return [
        responded(
            handle, request, url, body=False, declared="text/html", navigation=True
        ),
        event(handle, "tab_navigated", url=url),
    ]


def during(after_ms: int, step: Step) -> Step:
    return {"after_ms": after_ms, **step}


DIALOG_SEQUENCES: Final[Sequence[Mapping[str, Any]]] = (
    {
        "name": "a dialog is held only while its tab is holding",
        "steps": [
            *opened(ONE, TWO),
            dialog("h1", "d1", "confirm"),
            {"op": "hold", "hold": 1, "tab": "tab-1"},
            dialog("h2", "d2", "confirm"),
            dialog("h1", "d3", "confirm", "Delete everything?"),
            dialog("h1", "d4", "confirm", "Again?"),
            {"op": "release", "hold": 1},
        ],
    },
    {
        "name": "an alert is dismissed even while held",
        "steps": [
            *opened(ONE),
            {"op": "hold", "hold": 1, "tab": "tab-1"},
            dialog("h1", "d1", "alert", "Saved"),
            {"op": "release", "hold": 1},
        ],
    },
    {
        "name": "a dismissed prompt is reported without its default",
        "steps": [*opened(ONE), dialog("h1", "d1", "prompt", "Name", "Untitled")],
    },
    {
        "name": "a held dialog is answered once",
        "steps": [
            *opened(ONE),
            {"op": "hold", "hold": 1, "tab": "tab-1"},
            dialog("h1", "d1", "prompt", "Name", "Untitled"),
            {"op": "answer", "tab": "tab-1", "accept": True},
            dialog("h1", "d2", "prompt", "Name", "Untitled"),
            {"op": "answer", "tab": "tab-1", "accept": True, "text": "Atlas"},
            dialog("h1", "d3", "prompt", "Name", "Untitled"),
            {"op": "answer", "tab": "tab-1", "accept": False, "text": "Atlas"},
            dialog("h1", "d4", "confirm"),
            {"op": "answer", "tab": "tab-1", "accept": True},
            dialog("h1", "d5", "confirm"),
            {"op": "answer", "tab": "tab-1", "accept": False},
            {"op": "answer", "tab": "tab-1", "accept": False},
            event("h1", "dialog_closed", dialog="d5"),
            {"op": "release", "hold": 1},
        ],
    },
    {
        "name": "text is refused for a dialog that is not a prompt",
        "steps": [
            *opened(ONE),
            {"op": "hold", "hold": 1, "tab": "tab-1"},
            dialog("h1", "d1", "confirm"),
            {"op": "release", "hold": 1},
            {"op": "answer", "tab": "tab-1", "accept": True, "text": "yes"},
            {"op": "answer", "tab": "tab-1", "accept": False},
            {"op": "answer", "tab": "tab-1", "accept": False},
        ],
    },
    {
        "name": "a dialog the browser closed is released only by its own handle",
        "steps": [
            *opened(ONE, TWO),
            {"op": "hold", "hold": 1, "tab": "tab-1"},
            dialog("h1", "2", "confirm"),
            event("h1", "dialog_closed", dialog="1"),
            event("h2", "dialog_closed", dialog="2"),
            event("h1", "dialog_closed", dialog="2"),
            event("h1", "dialog_closed", dialog="2"),
            {"op": "release", "hold": 1},
        ],
    },
    {
        "name": "closing the tab or stopping the browser forgets the held dialog",
        "steps": [
            *opened(ONE, TWO),
            {"op": "hold", "hold": 1, "tab": "tab-1"},
            {"op": "hold", "hold": 2, "tab": "tab-2"},
            dialog("h1", "d1", "confirm"),
            dialog("h2", "d2", "confirm"),
            event("h1", "tab_closed"),
            {"op": "reset"},
            *opened(ONE),
            dialog("h1", "d3", "confirm"),
            {"op": "release", "hold": 1},
            {"op": "release", "hold": 2},
        ],
    },
    {
        "name": "holds nest",
        "steps": [
            *opened(ONE),
            {"op": "hold", "hold": 1, "tab": "tab-1"},
            {"op": "hold", "hold": 2, "tab": "tab-1"},
            {"op": "release", "hold": 1},
            dialog("h1", "d1", "confirm"),
            {"op": "answer", "tab": "tab-1", "accept": True},
            {"op": "release", "hold": 2},
            dialog("h1", "d2", "confirm"),
        ],
    },
    {
        "name": "a settle returns when a held dialog opens",
        "steps": [
            *opened(ONE, TWO),
            {"op": "settle", "id": "unheld", "tab": "tab-1", "work": "blocked"},
            {"op": "settle", "id": "quiet", "tab": "tab-1", "work": "returns"},
            {"op": "settle", "id": "failed", "tab": "tab-1", "work": "raises"},
            {"op": "hold", "hold": 1, "tab": "tab-1"},
            {"op": "settle", "id": "held", "tab": "tab-1", "work": "blocked"},
            {"op": "settle", "id": "other", "tab": "tab-2", "work": "blocked"},
            {"op": "settle", "id": "done", "tab": "tab-1", "work": "returns"},
            {"op": "settle", "id": "broken", "tab": "tab-1", "work": "raises"},
            dialog("h1", "d1", "alert", "Saved"),
            dialog("h1", "d2", "confirm"),
            {"op": "settle", "id": "late", "tab": "tab-1", "work": "blocked"},
            {"op": "settle", "id": "late-done", "tab": "tab-1", "work": "returns"},
            {"op": "answer", "tab": "tab-1", "accept": True},
            {"op": "settle", "id": "again", "tab": "tab-1", "work": "blocked"},
            {"op": "release", "hold": 1},
            {"op": "hold", "hold": 2, "tab": "tab-1"},
            dialog("h1", "d3", "prompt", "Name", "Untitled"),
            {"op": "release", "hold": 2},
        ],
    },
    {
        "name": "a dialog left open after its hold ends stops a settle at once",
        "steps": [
            *opened(ONE),
            {"op": "hold", "hold": 1, "tab": "tab-1"},
            dialog("h1", "d1", "confirm"),
            {"op": "release", "hold": 1},
            {"op": "settle", "id": "blocked", "tab": "tab-1", "work": "blocked"},
            {"op": "settle", "id": "done", "tab": "tab-1", "work": "returns"},
            {"op": "answer", "tab": "tab-1", "accept": False},
            {"op": "settle", "id": "after", "tab": "tab-1", "work": "blocked"},
        ],
    },
    {
        "name": "a malformed dialog is ignored",
        "steps": [
            *opened(ONE),
            {"op": "hold", "hold": 1, "tab": "tab-1"},
            dialog("h1", "d1", "beforeunload"),
            event(
                "h1",
                "dialog_opened",
                dialog=7,
                kind="confirm",
                message="Sure?",
                default="",
            ),
            dialog("h1", "d3", "confirm", None),
            dialog("h1", "d4", "confirm", "Sure?", None),
            {"op": "release", "hold": 1},
        ],
    },
)

DOWNLOAD_SEQUENCES: Final[Sequence[Mapping[str, Any]]] = (
    {
        "name": "the wait asks the browser only when nothing has started",
        "steps": [
            *opened(ONE, TWO),
            started("h1", "1"),
            {
                "op": "await_download",
                "tab": "tab-1",
                "since_ms": 40,
                "timeout_ms": 900,
                "reply": {"started": False, "loading": None},
            },
            {
                "op": "await_download",
                "tab": "tab-2",
                "since_ms": -5,
                "timeout_ms": -1,
                "reply": {"started": False, "loading": None},
            },
            {
                "op": "await_download",
                "tab": "tab-2",
                "since_ms": 40,
                "timeout_ms": 900,
                "reply": {"started": False, "loading": None},
                "during": [started("h2", "2")],
            },
        ],
    },
    {
        "name": "the wait passes on a page load still pending and nothing else",
        "steps": [
            *opened(ONE),
            *(
                {
                    "op": "await_download",
                    "tab": "tab-1",
                    "since_ms": 0,
                    "timeout_ms": 10,
                    "reply": reply,
                }
                for reply in (
                    {"started": False, "loading": "http://127.0.0.1:9/slow"},
                    {"started": False, "loading": None},
                    {"started": False, "loading": 7},
                    {"started": False},
                    None,
                )
            ),
        ],
    },
    {
        "name": "finished downloads are handed over in the order they started",
        "steps": [
            *opened(ONE),
            started("h1", "1", "C:\\reports\\Q3 report.csv"),
            started("h1", "2", ""),
            stored("h1", "2"),
            stored("h1", "1"),
            {"op": "take_downloads", "tab": "tab-1", "timeout_ms": 1000},
            {"op": "take_downloads", "tab": "tab-1", "timeout_ms": 1000},
        ],
    },
    {
        "name": "each download reports its own outcome",
        "steps": [
            *opened(ONE),
            *(started("h1", str(number)) for number in range(1, 9)),
            finished("h1", "1", failure="too_large"),
            finished("h1", "2", failure="disk"),
            finished("h1", "3", failure=7),
            finished("h1", "4"),
            finished("h1", "5", path=7),
            finished("h1", "6", path=f"{PROFILE_PLACEHOLDER}/elsewhere/download-6"),
            stored("h1", "7"),
            finished("h1", "7", failure="too_large"),
            {"op": "take_downloads", "tab": "tab-1", "timeout_ms": 0},
        ],
    },
    {
        "name": "a tab holds eight pending downloads and discards the rest",
        "steps": [
            *opened(ONE, TWO),
            *(
                started("h1", str(number))
                for number in range(1, MAX_PENDING_DOWNLOADS_PER_TAB + 1)
            ),
            started("h1", "9"),
            started("h1", "1"),
            started("h2", "10"),
            {"op": "take_downloads", "tab": "tab-1", "timeout_ms": 0},
            started("h1", "11"),
        ],
    },
    {
        "name": "a download that starts twice keeps its place",
        "steps": [
            *opened(ONE),
            started("h1", "1", "first.csv"),
            started("h1", "2", "second.csv"),
            stored("h1", "1"),
            started("h1", "1", "again.csv"),
            stored("h1", "2"),
            {"op": "take_downloads", "tab": "tab-1", "timeout_ms": 0},
        ],
    },
    {
        "name": "a download that finishes during the take is collected",
        "steps": [
            *opened(ONE),
            started("h1", "1"),
            {
                "op": "take_downloads",
                "tab": "tab-1",
                "timeout_ms": 5000,
                "during": [stored("h1", "1")],
            },
        ],
    },
    {
        "name": "a download that finishes before its tab closes waits for its collector",
        "steps": [
            *opened(ONE),
            started("h1", "1"),
            stored("h1", "1"),
            event("h1", "tab_closed"),
            {"op": "take_downloads", "tab": "tab-1", "timeout_ms": 1000},
        ],
    },
    {
        "name": "a download that finishes after its tab closed is handed over unfinished",
        "steps": [
            *opened(ONE),
            started("h1", "1"),
            event("h1", "tab_closed"),
            stored("h1", "1"),
            {"op": "take_downloads", "tab": "tab-1", "timeout_ms": 20},
        ],
    },
    {
        "name": "stopping the browser drops the downloads nobody took",
        "steps": [
            *opened(ONE),
            started("h1", "1"),
            {"op": "reset"},
            *opened(ONE),
            stored("h1", "1"),
            {"op": "take_downloads", "tab": "tab-1", "timeout_ms": 0},
            {
                "op": "await_download",
                "tab": "tab-1",
                "since_ms": 0,
                "timeout_ms": 0,
                "reply": {"started": False, "loading": None},
            },
        ],
    },
    {
        "name": "a take the browser stopped under waits out its time",
        "steps": [
            *opened(ONE),
            started("h1", "1"),
            {
                "op": "take_downloads",
                "tab": "tab-1",
                "timeout_ms": 20,
                "during": [{"op": "reset"}, *opened(ONE), stored("h1", "1")],
            },
        ],
    },
    {
        "name": "a take the browser stopped under leaves the next session's download",
        "steps": [
            *opened(ONE),
            started("h1", "1"),
            {
                "op": "take_downloads",
                "tab": "tab-1",
                "timeout_ms": 20,
                "during": [
                    {"op": "reset"},
                    *opened(ONE),
                    started("h1", "1", "next.csv"),
                ],
            },
            stored("h1", "1"),
            {"op": "take_downloads", "tab": "tab-1", "timeout_ms": 0},
        ],
    },
    {
        "name": "a take the browser stopped under reads no file from the old session",
        "steps": [
            *opened(ONE),
            started("h1", "1"),
            started("h1", "2"),
            stored("h1", "1"),
            {
                "op": "take_downloads",
                "tab": "tab-1",
                "timeout_ms": 20,
                "during": [
                    {"op": "reset"},
                    *opened(ONE),
                    started("h1", "3", "next.csv"),
                    finished("h1", "3", path=f"{DOWNLOADS_PLACEHOLDER}/download-1"),
                ],
            },
        ],
    },
    {
        "name": "a malformed download is ignored",
        "steps": [
            *opened(ONE),
            started("h1", "1", None),
            event("h1", "download_started", download=2, filename="a", declared="b"),
            event("h1", "download_started", download="3", filename="a", declared=None),
            event("h1", "download_finished", download=1, failure="too_large"),
            finished("h1", "unknown", failure="too_large"),
            {"op": "take_downloads", "tab": "tab-1", "timeout_ms": 0},
        ],
    },
)

RESPONSE_SEQUENCES: Final[Sequence[Mapping[str, Any]]] = (
    {
        "name": "bodies the extension sends are kept with secrets blanked",
        "limits": AT_ONCE,
        "steps": [
            *opened(ONE),
            *received(
                "h1",
                "7",
                "https://a.test/me?token=abc",
                b'{"name":"a","access_token":"t"}',
            ),
            responded("h1", "8", "https://a.test/page", declared="text/html"),
            arrived("h1", "8", b"<html>"),
            responded(
                "h1",
                "9",
                "https://a.test/2?token=abc",
                declared="application/problem+json; charset=utf-8",
            ),
            arrived("h1", "9", b'{"b":2,"id_token":"t"}'),
            {"op": "captured", "tab": "tab-1", "timeout_ms": 1000},
        ],
    },
    {
        "name": "responses without a usable body are not listed",
        "limits": AT_ONCE,
        "steps": [
            *opened(ONE),
            responded("h1", "1", "https://a.test/skipped", body=False),
            responded("h1", "2", "https://a.test/failed"),
            arrived("h1", "2", None),
            responded("h1", "3", "https://a.test/garbled"),
            arrived("h1", "3", "not base64!"),
            responded("h1", "4", "https://a.test/invalid"),
            arrived("h1", "4", b"{nope"),
            responded("h1", "5", "https://a.test/unasked", body="yes"),
            arrived("h1", "5", b"[5]"),
            arrived("h1", "6", b"[6]"),
            *received("h1", "7", "https://a.test/kept", b"[7]"),
            arrived("h1", "7", b"[7]"),
            {"op": "captured", "tab": "tab-1", "timeout_ms": 1000},
        ],
    },
    {
        "name": "a response with fields of the wrong type is read as one without them",
        "limits": AT_ONCE,
        "steps": [
            *opened(ONE),
            responded("h1", "1", "https://a.test/typed", declared=7),
            arrived("h1", "1", b"[1]"),
            event("h1", "data_response", request="2", declared="application/json"),
            event(
                "h1",
                "data_response",
                request="2",
                url=7,
                declared="application/json",
                length="3",
                body=True,
                navigation="yes",
            ),
            arrived("h1", "2", b"[2]"),
            event("h1", "data_request", request=3),
            event("h1", "tab_navigated", url="https://a.test/next"),
            {"op": "captured", "tab": "tab-1", "timeout_ms": 1000},
        ],
    },
    {
        "name": "bodies that are too large or not JSON are skipped",
        "limits": {**AT_ONCE, "max_body_bytes": 16},
        "steps": [
            *opened(ONE),
            responded("h1", "1", "https://a.test/big", length=17),
            arrived("h1", "1", b"[1]"),
            responded("h1", "2", "https://a.test/fits", length=16),
            arrived("h1", "2", b"[2]"),
            responded("h1", "3", "https://a.test/long"),
            arrived("h1", "3", b"[1,1,1,1,1,1,1,1,1]"),
            responded("h1", "4", "https://a.test/edge"),
            arrived("h1", "4", b"[1,1,1,1,1,1,11]"),
            responded("h1", "5", "https://a.test/bad"),
            arrived("h1", "5", b"{nope"),
        ],
    },
    {
        "name": "the oldest bodies are evicted past the entry bound",
        "limits": {**AT_ONCE, "max_entries": 2},
        "steps": [
            *opened(ONE),
            *(
                step
                for index in range(4)
                for step in received(
                    "h1", str(index), f"https://a.test/{index}", b"[%d]" % index
                )
            ),
            {"op": "captured", "tab": "tab-1", "timeout_ms": 1000},
        ],
    },
    {
        "name": "the oldest bodies are evicted past the byte bound",
        "limits": {**AT_ONCE, "max_bytes": 14},
        "steps": [
            *opened(ONE),
            *(
                step
                for index, value in enumerate(("aaaa", "bbbb", "cc"))
                for step in received(
                    "h1", str(index), "https://a.test/", json.dumps([value]).encode()
                )
            ),
            *received("h1", "9", "https://a.test/over", b'["ddddddddddddd"]'),
            {"op": "captured", "tab": "tab-1", "timeout_ms": 1000},
        ],
    },
    {
        "name": "tabs are bounded separately",
        "limits": {**AT_ONCE, "max_entries": 1},
        "steps": [
            *opened(ONE, TWO),
            *received("h1", "1", "https://a.test/", b"[1]"),
            *received("h2", "1", "https://b.test/", b"[2]"),
        ],
    },
    {
        "name": "a new document drops what the old one received",
        "limits": AT_ONCE,
        "steps": [
            *opened(ONE),
            *received("h1", "1", "https://a.test/old", b"[1]"),
            responded("h1", "2", "https://a.test/late"),
            requested("h1", "3"),
            requested("h1", "4"),
            responded("h1", "4", "https://a.test/doc.json", navigation=True),
            arrived("h1", "4", b"[3]"),
            requested("h1", "5"),
            event("h1", "tab_navigated", url="https://a.test/doc.json"),
            arrived("h1", "2", b"[2]"),
            *received("h1", "6", "https://a.test/new", b"[4]"),
            {"op": "captured", "tab": "tab-1", "timeout_ms": 1000},
        ],
    },
    {
        "name": "navigations that bring no new document keep bodies",
        "limits": AT_ONCE,
        "steps": [
            *opened(ONE),
            *received("h1", "1", "https://a.test/1", b"[1]"),
            event("h1", "tab_navigated", url="https://a.test/1#top"),
            *received("h1", "2", "https://ads.test/frame", b"[2]"),
            event("h1", "tab_navigated", url="https://a.test/1#end"),
        ],
    },
    {
        "name": "closing the tab drops its bodies and pending reads",
        "steps": [
            *opened(ONE, TWO),
            *received("h1", "1", "https://a.test/1", b"[1]"),
            *received("h2", "1", "https://b.test/1", b"[1]"),
            responded("h1", "2", "https://a.test/2"),
            requested("h1", "3"),
            event("h1", "tab_closed"),
            arrived("h1", "2", b"[2]"),
            *opened(ONE),
            arrived("h1", "2", b"[2]"),
        ],
    },
    {
        "name": "stopping the browser drops every tab",
        "steps": [
            *opened(ONE, TWO),
            *received("h1", "1", "https://a.test/", b"[1]"),
            *received("h2", "1", "https://b.test/", b"[2]"),
            responded("h1", "2", "https://a.test/2"),
            requested("h2", "3"),
            {"op": "reset"},
            *opened(ONE, TWO),
            arrived("h1", "2", b"[2]"),
            *received("h1", "4", "https://a.test/4", b"[4]"),
        ],
    },
    {
        "name": "concurrent reads per tab are bounded",
        "limits": {**AT_ONCE, "max_reading": 2},
        "steps": [
            *opened(ONE, TWO),
            *(
                responded("h1", str(index), f"https://a.test/{index}")
                for index in range(4)
            ),
            responded("h2", "0", "https://b.test/0"),
            *(arrived("h1", str(index), b"[%d]" % index) for index in range(4)),
            *received("h1", "4", "https://a.test/4", b"[4]"),
        ],
    },
    {
        "name": "a second response to one request releases the first read",
        "limits": {**AT_ONCE, "max_reading": 2},
        "steps": [
            *opened(ONE),
            responded("h1", "1", "https://a.test/first"),
            responded("h1", "1", "https://a.test/second"),
            responded("h1", "1", "https://a.test/third"),
            arrived("h1", "1", b"[3]"),
            arrived("h1", "1", b"[1]"),
            responded("h1", "2", "https://a.test/2"),
            responded("h1", "3", "https://a.test/3"),
            responded("h1", "3", "https://a.test/3-again"),
            arrived("h1", "3", b"[0]"),
            responded("h1", "2", "https://a.test/2-empty", body=False),
            *received("h1", "4", "https://a.test/4", b"[4]"),
            {"op": "captured", "tab": "tab-1", "timeout_ms": 100},
        ],
    },
    {
        "name": "requests hold a settle until they stop or grow old",
        "steps": [
            *opened(ONE, TWO),
            requested("h1", "long poll"),
            {"op": "advance", "ms": 750},
            requested("h1", "fresh"),
            requested("h2", "other"),
            responded("h1", "fresh", "https://a.test/listing", body=False),
            {"op": "advance", "ms": 750},
            requested("h1", "long poll"),
            {"op": "advance", "ms": 750},
            ended("h1", "fresh"),
            ended("h1", "fresh"),
            ended("h1", "long poll"),
            {"op": "advance", "ms": 60000},
            event("h2", "tab_closed"),
        ],
    },
    {
        "name": "an idle tab is listed without waiting",
        "steps": [
            *opened(ONE),
            *received("h1", "1", "https://a.test/1", b"[1]"),
            {"op": "captured", "tab": "tab-1", "timeout_ms": 1000},
            {"op": "captured", "tab": "tab-1", "timeout_ms": 0},
        ],
    },
    {
        "name": "a request answered within the bound is listed",
        "steps": [
            *opened(ONE),
            requested("h1", "1"),
            {
                "op": "captured",
                "tab": "tab-1",
                "timeout_ms": 1000,
                "during": [
                    during(100, responded("h1", "1", "https://a.test/late")),
                    during(100, ended("h1", "1")),
                    during(150, arrived("h1", "1", b"[1]")),
                ],
            },
        ],
    },
    {
        "name": "requests past the bound are counted",
        "steps": [
            *opened(ONE),
            requested("h1", "1"),
            responded("h1", "2", "https://a.test/slow"),
            {"op": "captured", "tab": "tab-1", "timeout_ms": 220},
            arrived("h1", "2", b"[1]"),
        ],
    },
    {
        "name": "a fresh document waits for requests not yet reported",
        "limits": {"fresh_document_ms": 300},
        "steps": [
            *opened(ONE),
            *document("h1", "1", "https://a.test/chart"),
            {
                "op": "captured",
                "tab": "tab-1",
                "timeout_ms": 1000,
                "during": [
                    during(150, requested("h1", "2")),
                    during(200, responded("h1", "2", "https://a.test/rows")),
                    during(400, arrived("h1", "2", b"[1]")),
                ],
            },
            {"op": "captured", "tab": "tab-1", "timeout_ms": 1000},
        ],
    },
    {
        "name": "the fresh document wait stays within the bound",
        "limits": {"fresh_document_ms": 5000},
        "steps": [
            *opened(ONE),
            *document("h1", "1", "https://a.test/chart"),
            {"op": "captured", "tab": "tab-1", "timeout_ms": 200},
            {"op": "advance", "ms": 4750},
            {"op": "captured", "tab": "tab-1", "timeout_ms": 200},
        ],
    },
    {
        "name": "a document committed during a wait does not extend it",
        "steps": [
            *opened(ONE),
            requested("h1", "1"),
            {
                "op": "captured",
                "tab": "tab-1",
                "timeout_ms": 200,
                "during": [
                    during(50, step)
                    for step in document("h1", "2", "https://a.test/next")
                ],
            },
            {"op": "captured", "tab": "tab-1", "timeout_ms": 200},
        ],
    },
    {
        "name": "a new document stops counting the old requests",
        "steps": [
            *opened(ONE, TWO),
            requested("h1", "1"),
            requested("h2", "1"),
            *document("h1", "2", "https://a.test/next"),
            requested("h1", "3"),
            event("h2", "tab_closed"),
            {"op": "reset"},
        ],
    },
)

ACTIVITY_SEQUENCES: Final[Sequence[Mapping[str, Any]]] = (
    {
        "name": "a file chooser no upload answered is reported",
        "steps": [
            *opened(ONE),
            event("h1", "file_chooser_opened"),
            event("h1", "file_chooser_opened"),
        ],
    },
    {
        "name": "an upload's chooser is never reported",
        "steps": [
            *opened(ONE, TWO),
            {
                "op": "upload",
                "tab": "tab-1",
                "answered": True,
                "during": [
                    event("h1", "file_chooser_opened"),
                    event("h2", "file_chooser_opened"),
                ],
            },
            event("h1", "file_chooser_opened"),
        ],
    },
    {
        "name": "the chooser of an upload that failed is reported when it ends",
        "steps": [
            *opened(ONE),
            {
                "op": "upload",
                "tab": "tab-1",
                "answered": False,
                "during": [
                    event("h1", "file_chooser_opened"),
                    event("h1", "file_chooser_opened"),
                ],
            },
            {"op": "upload", "tab": "tab-1", "answered": False},
        ],
    },
    {
        "name": "closing the tab drops the chooser an upload was waiting on",
        "steps": [
            *opened(ONE),
            {
                "op": "upload",
                "tab": "tab-1",
                "answered": False,
                "during": [
                    event("h1", "file_chooser_opened"),
                    event("h1", "tab_closed"),
                ],
            },
        ],
    },
    {
        "name": "external application and print requests are reported",
        "steps": [
            *opened(ONE, TWO),
            event("h1", "external_app_requested", scheme="mailto"),
            event("h1", "external_app_requested", scheme="mailto"),
            event("h2", "external_app_requested", scheme="web+app.v1-x"),
            event("h1", "external_app_requested", scheme="a" * 32),
            event("h1", "external_app_requested", scheme="a" * 33),
            event("h1", "external_app_requested", scheme="Mailto"),
            event("h1", "external_app_requested", scheme="1tel"),
            event("h1", "external_app_requested", scheme=""),
            event("h1", "external_app_requested", scheme="tel\n"),
            event("h1", "external_app_requested", scheme=7),
            event("h1", "external_app_requested"),
            event("h1", "print_requested"),
            event("h1", "print_requested"),
        ],
    },
    {
        "name": "page loads are reported with their status",
        "steps": [
            *opened(ONE, TWO),
            event("h1", "page_load", url="https://a.test/", status=200),
            event("h2", "page_load", url="https://b.test/missing", status=404),
            event("h1", "page_load", url="", status=0),
            event("h1", "page_load", url="https://a.test/", status=True),
            event("h1", "page_load", url="https://a.test/", status=200.0),
            event("h1", "page_load", url="https://a.test/", status="200"),
            event("h1", "page_load", url="https://a.test/", status=None),
            event("h1", "page_load", url=7, status=200),
            event("h1", "page_load", status=200),
        ],
    },
)


def take(tab: str) -> Step:
    return {"op": "take", "tab": tab}


MIRROR_SEQUENCES: Final[Sequence[Mapping[str, Any]]] = (
    {
        "name": "dialogs are taken once and the newest are kept",
        "steps": [
            *(
                {
                    "op": "dialog_opened",
                    "tab": "tab-1",
                    "kind": "alert",
                    "message": f"message {index}",
                }
                for index in range(MAX_PENDING_DIALOGS_PER_TAB + 3)
            ),
            take("tab-1"),
            take("tab-1"),
        ],
    },
    {
        "name": "external application schemes are taken once and the first are kept",
        "steps": [
            *(
                {"op": "external_app_requested", "tab": "tab-1", "scheme": scheme}
                for scheme in (
                    "mailto",
                    "mailto",
                    *(
                        f"app{index}"
                        for index in range(MAX_EXTERNAL_APP_SCHEMES_PER_TAB + 1)
                    ),
                )
            ),
            take("tab-1"),
            take("tab-1"),
        ],
    },
    {
        "name": "a file chooser and a print request are taken once",
        "steps": [
            {"op": "file_chooser_opened", "tab": "tab-1"},
            {"op": "file_chooser_opened", "tab": "tab-1"},
            {"op": "print_requested", "tab": "tab-1"},
            {"op": "print_requested", "tab": "tab-1"},
            take("tab-2"),
            take("tab-1"),
            take("tab-1"),
        ],
    },
    {
        "name": "page loads are taken once and the newest are kept",
        "steps": [
            *(
                {
                    "op": "page_loaded",
                    "tab": "tab-1",
                    "url": f"https://a.test/{index}",
                    "status": 200,
                }
                for index in range(MAX_PENDING_LOADS_PER_TAB + 2)
            ),
            take("tab-1"),
            take("tab-1"),
        ],
    },
    {
        "name": "closing a tab forgets its activity",
        "steps": [
            *(
                step
                for tab in ("tab-1", "tab-2")
                for step in (
                    {
                        "op": "dialog_opened",
                        "tab": tab,
                        "kind": "confirm",
                        "message": "Sure?",
                    },
                    {"op": "file_chooser_opened", "tab": tab},
                    {"op": "external_app_requested", "tab": tab, "scheme": "mailto"},
                    {"op": "print_requested", "tab": tab},
                    {
                        "op": "page_loaded",
                        "tab": tab,
                        "url": "https://a.test/",
                        "status": 200,
                    },
                )
            ),
            {"op": "forget", "tab": "tab-1"},
            take("tab-1"),
            {"op": "reset"},
            take("tab-2"),
        ],
    },
)


def mirrored(sequence: Mapping[str, Any]) -> Step:
    activity, loads = PageActivityTracker(), FirefoxPageLoads()
    steps: list[Step] = []
    for step in sequence["steps"]:
        operation, tab = step["op"], step.get("tab", "")
        expect: Step = {}
        if operation == "dialog_opened":
            activity.dialog_opened(tab, step["kind"], step["message"])
        elif operation == "file_chooser_opened":
            activity.file_chooser_opened(tab)
        elif operation == "external_app_requested":
            activity.external_app_requested(tab, step["scheme"])
        elif operation == "print_requested":
            activity.print_requested(tab)
        elif operation == "page_loaded":
            loads.loaded(tab, {"url": step["url"], "status": step["status"]})
        elif operation == "forget":
            activity.forget(tab)
            loads.forget(tab)
        elif operation == "reset":
            activity.reset()
            loads.reset()
        elif operation == "take":
            expect = {
                "dialogs": [
                    dataclasses.asdict(taken) for taken in activity.take_dialogs(tab)
                ],
                "file_chooser": activity.take_unanswered_file_chooser(tab),
                "external_apps": list(activity.take_external_app_requests(tab)),
                "print": activity.take_print_request(tab),
                "page_loads": [dataclasses.asdict(taken) for taken in loads.take(tab)],
            }
        else:
            raise AssertionError(f"unknown operation {operation}")
        steps.append({**step, "expect": expect})
    return {**sequence, "steps": steps}


DECODED_BOUND: Final = 4
ENCODED_BODIES: Final[tuple[object, ...]] = (
    "",
    "WzFd",
    "WzFdCg==",
    "WzFdCg",
    "WzFdCg=",
    "WzFdCg===",
    "WzFdCgo=",
    "WzFdCgo",
    "A===",
    "AAA=",
    "AAAA",
    "AA=A",
    "A=AA",
    "WzFd==",
    "WzE=",
    "WzE",
    "Ww==",
    "Ww",
    "W",
    "Wx==",
    "WzF=",
    "=",
    "==",
    "====",
    "=WzFd",
    "Wz=Fd",
    "WzFd=",
    "WzFd====",
    "Ww==WzFd",
    "-_-_",
    "+/+/",
    "-/+_",
    " WzFd",
    "WzFd\n",
    "Wz Fd",
    "WzFd\u00e9",
    "%%%",
    "not base64!",
    None,
    7,
)
DECLARED_TYPES: Final[tuple[object, ...]] = (
    "application/json",
    "text/json",
    "application/x-json",
    "Application/JSON",
    " application/json ; charset=utf-8",
    "\x1fapplication/json\x1c",
    "\u00a0application/json\u3000",
    "application/problem+json; charset=utf-8",
    "application/+json",
    "application/vnd.api+JSON",
    "application/json+xml",
    "application/jsonp",
    "text/problem+json",
    "text/html",
    "json",
    "",
    ";application/json",
    None,
    7,
)


def fixtures() -> dict[str, object]:
    def sequences(source: Sequence[Mapping[str, Any]]) -> Step:
        return {
            "reading": READING,
            "sequences": [asyncio.run(replay(sequence)) for sequence in source],
        }

    return {
        "limits.json": {
            **DEFAULT_LIMITS,
            "loading_poll_ms": round(DATA_LOADING_POLL_SECONDS * 1000),
            "request_hold_ms": round(SETTLE_REQUEST_HOLD_SECONDS * 1000),
            "in_flight_window_ms": round(IN_FLIGHT_WINDOW_SECONDS * 1000),
            "pending_downloads_per_tab": MAX_PENDING_DOWNLOADS_PER_TAB,
        },
        "dialogs.json": sequences(DIALOG_SEQUENCES),
        "downloads.json": sequences(DOWNLOAD_SEQUENCES),
        "responses.json": sequences(RESPONSE_SEQUENCES),
        "page-activity.json": sequences(ACTIVITY_SEQUENCES),
        "mirrors.json": {
            "reading": MIRRORS,
            "limits": {
                "pending_dialogs_per_tab": MAX_PENDING_DIALOGS_PER_TAB,
                "external_app_schemes_per_tab": MAX_EXTERNAL_APP_SCHEMES_PER_TAB,
                "pending_loads_per_tab": MAX_PENDING_LOADS_PER_TAB,
            },
            "sequences": [mirrored(sequence) for sequence in MIRROR_SEQUENCES],
        },
        "bodies.json": {
            "decoded_bound": DECODED_BOUND,
            "decoded": [
                {
                    "encoded": encoded,
                    "hex": None if content is None else content.hex(),
                }
                for encoded in ENCODED_BODIES
                for content in (decoded_body(encoded, DECODED_BOUND),)
            ],
            "json_types": [
                {"declared": declared, "json": is_json_type(declared)}
                for declared in DECLARED_TYPES
            ],
        },
    }


def render(content: object) -> str:
    return json.dumps(content, indent=1, ensure_ascii=False) + "\n"


def write(root: Path = FIXTURE_ROOT) -> None:
    for relative, content in fixtures().items():
        path = root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(render(content), encoding="utf-8")


if __name__ == "__main__":
    write()
