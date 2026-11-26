from __future__ import annotations

import asyncio
import itertools
import select
import socket
import tempfile
from collections.abc import AsyncIterator, Awaitable, Callable, Mapping, Sequence
from contextlib import ExitStack, asynccontextmanager
from contextvars import ContextVar
from dataclasses import dataclass, field
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Final, Self, cast
from unittest import mock

from betake.broker import Broker
from betake.controllable_clock import ControllableClock
from betake.deadlines import _ENGINE_DEADLINE, Deadline, DeadlineClock
from betake.driver import (
    DriverPageLoad,
    DriverShownFile,
    DriverTab,
    HistoryDirection,
    LoadState,
)
from betake.journal import (
    CommittedEvent,
    EventContext,
    JournalEvent,
    PageLoadEvent,
    SQLiteJournal,
    UsageCount,
)
from betake.page_classifier import AbckState, PageSignals
from betake.protocol.clock import AdvanceClock, ClockCommand, ClockReading, ReadClock
from betake.protocol.errors import ProtocolError
from betake.registry import command_for_operation
from betake.session import SessionIdentity, session_identity
from betake.site_pacing import SiteBreaker
from tests.broker_test_support import (
    FIRST_RESTART_ONLY,
    FakeDriver,
    RunningBroker,
    connect_command,
    receive_message,
    send_command_request,
)

UNIX_EPOCH: Final = datetime(1970, 1, 1, tzinfo=UTC)
WALL: Final = datetime(2026, 3, 1, 12, 0, 0, tzinfo=UTC)
SECOND: Final = 1_000_000
HISTORY_OPERATIONS: Final = {"page.back": "back", "page.forward": "forward"}

type Step = dict[str, object]
type Reply = object


class Hang:
    pass


HANG: Final = Hang()


class UnreadableError(Exception):
    pass


@dataclass(frozen=True)
class Later:
    seconds: float
    reply: Reply


@dataclass(frozen=True)
class Unreadable:
    pass


@dataclass(frozen=True)
class Show:
    url: str
    title: str = "Landed"
    loads: tuple[tuple[str, int | None], ...] | None = None


def page(
    url: str,
    title: str = "Home",
    *,
    status: int | None = None,
    frames: tuple[str, ...] = (),
    cookies: tuple[str, ...] = (),
    body: str = "Welcome",
    links: int = 0,
) -> PageSignals:
    return PageSignals(
        url,
        title,
        status,
        frames,
        cookies,
        AbckState.ABSENT,
        body,
        len(body),
        link_count=links,
    )


@dataclass
class View:
    driver: ScriptedDriver
    tab_id: str
    url: str
    title: str
    landed_at: float
    now: float
    clicks: int = 0
    reads: int = 0

    @property
    def elapsed(self) -> float:
        return self.now - self.landed_at

    def load(self, url: str, status: int | None = 200) -> None:
        self.driver.arrive(self.tab_id, url, status)

    def move(self, url: str, title: str | None = None) -> None:
        self.url = url
        self.title = self.title if title is None else title
        self.driver.tabs[self.tab_id] = DriverTab(self.tab_id, self.url, self.title)


class Pages:
    def navigate(self, tab_id: str, url: str) -> Reply:
        return Show(url)

    def reload(self, view: View) -> Reply:
        return Show(view.url, view.title)

    def traverse(self, view: View, direction: str) -> Reply:
        return Show(view.url, view.title)

    def current(self, view: View) -> Reply:
        return page(view.url)

    def loaded(self, view: View, load: DriverPageLoad) -> Reply:
        return page(load.url, status=load.status)

    def click(self, view: View) -> Reply:
        return False

    def url(self, view: View) -> Reply:
        return view.url

    def title(self, view: View) -> Reply:
        return view.title

    def settle(self, view: View) -> Reply:
        return None

    def shown_file(self, view: View) -> Reply:
        return None


def signals_object(signals: PageSignals) -> dict[str, object]:
    return {
        "url": signals.url,
        "title": signals.title,
        "status": signals.status,
        "frame_urls": list(signals.frame_urls),
        "cookie_names": list(signals.cookie_names),
        "abck_state": signals.abck_state.value,
        "body_prefix": signals.body_prefix,
        "body_length": signals.body_length,
        "link_count": signals.link_count,
        "control_count": signals.control_count,
        "content_type": signals.content_type,
    }


def error_object(error: ProtocolError) -> dict[str, object]:
    return {"code": error.code, "detail": error.detail}


RUN: Final[ContextVar[int | None]] = ContextVar("navigation_oracle_run", default=None)


@dataclass
class Trace:
    clock: ControllableClock
    steps: list[Step] = field(default_factory=list)
    runs: list[dict[str, object]] = field(default_factory=list)

    def now_us(self) -> int:
        seconds = self.clock.time()
        micros = round(seconds * SECOND)
        if micros / SECOND != seconds:
            raise AssertionError(f"{seconds!r} is not a whole microsecond")
        return micros

    def add(self, do: str, **fields: object) -> None:
        run = RUN.get()
        if run is not None:
            self.steps.append({"run": run, "do": do, "at_us": self.now_us(), **fields})

    def note(self, do: str, **fields: object) -> None:
        self.steps.append({"do": do, "at_us": self.now_us(), **fields})

    def start(self, run: dict[str, object]) -> int:
        index = len(self.runs)
        self.runs.append(run)
        self.steps.append({"run": index, "do": "begin", "at_us": self.now_us()})
        return index


class ScriptedDriver(FakeDriver):
    def __init__(self, clock: ControllableClock, trace: Trace, pages: Pages) -> None:
        super().__init__()
        self.clock = clock
        self.trace = trace
        self.pages = pages
        self.views: dict[str, View] = {}
        self.latency_us: list[int] = []

    def arrive(self, tab_id: str, url: str, status: int | None) -> None:
        self.queue_page_load(tab_id, url, status)
        self.trace.note("page_loaded", tab=tab_id, url=url, status=status)

    def view(self, tab_id: str) -> View:
        tab = self.tabs[tab_id]
        view = self.views.get(tab_id)
        if view is None:
            view = self.views[tab_id] = View(
                self, tab_id, tab.url, tab.title, self.clock.time(), 0.0
            )
        view.now = self.clock.time()
        return view

    async def reply(
        self,
        ask: Mapping[str, object],
        respond: Callable[[], Reply],
        answer: Callable[[Reply], Mapping[str, object]],
    ) -> Reply:
        self.trace.add("ask", ask=dict(ask))
        try:
            reply = respond()
            if isinstance(reply, Later):
                deadline = self.clock.time() + reply.seconds
                self.latency_us.append(round(deadline * SECOND))
                await self.clock.sleep_until(deadline)
                reply = reply.reply
            if isinstance(reply, Hang):
                await asyncio.get_running_loop().create_future()
        except asyncio.CancelledError:
            self.trace.add("abandon")
            raise
        if isinstance(reply, ProtocolError):
            self.trace.add("answer", answer={"failed": error_object(reply)})
            raise reply
        if isinstance(reply, Unreadable):
            self.trace.add("answer", answer={"unreadable": True})
            raise UnreadableError
        self.trace.add("answer", answer=dict(answer(reply)))
        return reply

    async def landing(
        self, tab_id: str, ask: Mapping[str, object], respond: Callable[[], Reply]
    ) -> DriverTab:
        def answer(reply: Reply) -> Mapping[str, object]:
            show = cast("Show", reply)
            self.tabs[tab_id] = DriverTab(tab_id, show.url, show.title)
            self.views[tab_id] = View(
                self, tab_id, show.url, show.title, self.clock.time(), 0.0
            )
            for url, status in ((show.url, 200),) if show.loads is None else show.loads:
                self.arrive(tab_id, url, status)
            return {"navigated": {"url": show.url, "title": show.title}}

        await self.reply(ask, respond, answer)
        return self.tabs[tab_id]

    async def create_tab(
        self,
        url: str | None = None,
        *,
        tab_id: str | None = None,
        jar: str | None = None,
    ) -> DriverTab:
        tab = await super().create_tab(url, tab_id=tab_id, jar=jar)
        self.trace.add("ask", ask={"open_tab": {}})
        self.trace.add("answer", answer={"tab_opened": tab.tab_id})
        return tab

    async def navigate(
        self, tab_id: str, url: str, *, wait_until: LoadState
    ) -> DriverTab:
        self.navigation_calls.append((tab_id, url, wait_until))
        return await self.landing(
            tab_id,
            {"navigate": {"tab": tab_id, "url": url, "wait_until": wait_until.value}},
            lambda: self.pages.navigate(tab_id, url),
        )

    async def reload(self, tab_id: str, *, wait_until: LoadState) -> DriverTab:
        self.reload_calls.append((tab_id, wait_until))
        return await self.landing(
            tab_id,
            {"reload": {"tab": tab_id, "wait_until": wait_until.value}},
            lambda: self.pages.reload(self.view(tab_id)),
        )

    async def traverse_history(
        self,
        tab_id: str,
        direction: HistoryDirection,
        *,
        wait_until: LoadState,
    ) -> DriverTab:
        self.history_calls.append((tab_id, direction, wait_until))
        return await self.landing(
            tab_id,
            {
                "traverse": {
                    "tab": tab_id,
                    "direction": direction.value,
                    "wait_until": wait_until.value,
                }
            },
            lambda: self.pages.traverse(self.view(tab_id), direction.value),
        )

    async def read_current_page_signals(self, tab_id: str) -> PageSignals:
        def respond() -> Reply:
            view = self.view(tab_id)
            reply = self.pages.current(view)
            view.reads += 1
            return reply

        return cast(
            "PageSignals",
            await self.reply(
                {"read_signals": {"tab": tab_id}},
                respond,
                lambda reply: {"signals": signals_object(cast("PageSignals", reply))},
            ),
        )

    async def read_page_signals(self, tab_id: str, load: DriverPageLoad) -> PageSignals:
        return cast(
            "PageSignals",
            await self.reply(
                {
                    "read_load_signals": {
                        "tab": tab_id,
                        "url": load.url,
                        "status": load.status,
                    }
                },
                lambda: self.pages.loaded(self.view(tab_id), load),
                lambda reply: {"signals": signals_object(cast("PageSignals", reply))},
            ),
        )

    async def click_challenge_checkbox(self, tab_id: str) -> bool:
        def respond() -> Reply:
            view = self.view(tab_id)
            reply = self.pages.click(view)
            view.clicks += 1 if reply is True else 0
            return reply

        self.checkbox_clicks.append(tab_id)
        return cast(
            "bool",
            await self.reply(
                {"click_checkbox": {"tab": tab_id}},
                respond,
                lambda reply: {"clicked": reply},
            ),
        )

    async def get_url(self, tab_id: str) -> str:
        self.get_url_calls.append(tab_id)
        return cast(
            "str",
            await self.reply(
                {"url": {"tab": tab_id}},
                lambda: self.pages.url(self.view(tab_id)),
                lambda reply: {"url": reply},
            ),
        )

    async def get_title(self, tab_id: str) -> str:
        self.get_title_calls.append(tab_id)
        return cast(
            "str",
            await self.reply(
                {"title": {"tab": tab_id}},
                lambda: self.pages.title(self.view(tab_id)),
                lambda reply: {"title": reply},
            ),
        )

    async def settle(self, tab_id: str, *, quiet_ms: int, timeout_ms: int) -> None:
        self.settle_calls.append((tab_id, quiet_ms, timeout_ms))
        await self.reply(
            {"settle": {"tab": tab_id, "quiet_ms": quiet_ms, "timeout_ms": timeout_ms}},
            lambda: self.pages.settle(self.view(tab_id)),
            lambda reply: {"settled": True},
        )

    async def shown_file(self, tab_id: str) -> DriverShownFile | None:
        def answer(reply: Reply) -> Mapping[str, object]:
            if reply is None:
                return {"shown_file": None}
            shown = cast("DriverShownFile", reply)
            return {
                "shown_file": {
                    "url": shown.url,
                    "media_type": shown.media_type,
                    "file_name": shown.file_name,
                    "size": shown.size,
                }
            }

        return cast(
            "DriverShownFile | None",
            await self.reply(
                {"shown_file": {"tab": tab_id}},
                lambda: self.pages.shown_file(self.view(tab_id)),
                answer,
            ),
        )


class RecordingJournal:
    def __init__(self, journal: SQLiteJournal, trace: Trace) -> None:
        self._journal = journal
        self._trace = trace

    def __getattr__(self, name: str) -> object:
        return getattr(self._journal, name)

    def append(
        self, event: JournalEvent, *, usage: Sequence[UsageCount] = ()
    ) -> CommittedEvent:
        if isinstance(event, PageLoadEvent):
            self._trace.add(
                "page_load_row",
                row={
                    "site": event.site,
                    "page_class": event.page_class.value,
                    "vendor": event.vendor,
                    "rule": event.rule,
                    "http_status": event.http_status,
                    "flags": list(event.flags),
                    "challenge_outcome": (
                        None
                        if event.challenge_outcome is None
                        else event.challenge_outcome.value
                    ),
                },
            )
        return self._journal.append(event, usage=usage)

    def save_breaker(self, site: str, breaker: SiteBreaker) -> None:
        self._trace.add(
            "save_breaker",
            site=site,
            level=breaker.level,
            reopens_at=breaker.reopens_at,
        )
        self._journal.save_breaker(site, breaker)

    def record_pacing_wait(self, site: str, wait_ms: int) -> None:
        self._trace.add("pacing_wait", site=site, wait_ms=wait_ms)
        self._journal.record_pacing_wait(site, wait_ms)


@dataclass(frozen=True)
class Call:
    operation: str
    arguments: Mapping[str, object] = field(default_factory=dict)
    session: str = "agent"
    alongside: bool = False


@dataclass(frozen=True)
class Advance:
    seconds: float


@dataclass(frozen=True)
class Restart:
    pass


type Move = Call | Advance | Restart


@dataclass
class _Request:
    operation: str
    arguments: Mapping[str, object]
    workspace_id: str
    target: DriverTab | None = None
    run: int | None = None


@dataclass
class _Pending:
    connection: socket.socket
    request: _Request | None = None


REQUEST: Final[ContextVar[_Request | None]] = ContextVar(
    "navigation_oracle_request", default=None
)


def deadline_object(
    starts: Mapping[int, dict[str, object]],
) -> dict[str, object] | None:
    deadline = _ENGINE_DEADLINE.get()
    return None if deadline is None else starts[id(deadline)]


def ending_of(error: ProtocolError) -> dict[str, object]:
    return {"error": error_object(error)}


def before[**Parameters, Result](
    call: Callable[Parameters, Awaitable[Result]],
    see: Callable[Parameters, None],
) -> Callable[Parameters, Awaitable[Result]]:
    async def watched(*args: Parameters.args, **more: Parameters.kwargs) -> Result:
        see(*args, **more)
        return await call(*args, **more)

    return watched


def after[**Parameters, Result](
    call: Callable[Parameters, Awaitable[Result]],
    see: Callable[[Result], None],
) -> Callable[Parameters, Awaitable[Result]]:
    async def watched(*args: Parameters.args, **more: Parameters.kwargs) -> Result:
        result = await call(*args, **more)
        see(result)
        return result

    return watched


class Run:
    def __init__(self, pages: Pages, *, account_sites: Sequence[str] = ()) -> None:
        self.directory = tempfile.TemporaryDirectory()
        root = Path(self.directory.name)
        self.clock = ControllableClock(WALL)
        self.trace = Trace(self.clock)
        self.driver = ScriptedDriver(self.clock, self.trace, pages)
        self.socket_path = root / "broker.sock"
        self.broker = Broker(
            self.socket_path,
            driver=self.driver,
            journal_factory=lambda: cast(
                "SQLiteJournal",
                RecordingJournal(SQLiteJournal.open(root / "journal"), self.trace),
            ),
            supervision=FIRST_RESTART_ONLY,
            clock_control=self.clock,
            account_sites=account_sites,
        )
        self.running = RunningBroker(self.broker)
        self.patches = ExitStack()
        self.starts: dict[int, dict[str, object]] = {}
        self.pending: dict[str, _Pending] = {}
        self.requests = itertools.count()
        self.results: list[dict[str, object]] = []

    def __enter__(self) -> Self:
        starts, trace = self.starts, self.trace
        begin = Deadline.__init__

        def started(deadline: Deadline, clock: DeadlineClock, timeout_ms: int) -> None:
            begin(deadline, clock, timeout_ms)
            starts[id(deadline)] = {
                "started_us": trace.now_us(),
                "timeout_ms": timeout_ms,
            }

        self.patches.enter_context(mock.patch.object(Deadline, "__init__", started))
        self.running.__enter__()
        self.watch_broker()
        return self

    def __exit__(self, *args: object) -> None:
        for pending in self.pending.values():
            pending.connection.close()
        self.running.__exit__(*args)
        self.patches.close()
        self.directory.cleanup()

    def tell(self, command: ClockCommand) -> ClockReading:
        return asyncio.run_coroutine_threadsafe(
            self.clock.answer(command), self.running.loop
        ).result(10)

    def watch_broker(self) -> None:
        broker, trace, tabs = self.broker, self.trace, self.broker._tabs
        execute = broker._execute
        resolve = broker._resolve_workspace_action_target
        paced = broker._paced_navigation
        restore = tabs._restore_navigation
        record_navigation = tabs.record_navigation
        record_pending = broker._page_loads.record_pending

        def note_request(
            caller: SessionIdentity,
            operation: str,
            arguments: Mapping[str, object],
            **more: object,
        ) -> None:
            workspace_id = caller.workspace_id
            request = _Request(operation, arguments, workspace_id)
            waiting = self.pending.get(workspace_id)
            if waiting is not None:
                waiting.request = request
            REQUEST.set(request)

        def note_target(tab: DriverTab) -> None:
            request = REQUEST.get()
            if request is not None:
                request.target = tab

        def route_of(request: _Request) -> dict[str, object]:
            target = request.target
            if request.operation == "tab.new":
                return {"new_tab": {"url": request.arguments["url"]}}
            if target is None:
                raise AssertionError(f"{request.operation} navigated without a tab")
            if request.operation == "page.open":
                return {"open": {"tab": target.tab_id, "url": request.arguments["url"]}}
            if request.operation == "page.reload":
                return {"reload": {"tab": target.tab_id, "showing": target.url}}
            return {
                "traverse": {
                    "tab": target.tab_id,
                    "showing": target.url,
                    "direction": HISTORY_OPERATIONS[request.operation],
                }
            }

        @asynccontextmanager
        async def watched_paced(url: str | None) -> AsyncIterator[None]:
            request = REQUEST.get()
            if RUN.get() is None and request is not None and url is not None:
                request.run = trace.start(
                    {
                        "kind": "navigation",
                        "route": route_of(request),
                        "deadline": deadline_object(self.starts),
                    }
                )
                RUN.set(request.run)
            async with paced(url):
                yield

        async def watched_restore(
            workspace_id: str, tab: DriverTab, url: str
        ) -> DriverTab:
            run = trace.start(
                {
                    "kind": "navigation",
                    "route": {"restore": {"tab": tab.tab_id, "url": url}},
                    "deadline": deadline_object(self.starts),
                }
            )
            token = RUN.set(run)
            try:
                restored = await restore(workspace_id, tab, url)
            except ProtocolError as error:
                trace.runs[run]["ending"] = ending_of(error)
                raise
            finally:
                RUN.reset(token)
            trace.runs[run]["ending"] = {
                "result": {
                    "tab_id": restored.tab_id,
                    "url": restored.url,
                    "title": restored.title,
                }
            }
            return restored

        async def watched_record_navigation(workspace_id: str, tab: DriverTab) -> None:
            trace.add(
                "ask",
                ask={
                    "record_navigation": {
                        "tab": tab.tab_id,
                        "url": tab.url,
                        "title": tab.title,
                    }
                },
            )
            try:
                await record_navigation(workspace_id, tab)
            except ProtocolError as error:
                trace.add("answer", answer={"failed": error_object(error)})
                raise
            trace.add("answer", answer={"recorded": True})

        async def watched_record_pending(
            context: EventContext, workspace_id: str | None
        ) -> None:
            run = trace.start(
                {
                    "kind": "recording",
                    "owned": [
                        tab_id
                        for tab_id, record in tabs._records.items()
                        if record.owner == workspace_id
                    ],
                }
            )
            token = RUN.set(run)
            try:
                await record_pending(context, workspace_id)
            finally:
                RUN.reset(token)
            trace.steps.append({"run": run, "do": "done", "at_us": trace.now_us()})

        for owner, name, replacement in (
            (broker, "_execute", before(execute, note_request)),
            (
                broker,
                "_resolve_workspace_action_target",
                after(resolve, lambda target: note_target(target.tab)),
            ),
            (broker, "_paced_navigation", watched_paced),
            (tabs, "_restore_navigation", watched_restore),
            (tabs, "record_navigation", watched_record_navigation),
            (broker._page_loads, "record_pending", watched_record_pending),
        ):
            self.patches.enter_context(mock.patch.object(owner, name, replacement))

    def send(self, call: Call) -> None:
        workspace_id = session_identity(call.session).workspace_id
        if workspace_id in self.pending:
            raise AssertionError(f"{call.session} already has a request in flight")
        command = command_for_operation(call.operation)
        if command is None:
            raise AssertionError(call.operation)
        connection = connect_command(self.socket_path, session=call.session, timeout=10)
        self.pending[workspace_id] = _Pending(connection)
        try:
            send_command_request(
                connection,
                request_id=f"request-{next(self.requests)}",
                operation=call.operation,
                arguments=call.arguments,
            )
        except BaseException:
            del self.pending[workspace_id]
            connection.close()
            raise
        self.tell(ReadClock())
        self.collect()
        self.collect()

    def collect(self) -> None:
        for workspace_id, pending in tuple(self.pending.items()):
            readable, _, _ = select.select([pending.connection], [], [], 0)
            if not readable:
                continue
            message = receive_message(pending.connection)
            if message["type"] == "accepted":
                continue
            pending.connection.close()
            del self.pending[workspace_id]
            ending = (
                {"result": message["result"]}
                if "result" in message
                else {"error": message["error"]}
            )
            self.results.append(ending)
            request = pending.request
            if request is not None and request.run is not None:
                self.trace.runs[request.run]["ending"] = ending

    def step_to(self, target_us: int) -> None:
        reading = self.tell(ReadClock())
        self.collect()
        while True:
            due = [wait for wait in reading.waits_us if wait <= target_us]
            if not due:
                break
            if self.pending:
                self.trace.steps.append({"do": "tick", "at_us": min(due)})
            reading = self.tell(AdvanceClock(min(due) - reading.monotonic_us))
            self.collect()
        if target_us > reading.monotonic_us:
            self.tell(AdvanceClock(target_us - reading.monotonic_us))
            self.collect()

    def finish(self) -> None:
        for _ in range(400):
            reading = self.tell(ReadClock())
            self.collect()
            if not self.pending:
                return
            if not reading.waits_us:
                raise AssertionError("a request waits on nothing the clock can move")
            self.step_to(reading.waits_us[0])
        raise AssertionError("requests did not finish")

    def play(self, moves: Sequence[Move]) -> None:
        for move in moves:
            match move:
                case Call(alongside=alongside):
                    self.send(move)
                    if not alongside:
                        self.finish()
                case Advance(seconds=seconds):
                    self.step_to(
                        self.tell(ReadClock()).monotonic_us + round(seconds * SECOND)
                    )
                case Restart():
                    self.finish()
                    self.running.stop_browser()
                    self.running.launch_browser()
        self.finish()


def recorded(
    name: str,
    covers: Sequence[str],
    pages: Pages,
    moves: Sequence[Move],
    *,
    account_sites: Sequence[str] = (),
) -> dict[str, object]:
    with Run(pages, account_sites=account_sites) as run:
        run.play(moves)
        trace = run.trace
    unfinished = [
        index
        for index, entry in enumerate(trace.runs)
        if entry["kind"] == "navigation" and "ending" not in entry
    ]
    if unfinished:
        raise AssertionError(f"{name}: navigations {unfinished} have no ending")
    return {
        "name": name,
        "covers": list(covers),
        "wall_epoch_us": (WALL - UNIX_EPOCH) // timedelta(microseconds=1),
        "runs": trace.runs,
        "steps": trace.steps,
    }
